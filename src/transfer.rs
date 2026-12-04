//! Copy, move and delete where an archive is involved. See MECHANICS.md, "Cut, copy and paste
//! with archives".
//!
//! Out of a ZIP: Windows unpacks to a private folder, Windows moves that to the destination
//! (its own conflict window), then exactly what arrived is removed from the ZIP. Windows' own
//! move can't be used: it copies, fails to delete Korean names, and a retry then finds the
//! copy "already there".
//! Into a ZIP: everything is written to the ZIP at once; a cut's original goes only afterwards.

use crate::shellops::{self, Op, Report};
use crate::staging::{self, child, locate, Copied, Proof, Stage};
use crate::zipfile::{self, Add, Item, Zip};
use crate::{archive, fsops};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::time::SystemTime;

const DEPTH: usize = 128;
const COPY_SUFFIX: &str = " - 복사본";
/// How many different warnings are shown at once.
const WARNINGS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    Replace,
    Skip,
    KeepBoth,
    Cancel,
}

#[derive(Clone, Copy, Debug)]
pub struct Answer {
    pub choice: Choice,
    /// The same for the remaining ones.
    pub all: bool,
}

/// "There is already a file of that name" inside a ZIP; Windows has no window for that case.
pub struct Question {
    pub name: String,
    pub archive: String,
    pub reply: Sender<Answer>,
}

/// How a job asks the person.
#[derive(Clone)]
pub struct Asker {
    pub questions: Sender<Question>,
    pub ctx: eframe::egui::Context,
}

impl Asker {
    fn ask(&self, name: &str, archive: &Path) -> Answer {
        let cancel = Answer { choice: Choice::Cancel, all: true };
        let (reply, answer) = channel();
        let archive = archive.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if self.questions.send(Question { name: name.to_string(), archive, reply }).is_err() {
            return cancel;
        }
        self.ctx.request_repaint();
        // the window closing counts as cancel
        answer.recv().unwrap_or(cancel)
    }
}

/// The operations this module does; the rest go straight to Windows.
pub fn handles(op: &Op) -> bool {
    match op {
        Op::Copy { dest, .. } => archive::browsable(dest),
        Op::Move { items, dest } => archive::browsable(dest) || items.iter().any(|i| archive::inside(i)),
        Op::Delete { items } => items.iter().any(|i| archive::inside(i)),
        _ => false,
    }
}

pub fn run(op: &Op, hwnd: isize, asker: &Asker) -> Result<Report, String> {
    let _apartment = archive::Apartment::enter();
    // closing the app waits for this
    let _writing = archive::Writing::begin();
    match op {
        Op::Copy { items, dest } if archive::browsable(dest) => put_in(&outermost(items), dest, false, hwnd, asker),
        Op::Move { items, dest } if archive::browsable(dest) => put_in(&outermost(items), dest, true, hwnd, asker),
        Op::Move { items, dest } => move_out(&outermost(items), dest, hwnd),
        Op::Delete { items } => delete(&outermost(items)),
        _ => Err("지원하지 않는 작업입니다.".to_string()),
    }
}

/// Without items that are in another selected one (a search can select both).
fn outermost(items: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    items
        .iter()
        .filter(|p| !items.iter().any(|o| o != *p && p.starts_with(o)) && seen.insert((*p).clone()))
        .cloned()
        .collect()
}

#[derive(Default)]
struct Warnings(Vec<String>);

impl Warnings {
    fn add(&mut self, text: impl Into<String>) {
        let text = text.into();
        if self.0.len() < WARNINGS && !self.0.contains(&text) {
            self.0.push(text);
        }
    }
    fn text(self) -> Option<String> {
        (!self.0.is_empty()).then(|| self.0.join("\n\n"))
    }
}

// ---------- out of archives ----------

