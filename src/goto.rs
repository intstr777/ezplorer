//! Jump to a folder (Ctrl+P), following fman's go-to rules (see MECHANICS.md).
//!
//! A typed full path lists that folder and the folders in it. Anything else is looked up in
//! the visit history and, from three letters on, the Windows Search index. Everything that
//! touches the disk or the index runs on one worker thread, so the window never waits.

use crate::quicksearch::{folded, in_order, Event, QuickSearch, Row};
use crate::visits::{Counts, Visits};
use eframe::egui::Context;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};

/// The index is asked only for searches longer than this.
const INDEX_AFTER: usize = 2;
/// How many of the index's folders are kept.
const INDEX_KEEP: usize = 10;
/// With this many remembered folders or fewer, likely folders are added (count 0).
const FEW_VISITS: usize = 2;

/// A folder and, when Windows shows it under another name, that name.
struct Candidate {
    path: String,
    visits: u32,
    label: String,
}

fn name_of(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

/// Most visited, then shortest, then by name.
fn sort(list: &mut [Candidate]) {
    list.sort_by_cached_key(|c| (std::cmp::Reverse(c.visits), c.path.chars().count(), c.path.to_lowercase()));
}

fn expand_home(text: &str, home: &str) -> String {
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['\\', '/']) => format!("{}{}", home, rest),
        _ => text.to_string(),
    }
}

/// "~\Downloads" for a folder inside the home folder.
fn shorten_home(path: &str, home: &str) -> String {
    match path.get(..home.len()) {
        Some(head) if !home.is_empty() && head.eq_ignore_ascii_case(home) => match &path[home.len()..] {
            rest if rest.is_empty() || rest.starts_with('\\') => format!("~{}", rest),
            _ => path.to_string(),
        },
        _ => path.to_string(),
    }
}

/// The typed text as a full path, or None when it isn't one.
fn full_path(query: &str, home: &str) -> Option<String> {
    let mut text = crate::platform::expand_env(&expand_home(query, home)).replace('/', "\\");
    text.truncate(text.trim_end_matches(' ').len());
    let bytes = text.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if drive && bytes.len() == 2 {
        text.push('\\');
    } else if drive && bytes[2] != b'\\' {
        return None;
    } else if !drive {
        let mut parts = text.strip_prefix(r"\\")?.split('\\');
        let (server, share) = (parts.next()?, parts.next()?);
        if server.is_empty() || share.is_empty() {
            return None;
        }
    }
    let path = std::path::absolute(&text).ok()?.to_string_lossy().to_string();
    let trimmed = path.trim_end_matches('\\');
    Some(if trimmed.ends_with(':') { format!("{}\\", trimmed) } else { trimmed.to_string() })
}

