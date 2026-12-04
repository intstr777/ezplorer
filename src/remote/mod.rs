//! FTP, FTPS and SFTP sites, kept apart from the window: each protocol has its own module
//! (`ftp`, `sftp`) behind the same blocking `Client` trait, `vault` keeps passwords in the
//! operating system's own credential store, and `worker` runs every connection on a thread of
//! its own so the window never waits for the network. The window's side is `remote_ui.rs`.
//!
//! A place on a site is shown in a pane as `remote://<site id>/<path>`.
//! See MECHANICS.md, "FTP, FTPS and SFTP".

pub mod ftp;
pub mod log;
pub mod ops;
pub mod sftp;
#[cfg(test)]
#[path = "tests.rs"]
mod client_tests;
#[cfg(test)]
pub(crate) mod testserver;
pub mod vault;
pub mod worker;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Protocol {
    Ftp,
    /// FTP with TLS (explicit, AUTH TLS), the server's certificate checked by the OS.
    Ftps,
    Sftp,
}

impl Protocol {
    pub const ALL: [Protocol; 3] = [Protocol::Ftp, Protocol::Ftps, Protocol::Sftp];

    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Ftp | Protocol::Ftps => 21,
            Protocol::Sftp => 22,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Protocol::Ftp => "FTP",
            Protocol::Ftps => "FTPS (FTP + TLS)",
            Protocol::Sftp => "SFTP (SSH)",
        }
    }

    /// The ways to log in this protocol offers, the default (password) first.
    pub fn logins(self) -> &'static [Login] {
        match self {
            Protocol::Ftp | Protocol::Ftps => &[Login::Password, Login::Anonymous],
            Protocol::Sftp => &[Login::Password, Login::KeyFile],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Login {
    Password,
    /// FTP / FTPS: user "anonymous".
    Anonymous,
    /// SFTP: an SSH private key file, maybe with a passphrase.
    KeyFile,
}

impl Login {
    pub fn label(self) -> &'static str {
        match self {
            Login::Password => "비밀번호",
            Login::Anonymous => "익명",
            Login::KeyFile => "SSH 개인 키 파일",
        }
    }
}

/// How an FTP data connection (listings and transfers) is made.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
pub enum DataMode {
    /// Tries PASV, EPSV, PORT, EPRT in turn (EPSV, EPRT over IPv6), the last that worked first.
    #[default]
    Auto,
    /// PASV: the client connects to an address the server gives.
    Passive,
    /// EPSV: the client connects to a port the server gives, on the server's own address.
    ExtendedPassive,
    /// PORT: the server connects back to a port this PC opens (IPv4).
    Active,
    /// EPRT: the same, for IPv4 or IPv6.
    ExtendedActive,
}

impl DataMode {
    pub const ALL: [DataMode; 5] = [DataMode::Auto, DataMode::Passive, DataMode::ExtendedPassive, DataMode::Active, DataMode::ExtendedActive];

    pub fn label(self) -> &'static str {
        match self {
            DataMode::Auto => "자동 (Auto)",
            DataMode::Passive => "Passive (PASV)",
            DataMode::ExtendedPassive => "Extended Passive (EPSV)",
            DataMode::Active => "Active (PORT)",
            DataMode::ExtendedActive => "Extended Active (EPRT)",
        }
    }

    /// The FTP command that sets it up.
    pub fn command(self) -> &'static str {
        match self {
            DataMode::Auto => "",
            DataMode::Passive => "PASV",
            DataMode::ExtendedPassive => "EPSV",
            DataMode::Active => "PORT",
            DataMode::ExtendedActive => "EPRT",
        }
    }
}

/// How an FTP server's filenames are written.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
pub enum NameEncoding {
    /// UTF-8 when the server says so (FEAT UTF8) or the bytes are valid UTF-8, else CP949.
    #[default]
    Auto,
    Utf8,
    Cp949,
    EucKr,
    ShiftJis,
}

