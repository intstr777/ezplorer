//! How often each folder was opened: "Visited Paths.json", {path: count}, following fman.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MOST: usize = 500;
const SHRUNK: usize = 250;
/// fman spends this long per folder change looking for folders that are gone.
const CLEANUP: Duration = Duration::from_millis(10);

pub type Counts = BTreeMap<String, u32>;

pub struct Visits {
    file: Option<PathBuf>,
}

impl Visits {
    /// `file: None` keeps nothing (screenshot runs).
    pub fn new(file: Option<PathBuf>) -> Self {
        Self { file }
    }

    /// Read fresh each time, so several windows share one history. An Err is a file that
    /// couldn't be read; it is then never written over.
    pub fn load(&self) -> Result<Counts, String> {
        let Some(file) = &self.file else { return Ok(Counts::new()) };
        match std::fs::read_to_string(file) {
            Ok(text) if text.trim().is_empty() => Ok(Counts::new()),
            Ok(text) => serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Counts::new()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn save(&self, counts: &Counts) {
        let Some(file) = &self.file else { return };
        let Ok(text) = serde_json::to_string_pretty(counts) else { return };
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // written aside and swapped in, so a crash can't leave half a file
        let aside = file.with_extension(format!("{}.tmp", std::process::id()));
        if std::fs::write(&aside, text).is_ok() {
            let _ = std::fs::rename(&aside, file);
        }
    }

    pub fn record(&self, path: &str) {
        let Ok(mut counts) = self.load() else { return };
        add(&mut counts, path);
        if counts.len() > MOST {
            shrink(&mut counts, SHRUNK);
        } else {
            clean(&mut counts, CLEANUP);
        }
        self.save(&counts);
    }

    pub fn forget(&self, path: &str) {
        let Ok(mut counts) = self.load() else { return };
        remove_tree(&mut counts, path);
        self.save(&counts);
    }
}

/// Windows paths differ only by case: one entry each.
fn add(counts: &mut Counts, path: &str) {
    let wanted = path.to_lowercase();
    let key = counts.keys().find(|k| k.to_lowercase() == wanted).cloned().unwrap_or_else(|| path.to_string());
    let count = counts.entry(key).or_insert(0);
    *count = count.saturating_add(1);
}

/// Drops the least visited, then counts 1..n by old count so newer folders can rise.
fn shrink(counts: &mut Counts, size: usize) {
    let mut all: Vec<(u32, String)> = std::mem::take(counts).into_iter().map(|(p, c)| (c, p)).collect();
    all.sort();
    let keep = all.split_off(all.len().saturating_sub(size));
    let mut rank = 0;
    let mut previous = None;
    for (count, path) in keep {
        if previous != Some(count) {
            rank += 1;
            previous = Some(count);
        }
        counts.insert(path, rank);
    }
}

fn remove_tree(counts: &mut Counts, path: &str) {
    let gone = path.to_lowercase();
    let below = format!("{}\\", gone.trim_end_matches('\\'));
    counts.retain(|k, _| {
        let k = k.to_lowercase();
        k != gone && !k.starts_with(&below)
    });
}

/// Whether a folder is really gone, rather than on a drive that isn't connected right now.
pub fn is_gone(path: &Path) -> bool {
    !path.is_dir() && path.ancestors().last().is_some_and(|root| root.is_dir())
}

/// Checks folders in random order until the time is up.
fn clean(counts: &mut Counts, budget: Duration) {
    let paths: Vec<String> = counts.keys().cloned().collect();
    if paths.is_empty() {
        return;
    }
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as usize / 100)
        .unwrap_or(0);
    let until = Instant::now() + budget;
    for i in 0..paths.len() {
        if Instant::now() >= until {
            break;
        }
        let path = &paths[(seed + i) % paths.len()];
        if is_gone(Path::new(path)) {
            remove_tree(counts, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_entry_whatever_the_case() {
        let mut c = Counts::new();
        add(&mut c, r"C:\Work");
        add(&mut c, r"c:\work");
        assert_eq!(c, Counts::from([(r"C:\Work".to_string(), 2)]));
    }

    #[test]
    fn shrinks_to_the_most_visited_and_ranks_them() {
        let mut c: Counts = (0..501).map(|i| (format!("p{i}"), i as u32)).collect();
        shrink(&mut c, SHRUNK);
        assert_eq!(c.len(), 250);
        assert_eq!(c["p500"], 250);
        assert_eq!(c["p251"], 1);
        assert!(!c.contains_key("p250"));
    }

    #[test]
    fn forgetting_takes_the_children_only() {
        let mut c: Counts = [r"C:\a", r"C:\a\b", r"C:\ab"].iter().map(|p| (p.to_string(), 1)).collect();
        remove_tree(&mut c, r"C:\a");
        assert_eq!(c.keys().collect::<Vec<_>>(), [r"C:\ab"]);
    }
}