/// The spelling on disk ("c:\windows" → "C:\Windows"), without following links or mapped drives.
fn spelled(path: &str) -> String {
    let real = std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.to_string_lossy().strip_prefix(r"\\?\").map(|s| s.to_string()));
    match real {
        Some(real) if real.to_lowercase() == path.to_lowercase() => real,
        _ => path.to_string(),
    }
}

fn path_starts_with(title: &str, query: &str) -> Option<Vec<usize>> {
    let query = folded(query.trim_end_matches('\\'));
    folded(title).starts_with(&query).then(|| (0..query.len()).collect())
}

fn name_starts_with(title: &str, query: &str) -> Option<Vec<usize>> {
    let name = name_of(title);
    let start = title.chars().count() - name.chars().count();
    let query = folded(query);
    folded(name).starts_with(&query).then(|| (start..start + query.len()).collect())
}

fn contains(title: &str, query: &str) -> Option<Vec<usize>> {
    let (text, wanted) = (folded(title), folded(query));
    (0..=text.len().checked_sub(wanted.len())?)
        .find(|&at| text[at..at + wanted.len()] == wanted[..])
        .map(|at| (at..at + wanted.len()).collect())
}

/// The candidates that match, each in the first of fman's four tiers it fits. A translated
/// name (다운로드 for Downloads) counts like the folder's own name.
fn filter(candidates: Vec<Candidate>, typed: &str, home: &str) -> Vec<Row> {
    let mut query = typed.replace('/', "\\");
    if query.contains('%') {
        query = crate::platform::expand_env(&query);
    }
    let home_parent = Path::new(home).parent().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    let tilde = home_parent.is_empty() || !query.to_lowercase().starts_with(&home_parent);

    let mut tiers: [Vec<Row>; 4] = Default::default();
    for c in candidates {
        let title = if tilde { shorten_home(&c.path, home) } else { c.path.clone() };
        let label = Some(&c.label).filter(|l| !l.is_empty() && !query.is_empty());
        let found = path_starts_with(&title, &query)
            .map(|h| (0, h, false))
            .or_else(|| name_starts_with(&title, &query).map(|h| (1, h, false)))
            .or_else(|| label.and_then(|l| path_starts_with(l, &query)).map(|h| (1, h, true)))
            .or_else(|| contains(&title, &query).map(|h| (2, h, false)))
            .or_else(|| label.and_then(|l| contains(l, &query)).map(|h| (2, h, true)))
            .or_else(|| in_order(&title, &query).map(|h| (3, h, false)));
        let Some((tier, hits, in_label)) = found else { continue };
        let mut completion = title.clone();
        if !completion.ends_with('\\') {
            completion.push('\\');
        }
        let (title_hits, sub_hits) = if in_label { (Vec::new(), hits) } else { (hits, Vec::new()) };
        tiers[tier].push(Row {
            value: c.path,
            title,
            title_hits,
            sub: c.label,
            sub_hits,
            hint: String::new(),
            completion,
        });
    }
    tiers.into_iter().flatten().collect()
}

struct Finder {
    home: String,
    /// The sidebar's well-known folders with their Korean names.
    known: Vec<(String, String)>,
    visited: Counts,
    index: Option<crate::winsearch::Index>,
}

impl Finder {
    fn counts(&self) -> HashMap<String, u32> {
        self.visited.iter().map(|(p, c)| (p.to_lowercase(), *c)).collect()
    }

    fn candidate(&self, path: String, label: &str, counts: &HashMap<String, u32>) -> Candidate {
        let lower = path.to_lowercase();
        let known = self.known.iter().find(|k| k.0.to_lowercase() == lower).map(|k| k.1.as_str());
        let label = known.unwrap_or(label);
        let label = if label == name_of(&path) { String::new() } else { label.to_string() };
        Candidate { visits: counts.get(&lower).copied().unwrap_or(0), path, label }
    }

    fn gather(&mut self, query: &str) -> Vec<Candidate> {
        let counts = self.counts();
        if let Some(path) = full_path(query, &self.home) {
            let typed = Path::new(&path);
            let exists = typed.is_dir();
            let listed = if exists { Some(typed) } else { typed.parent().filter(|p| p.is_dir()) };
            if let Some(dir) = listed {
                let dir = spelled(&dir.to_string_lossy());
                let mut out: Vec<Candidate> = std::fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|de| match de.file_type() {
                        Ok(t) if t.is_dir() => true,
                        Ok(t) => t.is_symlink() && de.path().is_dir(),
                        Err(_) => false,
                    })
                    .map(|de| self.candidate(de.path().to_string_lossy().to_string(), "", &counts))
                    .collect();
                sort(&mut out);
                if exists {
                    out.insert(0, self.candidate(dir, "", &counts));
                }
                return out;
            }
        }

        let mut all: HashMap<String, Candidate> = HashMap::new();
        for path in self.visited.keys().chain(self.known.iter().map(|k| &k.0)) {
            all.entry(path.to_lowercase()).or_insert_with(|| self.candidate(path.clone(), "", &counts));
        }
        if query.chars().count() > INDEX_AFTER {
            let index = self.index.get_or_insert_with(crate::winsearch::Index::new);
            let found = index.folders_starting_with(query);
            let mut indexed: Vec<Candidate> =
                found.into_iter().map(|f| self.candidate(f.path, &f.name, &counts)).collect();
            sort(&mut indexed);
            for c in indexed.into_iter().take(INDEX_KEEP) {
                let known = all.entry(c.path.to_lowercase()).or_insert(Candidate { label: String::new(), ..c });
                if known.label.is_empty() {
                    known.label = c.label;
                }
            }
        }
        let mut out: Vec<Candidate> = all.into_values().collect();
        sort(&mut out);
        out
    }

    /// fman's seeds: the home folder's visible folders and the non-empty ones in the system drive.
    fn likely_folders(&self) -> Vec<String> {
        let mut out: Vec<String> = crate::fsops::list_dir(Path::new(&self.home))
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.is_dir && !e.hidden)
            .map(|e| e.path.to_string_lossy().to_string())
            .collect();
        let drive = format!("{}\\", std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string()));
        for child in std::fs::read_dir(drive).into_iter().flatten().flatten() {
            let path = child.path();
            if path.is_dir() && std::fs::read_dir(&path).is_ok_and(|mut inside| inside.next().is_some()) {
                out.push(path.to_string_lossy().to_string());
            }
        }
        out
    }
}

enum Request {
    Search { number: u64, query: String, opened: bool },
    Visited(PathBuf),
    Forget(PathBuf),
}

struct Answer {
    number: u64,
    rows: Vec<Row>,
    history_broken: bool,
}

/// The worker that owns the history and does the searching.
pub struct Engine {
    ask: Sender<Request>,
    answers: Receiver<Answer>,
    number: u64,
}

