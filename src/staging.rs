//! Copies of archive items on their way out, in a private folder of Ezplorer's
//! (%LOCALAPPDATA%\Ezplorer\Staging), and the proof of which entry each copy holds.
//!
//! The rule everything here serves: an entry is taken out of its ZIP only when a copy with the
//! same size and CRC was made, and that copy has since been moved to where it was pasted:
//! Windows reported the move (here), or the program that pasted said so (outside). A copy
//! that merely disappeared (a virus scanner, a clean-up) proves nothing.
//!
//! These files are a copy of the person's data, so nothing here deletes by guessing: a folder
//! is removed only while every file in it is known to be still in its archive as well.

use crate::zipfile::{self, Item, Zip};
use crate::{archive, fsops, shellops};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

/// Copies made for other programs to paste are kept this long.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);
/// The folders Ezplorer makes there.
const KINDS: [&str; 4] = ["copy-", "cut-", "move-", "put-"];
/// Written beside a cut's folder before its entries leave the ZIP. From then on the folder can
/// hold the only copy (an undo in File Explorer puts it back), so it's never cleaned up.
const LEFT_THE_ZIP: &str = ".left-the-zip";

fn root() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("EZPLORER_STAGING") {
        return Some(PathBuf::from(p));
    }
    // a portable copy keeps its unpacked copies beside itself too
    if let Some(dir) = crate::platform::portable_dir() {
        return Some(dir.join("Staging"));
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Ezplorer").join("Staging"))
}

/// Where an item is inside its archive: the archive Windows knows, and the path in it with `/`.
pub fn locate(shown: &Path) -> Option<(PathBuf, String)> {
    let real = archive::real(shown);
    let file = archive::archive_of(&real)?;
    let parts: Vec<String> = real.strip_prefix(&file).ok()?.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
    Some((file, parts.join("/")))
}

/// `parent\name`; join would read a name like "C:note.txt" as a drive.
pub fn child(parent: &Path, name: &str) -> PathBuf {
    let mut text = parent.as_os_str().to_os_string();
    if !parent.to_string_lossy().ends_with('\\') {
        text.push("\\");
    }
    text.push(name);
    PathBuf::from(text)
}

/// The name Windows gives a file it takes out (`a:b` becomes `a_b`).
fn on_disk(name: &str) -> String {
    name.chars().map(|c| if fsops::FORBIDDEN.contains(&c) { '_' } else { c }).collect()
}

fn name_of(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.rsplit('\\').next().unwrap_or_default().to_string()
}

#[derive(Clone)]
pub struct Copied {
    /// The item as Ezplorer shows it.
    pub shown: PathBuf,
    pub copy: PathBuf,
}

pub struct Stage {
    pub dir: PathBuf,
}

impl Stage {
    /// `kind`: "move", "cut", "copy".
    pub fn new(kind: &str) -> Result<Stage, String> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let root = root().ok_or("임시 폴더의 위치를 찾을 수 없습니다.")?;
        std::fs::create_dir_all(&root).map_err(|e| fsops::friendly_error(&e))?;
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let n = NUMBER.fetch_add(1, Ordering::SeqCst);
        let dir = root.join(format!("{}-{}-{}-{}", kind, std::process::id(), nanos, n));
        std::fs::create_dir(&dir).map_err(|e| fsops::friendly_error(&e))?;
        Ok(Stage { dir })
    }

    /// Has Windows copy the items out of their archives (with its progress and password
    /// windows). Items that didn't make it aren't in the answer.
    pub fn copy_out(&self, items: &[PathBuf], hwnd: isize) -> Result<Vec<Copied>, String> {
        // items with the same name (from a search) each get a folder of their own
        let mut slots: Vec<(Vec<PathBuf>, HashSet<String>)> = Vec::new();
        for item in items {
            let name = on_disk(&name_of(item)).to_lowercase();
            let free = match slots.iter().position(|(_, names)| !names.contains(&name)) {
                Some(i) => i,
                None => {
                    slots.push(Default::default());
                    slots.len() - 1
                }
            };
            slots[free].0.push(item.clone());
            slots[free].1.insert(name);
        }
        let mut out = Vec::new();
        for (n, (group, _)) in slots.iter().enumerate() {
            let dir = self.dir.join(n.to_string());
            std::fs::create_dir(&dir).map_err(|e| fsops::friendly_error(&e))?;
            if group.iter().any(|p| archive::needs_drop(p)) {
                archive::drop_copy(group, &dir)?;
            } else {
                shellops::windows_transfer(group, &dir, false, hwnd)?;
            }
            for item in group {
                let copy = dir.join(on_disk(&name_of(item)));
                if copy.exists() {
                    out.push(Copied { shown: item.clone(), copy });
                }
            }
        }
        Ok(out)
    }

    /// Removes the folder while all it holds is also still in the archives.
    pub fn discard(&self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    /// Removes the folder if only empty folders are left in it; a file is never removed.
    pub fn remove_if_empty(&self) {
        remove_empty_folders(&self.dir);
        if gone(&self.dir) {
            let _ = std::fs::remove_file(left_the_zip(&self.dir));
        }
    }

    /// Before entries are taken out of their ZIP on the word of another program.
    pub fn mark_leaving(&self) -> Result<(), String> {
        std::fs::write(left_the_zip(&self.dir), b"").map_err(|e| fsops::friendly_error(&e))
    }
}

