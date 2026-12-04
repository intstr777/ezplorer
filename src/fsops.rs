//! Reading folders, formatting values and file actions (copy, move, new names).

use std::cmp::Ordering;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub hidden: bool,
    /// Lower-case extension without the dot ("" for folders and files without one).
    pub ext: String,
    /// For search results: the folder the item is in.
    pub location: Option<String>,
}

pub fn list_dir(dir: &Path) -> Result<Vec<Entry>, String> {
    // `\\PC`: the folders that computer shares
    #[cfg(windows)]
    if crate::network::is_server(dir) {
        return crate::network::shares(&crate::network::server(dir).unwrap_or_default());
    }
    let rd = std::fs::read_dir(dir).map_err(|e| {
        #[cfg(windows)]
        if crate::network::is_unc(dir) {
            if let Some(text) = crate::network::explain_io(&e) {
                return text;
            }
        }
        friendly_error(&e)
    })?;
    let mut out = Vec::new();
    for de in rd.flatten() {
        if let Some(e) = entry_from(&de.path(), de.metadata().ok()) {
            out.push(e);
        }
    }
    Ok(out)
}

pub fn entry_from(path: &Path, md: Option<std::fs::Metadata>) -> Option<Entry> {
    let mut md = match md {
        Some(m) => m,
        None => std::fs::symlink_metadata(path).ok()?,
    };
    let name = path.file_name()?.to_string_lossy().to_string();
    // hidden is read from the link itself (e.g. the "Documents and Settings" junction)
    let hidden = is_hidden(&name, &md);
    if md.file_type().is_symlink() {
        if let Ok(m) = std::fs::metadata(path) {
            md = m;
        }
    }
    let is_dir = md.is_dir();
    let ext = if is_dir {
        String::new()
    } else {
        path.extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    Some(Entry {
        name,
        path: path.to_path_buf(),
        is_dir,
        size: if is_dir { 0 } else { md.len() },
        modified: md.modified().ok(),
        created: md.created().ok(),
        hidden,
        ext,
        location: None,
    })
}

#[cfg(windows)]
fn is_hidden(_name: &str, md: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & 0x2 != 0
}

#[cfg(not(windows))]
fn is_hidden(name: &str, _md: &std::fs::Metadata) -> bool {
    name.starts_with('.')
}

pub fn friendly_error(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => "위치를 찾을 수 없습니다.".to_string(),
        io::ErrorKind::PermissionDenied => "액세스가 거부되었습니다.".to_string(),
        io::ErrorKind::AlreadyExists => "같은 이름의 항목이 이미 있습니다.".to_string(),
        _ => e.to_string(),
    }
}

/// Natural, case-insensitive comparison: numbers inside names compare by value.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let si = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let na: String = a[si..i].iter().collect::<String>();
            let nb: String = b[sj..j].iter().collect::<String>();
            let na = na.trim_start_matches('0');
            let nb = nb.trim_start_matches('0');
            let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ord = a[i].cmp(&b[j]);
            if ord != Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Size column of the details view: whole KB rounded up.
pub fn format_kb(size: u64) -> String {
    let kb = size.div_ceil(1024);
    format!("{} KB", group_thousands(kb))
}

/// Status-bar size: three significant digits.
pub fn format_bytes(size: u64) -> String {
    if size < 1024 {
        return format!("{}바이트", size);
    }
    let units = ["KB", "MB", "GB", "TB", "PB"];
    let mut v = size as f64 / 1024.0;
    let mut u = 0;
    while v >= 1000.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    let text = if v < 10.0 {
        format!("{:.2}", (v * 100.0).floor() / 100.0)
    } else if v < 100.0 {
        format!("{:.1}", (v * 10.0).floor() / 10.0)
    } else {
        format!("{:.0}", v.floor())
    };
    format!("{}{}", text, units[u])
}

pub fn format_time(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return String::new() };
    let dt: chrono::DateTime<chrono::Local> = t.into();
    use chrono::Timelike;
    let (pm, h12) = dt.hour12();
    format!(
        "{} {} {}:{:02}",
        dt.format("%Y-%m-%d"),
        if pm { "오후" } else { "오전" },
        h12,
        dt.minute()
    )
}

