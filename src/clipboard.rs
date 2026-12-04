//! Windows' file clipboard, shared with the desktop, File Explorer and every other program.
//!
//! The data object is shell32's own (CF_HDROP, Shell IDList Array...), with "Preferred
//! DropEffect" saying copy or cut, as File Explorer writes it. Items inside archives also
//! carry a small note of Ezplorer's, so a paste here can work on the archive itself.
//! See MECHANICS.md, "Clipboard".
//!
//! Everything here is for the window's thread: OLE wants the clipboard used from one
//! single-threaded apartment.

use serde::{Deserialize, Serialize};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::core::{Error, PCWSTR};
use windows::Win32::Foundation::{BOOL, E_FAIL, HGLOBAL};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx, IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
use windows::Win32::System::DataExchange::{GetClipboardSequenceNumber, RegisterClipboardFormatW};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{
    IDropSource,
    OleFlushClipboard, OleGetClipboard, OleSetClipboard, ReleaseStgMedium, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK,
    DROPEFFECT_MOVE,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, DragQueryFileW, ILFree, IShellItemArray, SHDoDragDrop, SHCreateDataObject, SHCreateShellItemArrayFromDataObject,
    SHCreateShellItemArrayFromIDLists, SHParseDisplayName, HDROP, SIGDN_DESKTOPABSOLUTEPARSING,
};

/// Another program may have the clipboard open for a moment.
const TRIES: usize = 10;
const TRY_GAP: Duration = Duration::from_millis(30);

const PREFERRED: &str = "Preferred DropEffect";
const PERFORMED: &str = "Performed DropEffect";
const LOGICAL: &str = "Logical Performed DropEffect";
const SUCCEEDED: &str = "Paste Succeeded";
const NOTE: &str = "Ezplorer Archive Items";

/// What Ezplorer adds for items inside archives.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// The items as Ezplorer shows them (C:\a.zip\docs\b.txt).
    pub items: Vec<PathBuf>,
    /// Which copy or cut this is, so the one who prepared files for other programs knows it.
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contents {
    /// The files on disk (CF_HDROP).
    pub files: Vec<PathBuf>,
    pub cut: bool,
    pub note: Option<Note>,
    /// Files that only exist as streams (from a ZIP in File Explorer, from mail programs...).
    pub streamed: bool,
}

impl Contents {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.note.is_none() && !self.streamed
    }

    /// What a paste here works on: the archive items when there are some.
    pub fn items(&self) -> &[PathBuf] {
        match &self.note {
            Some(note) => &note.items,
            None => &self.files,
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn format_id(name: &str) -> u16 {
    let name = wide(name);
    unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) as u16 }
}

fn format_of(cf: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// Changes with every change of the clipboard.
pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

fn retry<T>(mut f: impl FnMut() -> windows::core::Result<T>) -> windows::core::Result<T> {
    let mut last = None;
    for n in 0..TRIES {
        if n > 0 {
            std::thread::sleep(TRY_GAP);
        }
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| E_FAIL.into()))
}

unsafe fn set_bytes(data: &IDataObject, cf: u16, bytes: &[u8]) -> windows::core::Result<()> {
    let mem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
    let at = GlobalLock(mem) as *mut u8;
    if at.is_null() {
        return Err(Error::from_win32());
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
    let _ = GlobalUnlock(mem);
    let mut medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: mem },
        pUnkForRelease: ManuallyDrop::new(None),
    };
    // TRUE: the data object owns the memory once it has taken it
    let set = data.SetData(&format_of(cf), &medium, BOOL(1));
    if set.is_err() {
        ReleaseStgMedium(&mut medium);
    }
    set
}

unsafe fn get_bytes(data: &IDataObject, cf: u16) -> Option<Vec<u8>> {
    let mut medium = data.GetData(&format_of(cf)).ok()?;
    let mut out = None;
    if medium.tymed == TYMED_HGLOBAL.0 as u32 {
        let mem = medium.u.hGlobal;
        let at = GlobalLock(mem) as *const u8;
        if !at.is_null() {
            out = Some(std::slice::from_raw_parts(at, GlobalSize(mem)).to_vec());
            let _ = GlobalUnlock(mem);
        }
    }
    ReleaseStgMedium(&mut medium);
    out
}

unsafe fn get_effect(data: &IDataObject, name: &str) -> Option<u32> {
    let bytes = get_bytes(data, format_id(name))?;
    Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
}

