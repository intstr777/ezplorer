//! Servers for the tests, on this computer only (127.0.0.1, a free port): an SFTP server on the
//! same SSH library, over a scratch folder, and a small plain-FTP server. They let the client
//! modules be tried for real without changing the system or reaching the internet.

use async_trait::async_trait;
use russh::server::{Auth, Msg, Server as _, Session};
use russh::{Channel, ChannelId};
use russh_keys::key::{KeyPair, PublicKey};
use russh_sftp::protocol::{Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const USER: &str = "tester";
pub const PASSWORD: &str = "비밀 pw";

/// A scratch folder under the system's temp folder.
pub fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join("ezplorer-remote-tests").join(format!("{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn local(root: &Path, path: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in path.split('/').filter(|s| !s.is_empty() && *s != ".") {
        if part == ".." {
            p.pop();
        } else {
            p.push(part);
        }
    }
    if !p.starts_with(root) {
        return root.to_path_buf();
    }
    p
}

// ---------- SFTP ----------

/// Starts an SFTP server over `root`; its port and host key. Logins: USER with PASSWORD, or
/// USER with `allowed_key`.
pub fn sftp(root: PathBuf, allowed_key: Option<PublicKey>) -> (u16, PublicKey) {
    let host = KeyPair::generate_ed25519().unwrap();
    let public = host.clone_public_key().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let config = russh::server::Config {
                auth_rejection_time: std::time::Duration::from_millis(10),
                auth_rejection_time_initial: Some(std::time::Duration::from_millis(0)),
                keys: vec![host],
                ..Default::default()
            };
            let mut server = SshServer { root, allowed_key };
            let _ = server.run_on_socket(Arc::new(config), &listener).await;
        });
    });
    (port, public)
}

#[derive(Clone)]
struct SshServer {
    root: PathBuf,
    allowed_key: Option<PublicKey>,
}

impl russh::server::Server for SshServer {
    type Handler = SshSession;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> SshSession {
        SshSession { root: self.root.clone(), allowed_key: self.allowed_key.clone(), channels: HashMap::new() }
    }
}

struct SshSession {
    root: PathBuf,
    allowed_key: Option<PublicKey>,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

#[async_trait]
impl russh::server::Handler for SshSession {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if user == USER && password == PASSWORD { Auth::Accept } else { Auth::Reject { proceed_with_methods: None } })
    }

    async fn auth_publickey(&mut self, user: &str, key: &PublicKey) -> Result<Auth, Self::Error> {
        let ok = user == USER && self.allowed_key.as_ref() == Some(key);
        Ok(if ok { Auth::Accept } else { Auth::Reject { proceed_with_methods: None } })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, _: &mut Session) -> Result<bool, Self::Error> {
        self.channels.insert(channel.id(), channel);
        Ok(true)
    }

    async fn subsystem_request(&mut self, id: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        match (name, self.channels.remove(&id)) {
            ("sftp", Some(channel)) => {
                session.channel_success(id);
                russh_sftp::server::run(channel.into_stream(), FsSftp { root: self.root.clone(), handles: HashMap::new(), next: 0 }).await;
            }
            _ => session.channel_failure(id),
        }
        Ok(())
    }
}

enum Open {
    File(std::fs::File),
    Dir(Option<Vec<File>>),
}

struct FsSftp {
    root: PathBuf,
    handles: HashMap<String, Open>,
    next: u64,
}

fn attrs(meta: &std::fs::Metadata) -> FileAttributes {
    let mut a = FileAttributes::from(meta);
    a.permissions = Some(if meta.is_dir() { 0o040755 } else { 0o100644 });
    a
}

fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "en-US".into() }
}

