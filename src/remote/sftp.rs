//! SFTP through `russh` (SSH) and `russh-sftp`, all Rust code (no C toolchain or OpenSSL),
//! on a small single-thread runtime owned by the connection's thread.
//!
//! The server's host key is checked against Ezplorer's own known_hosts file and, read only,
//! the person's `~/.ssh/known_hosts`. A key seen for the first time is shown with its SHA-256
//! fingerprint and trusted only if the person says so (then remembered in Ezplorer's file); a
//! key that differs from the recorded one stops the connection.

use super::{Client, HostKeyQuestion, Login, Progress, RemoteEntry, Secrets, Site, CANCELLED};
use async_trait::async_trait;
use russh::client;
use russh_keys::key::PublicKey;
use russh_sftp::client::SftpSession;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const CHUNK: usize = 64 * 1024;

/// Asks the person about a host key; true = trust it.
pub type AskHostKey = Arc<dyn Fn(HostKeyQuestion) -> bool + Send + Sync>;

/// Where Ezplorer keeps the host keys it was told to trust.
pub fn known_hosts_file() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("EZPLORER_KNOWN_HOSTS") {
        return Some(PathBuf::from(p));
    }
    Some(crate::platform::settings_path()?.parent()?.join("known_hosts"))
}

/// The person's own OpenSSH file, only read.
fn user_known_hosts() -> Option<PathBuf> {
    if std::env::var_os("EZPLORER_KNOWN_HOSTS").is_some() {
        return None; // tests keep to their own file
    }
    Some(PathBuf::from(std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?).join(".ssh").join("known_hosts"))
}

/// What the files say about a key.
#[derive(Debug, PartialEq)]
pub enum Known {
    Trusted,
    Unknown,
    Changed,
}

pub fn check_host(host: &str, port: u16, key: &PublicKey, files: &[PathBuf]) -> Known {
    let mut known = Known::Unknown;
    for file in files {
        match russh_keys::check_known_hosts_path(host, port, key, file) {
            Ok(true) => return Known::Trusted,
            Err(russh_keys::Error::KeyChanged { .. }) => known = Known::Changed,
            // a line this reader can't parse doesn't make a key trusted
            _ => {}
        }
    }
    known
}

struct Checker {
    host: String,
    port: u16,
    ask: AskHostKey,
    /// Why the key was refused, for the message.
    refused: Arc<Mutex<Option<String>>>,
}

#[async_trait]
impl client::Handler for Checker {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKey) -> Result<bool, Self::Error> {
        let own = known_hosts_file();
        let files: Vec<PathBuf> = own.iter().cloned().chain(user_known_hosts()).collect();
        let known = check_host(&self.host, self.port, key, &files);
        if known == Known::Trusted {
            return Ok(true);
        }
        let question = HostKeyQuestion {
            host: self.host.clone(),
            port: self.port,
            algorithm: key.name().to_string(),
            fingerprint: format!("SHA256:{}", key.fingerprint()),
            changed: known == Known::Changed,
        };
        let changed = question.changed;
        // the person answers in the window; this connection's thread waits meanwhile
        let trusted = (self.ask)(question);
        if !trusted {
            *self.refused.lock().unwrap() = Some(if changed {
                "서버의 호스트 키가 기록된 것과 달라 연결하지 않았습니다. 서버를 다시 설치했거나, 누군가 중간에서 가로채고 있을 수 있습니다.".to_string()
            } else {
                "호스트 키를 신뢰하지 않아 연결하지 않았습니다.".to_string()
            });
            return Ok(false);
        }
        if let Some(own) = own {
            let _ = russh_keys::learn_known_hosts_path(&self.host, self.port, key, own);
        }
        Ok(true)
    }
}

pub struct SftpClient {
    runtime: tokio::runtime::Runtime,
    session: client::Handle<Checker>,
    sftp: SftpSession,
}

