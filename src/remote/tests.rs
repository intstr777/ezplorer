//! The protocol modules against the local test servers (testserver.rs).

use super::testserver::{self, PASSWORD, USER};
use super::*;
use std::sync::OnceLock;

/// An OpenSSH ed25519 key encrypted with the passphrase "test" (russh-keys' own test key).
const KEY_WITH_PASSPHRASE: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABD1phlku5
A2G7Q9iP+DcOc9AAAAEAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAIHeLC1lWiCYrXsf/
85O/pkbUFZ6OGIt49PX3nw8iRoXEAAAAkKRF0st5ZI7xxo9g6A4m4l6NarkQre3mycqNXQ
dP3jryYgvsCIBAA5jMWSjrmnOTXhidqcOy4xYCrAttzSnZ/cUadfBenL+DQq6neffw7j8r
0tbCxVGp6yCQlKrgSZf6c0Hy7dNEIU2bJFGxLe6/kWChcUAt/5Ll5rI7DVQPJdLgehLzvv
sJWR7W+cGvJ/vLsw==
-----END OPENSSH PRIVATE KEY-----";

/// One known_hosts file for every test (the variable is shared by the whole test process).
fn known_hosts() -> PathBuf {
    static FILE: OnceLock<PathBuf> = OnceLock::new();
    FILE.get_or_init(|| {
        let f = testserver::scratch("known").join("known_hosts");
        std::env::set_var("EZPLORER_KNOWN_HOSTS", &f);
        f
    })
    .clone()
}

fn site(protocol: Protocol, port: u16) -> Site {
    Site { id: Site::new_id(), host: "127.0.0.1".into(), port, user: USER.into(), protocol, ..Default::default() }
}

fn password() -> Secrets {
    Secrets { password: Some(PASSWORD.into()), passphrase: None }
}

fn yes() -> sftp::AskHostKey {
    Arc::new(|_| true)
}

use std::sync::Arc;

/// Lists, uploads, downloads, makes, renames and removes through any client.
fn round_trip(c: &mut dyn Client, root: &Path) {
    let here = testserver::scratch("local");
    std::fs::write(here.join("보고서.txt"), "안녕 ".repeat(30_000)).unwrap();
    c.mkdir("/새 폴더").unwrap();
    let mut seen = 0;
    c.upload(&here.join("보고서.txt"), "/새 폴더/보고서.txt", &mut |n| {
        seen = n;
        true
    })
    .unwrap();
    assert_eq!(seen, std::fs::metadata(here.join("보고서.txt")).unwrap().len(), "progress reaches the end");
    assert_eq!(std::fs::read(root.join("새 폴더").join("보고서.txt")).unwrap(), std::fs::read(here.join("보고서.txt")).unwrap());
    let listed = c.list("/새 폴더").unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].name.as_str(), listed[0].is_dir, listed[0].size), ("보고서.txt", false, 30_000 * "안녕 ".len() as u64));
    assert!(c.list("/").unwrap().iter().any(|e| e.name == "새 폴더" && e.is_dir));
    c.download("/새 폴더/보고서.txt", &here.join("받음.txt"), &mut |_| true).unwrap();
    assert_eq!(std::fs::read(here.join("받음.txt")).unwrap(), std::fs::read(here.join("보고서.txt")).unwrap());
    c.rename("/새 폴더/보고서.txt", "/새 폴더/이름 바뀜.txt").unwrap();
    assert!(root.join("새 폴더").join("이름 바뀜.txt").is_file());
    c.remove_file("/새 폴더/이름 바뀜.txt").unwrap();
    c.remove_dir("/새 폴더").unwrap();
    assert!(!root.join("새 폴더").exists());
    assert!(c.list("/없는 폴더").is_err());
    // a cancelled transfer leaves nothing half done here (last: FTP opens its session again after)
    c.upload(&here.join("보고서.txt"), "/취소용.txt", &mut |_| true).unwrap();
    assert_eq!(c.download("/취소용.txt", &here.join("취소.txt"), &mut |_| false), Err(CANCELLED.to_string()));
    assert!(!here.join("취소.txt").exists());
}

