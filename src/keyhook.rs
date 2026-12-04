//! Sees the window's key presses as Windows sends them (WM_KEYDOWN / WM_SYSKEYDOWN), before
//! the window library turns some of them into clipboard events: it reads Shift+Delete as
//! "cut", Ctrl+Shift+C as plain "copy", and drops Ctrl+V / Shift+Insert entirely when the
//! clipboard holds files instead of text. File Explorer's shortcuts need the real keys.

use std::sync::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{WM_KEYDOWN, WM_SYSKEYDOWN};

#[derive(Clone, Copy, Debug)]
pub struct RawKey {
    /// Windows virtual-key code.
    pub vk: u16,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// The key is held down and this is an auto-repeat.
    pub repeat: bool,
}

static KEYS: Mutex<Vec<RawKey>> = Mutex::new(Vec::new());

unsafe extern "system" fn watch(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
        let key = RawKey {
            vk: wp.0 as u16,
            ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
            shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
            alt: GetKeyState(VK_MENU.0 as i32) < 0,
            repeat: (lp.0 >> 30) & 1 == 1,
        };
        if let Ok(mut q) = KEYS.lock() {
            if q.len() < 64 {
                q.push(key);
            }
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// Starts watching the window with this handle.
pub fn install(hwnd: isize) -> bool {
    unsafe { SetWindowSubclass(HWND(hwnd as *mut core::ffi::c_void), Some(watch), 0xE3, 0).as_bool() }
}

/// The key presses since the last call.
pub fn drain() -> Vec<RawKey> {
    KEYS.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
}
