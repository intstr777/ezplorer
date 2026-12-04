//! Filenames on an FTP server are bytes: UTF-8 on modern servers, CP949 / EUC-KR or Shift-JIS
//! on old ones. Names are shown decoded, and every name the server listed keeps the exact bytes
//! it was sent with, so a name that doesn't decode cleanly can still be opened, renamed or
//! deleted. New names (uploads, new folders, renames) are written in the server's encoding.

use crate::remote::{join, name_of, normal, parent_path, NameEncoding};
use encoding_rs::{Encoding, EUC_KR, SHIFT_JIS, UTF_8};
use std::collections::HashMap;

pub struct Codec {
    setting: NameEncoding,
    /// The server said it uses UTF-8 (FEAT lists UTF8, and OPTS UTF8 ON was sent).
    pub server_utf8: bool,
    /// With Auto: a listed name wasn't UTF-8, so the server is taken to use CP949.
    legacy_seen: bool,
    /// Shown path -> the bytes the server knows it by.
    raw: HashMap<String, Vec<u8>>,
}

impl Codec {
    pub fn new(setting: NameEncoding) -> Self {
        Self { setting, server_utf8: false, legacy_seen: false, raw: HashMap::new() }
    }

    /// CP949 and EUC-KR are both read as Windows' code page 949 (a superset of EUC-KR), which
    /// is what Korean servers actually send.
    fn fixed(&self) -> Option<&'static Encoding> {
        match self.setting {
            NameEncoding::Auto => None,
            NameEncoding::Utf8 => Some(UTF_8),
            NameEncoding::Cp949 | NameEncoding::EucKr => Some(EUC_KR),
            NameEncoding::ShiftJis => Some(SHIFT_JIS),
        }
    }

    /// The encoding new names are written in.
    fn writing(&self) -> &'static Encoding {
        match self.fixed() {
            Some(e) => e,
            None if !self.server_utf8 && self.legacy_seen => EUC_KR,
            None => UTF_8,
        }
    }

    /// For the log.
    pub fn describe(&self) -> String {
        match self.setting {
            NameEncoding::Auto if self.server_utf8 => "자동 → UTF-8 (서버가 UTF8을 지원)".to_string(),
            NameEncoding::Auto => "자동 (UTF-8로 읽히지 않는 이름은 CP949)".to_string(),
            other => other.label().to_string(),
        }
    }

    pub fn decode(&mut self, bytes: &[u8]) -> String {
        if let Some(enc) = self.fixed() {
            return enc.decode_without_bom_handling(bytes).0.into_owned();
        }
        match std::str::from_utf8(bytes) {
            Ok(s) => s.to_string(),
            Err(_) if self.server_utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Err(_) => {
                self.legacy_seen = true;
                EUC_KR.decode_without_bom_handling(bytes).0.into_owned()
            }
        }
    }

    pub fn encode(&self, name: &str) -> Result<Vec<u8>, String> {
        let enc = self.writing();
        if enc == UTF_8 {
            return Ok(name.as_bytes().to_vec());
        }
        let (bytes, _, unmappable) = enc.encode(name);
        if unmappable {
            return Err(format!("'{name}'에는 서버의 인코딩({})으로 나타낼 수 없는 글자가 있습니다. 이름을 바꾸거나 인코딩 설정을 확인하세요.", enc.name()));
        }
        Ok(bytes.into_owned())
    }

    /// Keeps the bytes a listed item was sent with.
    pub fn remember(&mut self, shown: &str, raw: Vec<u8>) {
        self.raw.insert(normal(shown), raw);
    }

    /// The bytes to send for a shown path: listed names keep their own bytes, the rest is
    /// written in the server's encoding.
    pub fn path(&self, shown: &str) -> Result<Vec<u8>, String> {
        let shown = normal(shown);
        let bytes = match (self.raw.get(&shown), parent_path(&shown)) {
            (Some(raw), _) => raw.clone(),
            (None, None) => b"/".to_vec(),
            (None, Some(parent)) => {
                let mut base = self.path(&parent)?;
                if base.last() != Some(&b'/') {
                    base.push(b'/');
                }
                base.extend(self.encode(&name_of(&shown))?);
                base
            }
        };
        if bytes.iter().any(|b| *b == b'\r' || *b == b'\n') {
            return Err("이름에 줄바꿈 문자가 있어 FTP 명령으로 보낼 수 없습니다.".to_string());
        }
        Ok(bytes)
    }

    /// The full path's bytes of an item listed in `dir` (whose own bytes are `dir_raw`).
    pub fn child(&mut self, dir: &str, dir_raw: &[u8], raw_name: &[u8]) -> String {
        let name = self.decode(raw_name);
        let mut raw = dir_raw.to_vec();
        if raw.last() != Some(&b'/') {
            raw.push(b'/');
        }
        raw.extend_from_slice(raw_name);
        self.remember(&join(dir, &name), raw);
        name
    }
}

/// Bytes as text for the log and messages (UTF-8, else CP949).
pub fn readable(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => EUC_KR.decode_without_bom_handling(bytes).0.into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_both_ways() {
        let cp949 = EUC_KR.encode("보고서.txt").0.into_owned();
        let mut auto = Codec::new(NameEncoding::Auto);
        assert_eq!(auto.decode("보고서.txt".as_bytes()), "보고서.txt");
        assert_eq!(auto.encode("새 폴더").unwrap(), "새 폴더".as_bytes(), "UTF-8 until a CP949 name is seen");
        assert_eq!(auto.decode(&cp949), "보고서.txt", "not UTF-8: CP949");
        assert_eq!(auto.encode("보고서.txt").unwrap(), cp949, "then new names are written in CP949");
        let mut fixed = Codec::new(NameEncoding::Cp949);
        assert_eq!(fixed.decode(&cp949), "보고서.txt");
        let sjis = SHIFT_JIS.encode("テスト.txt").0.into_owned();
        assert_eq!(Codec::new(NameEncoding::ShiftJis).decode(&sjis), "テスト.txt");
        assert!(Codec::new(NameEncoding::Cp949).encode("😀").is_err(), "a character CP949 doesn't have is refused, not mangled");
    }

    #[test]
    fn listed_names_keep_their_bytes() {
        let mut c = Codec::new(NameEncoding::Auto);
        let odd = vec![0xFF, 0xFE, b'a'];
        let shown = c.child("/pub", b"/pub", &odd);
        assert!(shown.ends_with('a'));
        let mut expected = b"/pub/".to_vec();
        expected.extend(&odd);
        assert_eq!(c.path(&format!("/pub/{shown}")).unwrap(), expected, "the server's own bytes, not a re-encoding");
        // a new name inside a listed folder: its bytes, then the encoded name
        let folder = c.child("/", b"/", &EUC_KR.encode("자료").0);
        let mut inside = b"/".to_vec();
        inside.extend(EUC_KR.encode("자료").0.iter());
        inside.extend(b"/");
        inside.extend(EUC_KR.encode("새 파일.txt").0.iter());
        assert_eq!(c.path(&format!("/{folder}/새 파일.txt")).unwrap(), inside);
        assert!(c.path("/a\r\nDELE b").is_err(), "no command can be smuggled in a name");
    }
}
