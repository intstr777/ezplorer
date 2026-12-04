//! Archives browsed like folders, through the shell components File Explorer uses itself
//! (zipfldr.dll / cabview.dll behind shell32's namespace): `C:\files.zip\docs\a.txt` is a path
//! Windows can parse, list, copy from and open. Nothing here reads an archive format itself.
//!
//! An archive inside an archive is taken out to a private temporary folder first (as File
//! Explorer does) and keeps its path on screen; `real` gives the path to hand to Windows.
//! See MECHANICS.md, "Archives as folders".

use crate::fsops::{self, Entry, SearchMsg};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use windows::core::{Interface, IUnknown, PCSTR, PCWSTR, PSTR, PWSTR};
use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IBindCtx, IDataObject, CLSCTX_ALL};
use windows::Win32::System::Ole::{IDropTarget, OleInitialize, OleUninitialize, DROPEFFECT_COPY};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_LBUTTON, SFGAO_FLAGS, SFGAO_FOLDER, SFGAO_STREAM};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// System.Size and System.DateModified.
const STORAGE: windows::core::GUID = windows::core::GUID::from_u128(0xb725f130_47ef_101a_a5f1_02608c9eebac);
const SIZE: PROPERTYKEY = PROPERTYKEY { fmtid: STORAGE, pid: 12 };
const MODIFIED: PROPERTYKEY = PROPERTYKEY { fmtid: STORAGE, pid: 14 };
/// 100 ns steps from 1601 to 1970.
const UNIX_EPOCH_FILETIME: u64 = 116_444_736_000_000_000;
/// Folders inside folders followed by a search.
const SEARCH_DEPTH: usize = 64;
/// How long closing the app waits for Windows to finish writing into a ZIP.
const FINISH_WAIT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    /// The only kind Windows can add to and delete from.
    Zip,
    /// 7z, rar, tar, gz, bz2, xz, zst...: read only.
    Archive,
    /// Cabinet files: read only, copied out through their data object.
    Cabinet,
}

static ENABLED: AtomicBool = AtomicBool::new(true);

/// The setting "압축파일을 폴더처럼 열기".
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// File Explorer browses a file in place when its type's default program is one of Windows'
/// archive folders, so a person who chose 7-Zip or another app for a type gets that app.
fn format_of(name: &Path) -> Option<Format> {
    static KNOWN: OnceLock<Mutex<HashMap<String, Option<Format>>>> = OnceLock::new();
    let ext = format!(".{}", name.extension()?.to_string_lossy().to_lowercase());
    let known = KNOWN.get_or_init(Default::default);
    if let Some(found) = known.lock().ok()?.get(&ext) {
        return *found;
    }
    let wide_ext = wide(&ext);
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    let found = unsafe {
        AssocQueryStringW(ASSOCF(0), ASSOCSTR_PROGID, PCWSTR(wide_ext.as_ptr()), PCWSTR::null(), PWSTR(buf.as_mut_ptr()), &mut len)
    };
    let format = if found.is_ok() {
        let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
        match String::from_utf16_lossy(&buf[..end]).as_str() {
            "CompressedFolder" => Some(Format::Zip),
            "ArchiveFolder" => Some(Format::Archive),
            "CABFolder" => Some(Format::Cabinet),
            _ => None,
        }
    } else {
        None
    };
    known.lock().ok()?.insert(ext, format);
    format
}

/// A name that is opened like a folder (the setting is on); nothing is read from the disk.
pub fn is_archive_name(path: &Path) -> bool {
    ENABLED.load(Ordering::Relaxed) && format_of(path).is_some()
}

/// The archive file on disk that `path` is, or is inside of. True whatever the setting says,
/// so an item in an archive can never be taken for an ordinary file (it has no Recycle Bin).
pub fn archive_of(path: &Path) -> Option<PathBuf> {
    let mut so_far = PathBuf::new();
    for part in path.components() {
        so_far.push(part);
        if matches!(part, Component::Normal(_)) && format_of(&so_far).is_some() {
            let md = std::fs::metadata(&so_far).ok()?;
            if md.is_file() {
                return Some(so_far);
            }
        }
    }
    None
}

/// An archive or any place in one: shown like a folder.
pub fn browsable(path: &Path) -> bool {
    archive_of(path).is_some()
}

/// Inside an archive (the archive file itself is an ordinary file).
pub fn inside(path: &Path) -> bool {
    archive_of(path).is_some_and(|archive| archive != path)
}

/// When the archive last changed, for the automatic refresh.
pub fn stamp(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(archive_of(path)?).and_then(|m| m.modified()).ok()
}

