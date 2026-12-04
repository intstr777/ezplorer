//! FTP and FTPS: Ezplorer's own client (no FTP library), so every server can be met where it
//! is. Separate from SFTP (`remote/sftp.rs`); both sit behind the same `Client` trait.
//!
//! - Data connections in five modes (`DataMode`): PASV, EPSV, PORT, EPRT, or Auto, which tries
//!   PASV, EPSV, PORT, EPRT in turn on IPv4 (EPSV, EPRT on IPv6), the mode that worked last time
//!   first. A server that drops the connection over a mode (DaFTP closes it on EPSV) is
//!   connected to and logged in again before the next mode is tried.
//! - Filenames keep the bytes the server sent (`names.rs`); UTF-8, CP949 / EUC-KR or Shift-JIS,
//!   Auto by FEAT UTF8 (with `OPTS UTF8 ON`), else UTF-8 or CP949 by what the bytes are.
//! - Listings by MLSD when the server has it, else LIST (Unix and DOS styles), else NLST.
//! - FTPS is explicit TLS (AUTH TLS, PBSZ 0, PROT P) through the OS's TLS, certificate checked.
//! - A reading command (CWD, PWD, LIST, RETR) is sent again once after a reconnection; a
//!   change (STOR, DELE, RNFR/RNTO, MKD, RMD) never is, as it may already have happened.
//! - Everything sent and received goes to the site's log (`remote/log.rs`), passwords as ****.

mod control;
mod data;
mod listing;
mod names;

use control::{Control, FtpErr, Reply};
use data::DataIo;
use names::Codec;
use crate::remote::{log, normal, Client, DataMode, Login, Progress, Protocol, RemoteEntry, Secrets, Site};
use std::io::{Read, Write};
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the server gets to connect back in PORT / EPRT mode.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(20);
const CHUNK: usize = 64 * 1024;
/// Folders probed one by one when only NLST works.
const NLST_PROBES: usize = 300;

#[derive(Default, Debug)]
struct Features {
    utf8: bool,
    mlsd: bool,
}

pub struct FtpClient {
    site: Site,
    secrets: Secrets,
    cancel: Arc<AtomicBool>,
    ctrl: Option<Control>,
    tls: Option<native_tls::TlsConnector>,
    codec: Codec,
    features: Features,
    /// The mode that worked in this session.
    settled: Option<DataMode>,
    /// A newly proved mode, for the site's settings.
    learned: Option<DataMode>,
    mlsd_off: bool,
    accept_wait: Duration,
}

fn cat(verb: &[u8], arg: &[u8]) -> Vec<u8> {
    let mut v = verb.to_vec();
    v.extend_from_slice(arg);
    v
}

/// Connects and logs in; `cancel` stops it between steps.
pub fn connect(site: &Site, secrets: &Secrets, cancel: Arc<AtomicBool>) -> Result<FtpClient, String> {
    let tls = match site.protocol {
        Protocol::Ftps => Some(native_tls::TlsConnector::new().map_err(|e| format!("TLS를 준비하지 못했습니다: {e}"))?),
        _ => None,
    };
    let mut client = FtpClient {
        site: site.clone(),
        secrets: secrets.clone(),
        cancel,
        ctrl: None,
        tls,
        codec: Codec::new(site.ftp_encoding),
        features: Features::default(),
        settled: None,
        learned: None,
        mlsd_off: false,
        accept_wait: ACCEPT_TIMEOUT,
    };
    log::add(&site.id, format!("── {} {}:{} 접속 시작 ({}) ──", site.protocol.label(), site.host.trim(), site.port, site.title()));
    match client.open() {
        Ok(()) => Ok(client),
        Err(e) => {
            log::add(&site.id, format!("연결 실패: {}", e.message()));
            Err(e.message())
        }
    }
}

