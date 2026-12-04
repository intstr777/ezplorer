//! Changing a ZIP without unpacking it. Windows' compressed folders can't delete entries with
//! Korean names stored as UTF-8 (see MECHANICS.md, "Changing ZIP files"), so Ezplorer does the
//! removing and adding itself. Listing and unpacking stay with Windows.
//!
//! The file is never changed in place: a new one is written beside it, read back and checked,
//! and only then put in the old one's place with ReplaceFileW. Entries that stay are copied
//! byte for byte, so their compression and passwords stay as they were.

use chrono::{DateTime, Datelike, Local, Timelike};
use flate2::{read::DeflateDecoder, write::DeflateEncoder, Compression};
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

const LOCAL: u32 = 0x0403_4B50;
const CENTRAL: u32 = 0x0201_4B50;
const END: u32 = 0x0605_4B50;
const END64: u32 = 0x0606_4B50;
const LOCATOR64: u32 = 0x0706_4B50;
/// The directory's optional digital signature.
const SIGNATURE: u32 = 0x0505_4B50;
/// Sizes and offsets from here on need the ZIP64 fields.
const MAX32: u64 = 0xFFFF_FFFF;
const MAX16: u64 = 0xFFFF;
/// A file this big might compress to more than 4 GB, so its header leaves room for ZIP64.
const MAYBE64: u64 = 0xFF00_0000;
const UTF8_NAME: u16 = 1 << 11;
const EXTRA64: u16 = 0x0001;
/// "Info-ZIP Unicode path": repeats the name, so it's dropped when the name changes.
const EXTRA_NAME: u16 = 0x7075;
const DEFLATE: u16 = 8;
const STORED: u16 = 0;
/// How long to wait for whoever has the ZIP open before giving up on replacing it.
const REPLACE_TRIES: u32 = 50;
const REPLACE_GAP: Duration = Duration::from_millis(200);

#[derive(Clone, Debug)]
pub struct Item {
    /// As Windows shows it, with `/` between folders and no `/` at the end.
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub crc: u32,
    raw_name: Vec<u8>,
    made_by: u16,
    needs: u16,
    flags: u16,
    method: u16,
    time: u16,
    date: u16,
    packed: u64,
    internal: u16,
    external: u32,
    extra: Vec<u8>,
    comment: Vec<u8>,
    /// Where its local header starts in the file, and where the next thing starts.
    start: u64,
    end: u64,
}

impl Item {
    /// Whether this is still the same entry (in a ZIP read again later).
    pub fn same(&self, other: &Item) -> bool {
        self.raw_name == other.raw_name && self.crc == other.crc && self.size == other.size
    }
}

/// Held between "is it unchanged?" and putting the new file in place.
static REPLACING: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub struct Zip {
    pub path: PathBuf,
    pub items: Vec<Item>,
    /// Bytes in front of the ZIP proper (self-extracting archives).
    base: u64,
    /// Where the first entry starts.
    data_start: u64,
    comment: Vec<u8>,
    len: u64,
    modified: Option<SystemTime>,
}

/// What goes into a ZIP.
pub enum Add<'a> {
    /// An entry of a ZIP (this one or another), copied as it is under a new name.
    Entry { zip: &'a Zip, index: usize, name: String },
    File { path: PathBuf, name: String },
    Folder { name: String, modified: Option<SystemTime> },
}

impl Add<'_> {
    fn name(&self) -> &str {
        match self {
            Add::Entry { name, .. } | Add::File { name, .. } | Add::Folder { name, .. } => name,
        }
    }
}

/// A name in a ZIP made comparable: `/` between folders, no case. None for names that climb
/// out of the archive.
pub fn key(name: &str) -> Option<String> {
    clean(name).map(|n| n.to_lowercase())
}

fn clean(name: &str) -> Option<String> {
    let name = name.replace('\\', "/");
    let parts: Vec<&str> = name.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    (!parts.is_empty() && !parts.contains(&"..")).then(|| parts.join("/"))
}

fn damaged() -> String {
    "ZIP 파일의 구조가 손상되었거나 지원하지 않는 형식이라 안전하게 고칠 수 없습니다.".to_string()
}

fn io_error(e: std::io::Error) -> String {
    match e.raw_os_error() {
        Some(32 | 33) => "다른 프로그램이 압축파일을 사용 중입니다.".to_string(),
        Some(39 | 112) => "디스크 공간이 부족합니다.".to_string(),
        _ => crate::fsops::friendly_error(&e),
    }
}