unsafe fn set_effect(data: &IDataObject, name: &str, effect: DROPEFFECT) -> windows::core::Result<()> {
    set_bytes(data, format_id(name), &effect.0.to_le_bytes())
}

unsafe fn dropped_files(data: &IDataObject) -> Vec<PathBuf> {
    let Ok(mut medium) = data.GetData(&format_of(CF_HDROP.0)) else { return Vec::new() };
    let mut out = Vec::new();
    if medium.tymed == TYMED_HGLOBAL.0 as u32 {
        let drop = HDROP(medium.u.hGlobal.0);
        for i in 0..DragQueryFileW(drop, u32::MAX, None) {
            let mut buf = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
            let len = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
            if len > 0 {
                out.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
            }
        }
    }
    ReleaseStgMedium(&mut medium);
    out
}

/// The shell items of a data object, by the names Windows parses.
unsafe fn shell_items(data: &IDataObject) -> Vec<PathBuf> {
    let Ok(array) = SHCreateShellItemArrayFromDataObject::<_, IShellItemArray>(data) else { return Vec::new() };
    let count = array.GetCount().unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..count {
        let Ok(name) = array.GetItemAt(i).and_then(|item| item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)) else { return Vec::new() };
        let text = name.to_string().unwrap_or_default();
        CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
        out.push(PathBuf::from(text));
    }
    out
}

/// shell32's data object for files, the one File Explorer puts on the clipboard.
unsafe fn data_object(files: &[PathBuf]) -> windows::core::Result<IDataObject> {
    if files.is_empty() {
        return SHCreateDataObject(None, None, None::<&IDataObject>);
    }
    let mut lists: Vec<*mut ITEMIDLIST> = Vec::new();
    let made = (|| -> windows::core::Result<IDataObject> {
        for file in files {
            let name = wide(&file.to_string_lossy());
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            SHParseDisplayName(PCWSTR(name.as_ptr()), None::<&IBindCtx>, &mut pidl, 0, None)?;
            lists.push(pidl);
        }
        let ids: Vec<*const ITEMIDLIST> = lists.iter().map(|p| *p as *const ITEMIDLIST).collect();
        SHCreateShellItemArrayFromIDLists(&ids)?.BindToHandler(None::<&IBindCtx>, &BHID_DataObject)
    })();
    for list in lists {
        ILFree(Some(list as *const ITEMIDLIST));
    }
    made
}

/// Hands a drag that left the window over to Windows' own drag and drop, so the items can be
/// dropped on the desktop, in File Explorer or in any program that takes files. Returns once
/// they were dropped (or the drag was given up), with what the target did.
#[cfg_attr(test, allow(dead_code))]
pub fn drag_out(items: &[PathBuf], hwnd: isize) -> Result<DROPEFFECT, String> {
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, PostMessageW, WM_LBUTTONUP};
    let window = HWND(hwnd as *mut core::ffi::c_void);
    unsafe {
        let data = drag_object(items).map_err(|e| format!("끌어다 놓을 항목을 준비하지 못했습니다: {}", e.message()))?;
        let _ = ReleaseCapture();
        let done = SHDoDragDrop(window, &data, None::<&IDropSource>, allowed_effects(items));
        // the button came up inside Windows' drag loop, where the window never heard of it
        let mut at = POINT::default();
        if GetCursorPos(&mut at).is_ok() && ScreenToClient(window, &mut at).as_bool() {
            let spot = ((at.y as u16 as isize) << 16) | (at.x as u16 as isize);
            let _ = PostMessageW(window, WM_LBUTTONUP, WPARAM(0), LPARAM(spot));
        }
        done.map_err(|e| e.message())
    }
}

/// What a target may do with dragged items. Items inside archives only copy: taking them out
/// of a ZIP is Ezplorer's own work, which a drop in another program can't ask for.
pub fn allowed_effects(items: &[PathBuf]) -> DROPEFFECT {
    if items.iter().any(|p| crate::archive::inside(p)) {
        DROPEFFECT_COPY
    } else {
        DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0)
    }
}

/// shell32's data object for the items, archive items included (zipfldr makes those).
pub fn drag_object(items: &[PathBuf]) -> windows::core::Result<IDataObject> {
    let real: Vec<PathBuf> = items.iter().map(|p| crate::archive::real(p)).collect();
    unsafe { data_object(&real) }
}

/// A data object this window put on the clipboard and still answers for.
pub struct Live(IDataObject);

