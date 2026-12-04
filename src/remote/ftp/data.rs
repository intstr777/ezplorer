//! FTP data connections in the four ways servers offer: PASV and EPSV (this PC connects to
//! the server) and PORT and EPRT (this PC listens on a free port of its own address and the
//! server connects back; only the server's own address is let in). FTPS data connections are
//! TLS too (PROT P).

use super::control::{Control, FtpErr, Io};
use crate::remote::DataMode;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// A data connection.
pub struct DataIo(Io);

impl Read for DataIo {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for DataIo {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl DataIo {
    /// Closes it properly (TLS close_notify, then the socket), which ends an upload.
    pub fn close(self) {
        match self.0 {
            Io::Plain(s) => {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            Io::Tls(mut s) => {
                let _ = s.shutdown();
                let _ = s.get_ref().shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

/// A data connection made ready before the transfer command.
pub enum Ready {
    /// Passive: already connected to the server.
    Connected(TcpStream),
    /// Active: waiting for the server, from this address only.
    Listening { listener: TcpListener, from: IpAddr },
}

/// The server's PASV address, unless it is one the server can't mean for us (a private or
/// local address while it is reached at another one): then its own address, as FileZilla does.
pub fn usable(given: IpAddr, server: IpAddr) -> IpAddr {
    let private = |ip: &IpAddr| match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_unspecified(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
    };
    if given == server || (!private(&given) && !given.is_unspecified()) {
        given
    } else if private(&given) && !private(&server) || given.is_unspecified() || (given.is_loopback() && !server.is_loopback()) {
        server
    } else {
        given
    }
}

/// The text of a 227 reply (after the code): "Entering Passive Mode (h1,h2,h3,h4,p1,p2)".
pub fn parse_pasv(message: &str) -> Option<SocketAddr> {
    let n: Vec<u16> = message.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    let n = n.get(n.len().checked_sub(6)?..)?;
    if n.iter().any(|x| *x > 255) {
        return None;
    }
    let ip = Ipv4Addr::new(n[0] as u8, n[1] as u8, n[2] as u8, n[3] as u8);
    Some(SocketAddr::new(IpAddr::V4(ip), n[4] * 256 + n[5]))
}

/// "229 Entering Extended Passive Mode (|||6446|)".
pub fn parse_epsv(text: &str) -> Option<u16> {
    let open = text.find('(')?;
    let close = text[open..].find(')')? + open;
    let inner = &text[open + 1..close];
    let delim = inner.chars().next()?;
    inner.split(delim).filter(|s| !s.is_empty()).last()?.parse().ok()
}

/// Sets the data connection up with `mode` (PASV / EPSV / PORT / EPRT).
pub fn prepare(ctrl: &mut Control, mode: DataMode, timeout: Duration) -> Result<Ready, FtpErr> {
    let server = ctrl.peer.ip();
    match mode {
        DataMode::Passive => {
            let r = ctrl.cmd_str("PASV")?;
            if r.code != 227 {
                return Err(FtpErr::Refused { during: "PASV".into(), reply: r });
            }
            let given = parse_pasv(&r.message()).ok_or_else(|| FtpErr::Text(format!("PASV 응답을 읽을 수 없습니다: {}", r.message())))?;
            let ip = usable(given.ip(), server);
            if ip != given.ip() {
                ctrl.log(format!("PASV 주소 {} 대신 서버 주소 {ip} 사용 (NAT)", given.ip()));
            }
            connect(ctrl, SocketAddr::new(ip, given.port()), "PASV", timeout)
        }
        DataMode::ExtendedPassive => {
            let r = ctrl.cmd_str("EPSV")?;
            if r.code != 229 {
                return Err(FtpErr::Refused { during: "EPSV".into(), reply: r });
            }
            let port = parse_epsv(&r.message()).ok_or_else(|| FtpErr::Text(format!("EPSV 응답을 읽을 수 없습니다: {}", r.message())))?;
            connect(ctrl, SocketAddr::new(server, port), "EPSV", timeout)
        }
        DataMode::Active | DataMode::ExtendedActive => {
            let verb = mode.command();
            let local = ctrl.local.ip();
            if mode == DataMode::Active && !local.is_ipv4() {
                return Err(FtpErr::Text("PORT는 IPv4에서만 쓸 수 있습니다. EPRT를 쓰세요.".into()));
            }
            // this PC's own address on the way to the server, on a free port
            let listener = TcpListener::bind((local, 0)).map_err(|err| FtpErr::Data { during: verb.into(), what: format!("데이터 연결을 받을 포트를 열지 못했습니다: {err}") })?;
            let port = listener.local_addr().map_err(|err| FtpErr::Io { during: verb.into(), err })?.port();
            let line = match (mode, local) {
                (DataMode::Active, IpAddr::V4(v4)) => {
                    let o = v4.octets();
                    format!("PORT {},{},{},{},{},{}", o[0], o[1], o[2], o[3], port >> 8, port & 255)
                }
                (_, IpAddr::V4(v4)) => format!("EPRT |1|{v4}|{port}|"),
                (_, IpAddr::V6(v6)) => format!("EPRT |2|{v6}|{port}|"),
            };
            ctrl.log(format!("데이터 연결 {verb}: 이 PC {local}:{port}에서 서버({server})의 연결을 기다림"));
            let r = ctrl.cmd_str(&line)?;
            if !r.positive() {
                return Err(FtpErr::Refused { during: verb.into(), reply: r });
            }
            Ok(Ready::Listening { listener, from: server })
        }
        DataMode::Auto => Err(FtpErr::Text("데이터 연결 모드가 정해지지 않았습니다.".into())),
    }
}

fn connect(ctrl: &Control, addr: SocketAddr, verb: &str, timeout: Duration) -> Result<Ready, FtpErr> {
    ctrl.log(format!("데이터 연결 {verb}: 서버 {addr}에 연결"));
    let tcp = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|err| FtpErr::Data { during: verb.into(), what: format!("서버의 데이터 포트 {addr}에 연결하지 못했습니다 ({err})") })?;
    Ok(Ready::Connected(tcp))
}

/// After the server started the transfer (125 / 150): the connection, TLS when asked.
pub fn open(ready: Ready, tls: Option<(&native_tls::TlsConnector, &str)>, timeout: Duration, during: &str, cancel: &dyn Fn() -> bool, ctrl: &Control) -> Result<DataIo, FtpErr> {
    let tcp = match ready {
        Ready::Connected(s) => s,
        Ready::Listening { listener, from } => accept(listener, from, timeout, during, cancel, ctrl)?,
    };
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(60)));
    match tls {
        None => Ok(DataIo(Io::Plain(tcp))),
        Some((connector, host)) => connector
            .connect(host, tcp)
            .map(|s| DataIo(Io::Tls(Box::new(s))))
            .map_err(|e| FtpErr::Data { during: during.into(), what: format!("데이터 연결의 TLS를 시작하지 못했습니다 ({e})") }),
    }
}

/// Waits for the server to connect back, letting in only the server's own address. The
/// listener closes when this returns.
pub fn accept(listener: TcpListener, from: IpAddr, timeout: Duration, during: &str, cancel: &dyn Fn() -> bool, ctrl: &Control) -> Result<TcpStream, FtpErr> {
    listener.set_nonblocking(true).map_err(|err| FtpErr::Io { during: during.into(), err })?;
    let until = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, peer)) if peer.ip() == from => {
                stream.set_nonblocking(false).map_err(|err| FtpErr::Io { during: during.into(), err })?;
                ctrl.log(format!("데이터 연결 받음: {peer}"));
                return Ok(stream);
            }
            Ok((stream, peer)) => {
                ctrl.log(format!("데이터 연결 차단: 서버가 아닌 주소 {peer}"));
                drop(stream);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if cancel() {
                    return Err(FtpErr::Cancelled);
                }
                if Instant::now() > until {
                    return Err(FtpErr::Data {
                        during: during.into(),
                        what: format!(
                            "서버가 이 PC로 데이터 연결을 만들지 못했습니다 ({}초 기다림). Windows 방화벽이 Ezplorer의 들어오는 연결을 막았거나, 이 PC가 공유기(NAT) 뒤에 있으면 Active(PORT/EPRT) 모드를 쓸 수 없습니다. Passive나 자동 모드를 쓰세요",
                            timeout.as_secs()
                        ),
                    });
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => return Err(FtpErr::Data { during: during.into(), what: format!("데이터 연결을 받지 못했습니다 ({err})") }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_and_addresses() {
        assert_eq!(parse_pasv("Entering Passive Mode (192,168,0,10,195,149)."), Some("192.168.0.10:50069".parse().unwrap()));
        assert_eq!(parse_pasv("=127,0,0,1,4,1"), Some("127.0.0.1:1025".parse().unwrap()));
        assert_eq!(parse_epsv("Entering Extended Passive Mode (|||6446|)"), Some(6446));
        let public: IpAddr = "203.0.113.5".parse().unwrap();
        assert_eq!(usable("192.168.0.10".parse().unwrap(), public), public, "a private PASV address behind NAT: the server's own");
        assert_eq!(usable("0.0.0.0".parse().unwrap(), public), public);
        let lan: IpAddr = "192.168.0.10".parse().unwrap();
        assert_eq!(usable(lan, lan), lan);
        assert_eq!(usable("198.51.100.7".parse().unwrap(), public), "198.51.100.7".parse::<IpAddr>().unwrap(), "another public address is kept");
    }
}