struct Fields<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Fields<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let part = self.at.checked_add(n).and_then(|end| self.bytes.get(self.at..end)).ok_or_else(damaged)?;
        self.at += n;
        Ok(part)
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().map_err(|_| damaged())?))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().map_err(|_| damaged())?))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().map_err(|_| damaged())?))
    }
}

fn read_at(file: &mut (impl Read + Seek), at: u64, len: usize) -> Result<Vec<u8>, String> {
    file.seek(SeekFrom::Start(at)).map_err(io_error)?;
    let mut out = vec![0u8; len];
    file.read_exact(&mut out).map_err(|_| damaged())?;
    Ok(out)
}

/// A name as Windows' compressed folders read it: UTF-8 when the entry says so, otherwise the
/// system's OEM code page (949 on a Korean Windows).
fn decode_name(raw: &[u8], flags: u16) -> String {
    if flags & UTF8_NAME != 0 || raw.is_ascii() {
        return String::from_utf8_lossy(raw).into_owned();
    }
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP};
    let len = raw.len() as i32;
    unsafe {
        let n = MultiByteToWideChar(CP_OEMCP, 0, raw.as_ptr(), len, std::ptr::null_mut(), 0);
        let mut buf = vec![0u16; n.max(0) as usize];
        MultiByteToWideChar(CP_OEMCP, 0, raw.as_ptr(), len, buf.as_mut_ptr(), n);
        String::from_utf16_lossy(&buf)
    }
}

/// An extra field without the given blocks.
fn extra_without(extra: &[u8], ids: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 4 <= extra.len() {
        let id = u16::from_le_bytes([extra[at], extra[at + 1]]);
        let end = at + 4 + u16::from_le_bytes([extra[at + 2], extra[at + 3]]) as usize;
        if end > extra.len() {
            break;
        }
        if !ids.contains(&id) {
            out.extend_from_slice(&extra[at..end]);
        }
        at = end;
    }
    out
}

fn dos_time(t: Option<SystemTime>) -> (u16, u16) {
    let t: DateTime<Local> = t.unwrap_or_else(SystemTime::now).into();
    if t.year() < 1980 {
        return (0, (1 << 5) | 1);
    }
    let date = ((t.year().min(2107) - 1980) as u16) << 9 | (t.month() as u16) << 5 | t.day() as u16;
    let time = (t.hour() as u16) << 11 | (t.minute() as u16) << 5 | (t.second() / 2) as u16;
    (time, date)
}