fn move_out(items: &[PathBuf], dest: &Path, hwnd: isize) -> Result<Report, String> {
    let (packed, plain): (Vec<PathBuf>, Vec<PathBuf>) = items.iter().cloned().partition(|i| archive::inside(i));
    if !packed.iter().all(|p| archive::can_remove(p)) {
        return Err("읽기 전용 압축파일 안의 항목은 잘라낼 수 없습니다. 복사를 사용해 주세요.".to_string());
    }
    let mut report = Report::default();
    let mut warnings = Warnings::default();
    if !plain.is_empty() {
        let (pairs, aborted) = shellops::windows_transfer(&plain, dest, true, hwnd)?;
        report.pairs = pairs;
        report.aborted = aborted;
    }

    let stage = Stage::new("move")?;
    let copied = match stage.copy_out(&packed, hwnd) {
        Ok(copied) => copied,
        Err(e) => {
            stage.discard();
            return Err(e);
        }
    };
    if copied.is_empty() {
        stage.discard();
        report.aborted = true;
        return Ok(report);
    }
    let mut proof = Proof::check(&copied);
    let copies: Vec<PathBuf> = copied.iter().map(|c| c.copy.clone()).collect();
    // Windows asks about what is really there already, and only about that
    let moved = shellops::windows_transfer(&copies, dest, true, hwnd);
    let arrived: Vec<PathBuf> = moved.as_ref().map(|(pairs, _)| pairs.iter().map(|p| p.0.clone()).collect()).unwrap_or_default();
    if let Err(e) = proof.take_out_moved(Some(&arrived)) {
        warnings.add(e);
    }
    if proof.left_but_kept() {
        warnings.add("일부 항목은 옮겨졌는지 확인되지 않아 압축파일에 그대로 남겨 두었습니다.");
    }
    if proof.unproven > 0 && copies.iter().any(|c| !c.exists()) {
        warnings.add("일부 항목은 옮겨진 내용을 확인할 수 없어 압축파일에 그대로 남겨 두었습니다.");
    }
    // what is left here never left the ZIP
    stage.discard();
    let (pairs, aborted) = moved?;
    for (before, after) in pairs {
        if let Some(c) = copied.iter().find(|c| c.copy == before) {
            report.pairs.push((c.shown.clone(), after));
        }
    }
    report.aborted |= aborted || copied.len() < packed.len();
    report.warning = warnings.text();
    Ok(report)
}

fn delete(items: &[PathBuf]) -> Result<Report, String> {
    if !items.iter().all(|i| archive::inside(i) && archive::can_remove(i)) {
        return Err("읽기 전용 압축파일 안의 항목은 삭제할 수 없습니다.".to_string());
    }
    let mut by_file: HashMap<PathBuf, Vec<(PathBuf, String)>> = HashMap::new();
    for item in items {
        let (file, inner) = locate(item).ok_or("압축파일 안의 위치를 알 수 없습니다.")?;
        by_file.entry(file).or_default().push((item.clone(), inner));
    }
    let mut report = Report::default();
    let mut warnings = Warnings::default();
    for (file, wanted) in by_file {
        let zip = Zip::open(&file)?;
        let mut remove = HashSet::new();
        let mut tops = Vec::new();
        let mut found = Vec::new();
        for (shown, inner) in wanted {
            let entries = zip.under(&inner);
            if entries.is_empty() {
                warnings.add(format!("'{}'을(를) 압축파일에서 찾지 못해 남겨 두었습니다.", inner));
                continue;
            }
            remove.extend(entries);
            tops.push(inner);
            found.push((shown.clone(), shown));
        }
        let keep: Vec<Add> = staging::folders_to_keep(&zip, &remove, &tops)
            .into_iter()
            .map(|name| Add::Folder { name, modified: None })
            .collect();
        zip.commit(&remove, &keep)?;
        report.pairs.extend(found);
    }
    report.warning = warnings.text();
    Ok(report)
}

// ---------- into a ZIP ----------

#[derive(Clone)]
struct Found {
    path: PathBuf,
    /// Below the item, with `/`.
    rel: String,
    dir: bool,
    /// A junction or folder link: not followed, so it can't be moved either.
    link: bool,
    len: u64,
    modified: Option<SystemTime>,
}

fn scan(top: &Path) -> Result<Vec<Found>, String> {
    let mut out = Vec::new();
    let mut waiting = vec![(top.to_path_buf(), String::new(), 0usize)];
    while let Some((path, rel, depth)) = waiting.pop() {
        if depth > DEPTH {
            return Err("폴더가 너무 깊게 겹쳐 있습니다.".to_string());
        }
        let cant = |e: std::io::Error| format!("'{}'을(를) 읽지 못했습니다: {}", path.display(), fsops::friendly_error(&e));
        let own = std::fs::symlink_metadata(&path).map_err(cant)?;
        let md = if own.file_type().is_symlink() { std::fs::metadata(&path).map_err(cant)? } else { own.clone() };
        let link = own.file_type().is_symlink() && md.is_dir();
        if md.is_dir() && !link {
            for e in std::fs::read_dir(&path).map_err(cant)? {
                let e = e.map_err(cant)?;
                let name = e.file_name().to_string_lossy().to_string();
                let rel = if rel.is_empty() { name } else { format!("{}/{}", rel, name) };
                waiting.push((e.path(), rel, depth + 1));
            }
        }
        out.push(Found { path, rel, dir: md.is_dir(), link, len: if md.is_dir() { 0 } else { md.len() }, modified: md.modified().ok() });
    }
    Ok(out)
}