fn left_the_zip(dir: &Path) -> PathBuf {
    let mut name = dir.as_os_str().to_os_string();
    name.push(LEFT_THE_ZIP);
    PathBuf::from(name)
}

fn remove_empty_folders(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            remove_empty_folders(&e.path());
        }
    }
    // fails, as it should, while anything is in it
    let _ = std::fs::remove_dir(dir);
}

/// Gone, or a folder with no file left anywhere in it (a merge leaves the folders behind).
fn moved_away(copy: &Path) -> bool {
    let md = match std::fs::symlink_metadata(copy) {
        Ok(md) => md,
        // anything but "it isn't there" proves nothing
        Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
    };
    md.is_dir() && std::fs::read_dir(copy).is_ok_and(|mut rd| rd.all(|e| e.is_ok_and(|e| e.path().is_dir() && moved_away(&e.path()))))
}

fn gone(copy: &Path) -> bool {
    std::fs::symlink_metadata(copy).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

struct Proven {
    zip: PathBuf,
    entry: Item,
    copy: PathBuf,
    /// The selected item it belongs to.
    top: String,
    /// A folder with files in it when copied: emptied by a merge is moved. One that was
    /// empty from the start has moved only when it is no longer there.
    had_files: bool,
    removed: bool,
}

impl Proven {
    fn left(&self) -> bool {
        if self.had_files {
            moved_away(&self.copy)
        } else {
            gone(&self.copy)
        }
    }
}

/// Which ZIP entries the copies hold, checked by size and CRC before anyone moves them.
pub struct Proof {
    list: Vec<Proven>,
    /// Entries no copy could be shown to hold; they stay in the ZIP.
    pub unproven: usize,
}

impl Proof {
    pub fn check(copied: &[Copied]) -> Proof {
        let mut proof = Proof { list: Vec::new(), unproven: 0 };
        let mut zips: Vec<Zip> = Vec::new();
        for c in copied {
            let Some((file, top)) = locate(&c.shown) else { continue };
            let at = match zips.iter().position(|z| z.path == file) {
                Some(at) => at,
                None => match Zip::open(&file) {
                    Ok(zip) => {
                        zips.push(zip);
                        zips.len() - 1
                    }
                    Err(_) => {
                        proof.unproven += 1;
                        continue;
                    }
                },
            };
            let zip = &zips[at];
            let entries = zip.under(&top);
            if entries.is_empty() {
                proof.unproven += 1;
            }
            let depth = top.split('/').count();
            for i in entries {
                let entry = &zip.items[i];
                let mut copy = c.copy.clone();
                for part in entry.name.split('/').skip(depth) {
                    copy.push(on_disk(part));
                }
                let holds = if entry.dir { copy.is_dir() } else { zipfile::holds(&copy, entry) };
                if holds {
                    let had_files = entry.dir && !moved_away(&copy);
                    proof.list.push(Proven { zip: file.clone(), entry: entry.clone(), copy, top: top.clone(), had_files, removed: false });
                } else {
                    proof.unproven += 1;
                }
            }
        }
        proof
    }

    pub fn anything_to_take_out(&self) -> bool {
        self.list.iter().any(|p| !p.removed)
    }

    /// A file's copy is no longer here, but nothing vouched for where it went.
    pub fn left_but_kept(&self) -> bool {
        self.list.iter().any(|p| !p.removed && !p.entry.dir && p.left())
    }

    /// Whether a proven copy has left since the last look.
    pub fn has_left(&self) -> bool {
        self.list.iter().any(|p| !p.removed && p.left())
    }

    /// Takes the entries whose copies have been moved away out of their ZIPs. `arrived`: what
    /// Windows reported as moved; None when the program that pasted vouched for the move.
    pub fn take_out_moved(&mut self, arrived: Option<&[PathBuf]>) -> Result<(), String> {
        let lower = |p: &Path| p.to_string_lossy().to_lowercase();
        let reported: Option<HashSet<String>> = arrived.map(|list| list.iter().map(|p| lower(p)).collect());
        let vouched = |p: &Proven| match &reported {
            None => true,
            // itself or a folder it's in, or (a merged folder) anything that was in it
            Some(set) => {
                let copy = lower(&p.copy);
                p.copy.ancestors().any(|a| set.contains(&lower(a)))
                    || (p.entry.dir && set.iter().any(|moved| moved.starts_with(&format!("{copy}\\"))))
            }
        };
        let going: Vec<usize> =
            (0..self.list.len()).filter(|&i| !self.list[i].removed && self.list[i].left() && vouched(&self.list[i])).collect();
        let mut files: Vec<PathBuf> = going.iter().map(|&i| self.list[i].zip.clone()).collect();
        files.sort();
        files.dedup();
        let mut failed = None;
        for file in files {
            let here: Vec<usize> = going.iter().copied().filter(|&i| self.list[i].zip == file).collect();
            let entries: Vec<Item> = here.iter().map(|&i| self.list[i].entry.clone()).collect();
            let mut tops: Vec<String> = here.iter().map(|&i| self.list[i].top.clone()).collect();
            tops.dedup();
            match remove_entries(&file, &entries, &tops) {
                Ok(()) => here.into_iter().for_each(|i| self.list[i].removed = true),
                Err(e) => failed = Some(e),
            }
        }
        match failed {
            Some(e) => Err(format!("밖으로 옮겼지만 압축파일에서 지우지 못해 원본이 남아 있습니다.\n{}", e)),
            None => Ok(()),
        }
    }
}

/// Folders that would disappear with their last entry: they get an entry of their own.
pub fn folders_to_keep(zip: &Zip, remove: &HashSet<usize>, tops: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for top in tops {
        let Some((parent, _)) = top.rsplit_once('/') else { continue };
        let parent_key = format!("{}/", parent.to_lowercase());
        let going_too = tops.iter().any(|t| parent_key.starts_with(&format!("{}/", t.to_lowercase())));
        if going_too || out.iter().any(|o| o.eq_ignore_ascii_case(parent)) {
            continue;
        }
        let under = zip.under(parent);
        if !under.is_empty() && under.iter().all(|i| remove.contains(i)) {
            out.push(zip.spelled(parent));
        }
    }
    out
}

/// Removes entries from a ZIP as it is now; each must still be the very same entry.
pub fn remove_entries(file: &Path, entries: &[Item], tops: &[String]) -> Result<(), String> {
    let zip = Zip::open(file)?;
    let wanted: HashSet<(String, u32, u64)> = entries.iter().map(|e| (e.name.clone(), e.crc, e.size)).collect();
    let remove: HashSet<usize> = (0..zip.items.len())
        .filter(|&i| {
            let item = &zip.items[i];
            wanted.contains(&(item.name.clone(), item.crc, item.size)) && entries.iter().any(|e| e.name == item.name && e.same(item))
        })
        .collect();
    let keep: Vec<zipfile::Add> = folders_to_keep(&zip, &remove, tops)
        .into_iter()
        .map(|name| zipfile::Add::Folder { name, modified: None })
        .collect();
    zip.commit(&remove, &keep)
}

/// At start: copies made for other programs more than a day ago, unless still on the clipboard.
pub fn clean_up(on_clipboard: &[PathBuf]) {
    let Some(root) = root() else { return };
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let dir = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        // nothing that isn't Ezplorer's
        if !e.file_type().is_ok_and(|t| t.is_dir()) || !KINDS.iter().any(|kind| name.starts_with(kind)) {
            continue;
        }
        let inside = format!("{}\\", dir.to_string_lossy().to_lowercase());
        if on_clipboard.iter().any(|p| p.to_string_lossy().to_lowercase().starts_with(&inside)) {
            continue;
        }
        let Ok(age) = e.metadata().and_then(|m| m.modified()).map(|t| t.elapsed().unwrap_or_default()) else { continue };
        if age < KEEP {
            continue;
        }
        let stage = Stage { dir };
        if left_the_zip(&stage.dir).exists() {
            stage.remove_if_empty();
        } else {
            stage.discard();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_copy_that_left_counts_as_moved() {
        let dir = std::env::temp_dir().join(format!("ezplorer-stage-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder").join("empty")).unwrap();
        assert!(moved_away(&dir.join("folder")));
        assert!(moved_away(&dir.join("not-there")));
        assert!(gone(&dir.join("not-there")) && !gone(&dir.join("folder").join("empty")), "an empty folder still there hasn't moved");
        let file = dir.join("folder").join("empty").join("skipped.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(!moved_away(&dir.join("folder")) && !moved_away(&file));
        let stage = Stage { dir: dir.clone() };
        stage.remove_if_empty();
        assert!(file.exists(), "a file must never go with the folders");
        stage.discard();
        assert!(!dir.exists());
    }

    #[test]
    fn names_as_windows_writes_them() {
        assert_eq!(on_disk("stream.txt:hidden"), "stream.txt_hidden");
        assert_eq!(child(Path::new(r"D:\"), "a"), PathBuf::from(r"D:\a"));
        assert_eq!(child(Path::new(r"D:\a.zip"), "C:b"), PathBuf::from(r"D:\a.zip\C:b"));
    }
}
