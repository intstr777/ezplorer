//! The FTP control connection: commands out, replies in (single and multi-line), the TLS
//! upgrade for FTPS, and the log. Every failure says which command it happened on.

use super::names::readable;
use crate::remote::log;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// A plain or TLS stream.
pub enum Io {
    Plain(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}

impl Io {
    pub fn tcp(&self) -> &TcpStream {
        match self {
            Io::Plain(s) => s,
            Io::Tls(s) => s.get_ref(),
        }
    }
}

impl Read for Io {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Io::Plain(s) => s.read(buf),
            Io::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Io {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Io::Plain(s) => s.write(buf),
            Io::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Io::Plain(s) => s.flush(),
            Io::Tls(s) => s.flush(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Reply {
    pub code: u32,
    /// Every line of the reply, as sent.
    pub text: Vec<u8>,
}

impl Reply {
    pub fn message(&self) -> String {
        let text = readable(&self.text);
        let last = text.lines().last().unwrap_or_default();
        last.get(4..).unwrap_or(last).trim().to_string()
    }

    /// 1xx: the server started the transfer.
    pub fn started(&self) -> bool {
        self.code == 125 || self.code == 150
    }

    /// 226 / 250: done.
    pub fn finished(&self) -> bool {
        self.code == 226 || self.code == 250
    }

    pub fn positive(&self) -> bool {
        (200..300).contains(&self.code)
    }
}

/// What went wrong, and on which command.
#[derive(Debug)]
pub enum FtpErr {
    /// A socket error (os error 10054: the server reset the connection).
    Io { during: String, err: std::io::Error },
    /// The server closed the connection.
    Closed { during: String },
    /// The server answered with a refusal (4xx / 5xx) or an unexpected code.
    Refused { during: String, reply: Reply },
    /// The data connection couldn't be made.
    Data { during: String, what: String },
    Text(String),
    Cancelled,
}

impl FtpErr {
    /// The control connection is gone or can't be trusted any more.
    pub fn dropped(&self) -> bool {
        match self {
            FtpErr::Closed { .. } => true,
            FtpErr::Io { err, .. } => matches!(
                err.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::NotConnected
            ),
            _ => false,
        }
    }

    /// 500 / 501 / 502 / 504: the server doesn't know or allow the command.
    pub fn unsupported(&self) -> bool {
        matches!(self, FtpErr::Refused { reply, .. } if matches!(reply.code, 500 | 501 | 502 | 504))
    }

    /// The data connection failed (425 / 426, or no connection could be made).
    pub fn data_failed(&self) -> bool {
        matches!(self, FtpErr::Data { .. }) || matches!(self, FtpErr::Refused { reply, .. } if matches!(reply.code, 425 | 426))
    }

    pub fn message(&self) -> String {
        match self {
            FtpErr::Io { during, err } => match (err.kind(), err.raw_os_error()) {
                (std::io::ErrorKind::ConnectionReset, code) => format!(
                    "서버가 '{during}' 명령을 처리하는 중에 연결을 강제로 끊었습니다{}. 이 서버가 그 방식을 지원하지 않을 수 있습니다.",
                    code.map(|c| format!(" (os error {c})")).unwrap_or_default()
                ),
                (std::io::ErrorKind::ConnectionAborted, _) => format!("'{during}' 처리 중에 이 PC 쪽에서 연결이 끊겼습니다 ({err})."),
                (std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock, _) => format!("서버가 '{during}' 명령에 응답하지 않습니다."),
                (std::io::ErrorKind::ConnectionRefused, _) => "서버가 연결을 거부했습니다. 주소와 포트를 확인하세요.".to_string(),
                _ => format!("'{during}' 처리 중 연결 오류: {err}"),
            },
            FtpErr::Closed { during } => format!("서버가 '{during}' 명령을 처리하는 중에 연결을 닫았습니다."),
            FtpErr::Refused { during, reply } => match reply.code {
                530 => "사용자 이름이나 비밀번호가 맞지 않습니다.".to_string(),
                550 => format!("파일이나 폴더가 없거나 권한이 없습니다. ({during}: {} {})", reply.code, reply.message()),
                500 | 502 | 504 => format!("서버가 '{during}' 명령을 지원하지 않습니다. ({} {})", reply.code, reply.message()),
                425 | 426 => format!("데이터 연결을 만들지 못했습니다 ({during}: {} {}). 데이터 연결 모드를 바꿔 보세요.", reply.code, reply.message()),
                _ => format!("서버가 '{during}'을(를) 거절했습니다: {} {}", reply.code, reply.message()),
            },
            FtpErr::Data { during, what } => format!("{what} ('{during}')"),
            FtpErr::Text(t) => t.clone(),
            FtpErr::Cancelled => crate::remote::CANCELLED.to_string(),
        }
    }
}

pub struct Control {
    reader: BufReader<Io>,
    site: String,
    pub peer: SocketAddr,
    pub local: SocketAddr,
}

impl Control {
    /// Connects and reads the greeting (220, after any 120 "wait").
    pub fn connect(site: &str, addr: SocketAddr, timeout: Duration, io_timeout: Duration) -> Result<(Control, Reply), FtpErr> {
        log::add(site, format!("연결: {addr}"));
        let tcp = TcpStream::connect_timeout(&addr, timeout).map_err(|err| FtpErr::Io { during: "연결".into(), err })?;
        let _ = tcp.set_read_timeout(Some(io_timeout));
        let _ = tcp.set_write_timeout(Some(io_timeout));
        let _ = tcp.set_nodelay(true);
        let peer = tcp.peer_addr().map_err(|err| FtpErr::Io { during: "연결".into(), err })?;
        let local = tcp.local_addr().map_err(|err| FtpErr::Io { during: "연결".into(), err })?;
        log::add(site, format!("연결됨: 이 PC {local} → 서버 {peer}"));
        let mut c = Control { reader: BufReader::new(Io::Plain(tcp)), site: site.to_string(), peer, local };
        let mut hello = c.reply("인사말(220)")?;
        while hello.code == 120 {
            hello = c.reply("인사말(220)")?;
        }
        if hello.code != 220 {
            return Err(FtpErr::Refused { during: "연결".into(), reply: hello });
        }
        Ok((c, hello))
    }

    pub fn log(&self, line: impl AsRef<str>) {
        log::add(&self.site, line);
    }

    /// Sends a command; `shown` is how it appears in the log and messages (never a password).
    pub fn send(&mut self, line: &[u8], shown: &str) -> Result<(), FtpErr> {
        self.log(format!("> {}", log::redact(shown)));
        let mut out = line.to_vec();
        out.extend_from_slice(b"\r\n");
        let io = self.reader.get_mut();
        io.write_all(&out).and_then(|_| io.flush()).map_err(|err| FtpErr::Io { during: verb(shown), err })
    }

    /// Reads one reply (all lines of a multi-line one).
    pub fn reply(&mut self, during: &str) -> Result<Reply, FtpErr> {
        let mut text = Vec::new();
        let first = self.line(during)?;
        let code = parse_code(&first).ok_or_else(|| FtpErr::Text(format!("서버의 응답을 이해할 수 없습니다 ('{during}'): {}", readable(&first).trim())))?;
        let multi = first.get(3) == Some(&b'-');
        text.extend_from_slice(&first);
        if multi {
            let end = format!("{code} ");
            loop {
                let line = self.line(during)?;
                text.extend_from_slice(&line);
                if line.starts_with(end.as_bytes()) || line == format!("{code}\r\n").as_bytes() || line == format!("{code}\n").as_bytes() {
                    break;
                }
            }
        }
        let reply = Reply { code, text };
        for line in readable(&reply.text).lines() {
            self.log(format!("< {line}"));
        }
        Ok(reply)
    }

    fn line(&mut self, during: &str) -> Result<Vec<u8>, FtpErr> {
        let mut line = Vec::new();
        let n = self.reader.read_until(b'\n', &mut line).map_err(|err| FtpErr::Io { during: during.to_string(), err })?;
        if n == 0 {
            return Err(FtpErr::Closed { during: during.to_string() });
        }
        Ok(line)
    }

    pub fn cmd(&mut self, line: &[u8], shown: &str) -> Result<Reply, FtpErr> {
        self.send(line, shown)?;
        self.reply(&verb(shown))
    }

    pub fn cmd_str(&mut self, line: &str) -> Result<Reply, FtpErr> {
        self.cmd(line.as_bytes(), line)
    }

    /// AUTH TLS was accepted: the rest goes through TLS, the certificate checked by the OS.
    pub fn upgrade(self, tls: &native_tls::TlsConnector, host: &str) -> Result<Control, FtpErr> {
        let Control { reader, site, peer, local } = self;
        let Io::Plain(tcp) = reader.into_inner() else { return Err(FtpErr::Text("이미 TLS로 연결되어 있습니다.".into())) };
        let secure = tls.connect(host, tcp).map_err(|e| FtpErr::Text(certificate_words(&e.to_string())))?;
        log::add(&site, "TLS 연결됨 (서버 인증서 확인 통과)");
        Ok(Control { reader: BufReader::new(Io::Tls(Box::new(secure))), site, peer, local })
    }

    /// Closes the connection at once (QUIT is sent by the caller when there is time).
    pub fn shutdown(self) {
        let _ = self.reader.get_ref().tcp().shutdown(std::net::Shutdown::Both);
    }
}

/// The command word with its argument, without a password (`PASS ****`).
fn verb(shown: &str) -> String {
    log::redact(shown)
}

fn parse_code(line: &[u8]) -> Option<u32> {
    let digits = line.get(..3)?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

pub fn certificate_words(text: &str) -> String {
    let lower = text.to_lowercase();
    if lower.contains("certificate") || lower.contains("cert") || lower.contains("trust") || lower.contains("0x800b") || lower.contains("name") || lower.contains("chain") {
        format!("서버의 TLS 인증서를 확인할 수 없어 연결하지 않았습니다. 인증서가 만료됐거나, 신뢰할 수 없는 곳에서 발급됐거나, 서버 이름과 맞지 않습니다.\n({text})")
    } else {
        format!("TLS 연결에 실패했습니다: {text}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_says_which_command() {
        let e = FtpErr::Io { during: "EPSV".into(), err: std::io::Error::from_raw_os_error(10054) };
        assert!(e.dropped());
        let m = e.message();
        assert!(m.contains("'EPSV'") && m.contains("10054") && m.contains("강제로 끊었습니다"), "{m}");
        let refused = FtpErr::Refused { during: "EPSV".into(), reply: Reply { code: 502, text: b"502 Not implemented\r\n".to_vec() } };
        assert!(refused.unsupported() && refused.message().contains("지원하지 않습니다"));
        assert_eq!(parse_code(b"226 Done\r\n"), Some(226));
        assert_eq!(parse_code(b"ab"), None);
    }
}