impl NameEncoding {
    pub const ALL: [NameEncoding; 5] = [NameEncoding::Auto, NameEncoding::Utf8, NameEncoding::Cp949, NameEncoding::EucKr, NameEncoding::ShiftJis];

    pub fn label(self) -> &'static str {
        match self {
            NameEncoding::Auto => "자동 (Auto)",
            NameEncoding::Utf8 => "UTF-8",
            NameEncoding::Cp949 => "CP949",
            NameEncoding::EucKr => "EUC-KR",
            NameEncoding::ShiftJis => "Shift-JIS",
        }
    }
}

/// A saved site. Passwords and passphrases are never here: they live in the OS store.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Site {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub login: Login,
    pub key_file: String,
    /// Keep the password (or passphrase) in the OS credential store.
    pub remember: bool,
    /// Folder to open first; empty = the login folder.
    pub start_dir: String,
    /// FTP / FTPS: the data connection mode, and the filename encoding.
    pub ftp_mode: DataMode,
    pub ftp_encoding: NameEncoding,
    /// FTP / FTPS with Auto: the mode that worked last time, tried first next time.
    pub ftp_learned: Option<DataMode>,
}

impl Default for Site {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            protocol: Protocol::Sftp,
            host: String::new(),
            port: Protocol::Sftp.default_port(),
            user: String::new(),
            login: Login::Password,
            key_file: String::new(),
            remember: false,
            start_dir: String::new(),
            ftp_mode: DataMode::Auto,
            ftp_encoding: NameEncoding::Auto,
            ftp_learned: None,
        }
    }
}

impl Site {
    /// A login this protocol doesn't have becomes the default (password).
    pub fn fix_login(&mut self) {
        if !self.protocol.logins().contains(&self.login) {
            self.login = Login::Password;
        }
    }

    /// Changes the protocol; a port left at the old protocol's default follows the new one.
    pub fn set_protocol(&mut self, protocol: Protocol) {
        if self.port == self.protocol.default_port() || self.port == 0 {
            self.port = protocol.default_port();
        }
        self.protocol = protocol;
        self.fix_login();
    }

    pub fn title(&self) -> String {
        if !self.name.trim().is_empty() {
            return self.name.trim().to_string();
        }
        match (self.login, self.user.trim()) {
            (Login::Anonymous, _) | (_, "") => self.host.clone(),
            (_, user) => format!("{user}@{}", self.host),
        }
    }

    /// What is missing before a connection can be tried.
    pub fn problem(&self) -> Option<&'static str> {
        if self.host.trim().is_empty() {
            return Some("서버 주소를 입력하세요.");
        }
        if self.port == 0 {
            return Some("포트를 입력하세요.");
        }
        if self.login != Login::Anonymous && self.user.trim().is_empty() {
            return Some("사용자 이름을 입력하세요.");
        }
        if self.login == Login::KeyFile && self.key_file.trim().is_empty() {
            return Some("SSH 개인 키 파일을 고르세요.");
        }
        None
    }


    pub fn new_id() -> String {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        format!("s{:x}", nanos)
    }
}

/// What was typed for one connection.
#[derive(Clone, Default)]
pub struct Secrets {
    pub password: Option<String>,
    pub passphrase: Option<String>,
}

/// One item of a remote folder.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// Told the bytes done so far; returning false cancels the transfer.
pub type Progress<'a> = &'a mut dyn FnMut(u64) -> bool;

/// What every protocol offers. Blocking: it runs on its connection's own thread.
pub trait Client: Send {
    /// The folder the login starts in.
    fn home(&mut self) -> Result<String, String>;
    fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, String>;
    fn download(&mut self, remote: &str, local: &Path, progress: Progress) -> Result<(), String>;
    fn upload(&mut self, local: &Path, remote: &str, progress: Progress) -> Result<(), String>;
    fn mkdir(&mut self, dir: &str) -> Result<(), String>;
    fn remove_file(&mut self, path: &str) -> Result<(), String>;
    fn remove_dir(&mut self, path: &str) -> Result<(), String>;
    fn rename(&mut self, from: &str, to: &str) -> Result<(), String>;
    fn close(&mut self) {}
    /// FTP with Auto: a data mode that just proved itself, to remember for the site.
    fn take_learned(&mut self) -> Option<DataMode> {
        None
    }
}

