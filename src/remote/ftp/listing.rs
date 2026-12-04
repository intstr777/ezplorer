//! Reading folder listings, on raw bytes so names keep their own bytes: MLSD lines
//! (`type=file;size=12;modify=20260305120000; name`), Unix `ls -l` style LIST lines and Windows /
//! IIS (DOS) style LIST lines. Names may hold spaces, Korean and other characters.

use chrono::{Datelike, NaiveDate, NaiveDateTime, TimeZone};
use std::time::SystemTime;

#[derive(Debug, PartialEq)]
pub struct Raw {
    pub name: Vec<u8>,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

fn trim_end(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    while end > 0 && matches!(line[end - 1], b'\r' | b'\n') {
        end -= 1;
    }
    &line[..end]
}

/// Words with where each starts and ends.
fn words(line: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < line.len() {
        while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
            i += 1;
        }
        let start = i;
        while i < line.len() && line[i] != b' ' && line[i] != b'\t' {
            i += 1;
        }
        if i > start {
            out.push((start, i));
        }
    }
    out
}

/// The rest of the line after word `w` and the blanks that follow it.
fn rest_after(line: &[u8], end: usize) -> &[u8] {
    let mut i = end;
    while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
        i += 1;
    }
    &line[i..]
}

fn text(b: &[u8]) -> &str {
    std::str::from_utf8(b).unwrap_or("")
}

fn local_time(dt: NaiveDateTime) -> Option<SystemTime> {
    chrono::Local.from_local_datetime(&dt).earliest().map(SystemTime::from)
}

fn utc_time(dt: NaiveDateTime) -> SystemTime {
    SystemTime::from(chrono::Utc.from_utc_datetime(&dt))
}

fn skip(name: &[u8]) -> bool {
    name.is_empty() || name == b"." || name == b".."
}

