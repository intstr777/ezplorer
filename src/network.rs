//! Shared folders on other computers: `\\PC` lists what that computer shares, `\\PC\share`
//! and below are ordinary folders. A share that wants a user name and password gets Windows'
//! own login window (the one File Explorer shows), and the computers File Explorer's 네트워크
//! shows are found through the same shell folder. See MECHANICS.md, "Network shares".

use crate::fsops::Entry;
use std::path::{Path, PathBuf};

/// Errors that mean "log in first": access denied, wrong user or password, no session yet,
/// another user name already connected.
const LOGIN_ERRORS: [u32; 5] = [5, 86, 1219, 1244, 1326];
/// What a listing that needs a login says, so the window can ask for one.
pub const LOGIN_NEEDED: &str = "이 공유 폴더를 열려면 로그인해야 합니다.";

/// `\\PC`, `\\PC\share`, ... (not `\\?\` or `\\.\` device paths).
pub fn is_unc(p: &Path) -> bool {
    let s = p.to_string_lossy();
    s.starts_with(r"\\") && !s.starts_with(r"\\?\") && !s.starts_with(r"\\.\") && s.len() > 2
}

/// The parts after `\\`: the computer, then the share, then folders.
fn parts(p: &Path) -> Vec<String> {
    p.to_string_lossy().trim_start_matches('\\').split('\\').filter(|s| !s.is_empty()).map(str::to_string).collect()
}

/// `\\PC` on its own: a computer, whose shares are listed.
pub fn is_server(p: &Path) -> bool {
    is_unc(p) && parts(p).len() == 1
}

/// `\\PC\share` (with or without the last `\`).
pub fn is_share(p: &Path) -> bool {
    is_unc(p) && parts(p).len() == 2
}

pub fn server(p: &Path) -> Option<String> {
    is_unc(p).then(|| parts(p).into_iter().next()).flatten()
}

/// One step up, through the computer: `\\PC\share` goes to `\\PC` (Windows' own parent stops
/// at the share). None for `\\PC` itself.
pub fn parent(p: &Path) -> Option<PathBuf> {
    let parts = parts(p);
    match parts.len() {
        0 | 1 => None,
        2 => Some(PathBuf::from(format!(r"\\{}", parts[0]))),
        _ => p.parent().map(Path::to_path_buf),
    }
}

/// The chain for the address bar: `\\PC`, `\\PC\share`, `\\PC\share\a`, ... with their names.
pub fn chain(p: &Path) -> Vec<(String, PathBuf)> {
    let parts = parts(p);
    let mut out = Vec::new();
    let mut at = String::from(r"\\");
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            at.push('\\');
        }
        at.push_str(part);
        out.push((part.clone(), PathBuf::from(&at)));
    }
    out
}

/// The name shown for a computer or share root (Rust's file_name has none for them).
pub fn title(p: &Path) -> Option<String> {
    (is_server(p) || is_share(p)).then(|| parts(p).pop()).flatten()
}

