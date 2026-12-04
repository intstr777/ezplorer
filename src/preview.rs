//! The preview pane, hosted the way File Explorer does it: the file type's registered preview
//! handler (IPreviewHandler, found through the shell's association
//! {8895b1c6-b41f-4c1c-a562-0d564250836f}) is created, given the file and a child window inside
//! Ezplorer's window, and draws the preview itself (PDF, Word, Excel, pictures, text, video...).

use std::path::{Path, PathBuf};
use windows::core::{Interface, IUnknown, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::System::Com::{
    CLSIDFromString, CoCreateInstance, CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, STGM_READ, STGM_SHARE_DENY_NONE,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithStream};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const PREVIEW_HANDLER_KEY: &str = "{8895b1c6-b41f-4c1c-a562-0d564250836f}";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Nothing selected.
    Empty,
    Showing,
    /// No preview handler for this file, or it failed.
    Unavailable,
}

pub struct Previewer {
    parent: HWND,
    host: HWND,
    path: Option<PathBuf>,
    handler: Option<IPreviewHandler>,
    rect: (i32, i32, i32, i32),
    shown: bool,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The preview handler registered for a file's type, as File Explorer looks it up.
fn handler_clsid(path: &Path) -> Option<GUID> {
    let ext = format!(".{}", path.extension()?.to_string_lossy());
    let ext = wide(&ext);
    let key = wide(PREVIEW_HANDLER_KEY);
    let mut buf = [0u16; 128];
    let mut len = buf.len() as u32;
    unsafe {
        AssocQueryStringW(
            ASSOCF_INIT_DEFAULTTOSTAR,
            ASSOCSTR_SHELLEXTENSION,
            PCWSTR(ext.as_ptr()),
            PCWSTR(key.as_ptr()),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()
        .ok()?;
        CLSIDFromString(PCWSTR(buf.as_ptr())).ok()
    }
}

/// Notes for testing, only when EZPLORER_PREVIEW_LOG names a file.
fn log(msg: &str) {
    if let Some(p) = std::env::var_os("EZPLORER_PREVIEW_LOG") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", msg);
        }
    }
}

unsafe fn open_handler(path: &Path, host: HWND, rc: &RECT) -> windows::core::Result<IPreviewHandler> {
    let clsid = handler_clsid(path).ok_or_else(windows::core::Error::empty)?;
    log(&format!("handler {:?}", clsid));
    // most handlers run in Windows' preview host process (prevhost.exe), like in File Explorer
    let unk: IUnknown = CoCreateInstance(&clsid, None, CLSCTX_LOCAL_SERVER)
        .or_else(|_| CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER))?;
    let p = wide(&path.to_string_lossy());
    if let Ok(init) = unk.cast::<IInitializeWithStream>() {
        let stream = SHCreateStreamOnFileEx(PCWSTR(p.as_ptr()), (STGM_READ | STGM_SHARE_DENY_NONE).0, 0, false, None)?;
        init.Initialize(&stream, STGM_READ.0)?;
    } else if let Ok(init) = unk.cast::<IInitializeWithItem>() {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(p.as_ptr()), None)?;
        init.Initialize(&item, STGM_READ.0)?;
    } else if let Ok(init) = unk.cast::<IInitializeWithFile>() {
        init.Initialize(PCWSTR(p.as_ptr()), STGM_READ.0)?;
    } else {
        return Err(windows::core::Error::empty());
    }
    let handler: IPreviewHandler = unk.cast()?;
    if let Ok(v) = handler.cast::<IPreviewHandlerVisuals>() {
        let _ = v.SetBackgroundColor(COLORREF(0x00FF_FFFF));
    }
    handler.SetWindow(host, rc)?;
    handler.DoPreview()?;
    Ok(handler)
}

impl Previewer {
    pub fn new(parent: isize) -> Option<Self> {
        let parent = HWND(parent as *mut core::ffi::c_void);
        let class = wide("STATIC");
        let host = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class.as_ptr()),
                PCWSTR::null(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                10,
                10,
                parent,
                None,
                None,
                None,
            )
            .ok()?
        };
        Some(Self { parent, host, path: None, handler: None, rect: (0, 0, 0, 0), shown: false })
    }

    fn unload(&mut self) {
        if let Some(h) = self.handler.take() {
            unsafe {
                let _ = h.Unload();
            }
        }
    }

    /// Shows `path` in the area `(x, y, w, h)` of the window (pixels). Call every frame while
    /// the pane is open; it only reloads when the file changes.
    pub fn show(&mut self, path: Option<&Path>, area: (i32, i32, i32, i32), covered: bool) -> State {
        let _ = self.parent;
        let (x, y, w, h) = area;
        let rc = RECT { left: 0, top: 0, right: w.max(1), bottom: h.max(1) };
        if self.path.as_deref() != path {
            self.unload();
            self.path = path.map(|p| p.to_path_buf());
            if let Some(p) = path {
                if p.is_file() {
                    // handlers draw into a window that is already placed and visible
                    unsafe {
                        let _ = SetWindowPos(
                            self.host,
                            None,
                            x,
                            y,
                            w.max(1),
                            h.max(1),
                            SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                    }
                    self.shown = true;
                    self.rect = area;
                    let r = unsafe { open_handler(p, self.host, &rc) };
                    log(&format!("{} -> {:?}", p.display(), r.as_ref().err()));
                    self.handler = r.ok();
                }
            }
        }
        if area != self.rect {
            self.rect = area;
            unsafe {
                let _ = SetWindowPos(self.host, None, x, y, w.max(1), h.max(1), SWP_NOZORDER | SWP_NOACTIVATE);
                if let Some(hd) = &self.handler {
                    let _ = hd.SetRect(&rc);
                }
            }
        }
        let state = match (&self.path, &self.handler) {
            (None, _) => State::Empty,
            (Some(_), Some(_)) => State::Showing,
            (Some(_), None) => State::Unavailable,
        };
        let want = state == State::Showing && !covered;
        if want != self.shown {
            self.shown = want;
            unsafe {
                let _ = ShowWindow(self.host, if want { SW_SHOWNA } else { SW_HIDE });
            }
        }
        state
    }

    /// Closes the pane's preview.
    pub fn hide(&mut self) {
        self.unload();
        self.path = None;
        if self.shown {
            self.shown = false;
            unsafe {
                let _ = ShowWindow(self.host, SW_HIDE);
            }
        }
    }
}

impl Drop for Previewer {
    fn drop(&mut self) {
        self.unload();
        unsafe {
            let _ = DestroyWindow(self.host);
        }
    }
}