/// One MLSD line.
pub fn mlsd(line: &[u8]) -> Option<Raw> {
    let line = trim_end(line);
    let space = line.iter().position(|b| *b == b' ')?;
    let (facts, name) = (&line[..space], &line[space + 1..]);
    let mut kind = "";
    let (mut size, mut modified) = (0u64, None);
    for fact in text(facts).split(';').filter(|f| !f.is_empty()) {
        let (key, value) = fact.split_once('=')?;
        match key.to_ascii_lowercase().as_str() {
            "type" => kind = if value.eq_ignore_ascii_case("dir") { "dir" } else if value.eq_ignore_ascii_case("file") { "file" } else { "other" },
            "size" => size = value.parse().unwrap_or(0),
            "modify" => modified = NaiveDateTime::parse_from_str(&value[..value.len().min(14)], "%Y%m%d%H%M%S").ok().map(utc_time),
            _ => {}
        }
    }
    if kind == "other" || skip(name) {
        return None; // cdir, pdir, links the server didn't resolve
    }
    Some(Raw { name: name.to_vec(), is_dir: kind == "dir", size, modified })
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// One LIST line, Unix or DOS style; None for "total 12" and lines it can't read.
pub fn list(line: &[u8]) -> Option<Raw> {
    let line = trim_end(line);
    unix(line).or_else(|| dos(line))
}

fn unix(line: &[u8]) -> Option<Raw> {
    let w = words(line);
    let perms = text(&line[w.first()?.0..w.first()?.1]);
    let kinds = "-dlcbpsDL";
    if perms.len() < 10 || !kinds.contains(perms.chars().next()?) {
        return None;
    }
    // the date is three words (month, day, time or year); the size is the word before
    let m = (2..w.len().saturating_sub(3)).find(|&i| {
        let word = text(&line[w[i].0..w[i].1]).to_ascii_lowercase();
        MONTHS.contains(&word.as_str()) && text(&line[w[i + 1].0..w[i + 1].1]).parse::<u32>().is_ok()
    })?;
    let size = text(&line[w[m - 1].0..w[m - 1].1]).parse().unwrap_or(0);
    let month = MONTHS.iter().position(|x| *x == text(&line[w[m].0..w[m].1]).to_ascii_lowercase())? as u32 + 1;
    let day: u32 = text(&line[w[m + 1].0..w[m + 1].1]).parse().ok()?;
    let when = text(&line[w[m + 2].0..w[m + 2].1]);
    let now = chrono::Local::now().naive_local();
    let modified = if let Some((h, min)) = when.split_once(':') {
        let (h, min): (u32, u32) = (h.parse().ok()?, min.parse().ok()?);
        // no year: this year, unless that is in the future
        let this = NaiveDate::from_ymd_opt(now.year(), month, day)?.and_hms_opt(h, min, 0)?;
        let dt = if this > now + chrono::Duration::days(1) { NaiveDate::from_ymd_opt(now.year() - 1, month, day)?.and_hms_opt(h, min, 0)? } else { this };
        local_time(dt)
    } else {
        local_time(NaiveDate::from_ymd_opt(when.parse().ok()?, month, day)?.and_hms_opt(0, 0, 0)?)
    };
    let mut name = rest_after(line, w[m + 2].1).to_vec();
    if perms.starts_with('l') {
        if let Some(i) = name.windows(4).position(|x| x == b" -> ") {
            name.truncate(i);
        }
    }
    if skip(&name) {
        return None;
    }
    Some(Raw { name, is_dir: perms.starts_with('d') || perms.starts_with('D'), size, modified })
}

fn dos(line: &[u8]) -> Option<Raw> {
    let w = words(line);
    if w.len() < 4 {
        return None;
    }
    let date = text(&line[w[0].0..w[0].1]);
    let time = text(&line[w[1].0..w[1].1]).to_ascii_uppercase();
    let parts: Vec<&str> = date.split(['-', '/', '.']).collect();
    if parts.len() != 3 || parts.iter().any(|p| p.parse::<u32>().is_err()) {
        return None;
    }
    let n: Vec<i32> = parts.iter().map(|p| p.parse().unwrap_or(0)).collect();
    let (y, mo, d) = if parts[0].len() == 4 { (n[0], n[1], n[2]) } else { (if n[2] < 100 { 2000 + n[2] } else { n[2] }, n[0], n[1]) };
    let pm = time.ends_with("PM");
    let clock = time.trim_end_matches("AM").trim_end_matches("PM");
    let (h, min) = clock.split_once(':')?;
    let (mut h, min): (u32, u32) = (h.parse().ok()?, min.get(..2)?.parse().ok()?);
    if pm && h < 12 {
        h += 12;
    } else if !pm && time.ends_with("AM") && h == 12 {
        h = 0;
    }
    let modified = NaiveDate::from_ymd_opt(y, mo as u32, d as u32).and_then(|dt| dt.and_hms_opt(h, min, 0)).and_then(local_time);
    let third = text(&line[w[2].0..w[2].1]);
    let is_dir = third.eq_ignore_ascii_case("<DIR>");
    let size = if is_dir { 0 } else { third.replace(',', "").parse().ok()? };
    let name = rest_after(line, w[2].1).to_vec();
    if skip(&name) {
        return None;
    }
    Some(Raw { name, is_dir, size, modified })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_lines() {
        let d = list(b"drwxr-xr-x    2 ftp      ftp          4096 Mar 05 12:00 \xEC\x82\xAC\xEC\xA7\x84 \xED\x8F\xB4\xEB\x8D\x94\r\n").unwrap();
        assert_eq!((String::from_utf8(d.name).unwrap().as_str(), d.is_dir), ("사진 폴더", true));
        let f = list(b"-rw-r--r--    1 ftp      ftp         12345 Jan 01  2025 report  2.pdf").unwrap();
        assert_eq!((f.name.as_slice(), f.is_dir, f.size), (&b"report  2.pdf"[..], false, 12345));
        assert!(f.modified.is_some());
        // no group column, and a link
        let l = list(b"lrwxrwxrwx 1 owner 7 Feb 10 09:15 latest -> releases/v2").unwrap();
        assert_eq!(l.name, b"latest");
        // names with brackets, ampersands and CP949 bytes stay as sent
        let cp = list(b"-rw-r--r-- 1 u g 3 Mar 05 2024 [\xBA\xB8\xB0\xED] & (1).txt").unwrap();
        assert_eq!(cp.name, b"[\xBA\xB8\xB0\xED] & (1).txt");
        assert!(list(b"total 12").is_none());
        assert!(list(b"drwxr-xr-x 2 u g 4096 Mar 05 12:00 .").is_none());
    }

    #[test]
    fn dos_lines() {
        let d = list(b"03-05-26  12:00PM       <DIR>          My Docs").unwrap();
        assert_eq!((d.name.as_slice(), d.is_dir), (&b"My Docs"[..], true));
        let f = list(b"2026-03-05  09:30       1,234,567 big file.zip").unwrap();
        assert_eq!((f.name.as_slice(), f.size, f.is_dir), (&b"big file.zip"[..], 1_234_567, false));
    }

    #[test]
    fn mlsd_lines() {
        let f = mlsd(b"type=file;size=10;modify=20260305120000; a b.txt\r\n").unwrap();
        assert_eq!((f.name.as_slice(), f.size, f.is_dir), (&b"a b.txt"[..], 10, false));
        assert!(mlsd(b"type=dir;modify=20260305120000; docs").unwrap().is_dir);
        assert!(mlsd(b"type=cdir; /pub").is_none() && mlsd(b"type=pdir; /").is_none());
    }
}
