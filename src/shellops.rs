//! File operations through shell32's IFileOperation, the component File Explorer itself uses
//! for copy, move, delete, rename and "new folder". Windows shows its own progress window,
//! name-conflict window ("파일 바꾸기 또는 건너뛰기") and delete questions, honours the
//! Recycle Bin settings, and reports each finished item back so Ezplorer can undo it.
//! Each job runs on its own thread so the window keeps drawing during long copies.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use windows::core::{implement, HRESULT, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::*;

#[derive(Clone, Debug)]
pub enum Op {
    Copy { items: Vec<PathBuf>, dest: PathBuf },
    Move { items: Vec<PathBuf>, dest: PathBuf },
    /// Each item goes to an exact path (folder and name); used to undo moves.
    MoveTo { pairs: Vec<(PathBuf, PathBuf)> },
    /// To the Recycle Bin. `quiet` skips the question (used by undo).
    Recycle { items: Vec<PathBuf>, quiet: bool },
    /// Delete for good; Windows asks first.
    Delete { items: Vec<PathBuf> },
    Rename { item: PathBuf, new_name: String },
    New { dest: PathBuf, name: String, folder: bool },
    /// Back out of the Recycle Bin (undo of a delete).
    Restore { items: Vec<PathBuf> },
}

/// Why a job was started: by the person, or by undo / redo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Normal,
    Undo,
    Redo,
}

pub struct Done {
    pub op: Op,
    pub origin: Origin,
    /// (item before, item after) for every item that finished.
    pub pairs: Vec<(PathBuf, PathBuf)>,
    pub aborted: bool,
    pub error: Option<String>,
    /// It was done, but not all of it: what the person has to know.
    pub warning: Option<String>,
}

#[derive(Default, Debug)]
pub struct Report {
    pub pairs: Vec<(PathBuf, PathBuf)>,
    pub aborted: bool,
    pub warning: Option<String>,
}

impl Op {
    /// The job that undoes this one, given what it actually did. None when it can't be undone.
    pub fn inverse(&self, pairs: &[(PathBuf, PathBuf)]) -> Option<Op> {
        if pairs.is_empty() {
            return None;
        }
        let in_archive = |p: &PathBuf| crate::archive::inside(p);
        let touches_archive = match self {
            // a copy out of an archive is undone like any copy; one into it can't be
            Op::Copy { dest, .. } => crate::archive::browsable(dest) || pairs.iter().any(|(_, after)| in_archive(after)),
            _ => pairs.iter().any(|(before, after)| in_archive(before) || in_archive(after)),
        };
        if touches_archive {
            return None;
        }
        let after: Vec<PathBuf> = pairs.iter().map(|p| p.1.clone()).collect();
        let before: Vec<PathBuf> = pairs.iter().map(|p| p.0.clone()).collect();
        Some(match self {
            Op::Copy { .. } | Op::New { .. } => Op::Recycle { items: after, quiet: true },
            Op::Move { .. } | Op::MoveTo { .. } => Op::MoveTo {
                pairs: pairs.iter().map(|(a, b)| (b.clone(), a.clone())).collect(),
            },
            Op::Rename { .. } => {
                let (old, new) = &pairs[0];
                Op::Rename {
                    item: new.clone(),
                    new_name: old.file_name()?.to_string_lossy().to_string(),
                }
            }
            Op::Recycle { .. } => Op::Restore { items: before },
            Op::Restore { items } => Op::Recycle { items: items.clone(), quiet: true },
            Op::Delete { .. } => return None,
        })
    }

    pub fn describe(&self) -> &'static str {
        match self {
            Op::Copy { .. } => "복사",
            Op::Move { .. } | Op::MoveTo { .. } => "이동",
            Op::Recycle { .. } => "삭제",
            Op::Delete { .. } => "영구 삭제",
            Op::Rename { .. } => "이름 바꾸기",
            Op::New { .. } => "새로 만들기",
            Op::Restore { .. } => "복원",
        }
    }
}

