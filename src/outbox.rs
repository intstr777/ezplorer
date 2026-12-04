//! This window's side of Windows' file clipboard.
//!
//! Files on disk go there as they are. Items inside archives go at once with Ezplorer's note
//! (a paste here works straight away), and again as real files once Windows has unpacked
//! them, so the desktop and any other program can paste them. A cut of those leaves the ZIP
//! only when the program that pasted says it moved and the proven copy has really left.

use crate::clipboard::{self, Contents, Live, Note};
use crate::staging::{self, Proof, Stage};
use crate::archive;
use eframe::egui::Context;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

const LOOK_EVERY: Duration = Duration::from_millis(500);
/// Before trying a ZIP that couldn't be changed again.
const TRY_AGAIN: Duration = Duration::from_secs(3);
/// A cut's copies stay this long after it left the clipboard: a paste may still be reading.
const LINGER: Duration = Duration::from_secs(10 * 60);

pub enum News {
    Info(String),
    Problem(String),
    /// Entries left a ZIP: the views must look again.
    ZipChanged,
}

type Prepared = Result<(Stage, Vec<PathBuf>, Option<Proof>), String>;

struct Preparing {
    seq: u32,
    cut: bool,
    note: Note,
    plain: Vec<PathBuf>,
    result: Receiver<Prepared>,
}

/// Cut archive items that another program may paste.
struct Waiting {
    live: Live,
    stage: Stage,
    /// None while it's being taken out of the ZIP.
    proof: Option<Proof>,
    working: Option<Receiver<(Proof, Result<(), String>)>>,
    next_try: Instant,
    told: bool,
    seq: u32,
    off_clipboard_since: Option<Instant>,
}

struct Held {
    seq: u32,
    /// Meant to be pasted only while this window is there to finish it.
    only_while_open: bool,
    _live: Option<Live>,
}

pub struct Outbox {
    seen: u32,
    pub now: Contents,
    held: Option<Held>,
    preparing: Vec<Preparing>,
    waiting: Vec<Waiting>,
    looked: Instant,
    /// Cuts this window has begun to paste itself.
    pasting_here: Vec<String>,
}

impl Outbox {
    pub fn new() -> Self {
        let now = clipboard::read();
        let on_clipboard = now.files.clone();
        std::thread::spawn(move || staging::clean_up(&on_clipboard));
        Self { seen: clipboard::sequence(), now, held: None, preparing: Vec::new(), waiting: Vec::new(), looked: Instant::now(), pasting_here: Vec::new() }
    }

    pub fn pasting_here(&mut self, id: &str) {
        self.pasting_here.push(id.to_string());
    }

    pub fn seq(&self) -> u32 {
        self.seen
    }

    /// Reads the clipboard again when it has changed.
    pub fn refresh(&mut self) {
        let seq = clipboard::sequence();
        if seq != self.seen {
            self.seen = seq;
            self.now = clipboard::read();
        }
    }