impl Zip {
    pub fn open(path: &Path) -> Result<Zip, String> {
        let mut file = File::open(path).map_err(io_error)?;
        let md = file.metadata().map_err(io_error)?;
        let len = md.len();
        if len < 22 {
            return Err(damaged());
        }
        let tail_len = len.min(22 + MAX16 + 20) as usize;
        let tail_at = len - tail_len as u64;
        let tail = read_at(&mut file, tail_at, tail_len)?;
        let ends: Vec<(usize, usize)> = (0..=tail_len - 22)
            .rev()
            .filter(|&i| tail[i..i + 4] == END.to_le_bytes())
            .map(|i| (i, i + 22 + u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize))
            .filter(|(_, end)| *end <= tail_len)
            .collect();
        // the one whose comment runs exactly to the end, over one that merely looks like one
        let found = ends.iter().find(|(_, end)| *end == tail_len).or(ends.first()).map(|e| e.0).ok_or_else(damaged)?;
        let mut f = Fields::new(&tail[found + 4..]);
        let (disk, cd_disk) = (f.u16()?, f.u16()?);
        f.u16()?;
        let mut count = f.u16()? as u64;
        let mut cd_len = f.u32()? as u64;
        let mut cd_at = f.u32()? as u64;
        let comment_len = f.u16()? as usize;
        let comment = f.take(comment_len)?.to_vec();
        if !(disk == 0 || disk == 0xFFFF) || !(cd_disk == 0 || cd_disk == 0xFFFF) {
            return Err("여러 조각으로 나뉜 ZIP은 고칠 수 없습니다.".to_string());
        }
        let mut cd_end = tail_at + found as u64;

        if found >= 20 && tail[found - 20..found - 16] == LOCATOR64.to_le_bytes() {
            let mut loc = Fields::new(&tail[found - 16..found]);
            loc.u32()?;
            let said = loc.u64()?;
            let just_before = cd_end.checked_sub(20 + 56).ok_or_else(damaged)?;
            let mut at = None;
            // a self-extracting front part moves the record from where the locator says
            for candidate in [said, just_before] {
                if candidate.checked_add(56).is_some_and(|e| e <= len) && read_at(&mut file, candidate, 4)? == END64.to_le_bytes() {
                    at = Some(candidate);
                    break;
                }
            }
            let at = at.ok_or_else(damaged)?;
            let record = read_at(&mut file, at, 56)?;
            let mut r = Fields::new(&record[32..]);
            count = r.u64()?;
            cd_len = r.u64()?;
            cd_at = r.u64()?;
            cd_end = at;
        }

        let cd_start = cd_end.checked_sub(cd_len).ok_or_else(damaged)?;
        let base = cd_start.checked_sub(cd_at).ok_or_else(damaged)?;
        let cd = read_at(&mut file, cd_start, usize::try_from(cd_len).map_err(|_| damaged())?)?;
        let mut f = Fields::new(&cd);
        let mut items = Vec::new();
        for _ in 0..count {
            if f.u32()? != CENTRAL {
                return Err(damaged());
            }
            let (made_by, needs, flags, method, time, date) = (f.u16()?, f.u16()?, f.u16()?, f.u16()?, f.u16()?, f.u16()?);
            let crc = f.u32()?;
            let (mut packed, mut size) = (f.u32()? as u64, f.u32()? as u64);
            let (name_len, extra_len, comment_len) = (f.u16()? as usize, f.u16()? as usize, f.u16()? as usize);
            f.u16()?; // disk
            let internal = f.u16()?;
            let external = f.u32()?;
            let mut offset = f.u32()? as u64;
            let raw_name = f.take(name_len)?.to_vec();
            let extra = f.take(extra_len)?.to_vec();
            let comment = f.take(comment_len)?.to_vec();
            let mut e = Fields::new(&extra);
            while e.at + 4 <= extra.len() {
                let (id, n) = (e.u16()?, e.u16()? as usize);
                let body = e.take(n)?;
                if id == EXTRA64 {
                    let mut b = Fields::new(body);
                    for field in [&mut size, &mut packed, &mut offset] {
                        if *field == MAX32 {
                            *field = b.u64()?;
                        }
                    }
                }
            }
            let decoded = decode_name(&raw_name, flags);
            let dir = decoded.ends_with(['/', '\\']) || (size == 0 && external & 0x10 != 0);
            let start = base.checked_add(offset).ok_or_else(damaged)?;
            items.push(Item {
                // a name that climbs out keeps its spelling: it matches nothing
                name: clean(&decoded).unwrap_or(decoded),
                dir,
                size,
                crc,
                raw_name,
                made_by,
                needs,
                flags,
                method,
                time,
                date,
                packed,
                internal,
                external,
                extra,
                comment,
                start,
                end: 0,
            });
        }

        // a count that doesn't cover the whole directory (old tools wrap it at 65536) would
        // lose the uncounted entries when the ZIP is written again
        if f.at != cd.len() && f.u32().ok() != Some(SIGNATURE) {
            return Err(damaged());
        }
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by_key(|&i| items[i].start);
        for (n, &i) in order.iter().enumerate() {
            let next = order.get(n + 1).map_or(cd_start, |&j| items[j].start);
            let least = items[i].start.checked_add(30).and_then(|v| v.checked_add(items[i].packed)).ok_or_else(damaged)?;
            // overlapping entries can't be copied one by one
            if least > next {
                return Err(damaged());
            }
            items[i].end = next;
        }
        let data_start = order.first().map_or(cd_start, |&i| items[i].start);
        Ok(Zip { path: path.to_path_buf(), items, base, data_start, comment, len, modified: md.modified().ok() })
    }

    /// The entries of a file, or of a folder and everything in it. An exact spelling wins
    /// over one that differs in case.
    pub fn under(&self, inner: &str) -> Vec<usize> {
        let Some(wanted) = clean(inner) else { return Vec::new() };
        let find = |fold: &dyn Fn(&str) -> String| -> Vec<usize> {
            let wanted = fold(&wanted);
            let prefix = format!("{}/", wanted);
            (0..self.items.len())
                .filter(|&i| {
                    let name = fold(&self.items[i].name);
                    name == wanted || name.starts_with(&prefix)
                })
                .collect()
        };
        let exact = find(&|s: &str| s.to_string());
        if exact.is_empty() {
            find(&|s: &str| s.to_lowercase())
        } else {
            exact
        }
    }

    /// The folder's name as the ZIP spells it.
    pub fn spelled(&self, inner: &str) -> String {
        let depth = inner.split('/').count();
        self.under(inner)
            .first()
            .map(|&i| self.items[i].name.split('/').take(depth).collect::<Vec<_>>().join("/"))
            .unwrap_or_else(|| inner.to_string())
    }

    fn unchanged(&self) -> bool {
        std::fs::metadata(&self.path).is_ok_and(|m| m.len() == self.len && m.modified().ok() == self.modified)
    }