fn io(e: std::io::Error) -> StatusCode {
    match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

impl russh_sftp::server::Handler for FsSftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let p = if path == "." || path.is_empty() { "/".to_string() } else { crate::remote::normal(&path) };
        Ok(Name { id, files: vec![File::dummy(p)] })
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        let dir = local(&self.root, &path);
        let mut files = Vec::new();
        for e in std::fs::read_dir(&dir).map_err(io)?.flatten() {
            let meta = e.metadata().map_err(io)?;
            files.push(File::new(e.file_name().to_string_lossy().to_string(), attrs(&meta)));
        }
        self.next += 1;
        let handle = format!("d{}", self.next);
        self.handles.insert(handle.clone(), Open::Dir(Some(files)));
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, Self::Error> {
        match self.handles.get_mut(&handle) {
            Some(Open::Dir(files)) => match files.take() {
                Some(files) => Ok(Name { id, files }),
                None => Err(StatusCode::Eof),
            },
            _ => Err(StatusCode::Failure),
        }
    }

    async fn open(&mut self, id: u32, filename: String, flags: OpenFlags, _: FileAttributes) -> Result<Handle, Self::Error> {
        let path = local(&self.root, &filename);
        let file = std::fs::OpenOptions::new()
            .read(flags.contains(OpenFlags::READ))
            .write(flags.contains(OpenFlags::WRITE))
            .create(flags.contains(OpenFlags::CREATE))
            .truncate(flags.contains(OpenFlags::TRUNCATE))
            .open(path)
            .map_err(io)?;
        self.next += 1;
        let handle = format!("f{}", self.next);
        self.handles.insert(handle.clone(), Open::File(file));
        Ok(Handle { id, handle })
    }

    async fn read(&mut self, id: u32, handle: String, offset: u64, len: u32) -> Result<Data, Self::Error> {
        let Some(Open::File(f)) = self.handles.get_mut(&handle) else { return Err(StatusCode::Failure) };
        f.seek(SeekFrom::Start(offset)).map_err(io)?;
        let mut data = vec![0u8; len as usize];
        let n = f.read(&mut data).map_err(io)?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(n);
        Ok(Data { id, data })
    }

    async fn write(&mut self, id: u32, handle: String, offset: u64, data: Vec<u8>) -> Result<Status, Self::Error> {
        let Some(Open::File(f)) = self.handles.get_mut(&handle) else { return Err(StatusCode::Failure) };
        f.seek(SeekFrom::Start(offset)).map_err(io)?;
        f.write_all(&data).map_err(io)?;
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
        self.handles.remove(&handle);
        Ok(ok(id))
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let meta = std::fs::metadata(local(&self.root, &path)).map_err(io)?;
        Ok(Attrs { id, attrs: attrs(&meta) })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        self.stat(id, path).await
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, Self::Error> {
        let Some(Open::File(f)) = self.handles.get(&handle) else { return Err(StatusCode::Failure) };
        Ok(Attrs { id, attrs: attrs(&f.metadata().map_err(io)?) })
    }

    async fn mkdir(&mut self, id: u32, path: String, _: FileAttributes) -> Result<Status, Self::Error> {
        std::fs::create_dir(local(&self.root, &path)).map_err(io)?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        std::fs::remove_dir(local(&self.root, &path)).map_err(io)?;
        Ok(ok(id))
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        std::fs::remove_file(local(&self.root, &filename)).map_err(io)?;
        Ok(ok(id))
    }

    async fn rename(&mut self, id: u32, from: String, to: String) -> Result<Status, Self::Error> {
        std::fs::rename(local(&self.root, &from), local(&self.root, &to)).map_err(io)?;
        Ok(ok(id))
    }
}

// ---------- FTP ----------

/// How the test FTP server answers one data-connection command.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Answer {
    Ok,
    /// "502 Not implemented".
    Refuse,
    /// The connection is reset (RST), as DaFTP does on EPSV: os error 10054 on the client.
    Reset,
}

/// A small FTP server for the tests, shaped like the servers met in the field.
#[derive(Clone)]
pub struct FtpServer {
    pub anonymous: bool,
    /// Answers FEAT (lists UTF8 when `utf8`, MLST when `mlsd`); else 502, like old servers.
    pub feat: bool,
    /// Names on the wire are UTF-8; else CP949.
    pub utf8: bool,
    pub mlsd: bool,
    /// LIST in the Windows / IIS style instead of the Unix one.
    pub dos_list: bool,
    pub pasv: Answer,
    pub epsv: Answer,
    pub port: Answer,
    pub eprt: Answer,
    /// STOR: the connection is reset once the upload has started.
    pub reset_on_stor: bool,
    /// PORT / EPRT: connect back from this address (another host than the control connection's).
    pub connect_back_from: Option<IpAddr>,
    /// Names sent as these exact bytes (any encoding, or none) for these files on disk.
    pub raw_names: Vec<(Vec<u8>, String)>,
    /// Every command word received, in order.
    pub seen: Arc<Mutex<Vec<String>>>,
}