    /// Ctrl+C / Ctrl+X.
    pub fn put(&mut self, ctx: &Context, items: Vec<PathBuf>, cut: bool, hwnd: isize) -> Result<(), String> {
        let (packed, plain): (Vec<PathBuf>, Vec<PathBuf>) = items.iter().cloned().partition(|p| archive::inside(p));
        if cut && !packed.iter().all(|p| archive::can_remove(p)) {
            return Err(
                "읽기 전용 압축파일 안의 항목은 잘라낼 수 없습니다.\nWindows에서 항목을 빼낼 수 있는 형식은 ZIP뿐입니다. 복사(Ctrl+C)를 사용해 주세요."
                    .to_string(),
            );
        }
        if packed.is_empty() {
            // a cut is kept live: Windows then clears the clipboard when it has been pasted
            let live = clipboard::put(&plain, cut, None, cut)?;
            self.held = Some(Held { seq: clipboard::sequence(), only_while_open: false, _live: live });
            self.refresh();
            return Ok(());
        }

        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let note = Note { items, id: format!("{}-{}", std::process::id(), nanos) };
        let live = clipboard::put(&[], cut, Some(&note), true)?;
        let seq = clipboard::sequence();
        self.held = Some(Held { seq, only_while_open: true, _live: live });
        self.refresh();

        let (tx, result) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let prepared = (|| -> Prepared {
                let _apartment = archive::Apartment::enter();
                let stage = Stage::new(if cut { "cut" } else { "copy" })?;
                let copied = match stage.copy_out(&packed, hwnd) {
                    Ok(copied) if copied.len() == packed.len() => copied,
                    other => {
                        // never on the clipboard, and still in the archive
                        stage.discard();
                        return Err(other.err().unwrap_or_else(|| "압축파일에서 꺼내는 작업이 취소되었거나 실패했습니다.".to_string()));
                    }
                };
                let proof = cut.then(|| Proof::check(&copied));
                if proof.as_ref().is_some_and(|p| p.unproven > 0) {
                    stage.discard();
                    return Err("꺼낸 파일의 내용을 압축파일과 맞춰 보지 못했습니다.".to_string());
                }
                Ok((stage, copied.into_iter().map(|c| c.copy).collect(), proof))
            })();
            let _ = tx.send(prepared);
            ctx.request_repaint();
        });
        self.preparing.push(Preparing { seq, cut, note, plain, result });
        Ok(())
    }

    /// Items are still being unpacked for other programs.
    pub fn is_preparing(&self) -> bool {
        self.preparing.iter().any(|p| p.seq == self.seen)
    }

    pub fn poll(&mut self, ctx: &Context) -> Vec<News> {
        let mut news = Vec::new();
        self.refresh();
        let mut still = Vec::new();
        for job in std::mem::take(&mut self.preparing) {
            match job.result.try_recv() {
                Err(TryRecvError::Empty) => still.push(job),
                Err(TryRecvError::Disconnected) => {}
                Ok(result) => self.prepared(job, result, &mut news),
            }
        }
        self.preparing = still;

        for w in &mut self.waiting {
            let Some(rx) = &w.working else { continue };
            let Ok((proof, result)) = rx.try_recv() else { continue };
            w.working = None;
            w.proof = Some(proof);
            match result {
                Ok(()) => news.push(News::ZipChanged),
                Err(e) => {
                    w.next_try = Instant::now() + TRY_AGAIN;
                    if !std::mem::replace(&mut w.told, true) {
                        news.push(News::Problem(e));
                    }
                }
            }
        }
        if self.looked.elapsed() >= LOOK_EVERY {
            self.looked = Instant::now();
            self.look(ctx);
        }
        let seq = clipboard::sequence();
        self.waiting.retain_mut(|w| {
            if w.working.is_some() {
                return true;
            }
            let Some(proof) = &w.proof else { return true };
            if !proof.anything_to_take_out() {
                w.stage.remove_if_empty();
                return false;
            }
            if w.seq == seq {
                return true;
            }
            let since = *w.off_clipboard_since.get_or_insert_with(Instant::now);
            if since.elapsed() < LINGER || w.live.was_moved() {
                return true;
            }
            // never pasted elsewhere: what it copied is still in the ZIP, or was pasted here
            if proof.has_left() {
                w.stage.remove_if_empty();
            } else {
                w.stage.discard();
            }
            false
        });
        if !self.waiting.is_empty() || !self.preparing.is_empty() {
            ctx.request_repaint_after(LOOK_EVERY);
        }
        news
    }

    fn prepared(&mut self, job: Preparing, result: Prepared, news: &mut Vec<News>) {
        let current = clipboard::sequence() == job.seq;
        let (stage, copies, proof) = match result {
            Ok(done) => done,
            Err(e) => {
                // pasting it here empties the ZIP under the preparation's feet: no news
                if current && !self.pasting_here.contains(&job.note.id) {
                    news.push(News::Problem(format!("{e}\n\nEzplorer 안에서는 붙여넣을 수 있지만 다른 프로그램에는 붙여넣을 수 없습니다.")));
                }
                return;
            }
        };
        if !current {
            // something else was copied meanwhile; these never reached the clipboard
            stage.discard();
            return;
        }
        let files: Vec<PathBuf> = job.plain.into_iter().chain(copies).collect();
        match clipboard::put(&files, job.cut, Some(&job.note), job.cut) {
            Ok(live) => {
                let seq = clipboard::sequence();
                self.held = Some(Held { seq, only_while_open: job.cut, _live: None });
                if let (Some(live), Some(proof)) = (live, proof) {
                    self.waiting.push(Waiting {
                        live,
                        stage,
                        proof: Some(proof),
                        working: None,
                        next_try: Instant::now(),
                        told: false,
                        seq,
                        off_clipboard_since: None,
                    });
                }
                self.refresh();
                news.push(News::Info("바탕화면이나 다른 프로그램에도 붙여넣을 수 있습니다".to_string()));
            }
            Err(e) => news.push(News::Problem(e)),
        }
    }

    fn look(&mut self, ctx: &Context) {
        for w in &mut self.waiting {
            if w.working.is_some() || Instant::now() < w.next_try || !w.live.was_moved() {
                continue;
            }
            if !w.proof.as_ref().is_some_and(|p| p.has_left()) {
                continue;
            }
            if w.stage.mark_leaving().is_err() {
                w.next_try = Instant::now() + TRY_AGAIN;
                continue;
            }
            let Some(mut proof) = w.proof.take() else { continue };
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            let writing = archive::Writing::begin();
            std::thread::spawn(move || {
                let _writing = writing;
                let result = proof.take_out_moved(None);
                let _ = tx.send((proof, result));
                ctx.request_repaint();
            });
            w.working = Some(rx);
        }
    }

    /// As the app closes: finishes pastes that happened, and leaves on the clipboard only
    /// what can still be pasted correctly without this window.
    pub fn close(&mut self) {
        for w in &mut self.waiting {
            let Some(proof) = &mut w.proof else { continue };
            let left = proof.has_left();
            if w.live.was_moved() {
                if left && w.stage.mark_leaving().is_ok() && proof.take_out_moved(None).is_ok() && !proof.anything_to_take_out() {
                    w.stage.remove_if_empty();
                }
            } else if !left {
                // withdrawn below, or long off the clipboard, and never pasted elsewhere
                w.stage.discard();
            }
        }
        if let Some(held) = self.held.take() {
            if held.seq == clipboard::sequence() {
                if held.only_while_open {
                    clipboard::clear();
                } else {
                    clipboard::hand_over();
                }
            }
        }
    }
}