// ---------- archives inside archives ----------

struct Taken {
    /// The path on screen.
    shown: PathBuf,
    /// The copy in the temporary folder.
    copy: PathBuf,
    /// The outer archive's time when it was copied.
    stamp: Option<SystemTime>,
}

static TAKEN: Mutex<Vec<Taken>> = Mutex::new(Vec::new());
static TEMP: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The path Windows knows an item by.
pub fn real(shown: &Path) -> PathBuf {
    let Ok(taken) = TAKEN.lock() else { return shown.to_path_buf() };
    taken
        .iter()
        .filter(|t| shown.starts_with(&t.shown))
        .max_by_key(|t| t.shown.components().count())
        .map(|t| match shown.strip_prefix(&t.shown) {
            Ok(rest) if rest.as_os_str().is_empty() => t.copy.clone(),
            Ok(rest) => t.copy.join(rest),
            Err(_) => shown.to_path_buf(),
        })
        .unwrap_or_else(|| shown.to_path_buf())
}

/// In an archive that is itself inside an archive: that copy is temporary, so it's read only.
fn nested(path: &Path) -> bool {
    TAKEN.lock().is_ok_and(|taken| taken.iter().any(|t| path.starts_with(&t.shown)))
}

/// A place Windows can add files to (a ZIP, or a folder in one).
pub fn can_add(folder: &Path) -> bool {
    archive_of(folder).is_some_and(|a| format_of(&a) == Some(Format::Zip)) && !nested(folder)
}

/// An item inside an archive that Windows can delete or move out.
pub fn can_remove(item: &Path) -> bool {
    inside(item) && item.parent().is_some_and(can_add)
}

/// The archive "압축 모두 풀기" can work on from here. Windows has no such window for cabinet
/// files, and none is offered for the temporary copy of an archive inside an archive.
pub fn extractable(path: &Path) -> Option<PathBuf> {
    let file = archive_of(path)?;
    (format_of(&file) != Some(Format::Cabinet) && !nested(path)).then_some(file)
}

/// A ZIP file, by the type Windows gives it.
pub fn is_zip(file: &Path) -> bool {
    format_of(file) == Some(Format::Zip)
}

/// Whether copying this item out has to go through its data object (cabinet files).
pub fn needs_drop(item: &Path) -> bool {
    inside(item) && archive_of(&real(item)).is_some_and(|a| format_of(&a) == Some(Format::Cabinet))
}

// ---------- threads ----------

/// A single-threaded apartment for the life of the value, as shell objects need.
pub struct Apartment(bool);

impl Apartment {
    pub fn enter() -> Self {
        Self(unsafe { OleInitialize(None) }.is_ok())
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { OleUninitialize() };
        }
    }
}