impl Default for FtpServer {
    fn default() -> Self {
        Self {
            anonymous: false,
            feat: true,
            utf8: true,
            mlsd: false,
            dos_list: false,
            pasv: Answer::Ok,
            epsv: Answer::Ok,
            port: Answer::Ok,
            eprt: Answer::Ok,
            reset_on_stor: false,
            connect_back_from: None,
            raw_names: Vec::new(),
            seen: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

/// Starts a modern FTP server over `root`; its port. Logins: USER / PASSWORD, and "anonymous"
/// when `anonymous`.
pub fn ftp(root: PathBuf, anonymous: bool) -> u16 {
    FtpServer { anonymous, ..Default::default() }.start(root)
}

impl FtpServer {
    /// Starts it over `root` on 127.0.0.1; its port.
    pub fn start(&self, root: PathBuf) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cfg = self.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (root, cfg) = (root.clone(), cfg.clone());
                std::thread::spawn(move || {
                    let _ = cfg.session(stream, &root);
                });
            }
        });
        port
    }

    /// How many times the command word arrived.
    pub fn count(&self, verb: &str) -> usize {
        self.seen.lock().unwrap().iter().filter(|c| c.as_str() == verb).count()
    }

    fn wire_name(&self, disk: &str) -> Vec<u8> {
        if let Some((wire, _)) = self.raw_names.iter().find(|(_, d)| d == disk) {
            return wire.clone();
        }
        if self.utf8 {
            disk.as_bytes().to_vec()
        } else {
            encoding_rs::EUC_KR.encode(disk).0.into_owned()
        }
    }

    fn wire_path(&self, disk: &str) -> Vec<u8> {
        let parts: Vec<Vec<u8>> = disk.split('/').map(|p| self.wire_name(p)).collect();
        parts.join(&b'/')
    }

    fn disk_name(&self, wire: &[u8]) -> String {
        if let Some((_, disk)) = self.raw_names.iter().find(|(w, _)| w == wire) {
            return disk.clone();
        }
        if self.utf8 {
            String::from_utf8_lossy(wire).into_owned()
        } else {
            encoding_rs::EUC_KR.decode_without_bom_handling(wire).0.into_owned()
        }
    }

    fn disk_path(&self, wire: &[u8], cwd: &str) -> String {
        let text = wire.split(|b| *b == b'/').map(|p| self.disk_name(p)).collect::<Vec<_>>().join("/");
        if text.starts_with('/') {
            crate::remote::normal(&text)
        } else {
            crate::remote::join(cwd, &text)
        }
    }

    /// One line of a listing for `cmd` (LIST, MLSD or NLST), the name as wire bytes.
    fn listing_line(&self, cmd: &str, name: &str, meta: &std::fs::Metadata) -> Vec<u8> {
        let size = meta.len();
        let mut line = match (cmd, meta.is_dir()) {
            ("NLST", _) => Vec::new(),
            ("MLSD", true) => b"type=dir;modify=20260305120000; ".to_vec(),
            ("MLSD", false) => format!("type=file;size={size};modify=20260305120000; ").into_bytes(),
            (_, true) if self.dos_list => b"03-05-26  12:00PM       <DIR>          ".to_vec(),
            (_, false) if self.dos_list => format!("03-05-26  12:00PM {size:>20} ").into_bytes(),
            (_, true) => b"drwxr-xr-x    1 ftp      ftp               0 Mar 05 12:00 ".to_vec(),
            (_, false) => format!("-rw-r--r--    1 ftp      ftp      {size:>10} Mar 05 12:00 ").into_bytes(),
        };
        line.extend(self.wire_name(name));
        line.extend_from_slice(b"\r\n");
        line
    }

    fn session(&self, stream: TcpStream, root: &Path) -> std::io::Result<()> {
        let mut out = stream.try_clone()?;
        let mut lines = BufReader::new(stream);
        let say = |out: &mut TcpStream, text: &str| out.write_all(format!("{text}\r\n").as_bytes());
        say(&mut out, "220 test server")?;
        let (mut user, mut logged, mut cwd) = (String::new(), false, "/".to_string());
        let mut way: Option<DataWay> = None;
        let mut rename_from: Option<PathBuf> = None;
        let mut buf = Vec::new();
        loop {
            buf.clear();
            if lines.read_until(b'\n', &mut buf)? == 0 {
                return Ok(());
            }
            while matches!(buf.last(), Some(b'\r' | b'\n')) {
                buf.pop();
            }
            let (word, arg) = match buf.iter().position(|b| *b == b' ') {
                Some(i) => (&buf[..i], buf[i + 1..].to_vec()),
                None => (&buf[..], Vec::new()),
            };
            let cmd = String::from_utf8_lossy(word).to_uppercase();
            let text = String::from_utf8_lossy(&arg).to_string();
            self.seen.lock().unwrap().push(cmd.clone());
            if !logged && !matches!(cmd.as_str(), "USER" | "PASS" | "QUIT" | "FEAT" | "AUTH") {
                say(&mut out, "530 Please login")?;
                continue;
            }
            let path = |cwd: &str| self.disk_path(&arg, cwd);
            match cmd.as_str() {
                "USER" => {
                    user = text;
                    say(&mut out, "331 Password please")?;
                }
                "PASS" => {
                    logged = (user == USER && text == PASSWORD) || (self.anonymous && user == "anonymous");
                    say(&mut out, if logged { "230 Logged in" } else { "530 Login incorrect" })?;
                }
                "FEAT" if self.feat => {
                    let mut reply = String::from("211-Features:\r\n SIZE\r\n");
                    if self.utf8 {
                        reply.push_str(" UTF8\r\n");
                    }
                    if self.mlsd {
                        reply.push_str(" MLST type*;size*;modify*;\r\n");
                    }
                    reply.push_str("211 End\r\n");
                    out.write_all(reply.as_bytes())?;
                }
                "OPTS" if self.utf8 && text.eq_ignore_ascii_case("UTF8 ON") => say(&mut out, "200 UTF8 set to on")?,
                "OPTS" => say(&mut out, "501 Option not understood")?,
                "TYPE" => say(&mut out, "200 Type set")?,
                "NOOP" => say(&mut out, "200 OK")?,
                "PWD" => {
                    let mut reply = b"257 \"".to_vec();
                    reply.extend(self.wire_path(&cwd));
                    reply.extend_from_slice(b"\" is current\r\n");
                    out.write_all(&reply)?;
                }
                "CWD" => {
                    let to = path(&cwd);
                    if local(root, &to).is_dir() {
                        cwd = to;
                        say(&mut out, "250 OK")?;
                    } else {
                        say(&mut out, "550 No such folder")?;
                    }
                }
                "PASV" | "EPSV" => match if cmd == "PASV" { self.pasv } else { self.epsv } {
                    Answer::Refuse => say(&mut out, "502 Not implemented")?,
                    Answer::Reset => return reset(&out),
                    Answer::Ok => {
                        let l = TcpListener::bind("127.0.0.1:0")?;
                        let p = l.local_addr()?.port();
                        way = Some(DataWay::Listen(l));
                        if cmd == "PASV" {
                            say(&mut out, &format!("227 Entering Passive Mode (127,0,0,1,{},{})", p / 256, p % 256))?;
                        } else {
                            say(&mut out, &format!("229 Entering Extended Passive Mode (|||{p}|)"))?;
                        }
                    }
                },
                "PORT" | "EPRT" => match if cmd == "PORT" { self.port } else { self.eprt } {
                    Answer::Refuse => say(&mut out, "500 Not understood")?,
                    Answer::Reset => return reset(&out),
                    Answer::Ok => match if cmd == "PORT" { parse_port(&text) } else { parse_eprt(&text) } {
                        Some(addr) => {
                            way = Some(DataWay::Dial(addr));
                            say(&mut out, &format!("200 {cmd} command successful"))?;
                        }
                        None => say(&mut out, "501 Bad address")?,
                    },
                },
                "LIST" | "NLST" | "MLSD" | "RETR" | "STOR" => {
                    if cmd == "MLSD" && !self.mlsd {
                        say(&mut out, "500 Unknown command")?;
                        continue;
                    }
                    let listing = cmd != "RETR" && cmd != "STOR";
                    let at = if arg.is_empty() || arg.starts_with(b"-") { cwd.clone() } else { path(&cwd) };
                    let target = local(root, &at);
                    let Some(w) = way.take() else {
                        say(&mut out, "425 Use PASV or PORT first")?;
                        continue;
                    };
                    if (cmd == "RETR" && !target.is_file()) || (listing && !target.is_dir()) {
                        // the data port stays open for the client to connect, as on real servers
                        way = Some(w);
                        say(&mut out, "550 No such file or folder")?;
                        continue;
                    }
                    say(&mut out, "150 Opening data connection")?;
                    let mut data = match w {
                        DataWay::Listen(l) => l.accept()?.0,
                        DataWay::Dial(addr) => match dial(addr, self.connect_back_from) {
                            Ok(s) => s,
                            Err(_) => {
                                say(&mut out, "425 Can't open data connection")?;
                                continue;
                            }
                        },
                    };
                    match cmd.as_str() {
                        "RETR" => {
                            // a client that stops early closes the data connection: the session goes on
                            let _ = std::io::copy(&mut std::fs::File::open(&target)?, &mut data);
                        }
                        "STOR" if self.reset_on_stor => {
                            let mut some = [0u8; 4096];
                            let _ = data.read(&mut some);
                            drop(data);
                            return reset(&out);
                        }
                        "STOR" => {
                            let _ = std::io::copy(&mut data, &mut std::fs::File::create(&target)?);
                        }
                        _ => {
                            for e in std::fs::read_dir(&target)?.flatten() {
                                let meta = e.metadata()?;
                                let line = self.listing_line(&cmd, &e.file_name().to_string_lossy(), &meta);
                                let _ = data.write_all(&line);
                            }
                        }
                    }
                    drop(data);
                    say(&mut out, "226 Transfer complete")?;
                }
                "MKD" => match std::fs::create_dir(local(root, &path(&cwd))) {
                    Ok(()) => {
                        let mut reply = b"257 \"".to_vec();
                        reply.extend(self.wire_path(&path(&cwd)));
                        reply.extend_from_slice(b"\" created\r\n");
                        out.write_all(&reply)?;
                    }
                    Err(_) => say(&mut out, "550 Cannot create")?,
                },
                "RMD" => match std::fs::remove_dir(local(root, &path(&cwd))) {
                    Ok(()) => say(&mut out, "250 Removed")?,
                    Err(_) => say(&mut out, "550 Cannot remove")?,
                },
                "DELE" => match std::fs::remove_file(local(root, &path(&cwd))) {
                    Ok(()) => say(&mut out, "250 Deleted")?,
                    Err(_) => say(&mut out, "550 Cannot delete")?,
                },
                "RNFR" => {
                    rename_from = Some(local(root, &path(&cwd)));
                    say(&mut out, "350 Ready")?;
                }
                "RNTO" => match rename_from.take().map(|from| std::fs::rename(from, local(root, &path(&cwd)))) {
                    Some(Ok(())) => say(&mut out, "250 Renamed")?,
                    _ => say(&mut out, "550 Cannot rename")?,
                },
                "QUIT" => {
                    say(&mut out, "221 Bye")?;
                    return Ok(());
                }
                _ => say(&mut out, "502 Not implemented")?,
            }
        }
    }
}