impl FtpClient {
    fn log(&self, line: impl AsRef<str>) {
        log::add(&self.site.id, line);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn set_accept_wait(&mut self, wait: Duration) {
        self.accept_wait = wait;
    }

    fn ctrl(&mut self) -> Result<&mut Control, FtpErr> {
        self.ctrl.as_mut().ok_or_else(|| FtpErr::Closed { during: "연결".into() })
    }

    fn mode_text(&self) -> String {
        match (self.site.ftp_mode, self.site.ftp_learned) {
            (DataMode::Auto, Some(m)) => format!("자동 (지난번 성공한 {} 먼저)", m.label()),
            (DataMode::Auto, None) => "자동".to_string(),
            (m, _) => m.label().to_string(),
        }
    }

    /// Connects, logs in and sets the session up (FEAT, UTF-8, binary, FTPS protection).
    fn open(&mut self) -> Result<(), FtpErr> {
        if let Some(old) = self.ctrl.take() {
            old.shutdown();
        }
        let host = self.site.host.trim().to_string();
        let addr: SocketAddr = (host.as_str(), self.site.port)
            .to_socket_addrs()
            .map_err(|e| FtpErr::Text(format!("서버 주소를 찾을 수 없습니다: {host} ({e})")))?
            .next()
            .ok_or_else(|| FtpErr::Text(format!("서버 주소를 찾을 수 없습니다: {host}")))?;
        if self.cancelled() {
            return Err(FtpErr::Cancelled);
        }
        let (mut ctrl, _) = Control::connect(&self.site.id, addr, CONNECT_TIMEOUT, REPLY_TIMEOUT)?;
        if let Some(tls) = &self.tls {
            let r = ctrl.cmd_str("AUTH TLS")?;
            if r.code != 234 {
                return Err(FtpErr::Text("이 서버는 FTPS(TLS)를 지원하지 않습니다. 프로토콜을 FTP로 바꿔 보세요.".into()));
            }
            ctrl = ctrl.upgrade(tls, &host)?;
        }
        if self.cancelled() {
            return Err(FtpErr::Cancelled);
        }
        let (user, password) = match self.site.login {
            Login::Anonymous => ("anonymous".to_string(), "anonymous@".to_string()),
            _ => (self.site.user.trim().to_string(), self.secrets.password.clone().unwrap_or_default()),
        };
        let shown_user = format!("USER {user}");
        let mut r = ctrl.cmd(shown_user.as_bytes(), &shown_user)?;
        if r.code == 331 || r.code == 332 {
            r = ctrl.cmd(format!("PASS {password}").as_bytes(), "PASS ****")?;
        }
        if r.code != 230 && r.code != 202 {
            ctrl.log("로그인 실패");
            return Err(match self.site.login {
                Login::Anonymous => FtpErr::Text("이 서버는 익명 로그인을 받지 않습니다.".into()),
                _ if r.code == 530 => FtpErr::Text("사용자 이름이나 비밀번호가 맞지 않습니다.".into()),
                _ => FtpErr::Refused { during: "로그인".into(), reply: r },
            });
        }
        ctrl.log("로그인 성공");
        // what the server has; an old one without FEAT gets the basics
        let r = ctrl.cmd_str("FEAT")?;
        self.features = if r.code == 211 {
            let text = names::readable(&r.text).to_ascii_uppercase();
            let has = |f: &str| text.lines().any(|l| l.trim_start().starts_with(f));
            Features { utf8: has("UTF8"), mlsd: has("MLST") }
        } else {
            ctrl.log("FEAT를 지원하지 않는 서버: 기본 명령만 사용");
            Features::default()
        };
        self.codec.server_utf8 = false;
        let wants_utf8 = matches!(self.site.ftp_encoding, crate::remote::NameEncoding::Auto | crate::remote::NameEncoding::Utf8);
        if wants_utf8 && self.features.utf8 {
            let r = ctrl.cmd_str("OPTS UTF8 ON")?;
            self.codec.server_utf8 = r.code < 400;
        } else if self.site.ftp_encoding == crate::remote::NameEncoding::Utf8 {
            // asked for by the person: told to the server even when it doesn't list it
            let _ = ctrl.cmd_str("OPTS UTF8 ON")?;
        }
        ctrl.log(format!("파일 이름 인코딩: {}", self.codec.describe()));
        let r = ctrl.cmd_str("TYPE I")?;
        if !r.positive() {
            return Err(FtpErr::Refused { during: "TYPE I".into(), reply: r });
        }
        if self.tls.is_some() {
            let _ = ctrl.cmd_str("PBSZ 0")?;
            let r = ctrl.cmd_str("PROT P")?;
            if !r.positive() {
                return Err(FtpErr::Text("서버가 데이터 연결 암호화(PROT P)를 거절했습니다.".into()));
            }
        }
        ctrl.log(format!("데이터 연결 모드: {}", self.mode_text()));
        self.ctrl = Some(ctrl);
        Ok(())
    }

    fn reopen(&mut self, why: &str) -> Result<(), FtpErr> {
        self.log(format!("재접속: {why}"));
        let result = self.open();
        match &result {
            Ok(()) => self.log("재접속·재로그인 성공"),
            Err(e) => self.log(format!("재접속 실패: {}", e.message())),
        }
        result
    }

    /// A session that broke is opened again before the next request (nothing is resent).
    fn ensure(&mut self) -> Result<(), FtpErr> {
        if self.ctrl.is_none() {
            self.reopen("이전 연결이 끊어져 있음")?;
        }
        Ok(())
    }

    /// The control connection can't be trusted any more: closed, opened again when needed.
    fn drop_session(&mut self) {
        if let Some(c) = self.ctrl.take() {
            c.shutdown();
        }
    }

    /// A command without data. A reading one is sent again once after a reconnection; a
    /// change never is (it may have happened before the connection broke).
    fn simple(&mut self, line: Vec<u8>, shown: String, reading: bool) -> Result<Reply, FtpErr> {
        self.ensure()?;
        match self.ctrl()?.cmd(&line, &shown) {
            Ok(r) => Ok(r),
            Err(e) if e.dropped() => {
                self.drop_session();
                if reading {
                    self.reopen(&format!("'{shown}' 중에 연결이 끊김"))?;
                    self.ctrl()?.cmd(&line, &shown)
                } else {
                    self.log(format!("'{shown}'는 변경 작업이라 다시 보내지 않음"));
                    Err(FtpErr::Text(format!("{} 작업이 끝났는지 알 수 없어 다시 시도하지 않았습니다. 목록을 새로 고쳐 확인하세요.", e.message())))
                }
            }
            Err(e) => Err(e),
        }
    }

    /// The modes to try, in order.
    fn candidates(&self) -> Vec<DataMode> {
        if let Some(m) = self.settled {
            return vec![m];
        }
        if self.site.ftp_mode != DataMode::Auto {
            return vec![self.site.ftp_mode];
        }
        let ipv6 = self.ctrl.as_ref().is_some_and(|c| c.peer.is_ipv6());
        let order: &[DataMode] = if ipv6 {
            &[DataMode::ExtendedPassive, DataMode::ExtendedActive]
        } else {
            &[DataMode::Passive, DataMode::ExtendedPassive, DataMode::Active, DataMode::ExtendedActive]
        };
        let mut out: Vec<DataMode> = self.site.ftp_learned.filter(|m| order.contains(m)).into_iter().collect();
        for m in order {
            if !out.contains(m) {
                out.push(*m);
            }
        }
        out
    }

    /// A command with a data connection (LIST, NLST, MLSD, RETR, STOR), through the data modes.
    fn data<T>(&mut self, line: Vec<u8>, shown: String, reading: bool, mut body: impl FnMut(&mut DataIo, &dyn Fn() -> bool) -> Result<T, FtpErr>) -> Result<T, FtpErr> {
        self.ensure()?;
        let modes = self.candidates();
        let auto = self.settled.is_none() && self.site.ftp_mode == DataMode::Auto;
        let mut last = None;
        for (i, mode) in modes.iter().copied().enumerate() {
            match self.try_data(mode, &line, &shown, &mut body) {
                Ok(value) => {
                    self.settled = Some(mode);
                    if auto {
                        self.log(format!("데이터 연결 모드 결정: {}", mode.label()));
                        if self.site.ftp_learned != Some(mode) {
                            self.site.ftp_learned = Some(mode);
                            self.learned = Some(mode);
                        }
                    }
                    return Ok(value);
                }
                Err((e, started)) => {
                    if matches!(e, FtpErr::Cancelled) {
                        self.drop_session();
                        return Err(e);
                    }
                    self.log(format!("{} 실패: {}", mode.command(), e.message()));
                    let mode_trouble = e.dropped() || e.unsupported() || e.data_failed() || matches!(e, FtpErr::Text(_));
                    let next = modes.get(i + 1).copied();
                    let reconnect = e.dropped() || started;
                    if reconnect {
                        self.drop_session();
                    }
                    let retry = auto && next.is_some() && mode_trouble && (!started || reading);
                    let Some(next) = next.filter(|_| retry) else {
                        if started && !reading {
                            self.log(format!("'{shown}'는 서버가 이미 시작한 변경 작업이라 다시 보내지 않음"));
                        }
                        return Err(e);
                    };
                    if reconnect {
                        self.reopen(&format!("{} 대신 {} 모드로 다시 시도", mode.command(), next.command()))?;
                    }
                    self.log(format!("모드 전환: {} → {}", mode.label(), next.label()));
                    last = Some(e);
                }
            }
        }
        Err(last.unwrap_or_else(|| FtpErr::Text("쓸 수 있는 데이터 연결 모드가 없습니다.".into())))
    }

    /// One try in one mode; the flag says whether the server had started the transfer.
    #[allow(clippy::type_complexity)]
    fn try_data<T>(
        &mut self,
        mode: DataMode,
        line: &[u8],
        shown: &str,
        body: &mut dyn FnMut(&mut DataIo, &dyn Fn() -> bool) -> Result<T, FtpErr>,
    ) -> Result<T, (FtpErr, bool)> {
        let host = self.site.host.trim().to_string();
        let wait = self.accept_wait;
        let flag = self.cancel.clone();
        let cancelled = move || flag.load(Ordering::SeqCst);
        let tls = self.tls.clone();
        let ctrl = self.ctrl.as_mut().ok_or((FtpErr::Closed { during: shown.to_string() }, false))?;
        let ready = data::prepare(ctrl, mode, CONNECT_TIMEOUT).map_err(|e| (e, false))?;
        ctrl.send(line, shown).map_err(|e| (e, false))?;
        let r = ctrl.reply(shown).map_err(|e| (e, false))?;
        if !r.started() {
            return Err((FtpErr::Refused { during: shown.to_string(), reply: r }, false));
        }
        let mut io = data::open(ready, tls.as_ref().map(|t| (t, host.as_str())), wait, shown, &cancelled, ctrl).map_err(|e| (e, true))?;
        let result = body(&mut io, &cancelled);
        io.close();
        let value = result.map_err(|e| (e, true))?;
        let done = ctrl.reply(shown).map_err(|e| (e, true))?;
        if done.finished() {
            Ok(value)
        } else {
            Err((FtpErr::Refused { during: shown.to_string(), reply: done }, true))
        }
    }

    fn list_dir(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, FtpErr> {
        let dir = normal(dir);
        let raw_dir = self.codec.path(&dir).map_err(FtpErr::Text)?;
        // into the folder first: old servers list only where they are, and a name with spaces
        // can't be taken for LIST options
        let r = self.simple(cat(b"CWD ", &raw_dir), format!("CWD {dir}"), true)?;
        if !r.positive() {
            return Err(FtpErr::Refused { during: format!("CWD {dir}"), reply: r });
        }
        let mut raws = None;
        if self.features.mlsd && !self.mlsd_off {
            match self.data(b"MLSD".to_vec(), "MLSD".into(), true, read_lines) {
                Ok(lines) => raws = Some(lines.iter().filter_map(|l| listing::mlsd(l)).collect::<Vec<_>>()),
                Err(e) if e.unsupported() => {
                    self.mlsd_off = true;
                    self.log("MLSD를 쓸 수 없어 LIST 사용");
                }
                Err(e) => return Err(e),
            }
        }
        let raws = match raws {
            Some(r) => r,
            None => {
                let lines = self.data(b"LIST".to_vec(), "LIST".into(), true, read_lines)?;
                let parsed: Vec<listing::Raw> = lines.iter().filter_map(|l| listing::list(l)).collect();
                let meaningful = lines.iter().filter(|l| !l.trim_ascii().is_empty() && !l.starts_with(b"total")).count();
                if parsed.is_empty() && meaningful > 0 {
                    self.log("LIST 응답 형식을 읽을 수 없어 NLST 사용");
                    self.nlst(&dir, &raw_dir)?
                } else {
                    parsed
                }
            }
        };
        Ok(raws.into_iter().map(|r| RemoteEntry { name: self.codec.child(&dir, &raw_dir, &r.name), is_dir: r.is_dir, size: r.size, modified: r.modified }).collect())
    }

    /// Names only; folders found by trying to enter them.
    fn nlst(&mut self, dir: &str, raw_dir: &[u8]) -> Result<Vec<listing::Raw>, FtpErr> {
        let lines = self.data(b"NLST".to_vec(), "NLST".into(), true, read_lines)?;
        let mut out = Vec::new();
        for line in lines.iter().take(NLST_PROBES) {
            let line = line.trim_ascii_end();
            let name = line.rsplit(|b| *b == b'/').next().unwrap_or(line).to_vec();
            if name.is_empty() || name == b"." || name == b".." {
                continue;
            }
            let mut full = raw_dir.to_vec();
            if full.last() != Some(&b'/') {
                full.push(b'/');
            }
            full.extend_from_slice(&name);
            let is_dir = self.simple(cat(b"CWD ", &full), format!("CWD {dir}/{}", names::readable(&name)), true)?.positive();
            out.push(listing::Raw { name, is_dir, size: 0, modified: None });
        }
        self.simple(cat(b"CWD ", raw_dir), format!("CWD {dir}"), true)?;
        Ok(out)
    }

    fn expect(&mut self, line: Vec<u8>, shown: String, ok: &[u32]) -> Result<(), FtpErr> {
        let r = self.simple(line, shown.clone(), false)?;
        if ok.contains(&r.code) {
            Ok(())
        } else {
            Err(FtpErr::Refused { during: shown, reply: r })
        }
    }
}

fn read_lines(io: &mut DataIo, cancelled: &dyn Fn() -> bool) -> Result<Vec<Vec<u8>>, FtpErr> {
    let mut all = Vec::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        if cancelled() {
            return Err(FtpErr::Cancelled);
        }
        let n = io.read(&mut buf).map_err(|err| FtpErr::Io { during: "목록 받기".into(), err })?;
        if n == 0 {
            break;
        }
        all.extend_from_slice(&buf[..n]);
    }
    Ok(all.split(|b| *b == b'\n').filter(|l| !l.trim_ascii().is_empty()).map(|l| l.to_vec()).collect())
}

fn copy(from: &mut dyn Read, to: &mut dyn Write, progress: &mut dyn FnMut(u64) -> bool, cancelled: &dyn Fn() -> bool, during: &str) -> Result<(), FtpErr> {
    let mut buf = vec![0u8; CHUNK];
    let mut done = 0u64;
    loop {
        let n = from.read(&mut buf).map_err(|err| FtpErr::Io { during: during.into(), err })?;
        if n == 0 {
            break;
        }
        to.write_all(&buf[..n]).map_err(|err| FtpErr::Io { during: during.into(), err })?;
        done += n as u64;
        if !progress(done) || cancelled() {
            return Err(FtpErr::Cancelled);
        }
    }
    to.flush().map_err(|err| FtpErr::Io { during: during.into(), err })
}

/// "257 "/home/me" is current" -> the bytes between the quotes ("" is one quote).
fn quoted(text: &[u8]) -> Option<Vec<u8>> {
    let start = text.iter().position(|b| *b == b'"')? + 1;
    let mut out = Vec::new();
    let mut i = start;
    while i < text.len() {
        if text[i] == b'"' {
            if text.get(i + 1) == Some(&b'"') {
                out.push(b'"');
                i += 2;
                continue;
            }
            return Some(out);
        }
        out.push(text[i]);
        i += 1;
    }
    None
}

impl Client for FtpClient {
    fn home(&mut self) -> Result<String, String> {
        let r = self.simple(b"PWD".to_vec(), "PWD".into(), true).map_err(|e| e.message())?;
        if r.code != 257 {
            return Err(FtpErr::Refused { during: "PWD".into(), reply: r }.message());
        }
        let raw = quoted(&r.text).unwrap_or_else(|| b"/".to_vec());
        let shown = normal(&self.codec.decode(&raw));
        self.codec.remember(&shown, raw);
        Ok(shown)
    }

    fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, String> {
        self.list_dir(dir).map_err(|e| e.message())
    }

    fn download(&mut self, remote: &str, local: &Path, progress: Progress) -> Result<(), String> {
        let raw = self.codec.path(remote)?;
        let shown = format!("RETR {remote}");
        let during = shown.clone();
        let result = self.data(cat(b"RETR ", &raw), shown, true, |io, cancelled| {
            // a retry after a mode change starts the local file again
            let mut out = std::fs::File::create(local).map_err(|e| FtpErr::Text(crate::fsops::friendly_error(&e)))?;
            copy(io, &mut out, progress, cancelled, &during)
        });
        if result.is_err() {
            let _ = std::fs::remove_file(local);
        }
        result.map_err(|e| e.message())
    }

    fn upload(&mut self, local: &Path, remote: &str, progress: Progress) -> Result<(), String> {
        let raw = self.codec.path(remote)?;
        let shown = format!("STOR {remote}");
        let during = shown.clone();
        let result = self.data(cat(b"STOR ", &raw), shown, false, |io, cancelled| {
            let mut input = std::fs::File::open(local).map_err(|e| FtpErr::Text(crate::fsops::friendly_error(&e)))?;
            copy(&mut input, io, progress, cancelled, &during)
        });
        if matches!(result, Err(FtpErr::Cancelled)) {
            // the person stopped it: the half-sent file is taken away (a new name, never an old file)
            if self.ensure().is_ok() {
                self.log("취소한 업로드의 남은 파일을 지움");
                let _ = self.simple(cat(b"DELE ", &raw), format!("DELE {remote}"), false);
            }
        }
        result.map_err(|e| e.message())
    }