#[implement(IFileOperationProgressSink)]
struct Sink {
    pairs: Rc<RefCell<Vec<(PathBuf, PathBuf)>>>,
}

fn item_path(i: Option<&IShellItem>) -> Option<PathBuf> {
    let i = i?;
    unsafe {
        // items inside archives have a parsing name instead of a file-system path
        let p = i.GetDisplayName(SIGDN_FILESYSPATH).or_else(|_| i.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const core::ffi::c_void));
        s.map(PathBuf::from)
    }
}

impl Sink {
    fn record(&self, hr: HRESULT, before: Option<&IShellItem>, after: Option<&IShellItem>) {
        if hr.is_err() {
            return;
        }
        let b = item_path(before);
        let a = item_path(after);
        if let Some(pair) = match (b, a) {
            (Some(b), Some(a)) => Some((b, a)),
            (Some(b), None) => Some((b.clone(), b)),
            (None, Some(a)) => Some((a.clone(), a)),
            _ => None,
        } {
            self.pairs.borrow_mut().push(pair);
        }
    }
}

type Res = windows::core::Result<()>;

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> Res {
        Ok(())
    }
    fn FinishOperations(&self, _hr: HRESULT) -> Res {
        Ok(())
    }
    fn PreRenameItem(&self, _f: u32, _i: Option<&IShellItem>, _n: &PCWSTR) -> Res {
        Ok(())
    }
    fn PostRenameItem(&self, _f: u32, i: Option<&IShellItem>, _n: &PCWSTR, hr: HRESULT, new: Option<&IShellItem>) -> Res {
        self.record(hr, i, new);
        Ok(())
    }
    fn PreMoveItem(&self, _f: u32, _i: Option<&IShellItem>, _d: Option<&IShellItem>, _n: &PCWSTR) -> Res {
        Ok(())
    }
    fn PostMoveItem(&self, _f: u32, i: Option<&IShellItem>, _d: Option<&IShellItem>, _n: &PCWSTR, hr: HRESULT, new: Option<&IShellItem>) -> Res {
        self.record(hr, i, new);
        Ok(())
    }
    fn PreCopyItem(&self, _f: u32, _i: Option<&IShellItem>, _d: Option<&IShellItem>, _n: &PCWSTR) -> Res {
        Ok(())
    }
    fn PostCopyItem(&self, _f: u32, i: Option<&IShellItem>, _d: Option<&IShellItem>, _n: &PCWSTR, hr: HRESULT, new: Option<&IShellItem>) -> Res {
        self.record(hr, i, new);
        Ok(())
    }
    fn PreDeleteItem(&self, _f: u32, _i: Option<&IShellItem>) -> Res {
        Ok(())
    }
    fn PostDeleteItem(&self, _f: u32, i: Option<&IShellItem>, hr: HRESULT, _new: Option<&IShellItem>) -> Res {
        // keep the original path (the new item is the copy inside the Recycle Bin)
        self.record(hr, i, None);
        Ok(())
    }
    fn PreNewItem(&self, _f: u32, _d: Option<&IShellItem>, _n: &PCWSTR) -> Res {
        Ok(())
    }
    fn PostNewItem(&self, _f: u32, _d: Option<&IShellItem>, _n: &PCWSTR, _t: &PCWSTR, _a: u32, hr: HRESULT, new: Option<&IShellItem>) -> Res {
        self.record(hr, None, new);
        Ok(())
    }
    fn UpdateProgress(&self, _total: u32, _done: u32) -> Res {
        Ok(())
    }
    fn ResetTimer(&self) -> Res {
        Ok(())
    }
    fn PauseTimer(&self) -> Res {
        Ok(())
    }
    fn ResumeTimer(&self) -> Res {
        Ok(())
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

unsafe fn shell_item(p: &Path) -> windows::core::Result<IShellItem> {
    let w = wide(&crate::archive::real(p).to_string_lossy());
    SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None)
}