impl Engine {
    pub fn new(ctx: Context, file: Option<PathBuf>, known: Vec<(String, String)>) -> Self {
        let (ask, asked) = channel();
        let (tell, answers) = channel();
        let home = crate::platform::home_dir().to_string_lossy().trim_end_matches('\\').to_string();
        std::thread::spawn(move || {
            let visits = Visits::new(file);
            let mut finder = Finder { home, known, visited: Counts::new(), index: None };
            let mut broken = false;
            let mut waiting = std::collections::VecDeque::new();
            loop {
                if waiting.is_empty() {
                    match asked.recv() {
                        Ok(request) => waiting.push_back(request),
                        Err(_) => break,
                    }
                }
                waiting.extend(asked.try_iter());
                let Some(request) = waiting.pop_front() else { continue };
                match request {
                    Request::Visited(path) => {
                        let path = path.to_string_lossy();
                        let path = full_path(&path, &finder.home).unwrap_or_else(|| path.to_string());
                        visits.record(&spelled(&path));
                    }
                    Request::Forget(path) => {
                        if crate::visits::is_gone(&path) {
                            visits.forget(&path.to_string_lossy());
                        }
                    }
                    Request::Search { number, query, opened } => {
                        if opened {
                            let loaded = visits.load();
                            broken = loaded.is_err();
                            finder.visited = loaded.unwrap_or_default();
                            if !broken && finder.visited.len() <= FEW_VISITS {
                                for path in finder.likely_folders() {
                                    finder.visited.entry(path).or_insert(0);
                                }
                                visits.save(&finder.visited);
                            }
                        }
                        if waiting.iter().any(|r| matches!(r, Request::Search { .. })) {
                            continue; // the text has changed again already
                        }
                        let candidates = finder.gather(&query);
                        let rows = filter(candidates, &query, &finder.home);
                        if tell.send(Answer { number, rows, history_broken: broken }).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                }
            }
        });
        Self { ask, answers, number: 0 }
    }

    pub fn visited(&self, path: &Path) {
        let _ = self.ask.send(Request::Visited(path.to_path_buf()));
    }

    pub fn forget(&self, path: &Path) {
        let _ = self.ask.send(Request::Forget(path.to_path_buf()));
    }

    fn search(&mut self, query: &str, opened: bool) -> u64 {
        self.number += 1;
        let _ = self.ask.send(Request::Search { number: self.number, query: query.to_string(), opened });
        self.number
    }
}

/// What was typed, as a place to go, when no row matched (fman's target for a typed location).
pub fn typed_target(query: &str, current: Option<&Path>) -> Option<PathBuf> {
    let home = crate::platform::home_dir().to_string_lossy().to_string();
    let mut text = query.trim_end().to_string();
    // "\Some\folder" is on the current drive
    if text.starts_with('\\') && !text.starts_with(r"\\") {
        let drive = current
            .map(|c| c.to_string_lossy().chars().take(2).collect::<String>())
            .filter(|d| d.ends_with(':'))
            .or_else(|| std::env::var("SystemDrive").ok())?;
        text = format!("{}{}", drive, text);
    }
    full_path(&text, &home).map(PathBuf::from)
}

pub enum Outcome {
    Open,
    Cancelled,
    /// The chosen folder.
    Go(PathBuf),
    /// Nothing matched: the typed text.
    Typed(String),
}

enum Waiting {
    Accept,
    Complete,
}

pub struct GoTo {
    search: QuickSearch,
    rows: Rc<Vec<Row>>,
    number: u64,
    ready: bool,
    /// Enter or Tab pressed before the list caught up with the typing: done when it has.
    waiting: Option<Waiting>,
}

impl GoTo {
    pub fn new(engine: &mut Engine) -> Self {
        Self {
            search: QuickSearch::new(
                "go_to_folder",
                760.0,
                "폴더 이름이나 경로 입력 (예: 다운로드, ~\\, C:\\)",
                String::new(),
            ),
            rows: Rc::new(Vec::new()),
            number: engine.search("", true),
            ready: false,
            waiting: None,
        }
    }