    /// Writes the ZIP again without `remove` and with `add`, then puts it in place.
    pub fn commit(&self, remove: &HashSet<usize>, add: &[Add]) -> Result<(), String> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        if remove.is_empty() && add.is_empty() {
            return Ok(());
        }
        let md = std::fs::metadata(&self.path).map_err(io_error)?;
        if md.permissions().readonly() {
            return Err("압축파일이 읽기 전용입니다.".to_string());
        }
        let name = self.path.file_name().ok_or_else(damaged)?.to_string_lossy().to_string();
        let mark = format!("{}-{}", std::process::id(), NUMBER.fetch_add(1, Ordering::SeqCst));
        let fresh = self.path.with_file_name(format!("~{name}.{mark}.ezplorer-new"));
        let mut out = {
            use std::os::windows::fs::OpenOptionsExt;
            // hidden, so it doesn't flash up in the folder
            let mut options = std::fs::OpenOptions::new();
            options.read(true).write(true).create_new(true).attributes(0x2);
            options.open(&fresh).map_err(io_error)?
        };
        let made = (|| {
            let count = self.write_to(&mut out, remove, add)?;
            out.sync_all().map_err(io_error)?;
            drop(out);
            check_written(&fresh, count, add)?;
            let _one_at_a_time = REPLACING.lock();
            if !self.unchanged() {
                return Err("작업하는 동안 압축파일이 바뀌어 고치지 않았습니다. 다시 시도해 주세요.".to_string());
            }
            replace(&self.path, &fresh, &mark)
        })();
        if made.is_err() {
            // only the file created just above, and never when it is the one copy left
            if self.path.exists() {
                let _ = std::fs::remove_file(&fresh);
            }
        }
        made
    }

    fn write_to(&self, file: &mut File, remove: &HashSet<usize>, add: &[Add]) -> Result<usize, String> {
        let mut input = File::open(&self.path).map_err(io_error)?;
        let mut out = BufWriter::with_capacity(1 << 20, file);
        let mut central: Vec<Vec<u8>> = Vec::new();

        copy_range(&mut input, &mut out, 0, self.data_start)?;
        let mut kept: Vec<usize> = (0..self.items.len()).filter(|i| !remove.contains(i)).collect();
        kept.sort_by_key(|&i| self.items[i].start);
        for &i in &kept {
            let item = &self.items[i];
            let at = out.stream_position().map_err(io_error)?;
            copy_range(&mut input, &mut out, item.start, item.end)?;
            central.push(central_record(item, at - self.base)?);
        }
        for what in add {
            let at = out.stream_position().map_err(io_error)?;
            let item = match what {
                Add::Entry { zip, index, name } => write_entry(&mut out, zip, *index, name)?,
                Add::File { path, name } => write_file(&mut out, at, path, name)?,
                Add::Folder { name, modified } => {
                    let item = new_item(&format!("{}/", name), true, *modified, 0x10);
                    out.write_all(&local_header(&item, false)?).map_err(io_error)?;
                    item
                }
            };
            central.push(central_record(&item, at - self.base)?);
        }

        let cd_start = out.stream_position().map_err(io_error)?;
        for record in &central {
            out.write_all(record).map_err(io_error)?;
        }
        let cd_end = out.stream_position().map_err(io_error)?;
        let (count, cd_len, cd_at) = (central.len() as u64, cd_end - cd_start, cd_start - self.base);
        let mut end = Vec::new();
        if count >= MAX16 || cd_len >= MAX32 || cd_at >= MAX32 {
            end.extend(END64.to_le_bytes());
            end.extend(44u64.to_le_bytes());
            end.extend(45u16.to_le_bytes());
            end.extend(45u16.to_le_bytes());
            end.extend([0u8; 8]);
            for v in [count, count, cd_len, cd_at] {
                end.extend(v.to_le_bytes());
            }
            end.extend(LOCATOR64.to_le_bytes());
            end.extend(0u32.to_le_bytes());
            end.extend((cd_end - self.base).to_le_bytes());
            end.extend(1u32.to_le_bytes());
        }
        end.extend(END.to_le_bytes());
        end.extend([0u8; 4]);
        for v in [count, count] {
            end.extend((v.min(MAX16) as u16).to_le_bytes());
        }
        for v in [cd_len, cd_at] {
            end.extend((v.min(MAX32) as u32).to_le_bytes());
        }
        end.extend((self.comment.len() as u16).to_le_bytes());
        end.extend(&self.comment);
        out.write_all(&end).map_err(io_error)?;
        out.flush().map_err(io_error)?;
        Ok(central.len())
    }
}