/// Windows' own setting "삭제 확인 대화 상자 표시" (Recycle Bin properties), read like File Explorer does.
pub fn recycle_needs_question() -> bool {
    unsafe {
        let mut s = SHELLFLAGSTATE::default();
        SHGetSettings(&mut s, SSF_NOCONFIRMRECYCLE.0);
        (s._bitfield >> 2) & 1 == 0
    }
}

/// Windows' folder options: (show hidden files, show file-name extensions).
pub fn shell_view_defaults() -> (bool, bool) {
    unsafe {
        let mut s = SHELLFLAGSTATE::default();
        SHGetSettings(&mut s, SSF_SHOWALLOBJECTS.0 | SSF_SHOWEXTENSIONS.0);
        (s._bitfield & 1 == 1, (s._bitfield >> 1) & 1 == 1)
    }
}

/// Operations that must never reach IFileOperation for items inside archives: there is no
/// Recycle Bin there, so a "quiet" recycle would delete for good without a question.
fn refused(op: &Op) -> Option<&'static str> {
    use crate::archive::{browsable, can_add, inside};
    match op {
        Op::Recycle { items, .. } if items.iter().any(|i| inside(i)) => Some("압축파일 안의 항목은 휴지통으로 보낼 수 없습니다."),
        Op::Copy { dest, .. } | Op::Move { dest, .. } if browsable(dest) && !can_add(dest) => {
            Some("이 압축파일에는 파일을 넣을 수 없습니다.")
        }
        Op::MoveTo { pairs } if pairs.iter().any(|(a, b)| inside(a) || inside(b)) => Some("압축파일 안의 항목은 되돌릴 수 없습니다."),
        Op::Rename { item, .. } if inside(item) => Some("압축파일 안의 항목은 이름을 바꿀 수 없습니다."),
        Op::New { dest, .. } if browsable(dest) => Some("압축파일 안에는 새로 만들 수 없습니다."),
        _ => None,
    }
}

fn perform(op: &Op, hwnd: isize, asker: &crate::transfer::Asker) -> Result<Report, String> {
    if let Some(why) = refused(op) {
        return Err(why.to_string());
    }
    if crate::transfer::handles(op) {
        return crate::transfer::run(op, hwnd, asker);
    }
    // pasted where it was cut: nothing to do (and no " - 복사본")
    if let Op::Move { items, dest } = op {
        if items.iter().all(|i| i.parent() == Some(dest.as_path())) {
            return Ok(Report::default());
        }
    }
    if let Op::Copy { items, dest } = op {
        if items.iter().any(|i| crate::archive::needs_drop(i)) {
            let pairs = crate::archive::drop_copy(items, dest)?;
            return Ok(Report { pairs, ..Default::default() });
        }
    }
    unsafe { perform_windows(op, hwnd) }.map(|(pairs, aborted)| Report { pairs, aborted, warning: None })
}

/// A copy or move for Ezplorer's own steps around archives: Windows' progress, password and
/// conflict windows, but no entry in Windows' undo list (it would point into the staging folder).
pub fn windows_transfer(items: &[PathBuf], dest: &Path, moving: bool, hwnd: isize) -> Result<(Vec<(PathBuf, PathBuf)>, bool), String> {
    // items inside archives are only ever copied by Windows (its move can't delete Korean names)
    if moving && items.iter().any(|i| crate::archive::inside(i)) {
        return Err("압축파일 안의 항목은 Windows의 이동으로 옮길 수 없습니다.".to_string());
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let fail = |e: windows::core::Error| e.message();
        let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL).map_err(fail)?;
        let _ = fo.SetOwnerWindow(HWND(hwnd as *mut core::ffi::c_void));
        fo.SetOperationFlags(FOF_NOCONFIRMMKDIR).map_err(fail)?;
        let d = shell_item(dest).map_err(fail)?;
        for i in items {
            let item = shell_item(i).map_err(fail)?;
            let none = None::<&IFileOperationProgressSink>;
            if moving {
                fo.MoveItem(&item, &d, PCWSTR::null(), none).map_err(fail)?;
            } else {
                fo.CopyItem(&item, &d, PCWSTR::null(), none).map_err(fail)?;
            }
        }
        let pairs = Rc::new(RefCell::new(Vec::new()));
        let sink: IFileOperationProgressSink = Sink { pairs: pairs.clone() }.into();
        let cookie = fo.Advise(&sink).map_err(fail)?;
        let done = fo.PerformOperations();
        let aborted = fo.GetAnyOperationsAborted().map(|b| b.as_bool()).unwrap_or(false);
        let _ = fo.Unadvise(cookie);
        let got = pairs.borrow().clone();
        match done {
            Err(e) if !aborted && got.is_empty() => Err(e.message()),
            r => Ok((got, aborted || r.is_err())),
        }
    }
}