pub fn needs_login(code: u32) -> bool {
    LOGIN_ERRORS.contains(&code)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The folders a computer shares (not printers, not the hidden `C$`-style ones).
pub fn shares(server: &str) -> Result<Vec<Entry>, String> {
    use windows_sys::Win32::NetworkManagement::NetManagement::NetApiBufferFree;
    use windows_sys::Win32::Storage::FileSystem::{NetShareEnum, SHARE_INFO_1, STYPE_DISKTREE, STYPE_SPECIAL};
    let name = wide(&format!(r"\\{server}"));
    let mut buf: *mut u8 = std::ptr::null_mut();
    let (mut read, mut total, mut resume) = (0u32, 0u32, 0u32);
    let code = unsafe { NetShareEnum(name.as_ptr(), 1, &mut buf, u32::MAX, &mut read, &mut total, &mut resume) };
    if code != 0 {
        if !buf.is_null() {
            unsafe { NetApiBufferFree(buf as _) };
        }
        return Err(explain(code));
    }
    let mut out = Vec::new();
    unsafe {
        let list = std::slice::from_raw_parts(buf as *const SHARE_INFO_1, read as usize);
        for share in list {
            let kind = share.shi1_type;
            let name = read_wide(share.shi1_netname);
            if kind & 0xFF != STYPE_DISKTREE || kind & STYPE_SPECIAL != 0 || name.ends_with('$') || name.is_empty() {
                continue;
            }
            out.push(Entry {
                path: PathBuf::from(format!(r"\\{server}\{name}")),
                name,
                is_dir: true,
                size: 0,
                modified: None,
                created: None,
                hidden: false,
                ext: String::new(),
                location: None,
            });
        }
        NetApiBufferFree(buf as _);
    }
    Ok(out)
}

unsafe fn read_wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

/// The message for a network error, with the login marker when a login would help.
pub fn explain(code: u32) -> String {
    if needs_login(code) {
        return LOGIN_NEEDED.to_string();
    }
    match code {
        53 | 67 | 1231 | 1203 | 2250 => "네트워크 위치를 찾을 수 없습니다. 컴퓨터 이름과 공유 이름, 그 컴퓨터가 켜져 있는지 확인하세요.".to_string(),
        64 | 59 | 1222 => "네트워크 연결이 끊어졌거나 응답이 없습니다.".to_string(),
        _ => format!("네트워크 위치를 열 수 없습니다. (오류 {code})"),
    }
}

/// A folder listing's error in these words when it is a login or network one (others keep
/// their usual wording).
pub fn explain_io(e: &std::io::Error) -> Option<String> {
    let code = e.raw_os_error()? as u32;
    (needs_login(code) || matches!(code, 53 | 59 | 64 | 67 | 1203 | 1222 | 1231 | 2250)).then(|| explain(code))
}

/// Shows Windows' login window for a share (or a computer, through its `IPC$`) and connects
/// with what the person types; "remember" there is Windows' own. Ok when connected.
pub fn connect(p: &Path, hwnd: isize) -> Result<(), String> {
    use windows_sys::Win32::NetworkManagement::WNet::{
        WNetAddConnection3W, CONNECT_INTERACTIVE, CONNECT_PROMPT, NETRESOURCEW, RESOURCETYPE_ANY, RESOURCETYPE_DISK,
    };
    let parts = parts(p);
    let (remote, kind) = match parts.len() {
        0 => return Err("네트워크 위치가 아닙니다.".to_string()),
        1 => (format!(r"\\{}\IPC$", parts[0]), RESOURCETYPE_ANY),
        _ => (format!(r"\\{}\{}", parts[0], parts[1]), RESOURCETYPE_DISK),
    };
    let mut remote = wide(&remote);
    let resource = NETRESOURCEW {
        dwScope: 0,
        dwType: kind,
        dwDisplayType: 0,
        dwUsage: 0,
        lpLocalName: std::ptr::null_mut(),
        lpRemoteName: remote.as_mut_ptr(),
        lpComment: std::ptr::null_mut(),
        lpProvider: std::ptr::null_mut(),
    };
    let code = unsafe {
        WNetAddConnection3W(hwnd as _, &resource, std::ptr::null(), std::ptr::null(), CONNECT_INTERACTIVE | CONNECT_PROMPT)
    };
    match code {
        0 => Ok(()),
        1223 => Err("로그인을 취소했습니다.".to_string()),
        other => Err(explain(other).replace(LOGIN_NEEDED, "사용자 이름이나 암호가 맞지 않습니다.")),
    }
}

/// The computers File Explorer's 네트워크 shows (network discovery has to be on), as `\\PC`
/// names. Slow (seconds): run it on a thread of its own.
pub fn discover() -> Vec<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx};
    use windows::Win32::UI::Shell::{BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SIGDN_DESKTOPABSOLUTEPARSING};
    let _apartment = crate::archive::Apartment::enter();
    let mut out = Vec::new();
    unsafe {
        let name = wide("::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}");
        let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(name.as_ptr()), None::<&IBindCtx>) else { return out };
        let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None::<&IBindCtx>, &BHID_EnumItems) else { return out };
        loop {
            let mut one = [None];
            let mut got = 0u32;
            if items.Next(&mut one, Some(&mut got)).is_err() {
                break;
            }
            let (Some(item), 1..) = (one[0].take(), got) else { break };
            if let Ok(text) = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) {
                if let Ok(s) = text.to_string() {
                    let p = PathBuf::from(&s);
                    if is_server(&p) {
                        out.extend(server(&p));
                    }
                }
                CoTaskMemFree(Some(text.0 as *const core::ffi::c_void));
            }
        }
    }
    out.sort_by_key(|s| s.to_lowercase());
    out.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_paths() {
        let p = |s: &str| PathBuf::from(s);
        assert!(is_server(&p(r"\\NAS")) && is_server(&p(r"\\NAS\")));
        assert!(is_share(&p(r"\\NAS\사진")) && !is_server(&p(r"\\NAS\사진")));
        assert!(!is_unc(&p(r"C:\Users")) && !is_unc(&p(r"\\?\C:\x")) && !is_unc(&p(r"\\")));
        assert_eq!(parent(&p(r"\\NAS\사진\2026")), Some(p(r"\\NAS\사진")));
        assert_eq!(parent(&p(r"\\NAS\사진")), Some(p(r"\\NAS")));
        assert_eq!(parent(&p(r"\\NAS\사진\")), Some(p(r"\\NAS")));
        assert_eq!(parent(&p(r"\\NAS")), None);
        assert_eq!(server(&p(r"\\NAS\사진\2026")).as_deref(), Some("NAS"));
        let names: Vec<String> = chain(&p(r"\\NAS\사진\2026")).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["NAS", "사진", "2026"]);
        assert_eq!(chain(&p(r"\\NAS\사진"))[1].1, p(r"\\NAS\사진"));
        assert_eq!(title(&p(r"\\NAS\사진\")).as_deref(), Some("사진"));
        assert_eq!(title(&p(r"\\NAS\사진\2026")), None);
    }

    #[test]
    fn logins_are_asked_for_the_right_errors() {
        assert!(needs_login(5) && needs_login(1326) && !needs_login(53));
        assert_eq!(explain(1326), LOGIN_NEEDED);
        assert!(explain(53).contains("찾을 수 없습니다"));
    }

    /// This computer's own shares, read the way another computer's are (`\\localhost`).
    #[test]
    fn this_computers_shares_can_be_listed() {
        let listed = shares("localhost");
        assert!(listed.is_ok(), "{listed:?}");
        assert!(listed.unwrap().iter().all(|e| e.is_dir && !e.name.ends_with('$')));
    }
}
