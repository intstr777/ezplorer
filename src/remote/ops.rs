//! Transfers and changes on a site, packaged as work for its connection's thread
//! (`worker::run`). Folders go with everything in them. Nothing is overwritten: a name that is
//! taken where things land gets a number, "이름 (2).txt". A move removes the originals only
//! after every copy arrived; local originals go to the Recycle Bin.

use super::worker::{Outcome, Work};
use super::{join, name_of, parent_path, place, Client};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A remote item picked in a pane.
#[derive(Clone, Debug)]
pub struct Item {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Everything under the picked items, parents before children: (source, path below the
/// destination, is a folder, size).
type Plan = Vec<(String, String, bool, u64)>;

fn remote_plan(c: &mut dyn Client, item: &Item, as_name: &str, out: &mut Plan) -> Result<(), String> {
    out.push((item.path.clone(), as_name.to_string(), item.is_dir, item.size));
    if item.is_dir {
        for e in c.list(&item.path)? {
            let child = Item { path: join(&item.path, &e.name), is_dir: e.is_dir, size: e.size };
            remote_plan(c, &child, &format!("{as_name}/{}", e.name), out)?;
        }
    }
    Ok(())
}

fn local_plan(path: &Path, as_name: &str, out: &mut Plan) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| crate::fsops::friendly_error(&e))?;
    out.push((path.to_string_lossy().to_string(), as_name.to_string(), meta.is_dir(), if meta.is_dir() { 0 } else { meta.len() }));
    if meta.is_dir() {
        let mut kids: Vec<PathBuf> = std::fs::read_dir(path).map_err(|e| crate::fsops::friendly_error(&e))?.flatten().map(|d| d.path()).collect();
        kids.sort();
        for kid in kids {
            let name = kid.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            local_plan(&kid, &format!("{as_name}/{name}"), out)?;
        }
    }
    Ok(())
}

/// "a.txt" → "a (2).txt", "a (3).txt"... until free.
pub fn free_name(name: &str, taken: &dyn Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (2..).map(|n| format!("{stem} ({n}){ext}")).find(|candidate| !taken(candidate)).unwrap_or_else(|| name.to_string())
}

fn total(plan: &Plan) -> u64 {
    plan.iter().map(|p| p.3).sum()
}

/// Copies or moves remote items into a folder on this computer.
pub fn download(site: String, items: Vec<Item>, dest: PathBuf, moving: bool) -> Work {
    Box::new(move |c, r| {
        let mut plan = Plan::new();
        for item in &items {
            let name = free_name(&name_of(&item.path), &|n| dest.join(n).exists());
            remote_plan(c, item, &name, &mut plan)?;
        }
        r.set_total(total(&plan));
        let mut base = 0;
        let count = plan.iter().filter(|p| !p.2).count();
        let mut n = 0;
        for (from, rel, is_dir, size) in &plan {
            if r.cancelled() {
                return Err(super::CANCELLED.to_string());
            }
            let to = dest.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            if *is_dir {
                std::fs::create_dir_all(&to).map_err(|e| crate::fsops::friendly_error(&e))?;
                continue;
            }
            n += 1;
            r.file(format!("{} ({n}/{count})", name_of(from)), base);
            c.download(from, &to, &mut |done| r.bytes(done))?;
            base += size;
        }
        let mut refresh = vec![dest.clone()];
        if moving {
            remove_remote(c, &plan)?;
            refresh.extend(items.iter().filter_map(|i| parent_path(&i.path)).map(|p| place(&site, &p)));
        }
        Ok(Outcome { message: format!("{}개 항목을 {}", items.len(), if moving { "옮겼습니다" } else { "복사했습니다" }), refresh, open: None })
    })
}

/// Copies or moves files and folders of this computer into a remote folder.
pub fn upload(site: String, items: Vec<PathBuf>, dest: String, moving: bool) -> Work {
    Box::new(move |c, r| {
        let taken: HashSet<String> = c.list(&dest)?.into_iter().map(|e| e.name).collect();
        let mut plan = Plan::new();
        let mut chosen = HashSet::new();
        for item in &items {
            let name = item.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let name = free_name(&name, &|n| taken.contains(n) || chosen.contains(n));
            chosen.insert(name.clone());
            local_plan(item, &name, &mut plan)?;
        }
        r.set_total(total(&plan));
        let count = plan.iter().filter(|p| !p.2).count();
        let (mut base, mut n) = (0, 0);
        for (from, rel, is_dir, size) in &plan {
            if r.cancelled() {
                return Err(super::CANCELLED.to_string());
            }
            let to = join(&dest, rel);
            if *is_dir {
                c.mkdir(&to)?;
                continue;
            }
            n += 1;
            r.file(format!("{} ({n}/{count})", name_of(rel)), base);
            c.upload(Path::new(from), &to, &mut |done| r.bytes(done))?;
            base += size;
        }
        let mut refresh = vec![place(&site, &dest)];
        if moving {
            // the originals go to the Recycle Bin, only after everything arrived
            trash::delete_all(&items).map_err(|e| format!("복사는 끝났지만 원본을 휴지통으로 옮기지 못했습니다: {e}"))?;
            refresh.extend(items.iter().filter_map(|i| i.parent().map(Path::to_path_buf)));
        }
        Ok(Outcome { message: format!("{}개 항목을 {}", items.len(), if moving { "옮겼습니다" } else { "올렸습니다" }), refresh, open: None })
    })
}