    pub fn show(&mut self, ctx: &Context, engine: &mut Engine) -> Outcome {
        while let Ok(answer) = engine.answers.try_recv() {
            if answer.number != self.number {
                continue;
            }
            if answer.history_broken {
                self.search.placeholder = "방문 기록 파일을 읽지 못해 기록 없이 찾아요";
            }
            // the first row, unless the person had already moved to another
            let chosen = self
                .rows
                .get(self.search.selected)
                .filter(|_| self.search.moved)
                .and_then(|old| answer.rows.iter().position(|r| r.value == old.value))
                .unwrap_or(0);
            self.rows = Rc::new(answer.rows);
            self.ready = true;
            self.search.select(chosen);
        }
        if self.ready {
            match self.waiting.take() {
                Some(Waiting::Accept) => return self.accept(self.search.selected),
                Some(Waiting::Complete) => self.complete(ctx, engine),
                None => {}
            }
        }

        let empty = if self.ready { "일치하는 폴더가 없습니다." } else { "찾는 중..." };
        let rows = self.rows.clone();
        let mut edited = false;
        let event = self.search.show(ctx, empty, |_, changed| {
            edited = changed;
            rows
        });
        if edited {
            self.number = engine.search(&self.search.query, false);
            self.ready = false;
            self.waiting = None;
        }
        match event {
            Event::Open => {}
            Event::Cancel => return Outcome::Cancelled,
            Event::Click(i) => return self.accept(i),
            Event::Enter if self.ready => return self.accept(self.search.selected),
            Event::Enter => self.waiting = Some(Waiting::Accept),
            Event::Tab if self.ready => self.complete(ctx, engine),
            Event::Tab => self.waiting = Some(Waiting::Complete),
        }
        Outcome::Open
    }

    fn accept(&self, index: usize) -> Outcome {
        match self.rows.get(index) {
            Some(row) => Outcome::Go(PathBuf::from(&row.value)),
            None if self.search.query.trim().is_empty() => Outcome::Open,
            None => Outcome::Typed(self.search.query.clone()),
        }
    }

    fn complete(&mut self, ctx: &Context, engine: &mut Engine) {
        if let Some(row) = self.rows.get(self.search.selected) {
            self.search.complete(row.completion.clone());
            self.number = engine.search(&self.search.query, false);
            self.ready = false;
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = r"C:\Users\me";

    fn c(path: &str, visits: u32, label: &str) -> Candidate {
        Candidate { path: path.to_string(), visits, label: label.to_string() }
    }

    fn found(mut list: Vec<Candidate>, query: &str) -> Vec<String> {
        sort(&mut list);
        filter(list, query, HOME).into_iter().map(|r| r.title).collect()
    }

    #[test]
    fn tiers_beat_visit_counts() {
        let list = vec![
            c(r"D:\x\wxoxrxk", 90, ""),
            c(r"D:\x\homework", 50, ""),
            c(r"D:\x\Workspace", 5, ""),
            c(r"work\a", 0, ""),
        ];
        assert_eq!(found(list, "work"), [r"work\a", r"D:\x\Workspace", r"D:\x\homework", r"D:\x\wxoxrxk"]);
    }

    #[test]
    fn visits_then_length_then_name() {
        let list = vec![c(r"D:\bb", 1, ""), c(r"D:\b", 1, ""), c(r"D:\a", 1, ""), c(r"D:\zzzz", 9, "")];
        assert_eq!(found(list, ""), [r"D:\zzzz", r"D:\a", r"D:\b", r"D:\bb"]);
    }

    #[test]
    fn home_is_shortened_unless_typed_out() {
        let list = || vec![c(r"C:\Users\me\Downloads", 0, "")];
        assert_eq!(found(list(), "down"), [r"~\Downloads"]);
        assert_eq!(found(list(), r"c:\users\me\do"), [r"C:\Users\me\Downloads"]);
        assert_eq!(found(list(), "~/Down"), [r"~\Downloads"]);
        assert_eq!(shorten_home(r"C:\Users\me2", HOME), r"C:\Users\me2");
    }

    #[test]
    fn korean_names_find_their_folders() {
        let list = vec![c(r"C:\Users\me\Downloads", 0, "다운로드"), c(r"C:\Users\me\Music", 0, "음악")];
        assert_eq!(found(list, "다운"), [r"~\Downloads"]);
    }

    #[test]
    fn typed_paths() {
        assert_eq!(full_path("d:", HOME).as_deref(), Some(r"d:\"));
        assert_eq!(full_path("~/Downloads/", HOME).as_deref(), Some(r"C:\Users\me\Downloads"));
        assert_eq!(full_path(r"C:\Windows\..\Temp  ", HOME).as_deref(), Some(r"C:\Temp"));
        assert_eq!(full_path("down", HOME), None);
        assert_eq!(full_path(r"C:relative", HOME), None);
        assert_eq!(full_path(r"\\server", HOME), None);
    }

    #[test]
    fn a_full_path_lists_the_folders_in_it() {
        let windows = std::env::var("WINDIR").unwrap();
        let mut finder = Finder { home: HOME.to_string(), known: vec![], visited: Counts::new(), index: None };
        let query = format!("{}\\", windows.to_lowercase());
        let out = finder.gather(&query);
        assert_eq!(out[0].path.to_lowercase(), windows.to_lowercase());
        assert!(out.iter().any(|c| c.path.to_lowercase().ends_with(r"\system32")));
    }
}