/// Lets shell windows and calls between threads run while waiting.
pub fn pump(time: Duration) {
    let until = Instant::now() + time;
    loop {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            MsgWaitForMultipleObjectsEx(None, left.as_millis().clamp(1, 100) as u32, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}

static REFERENCES: AtomicI32 = AtomicI32::new(0);

/// Windows writes into a ZIP on a thread of its own and holds this reference until it has
/// finished; `finish` waits for it, so closing the app can't cut that short.
pub fn watch_background_work() {
    unsafe {
        let mut object: Option<IUnknown> = None;
        if SHCreateThreadRef(REFERENCES.as_ptr(), &mut object).is_ok() {
            if let Some(object) = object {
                SHSetInstanceExplorer(&object);
                // Windows doesn't count its pointer, and needs it for as long as the app runs
                std::mem::forget(object);
            }
        }
    }
}

/// Shell threads still working.
pub fn working() -> bool {
    REFERENCES.load(Ordering::SeqCst) > 1
}

static WRITING: AtomicU32 = AtomicU32::new(0);

/// A write into an archive (or a copy through a drop handler), counted until it has finished.
pub struct Writing;

impl Writing {
    pub fn begin() -> Self {
        WRITING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        WRITING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Called as the app closes.
pub fn finish() {
    let until = Instant::now() + FINISH_WAIT;
    while WRITING.load(Ordering::SeqCst) > 0 && Instant::now() < until {
        pump(Duration::from_millis(200));
    }
    // only the folder this run created for archives inside archives
    if let Some(dir) = TEMP.lock().ok().and_then(|mut temp| temp.take()) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ---------- shell items ----------

unsafe fn parse(path: &Path) -> windows::core::Result<IShellItem> {
    let name = wide(&path.to_string_lossy());
    SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None::<&IBindCtx>)
}

unsafe fn display(item: &IShellItem, kind: SIGDN) -> Option<String> {
    let text = item.GetDisplayName(kind).ok()?;
    let out = text.to_string().ok();
    CoTaskMemFree(Some(text.0 as *const core::ffi::c_void));
    out
}

unsafe fn attributes(item: &IShellItem) -> SFGAO_FLAGS {
    let mask = SFGAO_FOLDER | SFGAO_STREAM;
    // the call answers S_FALSE when only some of the bits are set; that still counts
    item.GetAttributes(mask).unwrap_or_default() & mask
}

/// A folder in an archive has SFGAO_FOLDER; an archive in an archive is a file there.
unsafe fn is_folder(item: &IShellItem) -> bool {
    let flags = attributes(item);
    flags.contains(SFGAO_FOLDER) && !flags.contains(SFGAO_STREAM)
}

fn explain(e: &windows::core::Error) -> String {
    match e.code().0 as u32 {
        0x8007_0002 | 0x8007_0003 => "위치를 찾을 수 없습니다.".to_string(),
        0x8007_0005 => "액세스가 거부되었습니다.".to_string(),
        _ => "압축파일을 열 수 없습니다.\n파일이 손상되었거나 Windows가 지원하지 않는 형식이거나 암호로 잠겨 있습니다.".to_string(),
    }
}

/// A name from an archive that can be one step of a path. Windows already leaves out names
/// that climb out of the archive; this keeps it so whatever handler answers.
fn safe_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['\\', '/'])
}

fn child(dir: &Path, name: &str) -> PathBuf {
    // join would read a name like "C:note.txt" as a drive
    let mut text = dir.as_os_str().to_os_string();
    text.push("\\");
    text.push(name);
    PathBuf::from(text)
}

unsafe fn entry(item: &IShellItem, dir: &Path) -> Option<Entry> {
    let name = display(item, SIGDN_PARENTRELATIVEPARSING)?;
    if !safe_name(&name) {
        return None;
    }
    let is_dir = is_folder(item);
    let props = item.cast::<IShellItem2>().ok();
    let size = props.as_ref().and_then(|p| p.GetUInt64(&SIZE).ok()).unwrap_or(0);
    let modified = props.as_ref().and_then(|p| p.GetFileTime(&MODIFIED).ok()).and_then(|ft| {
        let ticks = ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64).checked_sub(UNIX_EPOCH_FILETIME)?;
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_micros(ticks / 10))
    });
    let ext = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => name[i + 1..].to_lowercase(),
        _ => String::new(),
    };
    Some(Entry {
        path: child(dir, &name),
        is_dir,
        size: if is_dir { 0 } else { size },
        modified,
        created: None,
        hidden: false,
        ext,
        location: None,
        name,
    })
}

unsafe fn children(dir: &Path) -> Result<Vec<Entry>, String> {
    let folder = parse(&real(dir)).map_err(|e| explain(&e))?;
    if !attributes(&folder).contains(SFGAO_FOLDER) {
        return Err("압축파일 안에 있는 파일입니다.\n상위 폴더에서 두 번 클릭해 열어 주세요.".to_string());
    }
    let items: IEnumShellItems = folder.BindToHandler(None::<&IBindCtx>, &BHID_EnumItems).map_err(|e| explain(&e))?;
    let mut out = Vec::new();
    loop {
        let mut one = [None];
        let mut got = 0u32;
        items.Next(&mut one, Some(&mut got)).map_err(|e| explain(&e))?;
        let (Some(item), 1..) = (one[0].take(), got) else { break };
        out.extend(entry(&item, dir));
    }
    Ok(out)
}

/// Copies an archive that is inside another one to the temporary folder.
unsafe fn take_out(from: &Path) -> Result<PathBuf, String> {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let root = {
        let mut temp = TEMP.lock().map_err(|e| e.to_string())?;
        if temp.is_none() {
            let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let dir = std::env::temp_dir().join(format!("Ezplorer-{}-{}", std::process::id(), nanos));
            std::fs::create_dir(&dir).map_err(|e| fsops::friendly_error(&e))?;
            *temp = Some(dir);
        }
        temp.clone().unwrap_or_default()
    };
    let dir = root.join(NUMBER.fetch_add(1, Ordering::SeqCst).to_string());
    std::fs::create_dir(&dir).map_err(|e| fsops::friendly_error(&e))?;
    let copy = (|| -> windows::core::Result<()> {
        let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        // Windows' own progress and password windows, and the download mark is carried over
        fo.SetOperationFlags(FOF_NOCONFIRMMKDIR)?;
        fo.CopyItem(&parse(from)?, &parse(&dir)?, PCWSTR::null(), None::<&IFileOperationProgressSink>)?;
        fo.PerformOperations()
    })();
    copy.map_err(|e| explain(&e))?;
    std::fs::read_dir(&dir)
        .map_err(|e| fsops::friendly_error(&e))?
        .flatten()
        .map(|d| d.path())
        .find(|p| p.is_file())
        .ok_or_else(|| "압축파일 안의 압축파일을 꺼내지 못했습니다.".to_string())
}