#[test]
fn sftp_with_a_password() {
    known_hosts();
    let root = testserver::scratch("sftp");
    let (port, host_key) = testserver::sftp(root.clone(), None);
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ask: sftp::AskHostKey = {
        let asked = asked.clone();
        Arc::new(move |q| {
            asked.lock().unwrap().push(q);
            true
        })
    };
    let mut c = sftp::connect(&site(Protocol::Sftp, port), &password(), ask.clone()).unwrap();
    {
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 1, "a new server's key is asked about");
        assert!(!asked[0].changed && asked[0].fingerprint == format!("SHA256:{}", host_key.fingerprint()));
    }
    assert_eq!(c.home().unwrap(), "/");
    round_trip(&mut c, &root);
    c.close();
    // trusted once, remembered: no question the second time
    let mut again = sftp::connect(&site(Protocol::Sftp, port), &password(), ask).unwrap();
    assert_eq!(asked.lock().unwrap().len(), 1);
    again.close();
    // a wrong password
    let wrong = Secrets { password: Some("nope".into()), passphrase: None };
    let e = sftp::connect(&site(Protocol::Sftp, port), &wrong, yes()).err().unwrap();
    assert!(e.contains("비밀번호가 맞지 않습니다"), "{e}");
}

#[test]
fn sftp_host_key_refused_or_changed() {
    let file = known_hosts();
    let root = testserver::scratch("sftp-keys");
    let (port, _) = testserver::sftp(root, None);
    let e = sftp::connect(&site(Protocol::Sftp, port), &password(), Arc::new(|_| false)).err().unwrap();
    assert!(e.contains("신뢰하지 않아"), "{e}");
    // another key recorded for this server: it changed
    let other = russh_keys::key::KeyPair::generate_ed25519().unwrap().clone_public_key().unwrap();
    russh_keys::learn_known_hosts_path("127.0.0.1", port, &other, &file).unwrap();
    let changed = Arc::new(std::sync::Mutex::new(false));
    let seen = changed.clone();
    let e = sftp::connect(&site(Protocol::Sftp, port), &password(), Arc::new(move |q| {
        *seen.lock().unwrap() = q.changed;
        false
    }))
    .err()
    .unwrap();
    assert!(*changed.lock().unwrap(), "the question says the key changed");
    assert!(e.contains("달라"), "{e}");
}

#[test]
fn sftp_with_a_key_file_and_passphrase() {
    known_hosts();
    let dir = testserver::scratch("key");
    let key_file = dir.join("id_ed25519");
    std::fs::write(&key_file, KEY_WITH_PASSPHRASE).unwrap();
    let public = sftp::load_key(&key_file, Some("test")).unwrap().clone_public_key().unwrap();
    let root = testserver::scratch("sftp-key");
    let (port, _) = testserver::sftp(root.clone(), Some(public));
    let mut s = site(Protocol::Sftp, port);
    s.login = Login::KeyFile;
    s.key_file = key_file.to_string_lossy().to_string();
    let with = |p: Option<&str>| Secrets { password: None, passphrase: p.map(str::to_string) };
    let e = sftp::connect(&s, &with(None), yes()).err().unwrap();
    assert!(e.contains("암호(passphrase)가 걸려"), "{e}");
    let e = sftp::connect(&s, &with(Some("wrong")), yes()).err().unwrap();
    assert!(e.contains("암호(passphrase)"), "{e}");
    let mut c = sftp::connect(&s, &with(Some("test")), yes()).unwrap();
    std::fs::write(root.join("hello.txt"), "hi").unwrap();
    assert!(c.list("/").unwrap().iter().any(|e| e.name == "hello.txt"));
    c.close();
}

fn go() -> Arc<std::sync::atomic::AtomicBool> {
    Arc::new(std::sync::atomic::AtomicBool::new(false))
}

fn ftp_site(port: u16, mode: DataMode) -> Site {
    Site { ftp_mode: mode, ..site(Protocol::Ftp, port) }
}

fn logged(site: &Site) -> String {
    log::lines(&site.id).join("\n")
}