fn copy_range(input: &mut File, out: &mut impl Write, from: u64, to: u64) -> Result<(), String> {
    input.seek(SeekFrom::Start(from)).map_err(io_error)?;
    let wanted = to - from;
    let done = std::io::copy(&mut input.take(wanted), out).map_err(io_error)?;
    if done == wanted {
        Ok(())
    } else {
        Err(damaged())
    }
}

fn new_item(raw: &str, dir: bool, modified: Option<SystemTime>, external: u32) -> Item {
    let (time, date) = dos_time(modified);
    Item {
        name: clean(raw).unwrap_or_default(),
        dir,
        size: 0,
        crc: 0,
        raw_name: raw.as_bytes().to_vec(),
        made_by: 20,
        needs: 20,
        flags: if raw.is_ascii() { 0 } else { UTF8_NAME },
        method: STORED,
        time,
        date,
        packed: 0,
        internal: 0,
        external,
        extra: Vec::new(),
        comment: Vec::new(),
        start: 0,
        end: 0,
    }
}

fn local_header(item: &Item, wide: bool) -> Result<Vec<u8>, String> {
    let name_len = u16::try_from(item.raw_name.len()).map_err(|_| "이름이 너무 깁니다.".to_string())?;
    let mut h = Vec::new();
    h.extend(LOCAL.to_le_bytes());
    h.extend((if wide { 45u16 } else { item.needs }).to_le_bytes());
    for v in [item.flags, item.method, item.time, item.date] {
        h.extend(v.to_le_bytes());
    }
    h.extend(item.crc.to_le_bytes());
    for v in [item.packed, item.size] {
        h.extend((if wide { MAX32 as u32 } else { v as u32 }).to_le_bytes());
    }
    h.extend(name_len.to_le_bytes());
    h.extend((if wide { 20u16 } else { 0 }).to_le_bytes());
    h.extend(&item.raw_name);
    if wide {
        h.extend(EXTRA64.to_le_bytes());
        h.extend(16u16.to_le_bytes());
        h.extend(item.size.to_le_bytes());
        h.extend(item.packed.to_le_bytes());
    }
    Ok(h)
}

fn central_record(item: &Item, offset: u64) -> Result<Vec<u8>, String> {
    let mut wide = Vec::new();
    for v in [item.size, item.packed, offset] {
        if v >= MAX32 {
            wide.extend(v.to_le_bytes());
        }
    }
    let mut extra = Vec::new();
    if !wide.is_empty() {
        extra.extend(EXTRA64.to_le_bytes());
        extra.extend((wide.len() as u16).to_le_bytes());
        extra.extend(&wide);
    }
    extra.extend(extra_without(&item.extra, &[EXTRA64]));
    let len16 = |n: usize| u16::try_from(n).map_err(|_| damaged());
    let mut r = Vec::new();
    r.extend(CENTRAL.to_le_bytes());
    let needs = if wide.is_empty() { item.needs } else { item.needs.max(45) };
    for v in [item.made_by, needs, item.flags, item.method, item.time, item.date] {
        r.extend(v.to_le_bytes());
    }
    r.extend(item.crc.to_le_bytes());
    for v in [item.packed, item.size] {
        r.extend((v.min(MAX32) as u32).to_le_bytes());
    }
    for v in [len16(item.raw_name.len())?, len16(extra.len())?, len16(item.comment.len())?, 0, item.internal] {
        r.extend(v.to_le_bytes());
    }
    r.extend(item.external.to_le_bytes());
    r.extend((offset.min(MAX32) as u32).to_le_bytes());
    r.extend(&item.raw_name);
    r.extend(&extra);
    r.extend(&item.comment);
    Ok(r)
}

/// An entry of a ZIP under a new name, its packed bytes untouched.
fn write_entry(out: &mut impl Write, zip: &Zip, index: usize, name: &str) -> Result<Item, String> {
    let from = zip.items.get(index).ok_or_else(damaged)?;
    let mut input = File::open(&zip.path).map_err(io_error)?;
    let mut head = read_at(&mut input, from.start, 30)?;
    if head[0..4] != LOCAL.to_le_bytes() {
        return Err(damaged());
    }
    let mut f = Fields::new(&head[26..]);
    let (old_name, old_extra) = (f.u16()? as u64, f.u16()? as usize);
    let data = from.start + 30 + old_name + old_extra as u64;
    if data.checked_add(from.packed).is_none_or(|end| end > from.end) {
        return Err(damaged());
    }
    let extra = extra_without(&read_at(&mut input, from.start + 30 + old_name, old_extra)?, &[EXTRA_NAME]);

    let mut item = from.clone();
    item.raw_name = format!("{}{}", name, if from.dir { "/" } else { "" }).into_bytes();
    item.name = name.to_string();
    item.flags = if item.raw_name.is_ascii() { from.flags & !UTF8_NAME } else { from.flags | UTF8_NAME };
    item.extra = extra_without(&from.extra, &[EXTRA_NAME]);
    // the local header's own flags may differ from the central ones in the other bits
    let local = u16::from_le_bytes([head[6], head[7]]) & !UTF8_NAME | (item.flags & UTF8_NAME);
    head[6..8].copy_from_slice(&local.to_le_bytes());
    let name_len = u16::try_from(item.raw_name.len()).map_err(|_| "이름이 너무 깁니다.".to_string())?;
    head[26..28].copy_from_slice(&name_len.to_le_bytes());
    head[28..30].copy_from_slice(&(extra.len() as u16).to_le_bytes());
    out.write_all(&head).map_err(io_error)?;
    out.write_all(&item.raw_name).map_err(io_error)?;
    out.write_all(&extra).map_err(io_error)?;
    copy_range(&mut input, out, data, from.end)?;
    Ok(item)
}