enum Origin {
    /// Entries of a ZIP, copied as they are.
    Packed { zip: usize, inner: String },
    /// Files on disk; `staged` ones are copies from a read-only archive.
    Disk { path: PathBuf, found: Vec<Found>, staged: bool },
}

struct Top {
    shown: PathBuf,
    name: String,
    origin: Origin,
    /// Already in the destination folder: a copy gets a new name, a cut changes nothing.
    in_place: bool,
}

enum Source {
    Entry { zip: usize, index: usize },
    File(PathBuf),
    Folder(Option<SystemTime>),
    Link,
}

struct Part {
    top: usize,
    rel: String,
    dir: bool,
    source: Source,
    /// Where it was on disk.
    found: Option<Found>,
    done: bool,
}

#[derive(Clone)]
enum Taken {
    Folder,
    /// A file; the indices are the entries in the destination (none: added by this paste).
    File(Vec<usize>),
}

fn join(dir: &str, name: &str) -> String {
    match (dir.is_empty(), name.is_empty()) {
        (true, _) => name.to_string(),
        (_, true) => dir.to_string(),
        _ => format!("{}/{}", dir, name),
    }
}

fn take(taken: &mut HashMap<String, Taken>, name: &str, what: Taken) {
    let lower = name.to_lowercase();
    for (i, _) in lower.match_indices('/') {
        taken.entry(lower[..i].to_string()).or_insert(Taken::Folder);
    }
    match (taken.get_mut(&lower), what) {
        (Some(Taken::File(all)), Taken::File(more)) => all.extend(more),
        (Some(_), _) => {}
        (None, what) => {
            taken.insert(lower, what);
        }
    }
}

/// "보고서 - 복사본.txt", "보고서 - 복사본 (2).txt"; or "보고서 (2).txt" without the suffix.
fn free_name(taken: &HashMap<String, Taken>, dir: &str, name: &str, is_dir: bool, suffix: &str) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => name.split_at(i),
        _ => (name, ""),
    };
    (1usize..)
        .filter(|&n| n > 1 || !suffix.is_empty())
        .map(|n| if n == 1 { format!("{stem}{suffix}{ext}") } else { format!("{stem}{suffix} ({n}){ext}") })
        .find(|candidate| !taken.contains_key(&join(dir, candidate).to_lowercase()))
        .unwrap_or_default()
}

/// One spelling for one file on disk, so a ZIP can't be taken for two.
fn identity(file: &Path) -> String {
    std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf()).to_string_lossy().to_lowercase()
}

fn open_once(zips: &mut Vec<Zip>, ids: &mut Vec<String>, file: &Path) -> Result<usize, String> {
    let id = identity(file);
    if let Some(i) = ids.iter().position(|x| *x == id) {
        return Ok(i);
    }
    zips.push(Zip::open(file)?);
    ids.push(id);
    Ok(zips.len() - 1)
}

fn put_in(items: &[PathBuf], dest: &Path, cut: bool, hwnd: isize, asker: &Asker) -> Result<Report, String> {
    let mut stage = None;
    let result = put_in_with(items, dest, cut, hwnd, asker, &mut stage);
    // copies from read-only archives, which still have them
    if let Some(stage) = stage {
        Stage::discard(&stage);
    }
    result
}