/// Connects, checks the host key, logs in and opens the SFTP channel.
pub fn connect(site: &Site, secrets: &Secrets, ask: AskHostKey) -> Result<SftpClient, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("연결을 준비하지 못했습니다: {e}"))?;
    let refused = Arc::new(Mutex::new(None));
    let checker = Checker { host: site.host.trim().to_string(), port: site.port, ask, refused: refused.clone() };
    // the key file is read first, so a wrong passphrase is told before anything is sent
    let key = match site.login {
        Login::KeyFile => Some(Arc::new(load_key(Path::new(site.key_file.trim()), secrets.passphrase.as_deref())?)),
        _ => None,
    };
    let (session, sftp) = runtime.block_on(async {
        let config = client::Config {
            inactivity_timeout: None,
            keepalive_interval: Some(Duration::from_secs(30)),
            ..Default::default()
        };
        let addr = (site.host.trim().to_string(), site.port);
        let connected = tokio::time::timeout(CONNECT_TIMEOUT, client::connect(Arc::new(config), addr, checker)).await;
        let mut session = match connected {
            Err(_) => return Err("서버가 응답하지 않습니다.".to_string()),
            Ok(Err(e)) => {
                return Err(refused.lock().unwrap().take().unwrap_or_else(|| connect_words(&e)));
            }
            Ok(Ok(s)) => s,
        };
        let user = site.user.trim().to_string();
        let ok = match &key {
            Some(key) => session.authenticate_publickey(user, key.clone()).await,
            None => session.authenticate_password(user, secrets.password.clone().unwrap_or_default()).await,
        }
        .map_err(|e| connect_words(&e))?;
        if !ok {
            return Err(match site.login {
                Login::KeyFile => "서버가 이 개인 키를 받지 않았습니다. 사용자 이름과 키 파일을 확인하세요.".to_string(),
                _ => "사용자 이름이나 비밀번호가 맞지 않습니다.".to_string(),
            });
        }
        let channel = session.channel_open_session().await.map_err(|e| connect_words(&e))?;
        channel.request_subsystem(true, "sftp").await.map_err(|e| connect_words(&e))?;
        let sftp = SftpSession::new(channel.into_stream()).await.map_err(|e| format!("이 서버는 SFTP를 지원하지 않습니다: {e}"))?;
        Ok((session, sftp))
    })?;
    Ok(SftpClient { runtime, session, sftp })
}

/// An SSH private key file, with its passphrase when it has one.
pub fn load_key(path: &Path, passphrase: Option<&str>) -> Result<russh_keys::key::KeyPair, String> {
    let passphrase = passphrase.filter(|p| !p.is_empty());
    russh_keys::load_secret_key(path, passphrase).map_err(|e| match e {
        russh_keys::Error::KeyIsEncrypted => "이 개인 키에는 암호(passphrase)가 걸려 있습니다. 암호를 입력하세요.".to_string(),
        russh_keys::Error::IO(io) => format!("개인 키 파일을 읽을 수 없습니다: {io}"),
        russh_keys::Error::UnsupportedKeyType { .. } => "지원하지 않는 종류의 개인 키입니다 (ed25519, RSA, ECDSA를 지원합니다).".to_string(),
        other if passphrase.is_some() => format!("개인 키를 열 수 없습니다. 암호(passphrase)가 맞는지 확인하세요. ({other})"),
        other => format!("개인 키를 열 수 없습니다: {other}"),
    })
}

fn connect_words(e: &russh::Error) -> String {
    match e {
        russh::Error::IO(io) => match io.kind() {
            std::io::ErrorKind::ConnectionRefused => "서버가 연결을 거부했습니다. 주소와 포트를 확인하세요.".to_string(),
            std::io::ErrorKind::TimedOut => "서버가 응답하지 않습니다.".to_string(),
            _ => format!("연결에 문제가 있습니다: {io}"),
        },
        russh::Error::UnknownKey => "호스트 키를 신뢰하지 않아 연결하지 않았습니다.".to_string(),
        other => format!("SSH 연결에 실패했습니다: {other}"),
    }
}