struct Counted<W> {
    inner: W,
    count: u64,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.count += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn write_file(out: &mut (impl Write + Seek), at: u64, path: &Path, name: &str) -> Result<Item, String> {
    use std::os::windows::fs::MetadataExt;
    let cant = |e: std::io::Error| format!("'{}'을(를) 읽지 못했습니다: {}", path.display(), io_error(e));
    let mut input = File::open(path).map_err(cant)?;
    let before = input.metadata().map_err(cant)?;
    // read-only, hidden, system and archive: what Windows' own ZIPs keep
    let mut item = new_item(name, false, before.modified().ok(), before.file_attributes() & 0x27);
    item.size = before.len();
    item.method = if item.size == 0 { STORED } else { DEFLATE };
    let wide = item.size >= MAYBE64;
    if wide {
        item.needs = 45;
    }
    out.write_all(&local_header(&item, wide)?).map_err(io_error)?;

    let mut crc = crc32fast::Hasher::new();
    let mut read = 0u64;
    let mut buf = vec![0u8; 1 << 17];
    // an empty file gets no encoder: dropping one would write an empty stream
    let packed = {
        let mut encoder = if item.method == DEFLATE {
            Some(DeflateEncoder::new(Counted { inner: &mut *out, count: 0 }, Compression::default()))
        } else {
            None
        };
        loop {
            let n = input.read(&mut buf).map_err(cant)?;
            if n == 0 {
                break;
            }
            crc.update(&buf[..n]);
            read += n as u64;
            if let Some(encoder) = encoder.as_mut() {
                encoder.write_all(&buf[..n]).map_err(io_error)?;
            }
        }
        match encoder {
            Some(encoder) => encoder.finish().map_err(io_error)?.count,
            None => 0,
        }
    };
    let after = input.metadata().map_err(cant)?;
    if read != item.size || after.modified().ok() != before.modified().ok() {
        return Err(format!("'{}'이(가) 작업 중에 바뀌었습니다.", path.display()));
    }
    item.crc = crc.finalize();
    item.packed = packed;
    let end = out.stream_position().map_err(io_error)?;
    out.seek(SeekFrom::Start(at)).map_err(io_error)?;
    out.write_all(&local_header(&item, wide)?).map_err(io_error)?;
    out.seek(SeekFrom::Start(end)).map_err(io_error)?;
    Ok(item)
}

/// Reads the new ZIP back, and unpacks what was packed, before anything is replaced.
fn check_written(path: &Path, count: usize, add: &[Add]) -> Result<(), String> {
    let wrong = || "새로 쓴 압축파일을 확인하지 못해 원본을 그대로 두었습니다.".to_string();
    let zip = Zip::open(path).map_err(|_| wrong())?;
    if zip.items.len() != count {
        return Err(wrong());
    }
    let added = &zip.items[count - add.len()..];
    let mut file = File::open(path).map_err(io_error)?;
    for (what, item) in add.iter().zip(added) {
        if key(&item.name) != key(what.name()) {
            return Err(wrong());
        }
        match what {
            Add::Entry { zip: from, index, .. } => {
                if item.crc != from.items[*index].crc || item.size != from.items[*index].size {
                    return Err(wrong());
                }
            }
            Add::Folder { .. } => {}
            Add::File { .. } => {
                let head = read_at(&mut file, item.start, 30)?;
                let mut f = Fields::new(&head[26..]);
                let skip = f.u16()? as u64 + f.u16()? as u64;
                file.seek(SeekFrom::Start(item.start + 30 + skip)).map_err(io_error)?;
                let packed = BufReader::new((&mut file).take(item.packed));
                let mut plain: Box<dyn Read> = if item.method == DEFLATE { Box::new(DeflateDecoder::new(packed)) } else { Box::new(packed) };
                if crc_of_reader(&mut plain).map_err(|_| wrong())? != (item.crc, item.size) {
                    return Err(wrong());
                }
            }
        }
    }
    Ok(())
}

fn crc_of_reader(reader: &mut impl Read) -> std::io::Result<(u32, u64)> {
    let mut crc = crc32fast::Hasher::new();
    let mut size = 0u64;
    let mut buf = vec![0u8; 1 << 17];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok((crc.finalize(), size));
        }
        crc.update(&buf[..n]);
        size += n as u64;
    }
}

