//! The few things that need the operating system: opening files, known folders, drives.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Drive {
    pub root: PathBuf,
    pub letter: String,
    pub label: String,
    pub total: u64,
    pub free: u64,
}

impl Drive {
    pub fn title(&self) -> String {
        let label = if self.label.is_empty() {
            "로컬 디스크".to_string()
        } else {
            self.label.clone()
        };
        format!("{} ({})", label, self.letter)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KnownKind {
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
}

#[derive(Clone, Debug)]
pub struct KnownFolder {
    pub kind: KnownKind,
    pub name: &'static str,
    pub path: PathBuf,
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\"))
}

pub fn known_folders() -> Vec<KnownFolder> {
    let list = [
        (KnownKind::Desktop, "바탕 화면", "Desktop"),
        (KnownKind::Downloads, "다운로드", "Downloads"),
        (KnownKind::Documents, "문서", "Documents"),
        (KnownKind::Pictures, "사진", "Pictures"),
        (KnownKind::Music, "음악", "Music"),
        (KnownKind::Videos, "동영상", "Videos"),
    ];
    list.iter()
        .map(|(kind, name, fallback)| KnownFolder {
            kind: *kind,
            name,
            path: known_folder_path(*kind).unwrap_or_else(|| home_dir().join(fallback)),
        })
        .collect()
}

pub fn documents_dir() -> PathBuf {
    known_folder_path(KnownKind::Documents).unwrap_or_else(|| home_dir().join("Documents"))
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

#[cfg(windows)]
fn wide_path(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

#[cfg(windows)]
fn known_folder_path(kind: KnownKind) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::*;
    let id = match kind {
        KnownKind::Desktop => &FOLDERID_Desktop,
        KnownKind::Downloads => &FOLDERID_Downloads,
        KnownKind::Documents => &FOLDERID_Documents,
        KnownKind::Pictures => &FOLDERID_Pictures,
        KnownKind::Music => &FOLDERID_Music,
        KnownKind::Videos => &FOLDERID_Videos,
    };
    unsafe {
        let mut out: windows_sys::core::PWSTR = std::ptr::null_mut();
        let hr = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut out);
        if hr != 0 || out.is_null() {
            return None;
        }
        let mut len = 0;
        while *out.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(out, len));
        CoTaskMemFree(out as *const _);
        Some(PathBuf::from(s))
    }
}

#[cfg(not(windows))]
fn known_folder_path(_kind: KnownKind) -> Option<PathBuf> {
    None
}

#[cfg(windows)]
pub fn drives() -> Vec<Drive> {
    use windows_sys::Win32::Storage::FileSystem::*;
    let mut out = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = format!("{}:", (b'A' + i as u8) as char);
        let root = format!("{}\\", letter);
        let wroot = wide(&root);
        let mut label_buf = [0u16; 261];
        let mut total: u64 = 0;
        let mut free: u64 = 0;
        unsafe {
            let ok = GetVolumeInformationW(
                wroot.as_ptr(),
                label_buf.as_mut_ptr(),
                label_buf.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );
            if ok == 0 {
                label_buf[0] = 0;
            }
            let mut avail: u64 = 0;
            GetDiskFreeSpaceExW(wroot.as_ptr(), &mut avail, &mut total, &mut free);
        }
        let len = label_buf.iter().position(|&c| c == 0).unwrap_or(0);
        out.push(Drive {
            root: PathBuf::from(root),
            letter,
            label: String::from_utf16_lossy(&label_buf[..len]),
            total,
            free,
        });
    }
    out
}

#[cfg(not(windows))]
pub fn drives() -> Vec<Drive> {
    vec![Drive {
        root: PathBuf::from("/"),
        letter: "/".into(),
        label: "Root".into(),
        total: 0,
        free: 0,
    }]
}

/// Opens a file with its default program (like double-clicking it).
#[cfg(windows)]
pub fn open_path(p: &Path) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = wide("open");
    let file = wide_path(p);
    let dir = p.parent().map(wide_path).unwrap_or_else(|| vec![0]);
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            dir.as_ptr(),
            SW_SHOWNORMAL,
        )
    };
    if (r as isize) <= 32 {
        Err("이 파일을 열 수 있는 앱이 없거나 열 수 없습니다.".to_string())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn open_path(p: &Path) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(p)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Shows the system's Properties window for an item.
#[cfg(windows)]
pub fn show_properties(p: &Path) {
    use windows_sys::Win32::UI::Shell::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOW;
    let verb = wide("properties");
    let file = wide_path(p);
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_INVOKEIDLIST;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.nShow = SW_SHOW;
        ShellExecuteExW(&mut info);
    }
}

#[cfg(not(windows))]
pub fn show_properties(_p: &Path) {}


pub fn open_terminal(dir: &Path) {
    #[cfg(windows)]
    {
        if std::process::Command::new("wt.exe")
            .arg("-d")
            .arg(dir)
            .spawn()
            .is_err()
        {
            let _ = std::process::Command::new("cmd.exe")
                .args(["/C", "start", "cmd.exe"])
                .current_dir(dir)
                .spawn();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("x-terminal-emulator")
            .current_dir(dir)
            .spawn();
    }
}

/// Opens files in the editor: Notepad gets one window per file (it takes one), any other
/// editor all of them at once.
pub fn edit_files(editor: &Path, files: &[PathBuf]) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("편집기를 열 수 없습니다.\n{}\n\n{}", editor.display(), e);
    let one_each = editor.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("notepad.exe"));
    if one_each {
        for f in files {
            std::process::Command::new(editor).arg(f).spawn().map_err(fail)?;
        }
    } else {
        std::process::Command::new(editor).args(files).spawn().map_err(fail)?;
    }
    Ok(())
}