/// To the Recycle Bin without a question; true when it didn't all go.
pub fn recycle_quietly(items: &[PathBuf], hwnd: isize) -> Result<bool, String> {
    let op = Op::Recycle { items: items.to_vec(), quiet: true };
    if let Some(why) = refused(&op) {
        return Err(why.to_string());
    }
    unsafe { perform_windows(&op, hwnd) }.map(|(_, aborted)| aborted)
}

unsafe fn perform_windows(op: &Op, hwnd: isize) -> Result<(Vec<(PathBuf, PathBuf)>, bool), String> {
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL).map_err(|e| e.message())?;
    let _ = fo.SetOwnerWindow(HWND(hwnd as *mut core::ffi::c_void));
    let same_folder = |items: &[PathBuf], dest: &Path| items.iter().all(|i| i.parent() == Some(dest));
    let flags = match op {
        Op::Copy { items, dest } | Op::Move { items, dest } => {
            let mut f = FOF_ALLOWUNDO | FOFX_ADDUNDORECORD;
            // copying next to the original makes "이름 - 복사본", like File Explorer
            if same_folder(items, dest) {
                f |= FOF_RENAMEONCOLLISION;
            }
            f
        }
        Op::MoveTo { .. } | Op::Rename { .. } => FOF_ALLOWUNDO | FOFX_ADDUNDORECORD,
        Op::New { .. } => FOF_ALLOWUNDO | FOFX_ADDUNDORECORD | FOF_RENAMEONCOLLISION,
        Op::Recycle { quiet, .. } => {
            let mut f = FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOFX_ADDUNDORECORD;
            if *quiet || !recycle_needs_question() {
                f |= FOF_NOCONFIRMATION;
            }
            f
        }
        Op::Delete { .. } => FILEOPERATION_FLAGS(0),
        Op::Restore { .. } => unreachable!(),
    };
    fo.SetOperationFlags(flags).map_err(|e| e.message())?;
    let pairs = Rc::new(RefCell::new(Vec::new()));
    let sink: IFileOperationProgressSink = Sink { pairs: pairs.clone() }.into();
    let cookie = fo.Advise(&sink).map_err(|e| e.message())?;
    let none = None::<&IFileOperationProgressSink>;
    let queued = (|| -> windows::core::Result<()> {
        match op {
            Op::Copy { items, dest } => {
                let d = shell_item(dest)?;
                for i in items {
                    fo.CopyItem(&shell_item(i)?, &d, PCWSTR::null(), none)?;
                }
            }
            Op::Move { items, dest } => {
                let d = shell_item(dest)?;
                for i in items {
                    fo.MoveItem(&shell_item(i)?, &d, PCWSTR::null(), none)?;
                }
            }
            Op::MoveTo { pairs } => {
                for (from, to) in pairs {
                    let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else { continue };
                    let name = wide(&name.to_string_lossy());
                    fo.MoveItem(&shell_item(from)?, &shell_item(folder)?, PCWSTR(name.as_ptr()), none)?;
                }
            }
            Op::Recycle { items, .. } | Op::Delete { items } => {
                for i in items {
                    fo.DeleteItem(&shell_item(i)?, none)?;
                }
            }
            Op::Rename { item, new_name } => {
                let n = wide(new_name);
                fo.RenameItem(&shell_item(item)?, PCWSTR(n.as_ptr()), none)?;
            }
            Op::New { dest, name, folder } => {
                let n = wide(name);
                let attrs = if *folder { 0x10 } else { 0x80 }; // directory / normal file
                fo.NewItem(&shell_item(dest)?, attrs, PCWSTR(n.as_ptr()), PCWSTR::null(), none)?;
            }
            Op::Restore { .. } => {}
        }
        Ok(())
    })();
    if let Err(e) = queued {
        let _ = fo.Unadvise(cookie);
        return Err(e.message());
    }
    let r = fo.PerformOperations();
    let aborted = fo.GetAnyOperationsAborted().map(|b| b.as_bool()).unwrap_or(false);
    let _ = fo.Unadvise(cookie);
    drop(sink);
    let got = pairs.borrow().clone();
    match r {
        Err(e) if !aborted && got.is_empty() => Err(e.message()),
        _ => Ok((got, aborted || r.is_err())),
    }
}

