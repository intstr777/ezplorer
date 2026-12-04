//! The real Windows right-click menu, built by shell32 (IShellFolder::GetUIObjectOf ->
//! IContextMenu), the same component File Explorer asks for its item menus. Apps other than
//! File Explorer get the full classic menu (what the new Windows 11 menu shows under
//! "추가 옵션 표시"), with every shell extension the computer has installed.

use windows::core::{Interface, PCSTR, PCWSTR, PSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetKeyState, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Shell names for the places that aren't folders on disk.
pub const THIS_PC: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
pub const HOME: &str = "shell:::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}";

const FIRST_ID: u32 = 1;
const LAST_ID: u32 = 0x7FFF;

pub enum Outcome {
    /// The menu was closed without choosing anything.
    Nothing,
    /// The person chose a verb Ezplorer handles itself (so it acts inside this window).
    Own(String),
    /// Windows ran the command; its verb (may be empty) is given.
    Ran(String),
}

struct Menus {
    cm2: Option<IContextMenu2>,
    cm3: Option<IContextMenu3>,
}

/// Owner-drawn items ("연결 프로그램" icons) and lazily filled submenus ("보내기", "새로 만들기")
/// only work when the menu's messages reach the context menu object, so they're passed on.
unsafe extern "system" fn forward(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let menus = &*(data as *const Menus);
    match msg {
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR => {
            if let Some(c3) = &menus.cm3 {
                let mut r = LRESULT(0);
                if c3.HandleMenuMsg2(msg, wp, lp, Some(&mut r)).is_ok() {
                    return r;
                }
            } else if let Some(c2) = &menus.cm2 {
                if msg != WM_MENUCHAR && c2.HandleMenuMsg(msg, wp, lp).is_ok() {
                    return LRESULT(0);
                }
            }
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Shows the shell's menu for `names` (paths or shell names; they must share one parent folder)
/// at the mouse pointer. Verbs listed in `own_verbs` are returned instead of run.
/// Items inside archives have "열기" and "탐색" without verbs, and those would start File
/// Explorer: they are returned as "open" (`any_folder`: a folder is among the items; both are
/// then on top, and which of them is first and which is the default varies).
pub fn show(names: &[String], own_verbs: &[&str], in_archive: bool, any_folder: bool) -> Result<Outcome, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hwnd = GetActiveWindow();
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::new();
        for n in names {
            let w = wide(n);
            let mut p: *mut ITEMIDLIST = std::ptr::null_mut();
            if SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut p, 0, None).is_ok() && !p.is_null() {
                pidls.push(p);
            }
        }
        let result = (|| -> Result<Outcome, String> {
            if pidls.is_empty() {
                return Err("이 항목의 메뉴를 열 수 없습니다.".to_string());
            }
            let mut folder: Option<IShellFolder> = None;
            let mut children: Vec<*const ITEMIDLIST> = Vec::new();
            for &p in &pidls {
                let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
                let f: IShellFolder = SHBindToParent(p, Some(&mut child)).map_err(|e| e.message())?;
                if folder.is_none() {
                    folder = Some(f);
                }
                children.push(child as *const ITEMIDLIST);
            }
            let folder = folder.ok_or("no folder")?;
            let cm: IContextMenu = folder.GetUIObjectOf(hwnd, &children, None).map_err(|e| e.message())?;
            let menu = CreatePopupMenu().map_err(|e| e.message())?;
            let mut flags = CMF_NORMAL | CMF_EXPLORE | CMF_CANRENAME;
            if GetKeyState(VK_SHIFT.0 as i32) < 0 {
                flags |= CMF_EXTENDEDVERBS;
            }
            if let Err(e) = cm.QueryContextMenu(menu, 0, FIRST_ID, LAST_ID, flags) {
                let _ = DestroyMenu(menu);
                return Err(e.message());
            }
            let menus = Box::new(Menus {
                cm2: cm.cast().ok(),
                cm3: cm.cast().ok(),
            });
            let data = &*menus as *const Menus as usize;
            let subclassed = SetWindowSubclass(hwnd, Some(forward), 0xE2, data).as_bool();
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, pt.x, pt.y, hwnd, None).0 as u32;
            if subclassed {
                let _ = RemoveWindowSubclass(hwnd, Some(forward), 0xE2);
            }
            drop(menus);
            if cmd < FIRST_ID {
                let _ = DestroyMenu(menu);
                return Ok(Outcome::Nothing);
            }
            let id = (cmd - FIRST_ID) as usize;
            let mut buf = [0u16; 260];
            let default_id = GetMenuDefaultItem(menu, 0, GET_MENU_DEFAULT_ITEM_FLAGS(0));
            let mut verb = if cm
                .GetCommandString(id, GCS_VERBW, None, PSTR(buf.as_mut_ptr() as *mut u8), buf.len() as u32)
                .is_ok()
            {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
                String::from_utf16_lossy(&buf[..len])
            } else {
                String::new()
            };
            if in_archive && verb.is_empty() {
                let on_top = any_folder && (0..2).any(|pos| GetMenuItemID(menu, pos) == cmd);
                if cmd == default_id || on_top {
                    verb = "open".to_string();
                }
            }
            if in_archive && verb.is_empty() {
                // a cabinet's "복사" has no verb either
                let mut text = [0u16; 64];
                let n = GetMenuStringW(menu, cmd, Some(&mut text), MF_BYCOMMAND).max(0) as usize;
                let label = String::from_utf16_lossy(&text[..n]).replace('&', "");
                if label.starts_with("복사") || label.starts_with("Copy") {
                    verb = "copy".to_string();
                }
            }
            if own_verbs.iter().any(|v| v.eq_ignore_ascii_case(&verb)) {
                let _ = DestroyMenu(menu);
                return Ok(Outcome::Own(verb.to_lowercase()));
            }
            let mut info = CMINVOKECOMMANDINFOEX {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                // CMIC_MASK_UNICODE has the same value as SEE_MASK_UNICODE (0x4000)
                fMask: SEE_MASK_UNICODE | CMIC_MASK_PTINVOKE,
                hwnd,
                lpVerb: PCSTR(id as *const u8),
                lpVerbW: PCWSTR(id as *const u16),
                nShow: SW_SHOWNORMAL.0,
                ptInvoke: pt,
                ..Default::default()
            };
            if GetKeyState(VK_SHIFT.0 as i32) < 0 {
                info.fMask |= CMIC_MASK_SHIFT_DOWN;
            }
            if GetKeyState(VK_CONTROL.0 as i32) < 0 {
                info.fMask |= CMIC_MASK_CONTROL_DOWN;
            }
            let r = cm.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO);
            let _ = DestroyMenu(menu);
            r.map_err(|e| e.message())?;
            Ok(Outcome::Ran(verb.to_lowercase()))
        })();
        for p in pidls {
            ILFree(Some(p as *const ITEMIDLIST));
        }
        result
    }
}