#[test]
fn ftp_with_a_password_and_anonymous() {
    let root = testserver::scratch("ftp");
    let port = testserver::ftp(root.clone(), true);
    let s = site(Protocol::Ftp, port);
    let mut c = ftp::connect(&s, &password(), go()).unwrap();
    assert_eq!(c.home().unwrap(), "/");
    round_trip(&mut c, &root);
    c.close();
    // the log has the conversation, never the password
    let text = logged(&s);
    assert!(text.contains("> USER tester") && text.contains("> PASS ****") && text.contains("< 230"), "{text}");
    assert!(text.contains("> OPTS UTF8 ON"), "FEAT lists UTF8: UTF-8 is switched on\n{text}");
    assert!(!text.contains(PASSWORD) && !text.contains("비밀"), "the password never reaches the log");
    let mut anon = site(Protocol::Ftp, port);
    anon.login = Login::Anonymous;
    let mut c = ftp::connect(&anon, &Secrets::default(), go()).unwrap();
    assert!(c.list("/").is_ok());
    c.close();
    let wrong = Secrets { password: Some("nope".into()), passphrase: None };
    let e = ftp::connect(&site(Protocol::Ftp, port), &wrong, go()).err().unwrap();
    assert!(e.contains("비밀번호가 맞지 않습니다"), "{e}");
    // a server without anonymous logins says so
    let closed = testserver::ftp(testserver::scratch("ftp-closed"), false);
    let mut anon = site(Protocol::Ftp, closed);
    anon.login = Login::Anonymous;
    let e = ftp::connect(&anon, &Secrets::default(), go()).err().unwrap();
    assert!(e.contains("익명 로그인을 받지 않습니다"), "{e}");
}

#[test]
fn ftps_needs_a_tls_server() {
    let port = testserver::ftp(testserver::scratch("ftps"), true);
    // the test server has no TLS: AUTH TLS is refused, and nothing goes out unprotected
    let s = site(Protocol::Ftps, port);
    let e = ftp::connect(&s, &password(), go()).err().unwrap();
    assert!(e.contains("FTPS(TLS)를 지원하지 않습니다"), "{e}");
    assert!(!logged(&s).contains("PASS"), "no login was sent without TLS");
}

#[test]
fn ftp_auto_gets_past_a_server_that_resets_on_epsv() {
    // like DaFTP: EPSV resets the connection (and here PASV too); PORT works
    let root = testserver::scratch("ftp-daftp");
    std::fs::write(root.join("a.txt"), "a").unwrap();
    let server = testserver::FtpServer { pasv: testserver::Answer::Reset, epsv: testserver::Answer::Reset, ..Default::default() };
    let port = server.start(root.clone());
    let s = ftp_site(port, DataMode::Auto);
    let mut c = ftp::connect(&s, &password(), go()).unwrap();
    let listed = c.list("/").unwrap();
    assert!(listed.iter().any(|e| e.name == "a.txt"));
    assert_eq!(c.take_learned(), Some(DataMode::Active), "the mode that worked is kept for next time");
    assert_eq!(server.count("USER"), 3, "connected and logged in again after each reset");
    let text = logged(&s);
    assert!(text.contains("모드 전환: Passive (PASV) → Extended Passive (EPSV)") && text.contains("모드 전환: Extended Passive (EPSV) → Active (PORT)"), "{text}");
    assert!(text.contains("재접속·재로그인 성공") && text.contains("데이터 연결 모드 결정: Active (PORT)"), "{text}");
    // the whole round in the mode found
    round_trip(&mut c, &root);
    c.close();
    // next time: PORT first, no PASV / EPSV tried
    let (pasv, users) = (server.count("PASV"), server.count("USER"));
    let mut c = ftp::connect(&Site { ftp_learned: Some(DataMode::Active), ..s.clone() }, &password(), go()).unwrap();
    assert!(c.list("/").is_ok());
    assert_eq!((server.count("PASV"), server.count("EPSV"), server.count("USER")), (pasv, 1, users + 1));
    assert_eq!(c.take_learned(), None, "nothing new learned");
    c.close();
}

#[test]
fn ftp_fixed_epsv_says_which_command_failed() {
    let root = testserver::scratch("ftp-epsv");
    let port = testserver::FtpServer { epsv: testserver::Answer::Reset, ..Default::default() }.start(root);
    let s = ftp_site(port, DataMode::ExtendedPassive);
    let mut c = ftp::connect(&s, &password(), go()).unwrap();
    let e = c.list("/").err().unwrap();
    assert!(e.contains("'EPSV'") && e.contains("강제로 끊었습니다"), "{e}");
    if cfg!(windows) {
        assert!(e.contains("os error 10054"), "{e}");
    }
    // a fixed mode is not switched; the session is opened again for the next request
    assert!(!logged(&s).contains("모드 전환"));
    assert!(c.list("/").is_err());
    c.close();
}