fn restore(items: &[PathBuf]) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let list = trash::os_limited::list().map_err(|e| e.to_string())?;
    let mut pick = Vec::new();
    for p in items {
        if let Some(best) = list
            .iter()
            .filter(|t| t.original_path() == *p)
            .max_by_key(|t| t.time_deleted)
        {
            pick.push(best.clone());
        }
    }
    if pick.is_empty() {
        return Err("휴지통에서 항목을 찾지 못했습니다.".to_string());
    }
    let restored: Vec<(PathBuf, PathBuf)> = pick
        .iter()
        .map(|t| (t.original_path(), t.original_path()))
        .collect();
    trash::os_limited::restore_all(pick).map_err(|e| e.to_string())?;
    Ok(restored)
}

/// Starts a job on its own thread; the result comes back through `tx`.
pub fn run(op: Op, origin: Origin, hwnd: isize, tx: Sender<Done>, ctx: eframe::egui::Context, questions: Sender<crate::transfer::Question>) {
    std::thread::spawn(move || {
        let asker = crate::transfer::Asker { questions, ctx: ctx.clone() };
        let result = match &op {
            Op::Restore { items } => restore(items).map(|pairs| Report { pairs, ..Default::default() }),
            _ => perform(&op, hwnd, &asker),
        };
        let done = match result {
            Ok(Report { pairs, aborted, warning }) => Done { op, origin, pairs, aborted, error: None, warning },
            Err(e) => Done { op, origin, pairs: Vec::new(), aborted: false, error: Some(e), warning: None },
        };
        let _ = tx.send(done);
        ctx.request_repaint();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_in_an_archive_goes_to_the_recycle_bin() {
        let dir = std::env::temp_dir().join(format!("ezplorer-ops-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("t.zip");
        // the 22 bytes of an empty ZIP
        let mut empty = vec![0x50u8, 0x4B, 5, 6];
        empty.resize(22, 0);
        std::fs::write(&zip, empty).unwrap();
        let item = zip.join("x.txt");
        assert!(refused(&Op::Recycle { items: vec![item.clone()], quiet: true }).is_some());
        assert!(refused(&Op::Recycle { items: vec![zip.clone()], quiet: false }).is_none());
        // turning the setting off must not lose that protection
        crate::archive::set_enabled(false);
        assert!(refused(&Op::Recycle { items: vec![item.clone()], quiet: true }).is_some());
        crate::archive::set_enabled(true);
        let copy_in = Op::Copy { items: vec![dir.join("x.txt")], dest: zip.clone() };
        assert!(copy_in.inverse(&[(dir.join("x.txt"), item.clone())]).is_none());
        let move_out = Op::Move { items: vec![item.clone()], dest: dir.clone() };
        assert!(move_out.inverse(&[(item.clone(), dir.join("x.txt"))]).is_none());
        let copy_out = Op::Copy { items: vec![item.clone()], dest: dir.clone() };
        assert!(matches!(copy_out.inverse(&[(item, dir.join("x.txt"))]), Some(Op::Recycle { .. })));
        std::fs::remove_file(&zip).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
