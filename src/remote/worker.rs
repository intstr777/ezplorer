//! Every site connection on a thread of its own, so the window never waits for the network.
//! The window sends jobs (a folder listing, or a piece of work such as a transfer) and reads
//! events back (connected, a host key question, progress, finished) with `poll`.

use super::{ftp, sftp, Client, DataMode, HostKeyQuestion, Protocol, RemoteEntry, Secrets, Site};
use crate::fsops::Entry;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub enum Event {
    Connected { site: String, home: String },
    Failed { site: String, error: String },
    /// Trust this server's host key? Answer on `reply`.
    HostKey { question: HostKeyQuestion, reply: Sender<bool> },
    Progress { op: u64, label: String, done: u64, total: u64 },
    Finished { op: u64, result: Result<Outcome, String> },
    /// FTP with Auto: this data mode worked; kept with the site for next time.
    Learned { site: String, mode: DataMode },
}

/// What a piece of work did.
#[derive(Default, Debug)]
pub struct Outcome {
    pub message: String,
    /// Folders (local or `remote://`) whose listing changed.
    pub refresh: Vec<PathBuf>,
    /// A downloaded file to open in its program.
    pub open: Option<PathBuf>,
}

/// Work done on a connection's thread with its client.
pub type Work = Box<dyn FnOnce(&mut dyn Client, &mut Reporter) -> Result<Outcome, String> + Send>;

enum Job {
    List { dir: String, reply: Sender<Result<Vec<RemoteEntry>, String>> },
    Work { op: u64, work: Work, cancel: Arc<AtomicBool> },
    Close,
}

/// Tells the window how a piece of work is going, and whether it was cancelled.
pub struct Reporter {
    op: u64,
    cancel: Arc<AtomicBool>,
    label: String,
    base: u64,
    total: u64,
    sent: Instant,
}

impl Reporter {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    pub fn set_total(&mut self, total: u64) {
        self.total = total;
    }

    /// A new file starts; `base` is the bytes of the files before it.
    pub fn file(&mut self, label: String, base: u64) {
        self.label = label;
        self.base = base;
        self.send(0, true);
    }

    /// Bytes of the current file done; false when cancelled.
    pub fn bytes(&mut self, done: u64) -> bool {
        self.send(done, false);
        !self.cancelled()
    }

    fn send(&mut self, done: u64, now: bool) {
        if now || self.sent.elapsed() > Duration::from_millis(120) {
            self.sent = Instant::now();
            emit(Event::Progress { op: self.op, label: self.label.clone(), done: self.base + done, total: self.total });
        }
    }
}

struct Conn {
    site: Site,
    jobs: Sender<Job>,
    ready: Arc<AtomicBool>,
    /// Set when the person stops a connection: it stops between steps and says nothing.
    cancel: Arc<AtomicBool>,
}

struct Pool {
    conns: HashMap<String, Conn>,
    events: (Sender<Event>, Receiver<Event>),
    cancels: HashMap<u64, Arc<AtomicBool>>,
    repaint: Option<eframe::egui::Context>,
}

fn pool() -> &'static Mutex<Pool> {
    static POOL: OnceLock<Mutex<Pool>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(Pool { conns: HashMap::new(), events: channel(), cancels: HashMap::new(), repaint: None }))
}

static NEXT_OP: AtomicU64 = AtomicU64::new(1);

fn emit(event: Event) {
    let (tx, repaint) = {
        let p = pool().lock().unwrap();
        (p.events.0.clone(), p.repaint.clone())
    };
    let _ = tx.send(event);
    if let Some(ctx) = repaint {
        ctx.request_repaint();
    }
}

/// The window to wake when something happens.
pub fn set_repaint(ctx: eframe::egui::Context) {
    pool().lock().unwrap().repaint = Some(ctx);
}

/// Everything that happened since the last call.
pub fn poll() -> Vec<Event> {
    let p = pool().lock().unwrap();
    p.events.1.try_iter().collect()
}

pub fn is_connected(site: &str) -> bool {
    pool().lock().unwrap().conns.get(site).is_some_and(|c| c.ready.load(Ordering::SeqCst))
}

pub fn is_connecting(site: &str) -> bool {
    pool().lock().unwrap().conns.get(site).is_some_and(|c| !c.ready.load(Ordering::SeqCst))
}

/// Starts connecting (an older connection to the site closes first). Answers come as events.
pub fn connect(site: Site, secrets: Secrets) {
    disconnect(&site.id);
    let (tx, rx) = channel();
    let ready = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(AtomicBool::new(false));
    pool().lock().unwrap().conns.insert(site.id.clone(), Conn { site: site.clone(), jobs: tx, ready: ready.clone(), cancel: cancel.clone() });
    std::thread::spawn(move || serve(site, secrets, rx, ready, cancel));
}

/// Closes a connection, or stops one that is still being made.
pub fn disconnect(site: &str) {
    if let Some(conn) = pool().lock().unwrap().conns.remove(site) {
        conn.cancel.store(true, Ordering::SeqCst);
        let _ = conn.jobs.send(Job::Close);
    }
}

pub fn disconnect_all() {
    let ids: Vec<String> = pool().lock().unwrap().conns.keys().cloned().collect();
    for id in ids {
        disconnect(&id);
    }
}