/// Whether a file on disk holds exactly this entry's content.
pub fn holds(file: &Path, item: &Item) -> bool {
    if std::fs::metadata(file).map_or(true, |m| !m.is_file() || m.len() != item.size) {
        return false;
    }
    let Ok(mut f) = File::open(file) else { return false };
    crc_of_reader(&mut f).is_ok_and(|got| got == (item.crc, item.size))
}

/// Puts `fresh` in `target`'s place, keeping its creation time, permissions and streams (the
/// download mark). Waits a little for whoever has the ZIP open.
fn replace(target: &Path, fresh: &Path, mark: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesW, ReplaceFileW, SetFileAttributesW, INVALID_FILE_ATTRIBUTES, REPLACEFILE_IGNORE_MERGE_ERRORS,
    };
    let w = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain(Some(0)).collect() };
    let name = target.file_name().ok_or_else(damaged)?.to_string_lossy().to_string();
    let old = target.with_file_name(format!("~{name}.{mark}.ezplorer-old"));
    let (t, f, o) = (w(target), w(fresh), w(&old));
    unsafe {
        let attributes = GetFileAttributesW(t.as_ptr());
        for n in 0..REPLACE_TRIES {
            let ok = ReplaceFileW(t.as_ptr(), f.as_ptr(), o.as_ptr(), REPLACEFILE_IGNORE_MERGE_ERRORS, std::ptr::null(), std::ptr::null());
            if ok != 0 {
                if attributes != INVALID_FILE_ATTRIBUTES {
                    SetFileAttributesW(t.as_ptr(), attributes);
                }
                // the old ZIP, only now that the checked new one is in its place
                let _ = std::fs::remove_file(&old);
                return Ok(());
            }
            let error = std::io::Error::last_os_error();
            if !target.exists() && old.exists() {
                // a replace that stopped half-way: the old file goes back
                std::fs::rename(&old, target).map_err(io_error)?;
            }
            // 5: access denied, 32/33: in use, 1175: can't be taken away just now
            if !matches!(error.raw_os_error(), Some(5 | 32 | 33 | 1175)) || n + 1 == REPLACE_TRIES {
                return Err(io_error(error));
            }
            std::thread::sleep(REPLACE_GAP);
        }
    }
    Err(damaged())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!("ezplorer-zip-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
            std::fs::create_dir(&dir).unwrap();
            Scratch(dir)
        }

        fn zip(&self, name: &str, front: &[u8]) -> Zip {
            let path = self.0.join(name);
            let mut bytes = front.to_vec();
            bytes.extend([0x50, 0x4B, 5, 6]);
            bytes.extend([0u8; 18]);
            std::fs::write(&path, bytes).unwrap();
            Zip::open(&path).unwrap()
        }

        fn file(&self, name: &str, body: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, body).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            // the folder this test created
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(zip: &Zip) -> Vec<String> {
        let mut n: Vec<String> = zip.items.iter().map(|i| format!("{}{}", i.name, if i.dir { "/" } else { "" })).collect();
        n.sort();
        n
    }

    #[test]
    fn korean_names_are_added_and_removed() {
        let s = Scratch::new();
        let zip = s.zip("k.zip", &[]);
        let (a, b) = (s.file("a", "한글 내용".as_bytes()), s.file("b", b""));
        let add = [
            Add::File { path: a.clone(), name: "문서/보고서.txt".into() },
            Add::File { path: b, name: "빈 파일.txt".into() },
            Add::Folder { name: "빈 폴더".into(), modified: None },
        ];
        zip.commit(&HashSet::new(), &add).unwrap();
        let zip = Zip::open(&zip.path).unwrap();
        assert_eq!(names(&zip), ["문서/보고서.txt", "빈 파일.txt", "빈 폴더/"]);
        let at = zip.under("문서");
        assert!(at.len() == 1 && zip.items[at[0]].flags & UTF8_NAME != 0 && holds(&a, &zip.items[at[0]]));
        zip.commit(&at.into_iter().collect(), &[]).unwrap();
        assert_eq!(names(&Zip::open(&zip.path).unwrap()), ["빈 파일.txt", "빈 폴더/"]);
    }

    #[test]
    fn entries_move_between_zips_without_unpacking() {
        let s = Scratch::new();
        let body = "압축되는 내용 ".repeat(5000);
        let file = s.file("f", body.as_bytes());
        let from = s.zip("from.zip", &[]);
        from.commit(&HashSet::new(), &[Add::File { path: file.clone(), name: "a/b.txt".into() }]).unwrap();
        let from = Zip::open(&from.path).unwrap();
        let to = s.zip("to.zip", &[]);
        to.commit(&HashSet::new(), &[Add::Entry { zip: &from, index: 0, name: "새 이름/b.txt".into() }]).unwrap();
        let to = Zip::open(&to.path).unwrap();
        assert_eq!(names(&to), ["새 이름/b.txt"]);
        assert!(holds(&file, &to.items[0]) && to.items[0].packed == from.items[0].packed);
    }

    #[test]
    fn a_front_part_stays() {
        let s = Scratch::new();
        let front = [7u8; 333];
        let zip = s.zip("sfx.zip", &front);
        let f = s.file("f", b"hello");
        zip.commit(&HashSet::new(), &[Add::File { path: f, name: "f.txt".into() }]).unwrap();
        let again = Zip::open(&zip.path).unwrap();
        assert_eq!((again.base, names(&again)), (333, vec!["f.txt".to_string()]));
        assert_eq!(std::fs::read(&zip.path).unwrap()[..333], front);
    }

    #[test]
    fn a_zip_changed_meanwhile_is_left_alone() {
        let s = Scratch::new();
        let stale = s.zip("c.zip", &[]);
        let f = s.file("f", b"1");
        Zip::open(&stale.path).unwrap().commit(&HashSet::new(), &[Add::File { path: f, name: "first".into() }]).unwrap();
        assert!(stale.commit(&HashSet::new(), &[Add::Folder { name: "second".into(), modified: None }]).is_err());
        assert_eq!(names(&Zip::open(&stale.path).unwrap()), ["first"]);
        assert_eq!(std::fs::read_dir(&s.0).unwrap().count(), 2); // no new or old file left beside it
    }

    #[test]
    fn many_entries_use_zip64() {
        let s = Scratch::new();
        let zip = s.zip("many.zip", &[]);
        let add: Vec<Add> = (0..66_000).map(|i| Add::Folder { name: format!("d{i}"), modified: None }).collect();
        zip.commit(&HashSet::new(), &add).unwrap();
        let again = Zip::open(&zip.path).unwrap();
        assert_eq!(again.items.len(), 66_000);
        again.commit(&again.under("d7").into_iter().collect(), &[]).unwrap();
        assert_eq!(Zip::open(&zip.path).unwrap().items.len(), 65_999);
    }

    #[test]
    fn broken_files_are_refused() {
        let s = Scratch::new();
        assert!(Zip::open(&s.file("x.zip", b"this is not a zip at all, not one")).is_err());
        let mut bad = vec![0x50u8, 0x4B, 5, 6];
        bad.extend([0xFE; 18]);
        assert!(Zip::open(&s.file("y.zip", &bad)).is_err());
    }

    #[test]
    fn a_count_short_of_the_directory_is_refused() {
        let s = Scratch::new();
        let zip = s.zip("w.zip", &[]);
        let add = [Add::Folder { name: "a".into(), modified: None }, Add::Folder { name: "b".into(), modified: None }];
        zip.commit(&HashSet::new(), &add).unwrap();
        let mut bytes = std::fs::read(&zip.path).unwrap();
        let end = bytes.len() - 22;
        bytes[end + 8] = 1;
        bytes[end + 10] = 1;
        std::fs::write(&zip.path, bytes).unwrap();
        assert!(Zip::open(&zip.path).is_err(), "writing it again would lose an entry");
    }

    #[test]
    fn a_changed_zip_is_not_left_hidden() {
        use std::os::windows::fs::MetadataExt;
        let s = Scratch::new();
        let zip = s.zip("v.zip", &[]);
        zip.commit(&HashSet::new(), &[Add::Folder { name: "a".into(), modified: None }]).unwrap();
        assert_eq!(std::fs::metadata(&zip.path).unwrap().file_attributes() & 0x2, 0);
    }

    #[test]
    fn names_that_climb_out_match_nothing() {
        assert_eq!(key("../x"), None);
        assert_eq!(key(r"A\B.txt").as_deref(), Some("a/b.txt"));
    }
}