enum DataWay {
    /// Passive: waiting for the client.
    Listen(TcpListener),
    /// Active: connect to the client's address.
    Dial(SocketAddr),
}

/// Ends the session with a reset (RST) instead of a normal close.
fn reset(stream: &TcpStream) -> std::io::Result<()> {
    let _ = socket2::SockRef::from(stream).set_linger(Some(Duration::ZERO));
    Err(std::io::Error::other("reset on purpose"))
}

fn dial(addr: SocketAddr, from: Option<IpAddr>) -> std::io::Result<TcpStream> {
    let Some(from) = from else { return TcpStream::connect_timeout(&addr, Duration::from_secs(5)) };
    let socket = socket2::Socket::new(socket2::Domain::for_address(addr), socket2::Type::STREAM, None)?;
    socket.bind(&SocketAddr::new(from, 0).into())?;
    socket.connect_timeout(&addr.into(), Duration::from_secs(5))?;
    Ok(socket.into())
}

/// "127,0,0,1,4,1"
fn parse_port(text: &str) -> Option<SocketAddr> {
    let n: Vec<u8> = text.split(',').map(|s| s.trim().parse().ok()).collect::<Option<_>>()?;
    let [a, b, c, d, hi, lo] = n[..] else { return None };
    Some(SocketAddr::new(IpAddr::from([a, b, c, d]), u16::from(hi) * 256 + u16::from(lo)))
}

/// "|1|127.0.0.1|1025|"
fn parse_eprt(text: &str) -> Option<SocketAddr> {
    let parts: Vec<&str> = text.split('|').collect();
    let ip: IpAddr = parts.get(2)?.parse().ok()?;
    Some(SocketAddr::new(ip, parts.get(3)?.parse().ok()?))
}