/// A remote folder's listing, as rows for a pane (off the window's thread).
pub fn list(place: &Path) -> Receiver<Result<Vec<Entry>, String>> {
    let (tx, rx) = channel();
    let Some((site, dir)) = super::split(place) else {
        let _ = tx.send(Err("원격 위치가 아닙니다.".to_string()));
        return rx;
    };
    let jobs = pool().lock().unwrap().conns.get(&site).map(|c| c.jobs.clone());
    let Some(jobs) = jobs else {
        let _ = tx.send(Err(NOT_CONNECTED.to_string()));
        return rx;
    };
    let (reply, answer) = channel();
    if jobs.send(Job::List { dir: dir.clone(), reply }).is_err() {
        let _ = tx.send(Err(NOT_CONNECTED.to_string()));
        return rx;
    }
    std::thread::spawn(move || {
        let rows = answer.recv().unwrap_or_else(|_| Err(NOT_CONNECTED.to_string())).map(|list| {
            list.into_iter().map(|e| entry(&site, &dir, e)).collect::<Vec<_>>()
        });
        let _ = tx.send(rows);
    });
    rx
}

pub const NOT_CONNECTED: &str = "이 사이트에 연결되어 있지 않습니다. 사이드바의 '원격 사이트'에서 연결하세요.";

/// A remote item as a pane row.
pub fn entry(site: &str, dir: &str, e: RemoteEntry) -> Entry {
    let ext = if e.is_dir { String::new() } else { e.name.rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default() };
    Entry {
        path: super::place(site, &super::join(dir, &e.name)),
        hidden: e.name.starts_with('.'),
        is_dir: e.is_dir,
        size: if e.is_dir { 0 } else { e.size },
        modified: e.modified,
        created: None,
        ext,
        location: None,
        name: e.name,
    }
}

/// Runs work on a site's connection; its id, to follow and cancel it. None when not connected.
pub fn run(site: &str, work: Work) -> Option<u64> {
    let op = NEXT_OP.fetch_add(1, Ordering::SeqCst);
    let cancel = Arc::new(AtomicBool::new(false));
    let mut p = pool().lock().unwrap();
    let jobs = p.conns.get(site)?.jobs.clone();
    p.cancels.insert(op, cancel.clone());
    drop(p);
    jobs.send(Job::Work { op, work, cancel }).ok()?;
    Some(op)
}

pub fn cancel(op: u64) {
    if let Some(flag) = pool().lock().unwrap().cancels.get(&op) {
        flag.store(true, Ordering::SeqCst);
    }
}

pub fn site_of(id: &str) -> Option<Site> {
    pool().lock().unwrap().conns.get(id).map(|c| c.site.clone())
}

fn open(site: &Site, secrets: &Secrets, cancel: &Arc<AtomicBool>) -> Result<Box<dyn Client>, String> {
    match site.protocol {
        Protocol::Sftp => {
            let ask: sftp::AskHostKey = Arc::new(|question| {
                let (reply, answer) = channel();
                emit(Event::HostKey { question, reply });
                answer.recv().unwrap_or(false)
            });
            sftp::connect(site, secrets, ask).map(|c| Box::new(c) as Box<dyn Client>)
        }
        Protocol::Ftp | Protocol::Ftps => ftp::connect(site, secrets, cancel.clone()).map(|c| Box::new(c) as Box<dyn Client>),
    }
}

/// A connection's thread: connect, then answer jobs until closed. A connection the server
/// dropped (FTP servers close idle ones) is opened again once before giving up.
fn serve(site: Site, secrets: Secrets, jobs: Receiver<Job>, ready: Arc<AtomicBool>, cancel: Arc<AtomicBool>) {
    let mut client = match open(&site, &secrets, &cancel) {
        Ok(c) if cancel.load(Ordering::SeqCst) => {
            // stopped by the person while it was being made
            let mut c = c;
            c.close();
            return;
        }
        Ok(c) => c,
        Err(_) if cancel.load(Ordering::SeqCst) => {
            forget_conn(&site.id, &ready);
            return;
        }
        Err(error) => {
            forget_conn(&site.id, &ready);
            emit(Event::Failed { site: site.id.clone(), error });
            return;
        }
    };
    let home = client.home().unwrap_or_else(|_| "/".to_string());
    ready.store(true, Ordering::SeqCst);
    emit(Event::Connected { site: site.id.clone(), home: super::normal(&home) });
    for job in jobs {
        match job {
            Job::List { dir, reply } => {
                let mut listed = client.list(&dir);
                if listed.as_ref().is_err_and(|e| dropped(e)) {
                    if let Ok(again) = open(&site, &secrets, &cancel) {
                        client = again;
                        listed = client.list(&dir);
                    }
                }
                let _ = reply.send(listed);
                learned(&site, client.as_mut());
            }
            Job::Work { op, work, cancel } => {
                if client.home().is_err() {
                    if let Ok(again) = open(&site, &secrets, &cancel) {
                        client = again;
                    }
                }
                let mut reporter = Reporter { op, cancel, label: String::new(), base: 0, total: 0, sent: Instant::now() };
                let result = work(client.as_mut(), &mut reporter);
                learned(&site, client.as_mut());
                pool().lock().unwrap().cancels.remove(&op);
                emit(Event::Finished { op, result });
            }
            Job::Close => break,
        }
    }
    client.close();
}

/// A data mode the client just proved, sent to the window to keep with the site.
fn learned(site: &Site, client: &mut dyn Client) {
    if let Some(mode) = client.take_learned() {
        emit(Event::Learned { site: site.id.clone(), mode });
    }
}

fn forget_conn(site: &str, ready: &Arc<AtomicBool>) {
    let mut p = pool().lock().unwrap();
    // only this attempt's entry (a newer connect may have replaced it)
    if p.conns.get(site).is_some_and(|c| Arc::ptr_eq(&c.ready, ready)) {
        p.conns.remove(site);
    }
}

fn dropped(error: &str) -> bool {
    error.contains("연결에 문제") || error.contains("끊어졌") || error.contains("응답하지")
}