impl Live {
    /// A program that pasted a cut says so on the data object; this is what File Explorer's
    /// own source objects listen for.
    pub fn was_moved(&self) -> bool {
        unsafe {
            [SUCCEEDED, LOGICAL, PERFORMED]
                .iter()
                .any(|name| get_effect(&self.0, name).is_some_and(|e| e & DROPEFFECT_MOVE.0 != 0))
        }
    }
}

/// Puts files (and the note for archive items) on the clipboard. Plain files are handed over
/// to Windows completely, so they stay there when Ezplorer closes; with `keep` the window
/// keeps answering for them and hears how they were pasted.
pub fn put(files: &[PathBuf], cut: bool, note: Option<&Note>, keep: bool) -> Result<Option<Live>, String> {
    let failed = |e: Error| format!("클립보드에 넣지 못했습니다: {}", e.message());
    unsafe {
        let data = data_object(files).map_err(failed)?;
        // File Explorer's values: 2 for a cut, 5 (copy or link) for a copy
        let effect = if cut { DROPEFFECT_MOVE } else { DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0) };
        set_effect(&data, PREFERRED, effect).map_err(failed)?;
        if let Some(note) = note {
            let json = serde_json::to_vec(note).map_err(|e| e.to_string())?;
            set_bytes(&data, format_id(NOTE), &json).map_err(failed)?;
        }
        retry(|| OleSetClipboard(&data)).map_err(failed)?;
        if keep {
            Ok(Some(Live(data)))
        } else {
            retry(|| OleFlushClipboard()).map_err(failed)?;
            Ok(None)
        }
    }
}

/// Hands what this window answers for over to Windows, as the app closes.
pub fn hand_over() {
    unsafe {
        let _ = retry(|| OleFlushClipboard());
    }
}

pub fn read() -> Contents {
    unsafe {
        let Ok(data) = retry(|| OleGetClipboard()) else { return Contents::default() };
        let files = dropped_files(&data);
        let note = get_bytes(&data, format_id(NOTE)).and_then(|bytes| {
            // the memory block can be a little bigger than what was written
            let text = String::from_utf8_lossy(&bytes);
            serde_json::from_str::<Note>(text.trim_end_matches('\0')).ok()
        });
        let cut = get_effect(&data, PREFERRED).is_some_and(|e| e & DROPEFFECT_MOVE.0 != 0 && e & DROPEFFECT_COPY.0 == 0);
        let mut streamed = files.is_empty() && note.is_none() && data.QueryGetData(&format_of(format_id("FileGroupDescriptorW"))).is_ok();
        let mut files = files;
        if streamed {
            // items of an archive, copied in File Explorer: worked on like Ezplorer's own
            let named = shell_items(&data);
            if !named.is_empty() && named.iter().all(|p| crate::archive::inside(p)) {
                files = named;
                streamed = false;
            }
        }
        Contents { files, cut, note, streamed }
    }
}

/// After Ezplorer moved cut items: takes them off the clipboard, so they can't be pasted twice.
/// Does nothing when the clipboard has changed since `seen` to something else (`id`: archive
/// items are put on it a second time once they are unpacked, under the same id).
///
/// The source is told nothing on purpose. shell32's data object takes "Paste Succeeded = move"
/// as the order to delete its files: ones the person skipped would go to the Recycle Bin, and
/// so would the copies standing in for archive items. Ezplorer has already done all the moving.
pub fn finish_cut(seen: u32, id: Option<&str>) {
    let same_cut = || id.is_some() && read().note.as_ref().map(|n| n.id.as_str()) == id;
    if sequence() == seen || same_cut() {
        clear();
    }
}
pub fn clear() {
    unsafe {
        let _ = retry(|| OleSetClipboard(None::<&IDataObject>));
    }
}

/// Windows' own "붙여넣기" of a folder, for files that only exist as streams.
pub fn shell_paste(folder: &Path, hwnd: isize) -> Result<(), String> {
    crate::archive::invoke(folder, Some("paste"), hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_works_on_the_archive_items_when_there_are_some() {
        let mut c = Contents { files: vec![PathBuf::from(r"C:\stage\a.txt")], ..Default::default() };
        assert_eq!(c.items(), [PathBuf::from(r"C:\stage\a.txt")]);
        c.note = Some(Note { items: vec![PathBuf::from(r"D:\x.zip\a.txt")], id: "1".into() });
        assert_eq!(c.items(), [PathBuf::from(r"D:\x.zip\a.txt")]);
        assert!(!c.is_empty() && Contents::default().is_empty());
    }
}