/// Takes out every archive-in-an-archive on the way to `shown`.
unsafe fn prepare(shown: &Path) -> Result<(), String> {
    let outer = archive_of(shown).ok_or("위치를 찾을 수 없습니다.")?;
    let now = stamp(&outer);
    if let Ok(mut taken) = TAKEN.lock() {
        taken.retain(|t| !t.shown.starts_with(&outer) || t.stamp == now);
    }
    let mut step = outer.clone();
    for part in shown.strip_prefix(&outer).map_err(|e| e.to_string())?.components() {
        step.push(part);
        if format_of(&step).is_none() || TAKEN.lock().is_ok_and(|t| t.iter().any(|t| t.shown == step)) {
            continue;
        }
        let from = real(&step);
        if is_folder(&parse(&from).map_err(|e| explain(&e))?) {
            continue; // a folder that is only named like an archive
        }
        let copy = take_out(&from)?;
        if let Ok(mut taken) = TAKEN.lock() {
            taken.push(Taken { shown: step.clone(), copy, stamp: now });
        }
    }
    Ok(())
}

/// What is in an archive, or in a folder of one. Can take a while: call it off the UI thread.
pub fn list(dir: &Path) -> Result<Vec<Entry>, String> {
    let _apartment = Apartment::enter();
    unsafe {
        prepare(dir)?;
        children(dir)
    }
}

/// Names containing `query` below `root`, like the search in ordinary folders.
pub fn spawn_search(root: PathBuf, query: String, cancel: Arc<AtomicBool>, tx: Sender<SearchMsg>, ctx: eframe::egui::Context) {
    std::thread::spawn(move || {
        let _apartment = Apartment::enter();
        let needle = query.to_lowercase();
        let mut found = 0usize;
        if unsafe { prepare(&root) }.is_ok() {
            let mut waiting = vec![(root, 0usize)];
            while let Some((dir, depth)) = waiting.pop() {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let mut batch = Vec::new();
                for mut e in unsafe { children(&dir) }.unwrap_or_default() {
                    if e.is_dir && depth < SEARCH_DEPTH {
                        waiting.push((e.path.clone(), depth + 1));
                    }
                    if found < fsops::SEARCH_LIMIT && e.name.to_lowercase().contains(&needle) {
                        e.location = Some(dir.to_string_lossy().to_string());
                        batch.push(e);
                        found += 1;
                    }
                }
                if !batch.is_empty() {
                    let _ = tx.send(SearchMsg::Found(batch));
                    ctx.request_repaint();
                }
                if found >= fsops::SEARCH_LIMIT {
                    break;
                }
            }
        }
        let _ = tx.send(SearchMsg::Done);
        ctx.request_repaint();
    });
}

// ---------- commands ----------