fn put_in_with(
    items: &[PathBuf],
    dest: &Path,
    cut: bool,
    hwnd: isize,
    asker: &Asker,
    stage: &mut Option<Stage>,
) -> Result<Report, String> {
    if !archive::can_add(dest) {
        return Err("이 압축파일은 읽기 전용입니다. Windows처럼 ZIP 파일에만 넣을 수 있습니다.".to_string());
    }
    if cut && items.iter().any(|i| archive::inside(i) && !archive::can_remove(i)) {
        return Err("읽기 전용 압축파일 안의 항목은 잘라낼 수 없습니다. 복사를 사용해 주세요.".to_string());
    }
    let (file, folder) = locate(dest).ok_or("붙여넣을 위치를 알 수 없습니다.")?;
    let mut zips = Vec::new();
    let mut ids = Vec::new();
    open_once(&mut zips, &mut ids, &file)?;
    let mut warnings = Warnings::default();
    let folder = if folder.is_empty() {
        folder
    } else {
        if zips[0].under(&folder).iter().any(|&i| !zips[0].items[i].dir && zipfile::key(&zips[0].items[i].name) == zipfile::key(&folder)) {
            return Err("파일 안에는 붙여넣을 수 없습니다.".to_string());
        }
        zips[0].spelled(&folder)
    };

    // what is coming
    let mut tops: Vec<Top> = Vec::new();
    let mut to_stage: Vec<PathBuf> = Vec::new();
    for shown in items {
        let name = shown.to_string_lossy().rsplit('\\').next().unwrap_or_default().to_string();
        if !archive::inside(shown) {
            let real = identity(shown);
            if ids[0] == real || ids[0].starts_with(&format!("{}\\", real.trim_end_matches('\\'))) {
                return Err("압축파일을 자기 자신 안에 넣을 수 없습니다.".to_string());
            }
            if name.is_empty() {
                return Err("드라이브 전체는 압축파일에 넣을 수 없습니다.".to_string());
            }
            let found = scan(shown)?;
            tops.push(Top { shown: shown.clone(), name, origin: Origin::Disk { path: shown.clone(), found, staged: false }, in_place: false });
            continue;
        }
        let (from, inner) = locate(shown).ok_or("압축파일 안의 위치를 알 수 없습니다.")?;
        let packed = archive::is_zip(&from)
            .then(|| open_once(&mut zips, &mut ids, &from).ok())
            .flatten()
            .filter(|&z| !zips[z].under(&inner).is_empty());
        let Some(z) = packed else {
            if cut {
                return Err(format!("'{}'을(를) 압축파일에서 찾지 못해 옮기지 않았습니다.", name));
            }
            to_stage.push(shown.clone());
            continue;
        };
        let inner = zips[z].spelled(&inner);
        let parent = inner.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        let in_place = z == 0 && parent.to_lowercase() == folder.to_lowercase();
        if in_place && cut {
            continue;
        }
        if z == 0 && format!("{}/", folder.to_lowercase()).starts_with(&format!("{}/", inner.to_lowercase())) {
            return Err("폴더를 자기 자신 안에 붙여넣을 수 없습니다.".to_string());
        }
        tops.push(Top { shown: shown.clone(), name, origin: Origin::Packed { zip: z, inner }, in_place });
    }
    if !to_stage.is_empty() {
        let s = stage.insert(Stage::new("put")?);
        let copied: Vec<Copied> = s.copy_out(&to_stage, hwnd)?;
        if copied.len() < to_stage.len() {
            warnings.add("일부 항목은 압축파일에서 꺼내지 못해 넣지 않았습니다.");
        }
        for c in copied {
            let name = c.copy.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let found = scan(&c.copy)?;
            tops.push(Top { shown: c.shown, name, origin: Origin::Disk { path: c.copy, found, staged: true }, in_place: false });
        }
    }

    let mut parts: Vec<Part> = Vec::new();
    for (t, top) in tops.iter().enumerate() {
        match &top.origin {
            Origin::Packed { zip, inner } => {
                let depth = inner.split('/').count();
                for index in zips[*zip].under(inner) {
                    let entry = &zips[*zip].items[index];
                    let rel = entry.name.split('/').skip(depth).collect::<Vec<_>>().join("/");
                    parts.push(Part { top: t, rel, dir: entry.dir, source: Source::Entry { zip: *zip, index }, found: None, done: false });
                }
            }
            Origin::Disk { found, .. } => {
                for f in found {
                    let source = if f.link {
                        Source::Link
                    } else if f.dir {
                        Source::Folder(f.modified)
                    } else {
                        Source::File(f.path.clone())
                    };
                    parts.push(Part { top: t, rel: f.rel.clone(), dir: f.dir, source, found: Some(f.clone()), done: false });
                }
            }
        }
    }

    // where each goes
    let mut taken: HashMap<String, Taken> = HashMap::new();
    for (i, entry) in zips[0].items.iter().enumerate() {
        take(&mut taken, &entry.name, if entry.dir { Taken::Folder } else { Taken::File(vec![i]) });
    }
    let mut names: Vec<String> = Vec::new();
    let mut in_paste: HashSet<String> = HashSet::new();
    for (t, top) in tops.iter().enumerate() {
        let is_dir = parts.iter().any(|p| p.top == t && (p.dir || !p.rel.is_empty()));
        let mut name = top.name.clone();
        if top.in_place {
            name = free_name(&taken, &folder, &name, is_dir, COPY_SUFFIX);
        } else if in_paste.contains(&name.to_lowercase()) {
            name = free_name(&taken, &folder, &name, is_dir, "");
        }
        if top.in_place || in_paste.contains(&top.name.to_lowercase()) {
            // held, so the next one with that name gets another
            take(&mut taken, &join(&folder, &name), if is_dir { Taken::Folder } else { Taken::File(Vec::new()) });
        }
        in_paste.insert(name.to_lowercase());
        names.push(name);
    }
    let renamed: Vec<bool> = tops.iter().zip(&names).map(|(t, n)| t.name != *n).collect();

    let mut remove: HashSet<usize> = HashSet::new();
    let mut add: Vec<(usize, String)> = Vec::new();
    let mut for_all: Option<Choice> = None;
    for i in 0..parts.len() {
        let (top, dir) = (parts[i].top, parts[i].dir);
        if matches!(parts[i].source, Source::Link) {
            warnings.add(format!("'{}'은(는) 다른 폴더로 연결된 링크라 넣지 않았습니다.", parts[i].rel));
            continue;
        }
        let mut target = join(&join(&folder, &names[top]), &parts[i].rel);
        let lower = target.to_lowercase();
        if lower.match_indices('/').any(|(at, _)| matches!(taken.get(&lower[..at]), Some(Taken::File(_)))) {
            warnings.add(format!("'{}'은(는) 같은 이름의 파일이 있어 넣지 않았습니다.", target));
            continue;
        }
        // the name reserved above for a renamed item is free for that item itself
        let there = if renamed[top] && parts[i].rel.is_empty() { None } else { taken.get(&lower).cloned() };
        match there {
            None => {}
            Some(Taken::Folder) if dir => {
                // two folders become one; only an empty one renamed needs its entry written
                if !renamed[top] {
                    parts[i].done = true;
                    continue;
                }
            }
            Some(Taken::File(existing)) if !dir => {
                let choice = match for_all {
                    Some(choice) => choice,
                    None => {
                        let answer = asker.ask(&target, &file);
                        if answer.all {
                            for_all = Some(answer.choice);
                        }
                        answer.choice
                    }
                };
                match choice {
                    Choice::Cancel => return Ok(Report { aborted: true, ..Default::default() }),
                    Choice::Skip => continue,
                    Choice::Replace if !existing.is_empty() => {
                        remove.extend(existing);
                        taken.remove(&lower);
                    }
                    // the same name twice in this paste can only be kept apart
                    Choice::Replace | Choice::KeepBoth => {
                        let (parent, name) = target.rsplit_once('/').unwrap_or(("", target.as_str()));
                        target = join(parent, &free_name(&taken, parent, name, false, ""));
                    }
                }
            }
            Some(_) => {
                warnings.add(format!("'{}'은(는) 같은 이름의 파일 또는 폴더가 있어 넣지 않았습니다.", target));
                continue;
            }
        }
        take(&mut taken, &target, if dir { Taken::Folder } else { Taken::File(Vec::new()) });
        parts[i].done = true;
        add.push((i, target));
    }

    // a cut within the ZIP leaves and arrives in the same write
    let mut leaving: HashMap<usize, (Vec<Item>, Vec<String>)> = HashMap::new();
    let mut here: Vec<String> = Vec::new();
    if cut {
        for (t, top) in tops.iter().enumerate() {
            let Origin::Packed { zip, inner } = &top.origin else { continue };
            let whole = parts.iter().filter(|p| p.top == t).all(|p| p.done);
            for part in parts.iter().filter(|p| p.top == t && p.done) {
                let Source::Entry { index, .. } = part.source else { continue };
                // a folder's own entry stays while something in it does
                if part.dir && !whole {
                    continue;
                }
                if *zip == 0 {
                    remove.insert(index);
                } else {
                    leaving.entry(*zip).or_default().0.push(zips[*zip].items[index].clone());
                }
            }
            if *zip == 0 {
                here.push(inner.clone());
            } else {
                leaving.entry(*zip).or_default().1.push(inner.clone());
            }
        }
    }
    let mut writes: Vec<Add> = add
        .iter()
        .map(|(i, target)| match &parts[*i].source {
            Source::Entry { zip, index } => Add::Entry { zip: &zips[*zip], index: *index, name: target.clone() },
            Source::File(path) => Add::File { path: path.clone(), name: target.clone() },
            Source::Folder(modified) => Add::Folder { name: target.clone(), modified: *modified },
            Source::Link => unreachable!("links are never added"),
        })
        .collect();
    for name in staging::folders_to_keep(&zips[0], &remove, &here) {
        if !add.iter().any(|(_, t)| t.to_lowercase().starts_with(&format!("{}/", name.to_lowercase()))) {
            writes.push(Add::Folder { name, modified: None });
        }
    }
    // nothing has changed anywhere until this succeeds
    zips[0].commit(&remove, &writes)?;

    if cut {
        for (z, (entries, inners)) in &leaving {
            if let Err(e) = staging::remove_entries(&zips[*z].path, entries, inners) {
                warnings.add(format!("붙여넣었지만 원래 압축파일에서 지우지 못해 원본이 남아 있습니다.\n{}", e));
            }
        }
        remove_originals(&tops, &parts, hwnd, &mut warnings);
    }

    let pairs = tops
        .iter()
        .enumerate()
        .filter(|(t, _)| parts.iter().any(|p| p.top == *t && p.done))
        .map(|(t, top)| (top.shown.clone(), child(dest, &names[t])))
        .collect();
    let aborted = parts.iter().any(|p| !p.done);
    Ok(Report { pairs, aborted, warning: warnings.text() })
}