/// Windows' own "open" window for any file (an SSH key has no extension), starting in `folder`
/// when it exists; None when cancelled.
#[cfg(windows)]
pub fn pick_file(title: &str, folder: &Path) -> Option<PathBuf> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IBindCtx, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH,
    };
    let (all, all_spec) = (HSTRING::from("모든 파일"), HSTRING::from("*.*"));
    let title = HSTRING::from(title);
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let filters = [COMDLG_FILTERSPEC { pszName: PCWSTR(all.as_ptr()), pszSpec: PCWSTR(all_spec.as_ptr()) }];
        dialog.SetFileTypes(&filters).ok()?;
        dialog.SetTitle(&title).ok()?;
        if folder.is_dir() {
            let name = HSTRING::from(folder.as_os_str());
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(name.as_ptr()), None::<&IBindCtx>) {
                let _ = dialog.SetFolder(&item);
            }
        }
        let options = dialog.GetOptions().ok()?;
        dialog.SetOptions(options | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM).ok()?;
        dialog.Show(GetActiveWindow()).ok()?;
        let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as _));
        path.map(PathBuf::from)
    }
}

/// Windows' own "open" window, for picking a program; None when cancelled.
#[cfg(windows)]
pub fn pick_program(title: &str) -> Option<PathBuf> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH};
    let (programs, programs_spec, all, all_spec) =
        (HSTRING::from("프로그램"), HSTRING::from("*.exe;*.cmd;*.bat"), HSTRING::from("모든 파일"), HSTRING::from("*.*"));
    let title = HSTRING::from(title);
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let filters = [
            COMDLG_FILTERSPEC { pszName: PCWSTR(programs.as_ptr()), pszSpec: PCWSTR(programs_spec.as_ptr()) },
            COMDLG_FILTERSPEC { pszName: PCWSTR(all.as_ptr()), pszSpec: PCWSTR(all_spec.as_ptr()) },
        ];
        dialog.SetFileTypes(&filters).ok()?;
        dialog.SetTitle(&title).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog.SetOptions(options | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM).ok()?;
        dialog.Show(GetActiveWindow()).ok()?;
        let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as _));
        path.map(PathBuf::from)
    }
}

pub fn new_window(path: &Path) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg(path).spawn();
    }
}

/// Expands `%NAME%` environment variables in typed paths.
pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let name = &after[..end];
            match std::env::var(name) {
                Ok(v) if !name.is_empty() => out.push_str(&v),
                _ => {
                    out.push('%');
                    out.push_str(name);
                    out.push('%');
                }
            }
            rest = &after[end + 1..];
        } else {
            out.push('%');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Windows' own "app mode" setting (dark or light).
#[cfg(windows)]
pub fn windows_uses_dark() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("AppsUseLightTheme");
    let mut value = 1u32;
    let mut size = 4u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut value as *mut u32 as *mut _,
            &mut size,
        )
    };
    code == 0 && value == 0
}

#[cfg(not(windows))]
pub fn windows_uses_dark() -> bool {
    false
}

/// Whether the window under the mouse pointer belongs to another program (or another
/// top-level window), so a drag must be handed to Windows even inside this window's area:
/// another program's window can lie on top of it.
#[cfg(windows)]
pub fn pointer_over_other_window(hwnd: isize) -> bool {
    #[cfg(test)]
    if let Some(answer) = *POINTER_OVER_OTHER.lock().unwrap() {
        return answer;
    }
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetAncestor, GetCursorPos, WindowFromPoint, GA_ROOT};
    if hwnd == 0 {
        return false;
    }
    unsafe {
        let mut at = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut at) == 0 {
            return false;
        }
        let under = WindowFromPoint(at);
        !under.is_null() && GetAncestor(under, GA_ROOT) as isize != hwnd
    }
}

#[cfg(not(windows))]
pub fn pointer_over_other_window(_hwnd: isize) -> bool {
    false
}

/// What the tests say is under the pointer.
#[cfg(all(windows, test))]
pub static POINTER_OVER_OTHER: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

/// The portable copy's own folder for what it keeps (settings, keys, history, staging): a
/// `portable.txt` beside the program makes it keep everything in `data\` there instead of the
/// person's AppData, so the folder can be carried around.
pub fn portable_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let exe = std::env::current_exe().ok()?;
        let home = exe.parent()?;
        home.join(PORTABLE_MARK).is_file().then(|| home.join("data"))
    })
    .clone()
}

pub const PORTABLE_MARK: &str = "portable.txt";

/// Where Ezplorer keeps its files: `data\` beside a portable copy, else %APPDATA%\Ezplorer.
fn own_dir() -> Option<PathBuf> {
    if let Some(p) = portable_dir() {
        return Some(p);
    }
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(base).join("Ezplorer"))
}

/// The person's key-binding file (fman calls its own one "Key Bindings.json").
pub fn keybindings_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("EZPLORER_KEYBINDINGS") {
        return Some(PathBuf::from(p));
    }
    Some(own_dir()?.join("Key Bindings.json"))
}

/// The folder-visit history (fman's name for it), beside the settings file.
pub fn visits_path() -> Option<PathBuf> {
    Some(settings_path()?.parent()?.join("Visited Paths.json"))
}

pub fn settings_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("EZPLORER_SETTINGS") {
        return Some(PathBuf::from(p));
    }
    Some(own_dir()?.join("settings.json"))
}