fn sftp_words(e: russh_sftp::client::error::Error) -> String {
    let text = e.to_string();
    if text.contains("No such file") || text.contains("NoSuchFile") {
        "파일이나 폴더가 없습니다.".to_string()
    } else if text.contains("Permission denied") || text.contains("PermissionDenied") {
        "권한이 없습니다.".to_string()
    } else {
        format!("서버가 요청을 거절했습니다: {text}")
    }
}

impl Client for SftpClient {
    fn home(&mut self) -> Result<String, String> {
        self.runtime.block_on(self.sftp.canonicalize(".")).map_err(sftp_words)
    }

    fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, String> {
        let read = self.runtime.block_on(self.sftp.read_dir(dir)).map_err(sftp_words)?;
        Ok(read
            .filter(|e| e.file_name() != "." && e.file_name() != "..")
            .map(|e| {
                let meta = e.metadata();
                RemoteEntry { name: e.file_name(), is_dir: meta.is_dir(), size: meta.len(), modified: meta.modified().ok() }
            })
            .collect())
    }

    fn download(&mut self, remote: &str, local: &Path, progress: Progress) -> Result<(), String> {
        let sftp = &self.sftp;
        let result = self.runtime.block_on(async {
            let mut file = sftp.open(remote).await.map_err(sftp_words)?;
            let mut out = std::fs::File::create(local).map_err(|e| crate::fsops::friendly_error(&e))?;
            let mut buf = vec![0u8; CHUNK];
            let mut done = 0u64;
            loop {
                let n = file.read(&mut buf).await.map_err(|e| format!("전송 중에 끊어졌습니다: {e}"))?;
                if n == 0 {
                    break;
                }
                std::io::Write::write_all(&mut out, &buf[..n]).map_err(|e| crate::fsops::friendly_error(&e))?;
                done += n as u64;
                if !progress(done) {
                    return Err(CANCELLED.to_string());
                }
            }
            Ok(())
        });
        if result.is_err() {
            let _ = std::fs::remove_file(local);
        }
        result
    }

    fn upload(&mut self, local: &Path, remote: &str, progress: Progress) -> Result<(), String> {
        let sftp = &self.sftp;
        let result = self.runtime.block_on(async {
            let mut input = std::fs::File::open(local).map_err(|e| crate::fsops::friendly_error(&e))?;
            let mut file = sftp.create(remote).await.map_err(sftp_words)?;
            let mut buf = vec![0u8; CHUNK];
            let mut done = 0u64;
            loop {
                let n = std::io::Read::read(&mut input, &mut buf).map_err(|e| crate::fsops::friendly_error(&e))?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n]).await.map_err(|e| format!("전송 중에 끊어졌습니다: {e}"))?;
                done += n as u64;
                if !progress(done) {
                    let _ = file.shutdown().await;
                    return Err(CANCELLED.to_string());
                }
            }
            file.shutdown().await.map_err(|e| format!("전송 중에 끊어졌습니다: {e}"))
        });
        if result.is_err() {
            let _ = self.runtime.block_on(self.sftp.remove_file(remote));
        }
        result
    }

    fn mkdir(&mut self, dir: &str) -> Result<(), String> {
        self.runtime.block_on(self.sftp.create_dir(dir)).map_err(sftp_words)
    }

    fn remove_file(&mut self, path: &str) -> Result<(), String> {
        self.runtime.block_on(self.sftp.remove_file(path)).map_err(sftp_words)
    }

    fn remove_dir(&mut self, path: &str) -> Result<(), String> {
        self.runtime.block_on(self.sftp.remove_dir(path)).map_err(sftp_words)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        self.runtime.block_on(self.sftp.rename(from, to)).map_err(sftp_words)
    }

    fn close(&mut self) {
        let _ = self.runtime.block_on(self.sftp.close());
        let _ = self.runtime.block_on(self.session.disconnect(russh::Disconnect::ByApplication, "", ""));
    }
}