/// After a cut into a ZIP: the originals go, through the Recycle Bin. A whole item only when
/// it is exactly what was packed; otherwise only the files that were.
fn remove_originals(tops: &[Top], parts: &[Part], hwnd: isize, warnings: &mut Warnings) {
    let state = |list: &[Found]| {
        let mut v: Vec<(String, u64, Option<SystemTime>)> =
            list.iter().map(|f| (f.rel.clone(), f.len, if f.dir { None } else { f.modified })).collect();
        v.sort();
        v
    };
    let mut going = Vec::new();
    for (t, top) in tops.iter().enumerate() {
        let Origin::Disk { path, found, staged: false } = &top.origin else { continue };
        let whole = parts.iter().filter(|p| p.top == t).all(|p| p.done);
        if whole && scan(path).is_ok_and(|now| state(&now) == state(found)) {
            going.push(path.clone());
            continue;
        }
        for part in parts.iter().filter(|p| p.top == t && p.done && !p.dir) {
            let Some(f) = &part.found else { continue };
            let same = std::fs::metadata(&f.path).is_ok_and(|m| m.len() == f.len && m.modified().ok() == f.modified);
            if same {
                going.push(f.path.clone());
            }
        }
    }
    if going.is_empty() {
        return;
    }
    if !matches!(shellops::recycle_quietly(&going, hwnd), Ok(false)) || going.iter().any(|p| p.exists()) {
        warnings.add("압축파일에는 넣었지만 원본 일부를 지우지 못해 남아 있습니다.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_like_windows_gives() {
        let mut taken = HashMap::new();
        take(&mut taken, "d/보고서.txt", Taken::File(vec![0]));
        assert_eq!(free_name(&taken, "d", "보고서.txt", false, COPY_SUFFIX), "보고서 - 복사본.txt");
        take(&mut taken, "d/보고서 - 복사본.txt", Taken::File(vec![1]));
        assert_eq!(free_name(&taken, "d", "보고서.txt", false, COPY_SUFFIX), "보고서 - 복사본 (2).txt");
        assert_eq!(free_name(&taken, "d", "보고서.txt", false, ""), "보고서 (2).txt");
        assert_eq!(free_name(&taken, "", "v1.2", true, ""), "v1.2 (2)");
        assert!(matches!(taken.get("d"), Some(Taken::Folder)));
    }

    #[test]
    fn an_item_in_a_selected_folder_goes_with_it() {
        let items = [PathBuf::from(r"C:\a.zip\d\x"), PathBuf::from(r"C:\a.zip\d"), PathBuf::from(r"C:\a.zip\dd")];
        assert_eq!(outermost(&items), [PathBuf::from(r"C:\a.zip\d"), PathBuf::from(r"C:\a.zip\dd")]);
    }
}