pub fn type_name(e: &Entry) -> String {
    if e.is_dir {
        return "파일 폴더".to_string();
    }
    match e.ext.as_str() {
        "" => "파일".to_string(),
        "txt" => "텍스트 문서".to_string(),
        "exe" => "응용 프로그램".to_string(),
        "lnk" => "바로 가기".to_string(),
        "url" => "인터넷 바로 가기".to_string(),
        "zip" => "압축(ZIP) 폴더".to_string(),
        "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "xz" | "txz" | "zst" | "tzst" | "cpio" => {
            format!("압축된 보관 파일({})", e.ext.to_uppercase())
        }
        "cab" => "캐비닛 파일".to_string(),
        "dll" => "응용 프로그램 확장".to_string(),
        "ini" | "cfg" => "구성 설정".to_string(),
        "bat" | "cmd" => "Windows 배치 파일".to_string(),
        "doc" | "docx" => "Microsoft Word 문서".to_string(),
        "xls" | "xlsx" => "Microsoft Excel 워크시트".to_string(),
        "ppt" | "pptx" => "Microsoft PowerPoint 프레젠테이션".to_string(),
        "pdf" => "PDF 문서".to_string(),
        "htm" | "html" => "HTML 문서".to_string(),
        "jpg" | "jpeg" => "JPG 파일".to_string(),
        "md" => "Markdown 문서".to_string(),
        other => format!("{} 파일", other.to_uppercase()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Image,
    Video,
    Audio,
    Archive,
    Code,
    Program,
    Document,
    Pdf,
    Text,
    Other,
}

pub fn kind_of(e: &Entry) -> Kind {
    if e.is_dir {
        return Kind::Folder;
    }
    match e.ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "svg" | "tif" | "tiff" | "heic" => Kind::Image,
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" => Kind::Video,
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "wma" | "aac" => Kind::Audio,
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "xz" | "txz" | "zst" | "tzst" | "cpio" | "cab" => Kind::Archive,
        "rs" | "c" | "cpp" | "h" | "py" | "js" | "ts" | "java" | "cs" | "go" | "json" | "toml"
        | "xml" | "yaml" | "yml" | "html" | "htm" | "css" | "ps1" | "sh" => Kind::Code,
        "exe" | "msi" | "bat" | "cmd" | "dll" | "lnk" | "com" => Kind::Program,
        "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "rtf" | "hwp" | "hwpx" => Kind::Document,
        "pdf" => Kind::Pdf,
        "txt" | "md" | "log" | "ini" | "cfg" | "csv" => Kind::Text,
        _ => Kind::Other,
    }
}

pub const FORBIDDEN: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

pub fn validate_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("이름을 입력해야 합니다.".to_string());
    }
    if trimmed.chars().any(|c| FORBIDDEN.contains(&c)) {
        return Err("파일 이름에는 다음 문자를 사용할 수 없습니다:\n\\ / : * ? \" < > |".to_string());
    }
    Ok(())
}

pub enum SearchMsg {
    Found(Vec<Entry>),
    Done,
}

pub const SEARCH_LIMIT: usize = 10_000;

/// Searches below `root` for names containing `query` (case-insensitive) on a worker thread.
pub fn spawn_search(
    root: PathBuf,
    query: String,
    show_hidden: bool,
    cancel: Arc<AtomicBool>,
    tx: Sender<SearchMsg>,
    ctx: eframe::egui::Context,
) {
    std::thread::spawn(move || {
        let needle = query.to_lowercase();
        let mut stack = vec![root];
        let mut batch = Vec::new();
        let mut found = 0usize;
        while let Some(dir) = stack.pop() {
            if cancel.load(AtomicOrdering::Relaxed) {
                return;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for de in rd.flatten() {
                let path = de.path();
                let Some(e) = entry_from(&path, de.metadata().ok()) else { continue };
                if e.hidden && !show_hidden {
                    continue;
                }
                let is_real_dir = de.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if is_real_dir {
                    stack.push(path.clone());
                }
                if e.name.to_lowercase().contains(&needle) {
                    let mut e = e;
                    e.location = Some(dir.to_string_lossy().to_string());
                    batch.push(e);
                    found += 1;
                    if batch.len() >= 200 {
                        let _ = tx.send(SearchMsg::Found(std::mem::take(&mut batch)));
                        ctx.request_repaint();
                    }
                    if found >= SEARCH_LIMIT {
                        let _ = tx.send(SearchMsg::Found(std::mem::take(&mut batch)));
                        let _ = tx.send(SearchMsg::Done);
                        ctx.request_repaint();
                        return;
                    }
                }
            }
        }
        let _ = tx.send(SearchMsg::Found(batch));
        let _ = tx.send(SearchMsg::Done);
        ctx.request_repaint();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn natural() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("A", "b"), Ordering::Less);
        assert_eq!(natural_cmp("x", "x1"), Ordering::Less);
    }
    #[test]
    fn sizes() {
        assert_eq!(format_kb(1), "1 KB");
        assert_eq!(format_kb(0), "0 KB");
        assert_eq!(format_kb(1024 * 1234), "1,234 KB");
        assert_eq!(format_bytes(512), "512바이트");
        assert_eq!(format_bytes(1024 * 1024 * 12 + 400_000), "12.3MB");
    }
}