/// Runs a command of the item's own Windows menu; None is the default one (what a
/// double-click does in File Explorer).
pub fn invoke(shown: &Path, verb: Option<&str>, hwnd: isize) -> Result<(), String> {
    let _apartment = Apartment::enter();
    unsafe {
        if inside(shown) {
            // only the archives on the way are taken out; a file is opened by Windows itself
            prepare(shown.parent().unwrap_or(shown))?;
        }
        let name = wide(&real(shown).to_string_lossy());
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(name.as_ptr()), None::<&IBindCtx>, &mut pidl, 0, None).map_err(|e| explain(&e))?;
        let result = (|| -> windows::core::Result<bool> {
            let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
            let folder: IShellFolder = SHBindToParent(pidl, Some(&mut last))?;
            let owner = HWND(hwnd as *mut core::ffi::c_void);
            let menu_object: IContextMenu = folder.GetUIObjectOf(owner, &[last as *const ITEMIDLIST], None)?;
            let menu = CreatePopupMenu()?;
            let ran = (|| -> windows::core::Result<bool> {
                menu_object.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL)?;
                let id = match verb {
                    None => Some(GetMenuDefaultItem(menu, 0, GET_MENU_DEFAULT_ITEM_FLAGS(0))),
                    Some(wanted) => (0..GetMenuItemCount(menu)).map(|i| GetMenuItemID(menu, i)).find(|id| {
                        let mut buf = [0u16; 128];
                        (1..=0x7FFF).contains(id)
                            && menu_object
                                .GetCommandString((*id - 1) as usize, GCS_VERBW, None, PSTR(buf.as_mut_ptr() as *mut u8), buf.len() as u32)
                                .is_ok()
                            && String::from_utf16_lossy(&buf).trim_end_matches('\0').eq_ignore_ascii_case(wanted)
                    }),
                };
                let Some(id) = id.filter(|id| (1..=0x7FFF).contains(id)) else { return Ok(false) };
                let offset = (id - 1) as usize;
                let info = CMINVOKECOMMANDINFOEX {
                    cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                    fMask: SEE_MASK_UNICODE | SEE_MASK_NOASYNC,
                    hwnd: owner,
                    lpVerb: PCSTR(offset as *const u8),
                    lpVerbW: PCWSTR(offset as *const u16),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                menu_object.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO)?;
                // what it started may still need this thread's messages
                pump(Duration::from_secs(2));
                let until = Instant::now() + Duration::from_secs(600);
                while working() && Instant::now() < until {
                    pump(Duration::from_millis(200));
                }
                Ok(true)
            })();
            let _ = DestroyMenu(menu);
            ran
        })();
        ILFree(Some(pidl as *const ITEMIDLIST));
        match result {
            Ok(true) => Ok(()),
            Ok(false) => Err("Windows가 이 항목에는 이 기능을 제공하지 않습니다.".to_string()),
            Err(e) => Err(e.message()),
        }
    }
}

/// Copies by handing the items to the destination's drop handler, which is what File Explorer's
/// paste does. IFileOperation refuses to write into a ZIP and to read out of a CAB.
pub fn drop_copy(items: &[PathBuf], dest: &Path) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let _apartment = Apartment::enter();
    let into_archive = browsable(dest);
    unsafe {
        let mut lists: Vec<*mut ITEMIDLIST> = Vec::new();
        let dropped = (|| -> windows::core::Result<()> {
            for item in items {
                lists.push(SHGetIDListFromObject(&parse(&real(item))?)?);
            }
            let ids: Vec<*const ITEMIDLIST> = lists.iter().map(|p| *p as *const ITEMIDLIST).collect();
            let array = SHCreateShellItemArrayFromIDLists(&ids)?;
            let data: IDataObject = array.BindToHandler(None::<&IBindCtx>, &BHID_DataObject)?;
            let target: IDropTarget = parse(&real(dest))?.BindToHandler(None::<&IBindCtx>, &BHID_SFUIObject)?;
            let at = POINTL::default();
            let mut effect = DROPEFFECT_COPY;
            target.DragEnter(&data, MK_CONTROL | MK_LBUTTON, at, &mut effect)?;
            effect = DROPEFFECT_COPY;
            target.DragOver(MK_CONTROL | MK_LBUTTON, at, &mut effect)?;
            effect = DROPEFFECT_COPY;
            let _writing = Writing::begin();
            target.Drop(&data, MK_CONTROL, at, &mut effect)?;
            // the handler copies on its own thread and reads the data through this one
            pump(Duration::from_millis(1500));
            let until = Instant::now() + Duration::from_secs(1800);
            while working() && Instant::now() < until {
                pump(Duration::from_millis(200));
            }
            Ok(())
        })();
        for list in lists {
            ILFree(Some(list as *const ITEMIDLIST));
        }
        dropped.map_err(|e| e.message())?;
    }
    Ok(items
        .iter()
        .filter_map(|from| {
            let made = child(dest, &from.file_name()?.to_string_lossy());
            (into_archive || made.exists()).then(|| (from.clone(), made))
        })
        .collect())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_leave_the_archive() {
        for bad in ["", ".", "..", r"..\x", "../x", r"a\b"] {
            assert!(!safe_name(bad), "{bad}");
        }
        for good in ["a.txt", "..a", "보고서.txt", "stream.txt:hidden"] {
            assert!(safe_name(good), "{good}");
        }
        assert_eq!(child(Path::new(r"D:\a.zip"), "C:note.txt"), PathBuf::from(r"D:\a.zip\C:note.txt"));
    }

    #[test]
    fn ordinary_folders_are_left_alone() {
        let windows = PathBuf::from(std::env::var("WINDIR").unwrap());
        assert!(!browsable(&windows));
        assert!(!inside(&windows.join("System32")));
        assert!(!browsable(Path::new(r"C:\no-such-folder\missing.zip\x")));
    }
}