#[test]
fn ftp_every_data_mode_works() {
    for mode in [DataMode::Passive, DataMode::ExtendedPassive, DataMode::Active, DataMode::ExtendedActive] {
        let root = testserver::scratch("ftp-mode");
        let server = testserver::FtpServer::default();
        let port = server.start(root.clone());
        let s = ftp_site(port, mode);
        let mut c = ftp::connect(&s, &password(), go()).unwrap();
        round_trip(&mut c, &root);
        c.close();
        assert!(server.count(mode.command()) > 0, "{mode:?}");
        for other in DataMode::ALL.iter().filter(|m| **m != mode && **m != DataMode::Auto) {
            assert_eq!(server.count(other.command()), 0, "{mode:?} only, not {other:?}");
        }
    }
}

#[test]
fn ftp_upload_is_never_sent_twice() {
    let root = testserver::scratch("ftp-stor");
    let server = testserver::FtpServer { reset_on_stor: true, ..Default::default() };
    let port = server.start(root.clone());
    let s = ftp_site(port, DataMode::Auto);
    let here = testserver::scratch("ftp-stor-local");
    std::fs::write(here.join("big.bin"), vec![7u8; 4 * 1024 * 1024]).unwrap();
    let mut c = ftp::connect(&s, &password(), go()).unwrap();
    assert!(c.upload(&here.join("big.bin"), "/big.bin", &mut |_| true).is_err());
    assert_eq!(server.count("STOR"), 1, "an upload the server started is not sent again");
    assert!(logged(&s).contains("다시 보내지 않음"), "{}", logged(&s));
    // the session comes back for the next request
    assert!(c.list("/").is_ok());
    c.close();
}

#[test]
fn ftp_cp949_names_and_names_that_dont_decode() {
    let root = testserver::scratch("ftp-cp949");
    std::fs::write(root.join("한글 문서.txt"), "가나다").unwrap();
    std::fs::write(root.join("odd.txt"), "odd").unwrap();
    let odd = vec![0xFF, b'o', b'd', b'd', b'.', b't', b'x', b't'];
    let server = testserver::FtpServer { utf8: false, raw_names: vec![(odd, "odd.txt".into())], ..Default::default() };
    let port = server.start(root.clone());
    let here = testserver::scratch("ftp-cp949-local");
    for encoding in [NameEncoding::Auto, NameEncoding::Cp949] {
        let s = Site { ftp_encoding: encoding, ..ftp_site(port, DataMode::Auto) };
        let mut c = ftp::connect(&s, &password(), go()).unwrap();
        let names: Vec<String> = c.list("/").unwrap().into_iter().map(|e| e.name).collect();
        assert!(names.iter().any(|n| n == "한글 문서.txt"), "{names:?}");
        let shown = names.iter().find(|n| n.ends_with("odd.txt") && n.contains('\u{FFFD}')).cloned().expect("the odd name is listed");
        c.download("/한글 문서.txt", &here.join("한글.txt"), &mut |_| true).unwrap();
        assert_eq!(std::fs::read_to_string(here.join("한글.txt")).unwrap(), "가나다");
        // a name that isn't valid CP949 is reached by the server's own bytes
        c.download(&format!("/{shown}"), &here.join("odd.txt"), &mut |_| true).unwrap();
        assert_eq!(std::fs::read_to_string(here.join("odd.txt")).unwrap(), "odd");
        // new names go out in CP949
        c.mkdir("/새 폴더").unwrap();
        assert!(root.join("새 폴더").is_dir());
        c.upload(&here.join("한글.txt"), "/새 폴더/올림 파일.txt", &mut |_| true).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("새 폴더").join("올림 파일.txt")).unwrap(), "가나다");
        assert!(c.list("/새 폴더").unwrap().iter().any(|e| e.name == "올림 파일.txt"));
        c.rename("/새 폴더/올림 파일.txt", "/새 폴더/바뀐 이름.txt").unwrap();
        c.remove_file("/새 폴더/바뀐 이름.txt").unwrap();
        c.remove_dir("/새 폴더").unwrap();
        assert!(!root.join("새 폴더").exists());
        let text = logged(&s);
        assert!(!text.contains("OPTS UTF8"), "FEAT has no UTF8: not asked\n{text}");
        assert!(text.contains("파일 이름 인코딩"), "{text}");
        c.close();
    }
    // renamed and deleted by its own bytes too
    let s = ftp_site(port, DataMode::Auto);
    let mut c = ftp::connect(&s, &password(), go()).unwrap();
    let shown = c.list("/").unwrap().into_iter().map(|e| e.name).find(|n| n.ends_with("odd.txt")).unwrap();
    c.remove_file(&format!("/{shown}")).unwrap();
    assert!(!root.join("odd.txt").exists());
    c.close();
}