/// Within one site: a move renames into the folder; a copy goes through this computer.
pub fn within(site: String, items: Vec<Item>, dest: String, moving: bool) -> Work {
    Box::new(move |c, r| {
        let taken: HashSet<String> = c.list(&dest)?.into_iter().map(|e| e.name).collect();
        let mut chosen = HashSet::new();
        let mut refresh = vec![place(&site, &dest)];
        for item in &items {
            if dest == item.path || dest.starts_with(&format!("{}/", item.path)) {
                return Err("폴더를 그 안으로 옮기거나 복사할 수 없습니다.".to_string());
            }
            let name = free_name(&name_of(&item.path), &|n| taken.contains(n) || chosen.contains(n));
            chosen.insert(name.clone());
            if moving {
                c.rename(&item.path, &join(&dest, &name))?;
                refresh.extend(parent_path(&item.path).map(|p| place(&site, &p)));
                continue;
            }
            let temp = scratch_dir()?;
            let mut plan = Plan::new();
            remote_plan(c, item, &name, &mut plan)?;
            r.set_total(total(&plan) * 2);
            for (from, rel, is_dir, _) in &plan {
                let local = temp.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                if *is_dir {
                    std::fs::create_dir_all(&local).map_err(|e| crate::fsops::friendly_error(&e))?;
                    c.mkdir(&join(&dest, rel))?;
                } else {
                    r.file(name_of(from), 0);
                    c.download(from, &local, &mut |done| r.bytes(done))?;
                    c.upload(&local, &join(&dest, rel), &mut |done| r.bytes(done))?;
                }
            }
            let _ = std::fs::remove_dir_all(&temp);
        }
        Ok(Outcome { message: format!("{}개 항목을 {}", items.len(), if moving { "옮겼습니다" } else { "복사했습니다" }), refresh, open: None })
    })
}

fn remove_remote(c: &mut dyn Client, plan: &Plan) -> Result<(), String> {
    for (path, _, is_dir, _) in plan.iter().rev() {
        if *is_dir {
            c.remove_dir(path)?;
        } else {
            c.remove_file(path)?;
        }
    }
    Ok(())
}

/// Deletes remote items for good (a server has no Recycle Bin), folders with their contents.
pub fn delete(site: String, items: Vec<Item>) -> Work {
    Box::new(move |c, r| {
        for item in &items {
            if r.cancelled() {
                return Err(super::CANCELLED.to_string());
            }
            let mut plan = Plan::new();
            remote_plan(c, item, "", &mut plan)?;
            r.file(name_of(&item.path), 0);
            remove_remote(c, &plan)?;
        }
        let refresh = items.iter().filter_map(|i| parent_path(&i.path)).map(|p| place(&site, &p)).collect();
        Ok(Outcome { message: format!("{}개 항목을 삭제했습니다", items.len()), refresh, open: None })
    })
}

pub fn rename(site: String, from: String, new_name: String) -> Work {
    Box::new(move |c, _| {
        let dir = parent_path(&from).unwrap_or_else(|| "/".to_string());
        if c.list(&dir)?.iter().any(|e| e.name == new_name) {
            return Err(format!("'{new_name}'(이)라는 항목이 이미 있습니다."));
        }
        c.rename(&from, &join(&dir, &new_name))?;
        Ok(Outcome { message: "이름을 바꿨습니다".to_string(), refresh: vec![place(&site, &dir)], open: None })
    })
}

/// A new folder; with `numbered`, "새 폴더 (2)" when the name is taken.
pub fn mkdir(site: String, dir: String, name: String, numbered: bool) -> Work {
    Box::new(move |c, _| {
        let taken: HashSet<String> = c.list(&dir)?.into_iter().map(|e| e.name).collect();
        let name = if numbered {
            free_name(&name, &|n| taken.contains(n))
        } else if taken.contains(&name) {
            return Err(format!("'{name}'(이)라는 항목이 이미 있습니다."));
        } else {
            name
        };
        c.mkdir(&join(&dir, &name))?;
        Ok(Outcome { message: format!("'{name}' 폴더를 만들었습니다"), refresh: vec![place(&site, &dir)], open: None })
    })
}

/// Fetches a remote file into a private temporary folder, to open it in its program.
pub fn open(item: Item) -> Work {
    Box::new(move |c, r| {
        let dir = scratch_dir()?;
        let local = dir.join(name_of(&item.path));
        r.set_total(item.size);
        r.file(name_of(&item.path), 0);
        c.download(&item.path, &local, &mut |done| r.bytes(done))?;
        Ok(Outcome { message: String::new(), refresh: Vec::new(), open: Some(local) })
    })
}

/// A new folder under %TEMP%\Ezplorer-remote for one use.
fn scratch_dir() -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join("Ezplorer-remote").join(format!("{nanos:x}"));
    std::fs::create_dir_all(&dir).map_err(|e| crate::fsops::friendly_error(&e))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_names() {
        let taken = ["a.txt", "a (2).txt", "docs"];
        let is = |n: &str| taken.contains(&n);
        assert_eq!(free_name("b.txt", &is), "b.txt");
        assert_eq!(free_name("a.txt", &is), "a (3).txt");
        assert_eq!(free_name("docs", &is), "docs (2)");
        assert_eq!(free_name(".bashrc", &|n| n == ".bashrc"), ".bashrc (2)");
    }
}