    fn mkdir(&mut self, dir: &str) -> Result<(), String> {
        let raw = self.codec.path(dir)?;
        self.expect(cat(b"MKD ", &raw), format!("MKD {dir}"), &[257, 250, 200]).map_err(|e| e.message())
    }

    fn remove_file(&mut self, path: &str) -> Result<(), String> {
        let raw = self.codec.path(path)?;
        self.expect(cat(b"DELE ", &raw), format!("DELE {path}"), &[250, 200]).map_err(|e| e.message())
    }

    fn remove_dir(&mut self, path: &str) -> Result<(), String> {
        let raw = self.codec.path(path)?;
        self.expect(cat(b"RMD ", &raw), format!("RMD {path}"), &[250, 200]).map_err(|e| e.message())
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        let (raw_from, raw_to) = (self.codec.path(from)?, self.codec.path(to)?);
        self.expect(cat(b"RNFR ", &raw_from), format!("RNFR {from}"), &[350]).map_err(|e| e.message())?;
        self.expect(cat(b"RNTO ", &raw_to), format!("RNTO {to}"), &[250, 200]).map_err(|e| e.message())
    }

    fn close(&mut self) {
        if let Some(mut c) = self.ctrl.take() {
            let _ = c.cmd_str("QUIT");
            c.shutdown();
            log::add(&self.site.id, "연결 종료");
        }
    }

    fn take_learned(&mut self) -> Option<DataMode> {
        self.learned.take()
    }
}

impl Drop for FtpClient {
    fn drop(&mut self) {
        if let Some(c) = self.ctrl.take() {
            c.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pwd_quotes() {
        assert_eq!(quoted(b"257 \"/home/me\" is current\r\n").unwrap(), b"/home/me");
        assert_eq!(quoted(b"257 \"/a \"\"b\"\"\" ok").unwrap(), b"/a \"b\"");
    }
}