#[test]
fn ftp_old_server_without_feat_and_a_windows_listing() {
    let root = testserver::scratch("ftp-old");
    std::fs::create_dir(root.join("My Docs")).unwrap();
    std::fs::write(root.join("a  b [1].txt"), "0123456789").unwrap();
    let server = testserver::FtpServer { feat: false, dos_list: true, ..Default::default() };
    let port = server.start(root.clone());
    let s = ftp_site(port, DataMode::Auto);
    let mut c = ftp::connect(&s, &password(), go()).unwrap();
    let listed = c.list("/").unwrap();
    let docs = listed.iter().find(|e| e.name == "My Docs").expect("a folder with a space");
    assert!(docs.is_dir);
    let file = listed.iter().find(|e| e.name == "a  b [1].txt").expect("spaces and brackets kept");
    assert_eq!((file.is_dir, file.size), (false, 10));
    assert!(file.modified.is_some());
    assert!(logged(&s).contains("FEAT를 지원하지 않는 서버"));
    round_trip(&mut c, &root);
    c.close();
}

#[test]
fn ftp_mlsd_when_the_server_has_it() {
    let root = testserver::scratch("ftp-mlsd");
    std::fs::write(root.join("x y.txt"), "12345").unwrap();
    let server = testserver::FtpServer { mlsd: true, ..Default::default() };
    let port = server.start(root.clone());
    let mut c = ftp::connect(&ftp_site(port, DataMode::Auto), &password(), go()).unwrap();
    let listed = c.list("/").unwrap();
    let f = listed.iter().find(|e| e.name == "x y.txt").unwrap();
    assert_eq!(f.size, 5);
    assert!(server.count("MLSD") > 0 && server.count("LIST") == 0);
    round_trip(&mut c, &root);
    c.close();
}

#[test]
fn ftp_active_mode_lets_in_only_the_server() {
    // the "server" connects back from another address than its own: refused, then a clear error
    let root = testserver::scratch("ftp-host");
    let server = testserver::FtpServer { connect_back_from: Some("127.0.0.2".parse().unwrap()), ..Default::default() };
    let port = server.start(root);
    let s = ftp_site(port, DataMode::Active);
    let mut c = ftp::connect(&s, &password(), go()).unwrap();
    c.set_accept_wait(std::time::Duration::from_secs(3));
    let e = c.list("/").err().unwrap();
    assert!(e.contains("방화벽"), "{e}");
    let text = logged(&s);
    assert!(text.contains("데이터 연결 차단: 서버가 아닌 주소 127.0.0.2"), "{text}");
    c.close();
}

#[test]
fn ftp_auto_moves_past_a_refused_mode_without_reconnecting() {
    // PASV answered 502 (not supported): EPSV next, on the same connection
    let root = testserver::scratch("ftp-502");
    let server = testserver::FtpServer { pasv: testserver::Answer::Refuse, port: testserver::Answer::Refuse, ..Default::default() };
    let port = server.start(root.clone());
    let s = ftp_site(port, DataMode::Auto);
    let mut c = ftp::connect(&s, &password(), go()).unwrap();
    round_trip(&mut c, &root);
    assert_eq!(c.take_learned(), Some(DataMode::ExtendedPassive));
    assert_eq!(server.count("USER"), 1, "no reconnection for a plain refusal");
    assert_eq!(server.count("PASV"), 1, "the refused mode is tried once, then the one that worked is kept");
    c.close();
}