/// A server's SSH host key, asked about before it is trusted.
#[derive(Clone, Debug)]
pub struct HostKeyQuestion {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint: String,
    /// The key differs from the one recorded: someone may be in between.
    pub changed: bool,
}

pub const CANCELLED: &str = "취소했습니다.";

// ---------- places in a pane ----------

pub const SCHEME: &str = "remote://";

pub fn is_remote(p: &Path) -> bool {
    p.to_string_lossy().starts_with(SCHEME)
}

/// `remote://<site>/<path>` for a pane.
pub fn place(site: &str, path: &str) -> PathBuf {
    PathBuf::from(format!("{SCHEME}{site}{}", normal(path)))
}

/// (site id, `/path`) of a pane's place.
pub fn split(p: &Path) -> Option<(String, String)> {
    let s = p.to_string_lossy().replace('\\', "/");
    let rest = s.strip_prefix(SCHEME)?;
    let (site, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    (!site.is_empty()).then(|| (site.to_string(), normal(path)))
}

/// `/a/b` with single slashes and no trailing one (root stays `/`).
pub fn normal(path: &str) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty() && *s != ".").collect();
    format!("/{}", parts.join("/"))
}

pub fn join(dir: &str, name: &str) -> String {
    normal(&format!("{dir}/{name}"))
}

/// The folder above (None at `/`).
pub fn parent_path(path: &str) -> Option<String> {
    let path = normal(path);
    if path == "/" {
        return None;
    }
    Some(match path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => path[..i].to_string(),
    })
}

pub fn parent(p: &Path) -> Option<PathBuf> {
    let (site, path) = split(p)?;
    parent_path(&path).map(|up| place(&site, &up))
}

pub fn name_of(path: &str) -> String {
    normal(path).rsplit('/').next().unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places() {
        let p = place("s1", "/home/me/docs");
        assert!(is_remote(&p) && !is_remote(Path::new(r"C:\x")));
        assert_eq!(split(&p), Some(("s1".to_string(), "/home/me/docs".to_string())));
        // Windows' own join puts a backslash in: still the same place
        assert_eq!(split(&p.join("a.txt")), Some(("s1".to_string(), "/home/me/docs/a.txt".to_string())));
        assert_eq!(parent(&p), Some(place("s1", "/home/me")));
        assert_eq!(parent(&place("s1", "/home")), Some(place("s1", "/")));
        assert_eq!(parent(&place("s1", "/")), None);
        assert_eq!(split(Path::new("remote://s1")), Some(("s1".to_string(), "/".to_string())));
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(join("/x/", "b c"), "/x/b c");
        assert_eq!(name_of("/x/y.txt"), "y.txt");
        assert_eq!(normal("x//y/./"), "/x/y");
    }

    #[test]
    fn protocols_and_logins() {
        let mut s = Site::default();
        assert_eq!((s.protocol, s.port, s.login), (Protocol::Sftp, 22, Login::Password));
        s.login = Login::KeyFile;
        s.set_protocol(Protocol::Ftp);
        assert_eq!((s.port, s.login), (21, Login::Password), "FTP has no key files; the port followed");
        s.port = 2121;
        s.set_protocol(Protocol::Ftps);
        assert_eq!(s.port, 2121, "a port set by hand stays");
        assert_eq!(Protocol::Ftps.logins(), [Login::Password, Login::Anonymous]);
        assert_eq!(Protocol::Sftp.logins(), [Login::Password, Login::KeyFile]);
        s.host = "ftp.example.com".into();
        assert_eq!(s.problem(), Some("사용자 이름을 입력하세요."));
        s.login = Login::Anonymous;
        assert_eq!(s.problem(), None);
        assert_eq!(s.title(), "ftp.example.com");
    }
}