#[test]
fn ftp_connecting_can_be_cancelled() {    let port = testserver::ftp(testserver::scratch("ftp-cancel"), false);
    let stop = go();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(ftp::connect(&site(Protocol::Ftp, port), &password(), stop).err().as_deref(), Some(CANCELLED));
}
#[test]
fn the_worker_and_its_operations() {
    known_hosts();
    let root = testserver::scratch("worker");
    std::fs::create_dir_all(root.join("docs").join("inner")).unwrap();
    std::fs::write(root.join("docs").join("a.txt"), "a").unwrap();
    std::fs::write(root.join("docs").join("inner").join("b.txt"), "bb").unwrap();
    let (port, _) = testserver::sftp(root.clone(), None);
    let s = site(Protocol::Sftp, port);
    let id = s.id.clone();
    worker::connect(s, password());
    let wait = |what: &dyn Fn(&worker::Event) -> bool| -> worker::Event {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < until {
            for e in worker::poll() {
                if let worker::Event::HostKey { reply, .. } = &e {
                    let _ = reply.send(true);
                    continue;
                }
                if what(&e) {
                    return e;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("no event in time");
    };
    let home = match wait(&|e| matches!(e, worker::Event::Connected { .. } | worker::Event::Failed { .. })) {
        worker::Event::Connected { home, .. } => home,
        worker::Event::Failed { error, .. } => panic!("{error}"),
        _ => unreachable!(),
    };
    assert_eq!(home, "/");
    assert!(worker::is_connected(&id));
    // a listing for a pane, off the caller's thread
    let rows = worker::list(&place(&id, "/docs")).recv().unwrap().unwrap();
    let mut names: Vec<String> = rows.iter().map(|e| e.name.clone()).collect();
    names.sort();
    assert_eq!(names, ["a.txt", "inner"]);
    assert_eq!(rows.iter().find(|e| e.name == "inner").unwrap().path, place(&id, "/docs/inner"));
    let finished = |op: u64| match wait(&|e| matches!(e, worker::Event::Finished { op: o, .. } if *o == op)) {
        worker::Event::Finished { result, .. } => result,
        _ => unreachable!(),
    };
    // a folder downloaded with everything in it; again: a numbered copy, nothing overwritten
    let here = testserver::scratch("worker-local");
    let docs = ops::Item { path: "/docs".into(), is_dir: true, size: 0 };
    let op = worker::run(&id, ops::download(id.clone(), vec![docs.clone()], here.clone(), false)).unwrap();
    let out = finished(op).unwrap();
    assert_eq!(std::fs::read_to_string(here.join("docs").join("inner").join("b.txt")).unwrap(), "bb");
    assert!(out.refresh.contains(&here));
    let op = worker::run(&id, ops::download(id.clone(), vec![docs.clone()], here.clone(), false)).unwrap();
    finished(op).unwrap();
    assert!(here.join("docs (2)").join("a.txt").is_file());
    // uploaded back under another folder
    let op = worker::run(&id, ops::mkdir(id.clone(), "/".into(), "올림".into(), false)).unwrap();
    finished(op).unwrap();
    let op = worker::run(&id, ops::upload(id.clone(), vec![here.join("docs")], "/올림".into(), false)).unwrap();
    finished(op).unwrap();
    assert_eq!(std::fs::read_to_string(root.join("올림").join("docs").join("inner").join("b.txt")).unwrap(), "bb");
    // moved within the site (a rename), copied within it, renamed, then deleted
    let op = worker::run(&id, ops::within(id.clone(), vec![ops::Item { path: "/올림/docs".into(), is_dir: true, size: 0 }], "/".into(), true)).unwrap();
    finished(op).unwrap();
    assert!(root.join("docs (2)").join("inner").join("b.txt").is_file() && !root.join("올림").join("docs").exists());
    let op = worker::run(&id, ops::within(id.clone(), vec![ops::Item { path: "/docs/a.txt".into(), is_dir: false, size: 1 }], "/올림".into(), false)).unwrap();
    finished(op).unwrap();
    assert!(root.join("올림").join("a.txt").is_file() && root.join("docs").join("a.txt").is_file());
    let op = worker::run(&id, ops::rename(id.clone(), "/올림/a.txt".into(), "b.txt".into())).unwrap();
    finished(op).unwrap();
    let op = worker::run(&id, ops::delete(id.clone(), vec![ops::Item { path: "/docs (2)".into(), is_dir: true, size: 0 }, ops::Item { path: "/올림".into(), is_dir: true, size: 0 }])).unwrap();
    finished(op).unwrap();
    assert!(!root.join("docs (2)").exists() && !root.join("올림").exists() && root.join("docs").exists());
    // a file opened from the site comes down to a private temporary folder
    let op = worker::run(&id, ops::open(ops::Item { path: "/docs/a.txt".into(), is_dir: false, size: 1 })).unwrap();
    let opened = finished(op).unwrap().open.unwrap();
    assert_eq!(std::fs::read_to_string(&opened).unwrap(), "a");
    // the same move from this computer: the originals go to the Recycle Bin only after arrival
    // (not tried here, so the person's Recycle Bin is left alone)
    worker::disconnect(&id);
    assert!(!worker::is_connected(&id));
    assert_eq!(worker::list(&place(&id, "/")).recv().unwrap().err().as_deref(), Some(worker::NOT_CONNECTED));
}
