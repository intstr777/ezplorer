//! The Ezplorer window: address bar, command bar, folder tree, two file panes, status bar.

use crate::archive;
use crate::fsops::{self, Entry, SearchMsg};
use crate::icons;
use crate::outbox::{News, Outbox};
use crate::platform::{self, Drive, KnownFolder};
use crate::settings::{Settings, StartIn, Theme};
use crate::settings_ui::{Request, SettingsWindow};
use crate::shellops::{self, Done, Op, Origin};
use crate::theme;
use crate::thumbs::{Kind as ThumbKind, Thumbs};
use crate::transfer::{Answer, Choice, Question};
use crate::StartOptions;
use eframe::egui::{
    self, pos2, text::LayoutJob, vec2, Align, Align2, Color32, Context, Event, FontFamily, FontId,
    Frame, Galley, Id, Key, Margin, Modifiers, PointerButton, Rect, RichText, ScrollArea, Sense,
    Stroke, TextEdit, TextStyle, Ui, Vec2, ViewportCommand,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::SystemTime;

const AUTO_REFRESH_SECS: f64 = 1.5;
const TYPED_HISTORY: usize = 25;
const DRIVE_RED_PERCENT: f64 = 90.0;
/// How often Windows' dark/light setting is looked at.
const THEME_CHECK_SECS: f64 = 2.0;
/// The two panes: the space between them (the line that moves them), the narrowest share
/// one may have, and the height of the strip on top of each.
const PANE_GAP: f32 = 7.0;
const PANE_MIN_SHARE: f32 = 0.15;
const PANE_HEADER_H: f32 = 30.0;
/// The shell's 네트워크 folder (for its icon).
const NETWORK_FOLDER: &str = "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}";
/// Computers opened, kept for the sidebar's 네트워크.
const NETWORK_HOSTS_KEPT: usize = 20;
/// The typing filter's box: 5 px from the list's corner (fman), its height and narrowest width
/// (estimated; fman leaves them to its theme), and the scroll bar's room it keeps clear of.
const FILTER_BOX_GAP: f32 = 5.0;
const FILTER_BOX_H: f32 = 28.0;
const FILTER_BOX_MIN_W: f32 = 120.0;
const FILTER_SCROLL_BAR: f32 = 12.0;

// Segoe Fluent Icons code points
const G_BACK: &str = "\u{E72B}";
const G_FORWARD: &str = "\u{E72A}";
const G_UP: &str = "\u{E74A}";
const G_REFRESH: &str = "\u{E72C}";
const G_ADD: &str = "\u{E710}";
const G_CUT: &str = "\u{E8C6}";
const G_COPY: &str = "\u{E8C8}";
const G_PASTE: &str = "\u{E77F}";
const G_RENAME: &str = "\u{E8AC}";
const G_DELETE: &str = "\u{E74D}";
const G_SORT: &str = "\u{E8CB}";
const G_VIEW: &str = "\u{E8A9}";
const G_MORE: &str = "\u{E712}";
const G_SEARCH: &str = "\u{E721}";
const G_INFO: &str = "\u{E946}";
const G_SETTINGS: &str = "\u{E713}";
const G_EXTRACT: &str = "\u{F012}";

fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

// ---------- model ----------
#[derive(Clone, PartialEq, Debug)]
pub enum Location {
    Home,
    ThisPc,
    Folder(PathBuf),
}

impl Location {
    fn path(&self) -> Option<&PathBuf> {
        match self {
            Location::Folder(p) => Some(p),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum ViewMode {
    Details,
    List,
    Medium,
    Large,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum SortKey {
    Name,
    Modified,
    Type,
    Size,
    Location,
}

struct SearchJob {
    query: String,
    rx: Receiver<SearchMsg>,
    cancel: Arc<AtomicBool>,
    results: Vec<Entry>,
    done: bool,
}

impl Drop for SearchJob {
    fn drop(&mut self) {
        self.cancel.store(true, AtomicOrdering::Relaxed);
    }
}

struct Tab {
    loc: Location,
    back: Vec<Location>,
    fwd: Vec<Location>,
    entries: Vec<Entry>,
    visible: Vec<Entry>,
    error: Option<String>,
    dir_mtime: Option<SystemTime>,
    selected: HashSet<PathBuf>,
    /// The selection was built with Space or Insert: moving the cursor leaves it alone.
    marked: bool,
    /// The cursor's item was selected by the last selecting action (a move, click, range, Select
    /// all...), so Space keeps it and with it everything that was picked.
    just_selected: bool,
    anchor: Option<usize>,
    focus: Option<usize>,
    search_text: String,
    search_changed_at: f64,
    search: Option<SearchJob>,
    scroll_to: Option<usize>,
    last_scroll: (f32, f32),
    per_row: usize,
    /// Height of one row of the list as last drawn, for PgUp / PgDown.
    row_h: f32,
    /// The place last counted for the folder jump's visit history.
    seen: Option<Location>,
    /// An archive's contents on their way from Windows.
    loading: Option<Receiver<Result<Vec<Entry>, String>>>,
    /// What to select once they are here.
    wanted: Vec<PathBuf>,
    /// The typing filter (fman's): only names it keeps are listed.
    filter: crate::namefilter::NameFilter,
    /// Letters still being put together by the input method (shown, not yet filtering).
    composing: String,
    /// This pane's sort (each pane has its own; App::pane_sort keeps it in step with the settings).
    sort_key: SortKey,
    sort_asc: bool,
}

impl Tab {
    fn new(loc: Location) -> Self {
        Self {
            loc,
            back: Vec::new(),
            fwd: Vec::new(),
            entries: Vec::new(),
            visible: Vec::new(),
            error: None,
            dir_mtime: None,
            selected: HashSet::new(),
            marked: false,
            just_selected: false,
            anchor: None,
            focus: None,
            search_text: String::new(),
            search_changed_at: 0.0,
            search: None,
            scroll_to: None,
            last_scroll: (0.0, 0.0),
            per_row: 1,
            row_h: 0.0,
            seen: None,
            loading: None,
            wanted: Vec::new(),
            filter: Default::default(),
            composing: String::new(),
            sort_key: SortKey::Name,
            sort_asc: true,
        }
    }

    /// The filter box shows while something is typed or being composed.
    fn filtering(&self) -> bool {
        !self.filter.is_empty() || !self.composing.is_empty()
    }

    /// New filter text: the list is filtered again, and the cursor goes to the first name that
    /// starts with it (staying put if its own name does, or if none does).
    fn set_filter(&mut self, text: &str, s: &Settings) {
        if text == self.filter.text() {
            return;
        }
        self.filter = crate::namefilter::NameFilter::new(text);
        self.rebuild(s);
        if self.filter.is_empty() {
            return;
        }
        let here = self.focus.and_then(|f| self.visible.get(f)).is_some_and(|e| self.filter.starts(&e.name));
        if !here {
            if let Some(i) = self.visible.iter().position(|e| self.filter.starts(&e.name)) {
                self.move_to(i);
                self.scroll_to = Some(i);
            }
        }
    }

    fn load(&mut self, settings: &Settings) {
        self.error = None;
        self.loading = None;
        self.wanted.clear();
        if let Location::Folder(p) = &self.loc {
            if remote::is_remote(p) {
                self.dir_mtime = None;
                self.loading = Some(remote::worker::list(p));
                self.rebuild(settings);
                return;
            }
            let network = is_network(p);
            // a computer that is slow or off mustn't hold the window up: its stamp waits too
            self.dir_mtime = if network { None } else { folder_stamp(p) };
            if archive::browsable(p) || network {
                // Windows can take a while over a big archive or the network: the old list
                // stays until it answers
                let (tx, rx) = channel();
                let dir = p.clone();
                std::thread::spawn(move || {
                    let listed = if archive::browsable(&dir) { archive::list(&dir) } else { fsops::list_dir(&dir) };
                    let _ = tx.send(listed);
                });
                self.loading = Some(rx);
                self.rebuild(settings);
                return;
            }
        }
        self.entries.clear();
        if let Location::Folder(p) = &self.loc {
            match fsops::list_dir(p) {
                Ok(v) => self.entries = v,
                Err(e) => self.error = Some(e),
            }
        }
        self.rebuild(settings);
    }

    /// Takes an archive's contents when they have arrived.
    fn finish_loading(&mut self, settings: &Settings) {
        let Some(rx) = &self.loading else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("압축파일을 열 수 없습니다.".to_string()),
        };
        self.loading = None;
        match result {
            Ok(entries) => {
                self.error = None;
                self.entries = entries;
            }
            Err(e) => {
                self.entries.clear();
                self.error = Some(e);
            }
        }
        self.rebuild(settings);
        let wanted = std::mem::take(&mut self.wanted);
        self.select_paths(&wanted);
    }

    /// Selects these items, with the cursor on the first (does nothing for items not listed).
    fn select_paths(&mut self, paths: &[PathBuf]) {
        let Some((i, first)) = paths.first().and_then(|p| self.index_of(p).map(|i| (i, p.clone()))) else { return };
        self.select_only(i);
        let others: Vec<PathBuf> = paths.iter().filter(|p| **p != first && self.index_of(p).is_some()).cloned().collect();
        self.selected.extend(others);
        self.scroll_to = Some(i);
    }

    fn searching(&self) -> bool {
        self.search.is_some()
    }

    fn rebuild(&mut self, s: &Settings) {
        let source: &Vec<Entry> = match &self.search {
            Some(job) => &job.results,
            None => &self.entries,
        };
        let mut v: Vec<Entry> = source
            .iter()
            // every filter must keep a row: hidden items and the typing filter
            .filter(|e| (s.show_hidden || !e.hidden) && self.filter.keeps(&e.name))
            .cloned()
            .collect();
        // this pane's own sort
        let (key, asc) = (self.sort_key, self.sort_asc);
        let folders_first = s.folders_first;
        v.sort_by(|a, b| {
            // folders stay on top in both directions: only the order inside each group flips
            let kinds = if folders_first { b.is_dir.cmp(&a.is_dir) } else { std::cmp::Ordering::Equal };
            let ord = match key {
                SortKey::Name => std::cmp::Ordering::Equal,
                SortKey::Modified => a.modified.cmp(&b.modified),
                SortKey::Type => fsops::type_name(a).cmp(&fsops::type_name(b)),
                SortKey::Size => a.size.cmp(&b.size),
                SortKey::Location => a.location.cmp(&b.location),
            }
            .then_with(|| fsops::natural_cmp(&a.name, &b.name));
            kinds.then(if asc { ord } else { ord.reverse() })
        });
        // the cursor and the range start stay on their items when the list changes, and
        // nothing that isn't listed stays selected
        let old = std::mem::replace(&mut self.visible, v);
        let path_at = |i: Option<usize>| i.and_then(|i| old.get(i)).map(|e| &e.path);
        let (cursor, start) = (path_at(self.focus), path_at(self.anchor));
        let last = self.visible.len().checked_sub(1);
        self.focus = match cursor.and_then(|p| self.index_of(p)) {
            Some(i) => Some(i),
            // its item is gone: the cursor stays in that row
            None => {
                self.just_selected = false;
                self.focus.and_then(|f| last.map(|l| f.min(l)))
            }
        };
        self.anchor = start.and_then(|p| self.index_of(p));
        if !self.selected.is_empty() {
            let listed: HashSet<&PathBuf> = self.visible.iter().map(|e| &e.path).collect();
            self.selected.retain(|p| listed.contains(p));
        }
        self.marked &= !self.selected.is_empty();
    }

    fn index_of(&self, p: &Path) -> Option<usize> {
        self.visible.iter().position(|e| e.path == p)
    }

    /// Whether a Space selection is being kept.
    fn marking(&self) -> bool {
        self.marked && !self.selected.is_empty()
    }

    fn deselect(&mut self) {
        self.selected.clear();
        self.marked = false;
        self.just_selected = false;
    }

    /// Arrow keys and type-ahead: the selection follows the cursor, until Space has built one.
    fn move_to(&mut self, idx: usize) {
        if self.marking() {
            self.move_cursor(idx);
        } else {
            self.select_only(idx);
        }
    }

    /// The cursor alone moves: Space flips whatever it lands on.
    fn move_cursor(&mut self, idx: usize) {
        if self.focus != Some(idx) {
            self.just_selected = false;
        }
        self.focus = Some(idx);
        if self.marking() {
            self.anchor = Some(idx);
        }
    }

    /// Space (fman's toggle_selection): flips the item under the cursor; the cursor stays.
    /// When that item was just selected, Space keeps it and the rest of the selection instead.
    fn toggle_at_cursor(&mut self) {
        let idx = self.focus.unwrap_or(0); // fman's cursor starts on the first row
        let Some(path) = self.visible.get(idx).map(|e| e.path.clone()) else { return };
        let keep = self.just_selected && self.selected.contains(&path);
        if !keep && !self.selected.remove(&path) {
            self.selected.insert(path);
        }
        self.just_selected = false;
        self.marked = !self.selected.is_empty();
        self.anchor = Some(idx);
        self.focus = Some(idx);
    }

    fn select_only(&mut self, idx: usize) {
        self.deselect();
        if let Some(e) = self.visible.get(idx) {
            self.selected.insert(e.path.clone());
            self.just_selected = true;
        }
        self.anchor = Some(idx);
        self.focus = Some(idx);
    }

    fn select_all(&mut self) {
        self.selected = self.visible.iter().map(|e| e.path.clone()).collect();
        self.just_selected = true;
    }

    fn invert_selection(&mut self) {
        let all: HashSet<PathBuf> = self.visible.iter().map(|e| e.path.clone()).collect();
        self.selected = all.difference(&self.selected).cloned().collect();
        self.just_selected = true;
    }

    fn click(&mut self, idx: usize, m: Modifiers) {
        if m.shift {
            let a = self.anchor.unwrap_or(idx);
            let (lo, hi) = if a <= idx { (a, idx) } else { (idx, a) };
            // a range adds to a Space selection
            if !m.command && !self.marking() {
                self.deselect();
            }
            for e in &self.visible[lo..=hi] {
                self.selected.insert(e.path.clone());
            }
            self.just_selected = true;
            self.focus = Some(idx);
        } else if m.command {
            let p = self.visible[idx].path.clone();
            self.just_selected = !self.selected.remove(&p);
            if self.just_selected {
                self.selected.insert(p);
            }
            self.anchor = Some(idx);
            self.focus = Some(idx);
        } else {
            self.select_only(idx);
        }
    }

    /// PgUp / PgDown, as in File Explorer: first to the top or bottom row on screen, from there
    /// a screen further (less one row, so one row stays in view).
    fn page_target(&self, down: bool) -> Option<usize> {
        let n = self.visible.len();
        if n == 0 {
            return None;
        }
        let per = self.per_row.max(1);
        let rows = n.div_ceil(per);
        let (offset, height) = self.last_scroll;
        let row_h = self.row_h.max(1.0);
        let first = ((offset / row_h).ceil() as usize).min(rows - 1);
        let last = (((offset + height) / row_h).floor() as usize).saturating_sub(1).clamp(first, rows - 1);
        let page = (last - first).max(1);
        let cur = self.focus.unwrap_or(0).min(n - 1);
        let (row, col) = (cur / per, cur % per);
        let to = if height <= 0.0 {
            // not drawn yet: one row
            if down { (row + 1).min(rows - 1) } else { row.saturating_sub(1) }
        } else if down {
            if row < last { last } else { (row + page).min(rows - 1) }
        } else if row > first {
            first
        } else {
            row.saturating_sub(page)
        };
        // already on the first or last row: to the first or last item
        if to == row && height > 0.0 {
            return Some(if down { n - 1 } else { 0 });
        }
        Some((to * per + col).min(n - 1))
    }

    fn cursor_path(&self) -> Option<PathBuf> {
        self.focus.and_then(|f| self.visible.get(f)).map(|e| e.path.clone())
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        self.visible
            .iter()
            .filter(|e| self.selected.contains(&e.path))
            .map(|e| e.path.clone())
            .collect()
    }

    fn title(&self, drives: &[Drive]) -> String {
        match &self.loc {
            Location::Home => "홈".to_string(),
            Location::ThisPc => "내 PC".to_string(),
            Location::Folder(p) => folder_title(p, drives),
        }
    }
}

fn folder_title(p: &Path, drives: &[Drive]) -> String {
    if remote::is_remote(p) {
        return app_remote::remote_title(p);
    }
    #[cfg(windows)]
    if let Some(name) = crate::network::title(p) {
        return name;
    }
    match p.file_name() {
        Some(n) => n.to_string_lossy().to_string(),
        None => drives
            .iter()
            .find(|d| d.root == p)
            .map(|d| d.title())
            .unwrap_or_else(|| p.to_string_lossy().to_string()),
    }
}

struct Rename {
    path: PathBuf,
    text: String,
    init: bool,
}

enum Dialog {
    /// File Explorer's question before a file's extension changes.
    ConfirmExt(PathBuf, String),
    /// Deleting inside a ZIP, where there is no Recycle Bin.
    DeletePacked(Vec<PathBuf>),
    /// Deleting on an FTP / SFTP site, which has no Recycle Bin.
    DeleteRemote(Vec<PathBuf>),
    Message(String),
    Rename(PathBuf, String, bool),
    /// F7: the name of a new folder (and whether the box still needs the keyboard).
    NewFolder(String, bool),
    /// Every command with what it does and its current key.
    Commands,
}

/// What a right-click menu is for.
#[derive(Clone)]
pub struct ShellRequest {
    /// Paths, or shell names for 홈 / 내 PC.
    names: Vec<String>,
    /// The same items as paths (empty for 홈 / 내 PC).
    paths: Vec<PathBuf>,
    /// The place to open for "열기" when it isn't a plain path.
    place: Option<Location>,
    from_nav: bool,
}

impl ShellRequest {
    fn for_paths(paths: Vec<PathBuf>, from_nav: bool) -> Self {
        Self {
            names: paths.iter().map(|p| p.to_string_lossy().to_string()).collect(),
            paths,
            place: None,
            from_nav,
        }
    }

    fn for_place(loc: Location) -> Self {
        #[cfg(windows)]
        let name = match &loc {
            Location::Home => crate::shellmenu::HOME.to_string(),
            Location::ThisPc => crate::shellmenu::THIS_PC.to_string(),
            Location::Folder(p) => p.to_string_lossy().to_string(),
        };
        #[cfg(not(windows))]
        let name = String::new();
        Self {
            names: vec![name],
            paths: loc.path().cloned().into_iter().collect(),
            place: Some(loc),
            from_nav: true,
        }
    }
}

enum Action {
    Navigate(Location),
    Back,
    Forward,
    Up,
    Refresh,
    Open(PathBuf, bool),
    /// Shows a place in the pane without the focus (middle click), which keeps it off.
    OpenInOtherPane(Location),
    OpenNewWindow(PathBuf),
    /// Ctrl+Tab: the other pane gets the focus.
    SwitchPane,
    FocusPane(usize),
    ToggleSidebar,
    /// F4: the picked files in the editor set in the settings.
    EditPicked,
    /// F5 / F6: the picked items into the other pane's folder (true moves them).
    ToOtherPane(bool),
    /// F7: ask for a name, then make that folder here.
    AskNewFolder,
    NewFolderNamed(String),
    NewFolder,
    NewTextFile,
    Cut,
    Copy,
    Paste,
    CopyPath,
    StartRename,
    CommitRename,
    CancelRename,
    Delete { forever: bool },
    DeletePackedConfirmed(Vec<PathBuf>),
    RenameConfirmed(PathBuf, String),
    Undo,
    Redo,
    /// Ctrl+R / F5 style refresh is Refresh; these are new shortcuts
    ToggleFullscreen,
    RevealCurrent,
    CycleFocus,
    ToggleFocused,
    MoveFocusOnly(i64),
    ZoomView(bool),
    Move(Vec<PathBuf>, PathBuf, bool),
    Properties(Option<PathBuf>),
    OpenTerminal,
    SetSort(SortKey),
    SetView(ViewMode),
    ToggleHidden,
    ToggleExt,
    ToggleDetailsPane,
    TogglePreviewPane,
    OpenKeyBindings,
    ReloadKeyBindings,
    ShowCommands,
    OpenPalette,
    OpenGoTo,
    /// A folder picked in the Ctrl+P box.
    GoTo(PathBuf),
    /// Text accepted there when nothing matched.
    GoToTyped(String),
    /// A command picked in the palette.
    RunCommand(&'static str),
    SelectAll,
    SelectNone,
    InvertSelection,
    FocusAddress,
    FocusSearch,
    CloseDialog,
    MoveFocus(i64, bool),
    FocusEdge(bool, bool),
    /// PgUp / PgDown: down, extend the selection, move only the cursor.
    Page(bool, bool, bool),
    /// A drag left the window: Windows' own drag and drop takes over.
    DragOut(Vec<PathBuf>),
    OpenFocused,
    /// The typing filter of the focused pane.
    Filter(FilterEdit),
    /// Arrow keys and the like on the tiles of 홈 / 내 PC.
    Tile(TileStep),
    DropFiles(Vec<PathBuf>),
    /// Show Windows' own right-click menu for these items (shown on the next frame, so the
    /// view has moved to a right-clicked sidebar item first, like the original).
    ShellMenu(ShellRequest),
    /// The right-click menu for the selected items (Menu key, Shift+F10).
    SelectionMenu,
    NewWindowAt(Location),
    RenameAsk(PathBuf),
    RenameTo(PathBuf, String),
    TogglePin(PathBuf),
    OpenSettings,
    /// The FTP / FTPS / SFTP site manager.
    OpenSites,
    /// Deleting remote items, after the question.
    DeleteRemoteConfirmed(Vec<PathBuf>),
    Setting(Request),
    /// Windows' "압축 풀기" window for this archive.
    Extract(PathBuf),
}

/// A move between the tiles of 홈 / 내 PC.
#[derive(Clone, Copy, PartialEq, Debug)]
enum TileStep {
    Left,
    Right,
    Up,
    Down,
    First,
    Last,
}

/// A change to a pane's typing filter.
enum FilterEdit {
    /// Letters typed (or put together by the input method).
    Type(String),
    /// Letters still being put together; shown, not yet filtering.
    Compose(String),
    /// Backspace while filtering: the last letter goes.
    Back,
    /// Esc while filtering, or leaving the folder.
    Clear,
}

/// A cut on its way to where it was pasted.
struct Pasting {
    seq: u32,
    /// The cut's id, for archive items.
    id: Option<String>,
    items: Vec<PathBuf>,
    dest: PathBuf,
}

#[path = "app_remote.rs"]
mod app_remote;
use crate::remote;
use app_remote::RemoteOp;

pub struct App {
    /// The two panes, left and right (still called tabs inside).
    tabs: Vec<Tab>,
    /// The pane with the focus. While a pane is drawn it is that pane.
    active: usize,
    /// The pane being drawn hasn't got the focus.
    drawing_unfocused: bool,
    /// A click landed in this pane while it was drawn.
    focus_request: Option<usize>,
    /// Where the panes were drawn last.
    pane_rects: [Rect; 2],
    /// FTP / FTPS / SFTP: the site manager, host keys waiting for an answer, transfers under
    /// way, the pane a connecting site opens in, each site's login folder, the sidebar part.
    sites_window: Option<crate::remote_ui::SitesWindow>,
    host_keys: std::collections::VecDeque<(remote::HostKeyQuestion, std::sync::mpsc::Sender<bool>)>,
    remote_ops: Vec<RemoteOp>,
    after_connect: HashMap<String, usize>,
    remote_homes: HashMap<String, String>,
    remote_open: bool,
    /// Where the focused pane's filter box is, for the input method's window.
    filter_spot: Rect,
    /// The tiles of 홈 / 내 PC in each pane as last drawn (quick access, then drives), for the
    /// arrow keys there.
    tiles: [Vec<(PathBuf, Rect)>; 2],
    /// A tile the arrow keys moved to, to scroll into view.
    tile_scroll: Option<PathBuf>,
    /// The network place Windows' login window was last shown for (not again until Refresh).
    login_asked: Option<PathBuf>,
    /// The sidebar's 네트워크: open or not, the computers found, and a search under way.
    network_open: bool,
    network_found: Vec<String>,
    network_search: Option<Receiver<Vec<String>>>,
    /// Folders made with F7, which already have their names (no renaming afterwards).
    named_new: HashSet<PathBuf>,
    settings: Settings,
    saved_settings: String,
    /// Windows' file clipboard, and what this window has put there.
    outbox: Outbox,
    /// The cuts being pasted.
    pasting: Vec<Pasting>,
    questions_tx: std::sync::mpsc::Sender<Question>,
    questions_rx: Receiver<Question>,
    /// The question on screen, and "the same for the others".
    asking: Option<(Question, bool)>,
    addr_editing: bool,
    addr_text: String,
    addr_focus: bool,
    search_focus: bool,
    dialog: Option<Dialog>,
    status_note: Option<(String, f64)>,
    known: Vec<KnownFolder>,
    drives: Vec<Drive>,
    drives_at: f64,
    root: Option<PathBuf>,
    rename: Option<Rename>,
    thumbs: Thumbs,
    expanded: HashSet<PathBuf>,
    tree_cache: HashMap<PathBuf, Vec<PathBuf>>,
    pc_expanded: bool,
    dragging: Option<Vec<PathBuf>>,
    drop_target: Option<PathBuf>,
    pending_menu: Option<(ShellRequest, u8)>,
    keys_watched: bool,
    keymap: crate::commands::KeyMap,
    keymap_reported: bool,
    palette: Option<crate::palette::Palette>,
    palette_last: Option<crate::palette::Last>,
    goto: Option<crate::goto::GoTo>,
    goto_engine: crate::goto::Engine,
    previewer: Option<crate::preview::Previewer>,
    hwnd: isize,
    jobs_tx: std::sync::mpsc::Sender<Done>,
    jobs_rx: Receiver<Done>,
    jobs: usize,
    undo: Vec<Op>,
    redo: Vec<Op>,
    fullscreen: bool,
    focus_cycle: usize,
    zoom_at: f64,
    last_title: String,
    last_poll: f64,
    screenshot: Option<PathBuf>,
    frame: u64,
    settings_window: Option<SettingsWindow>,
    /// The theme and accent that are in effect.
    look: Option<(Theme, bool, usize)>,
    windows_dark: bool,
    theme_checked_at: f64,
    zoom_set: f32,
    /// The list settings the tabs were last built with.
    list_rules: (bool, bool),
    archives_on: bool,
    notices_tx: std::sync::mpsc::Sender<String>,
    notices_rx: Receiver<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, start: StartOptions, screenshot: Option<PathBuf>) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_style(&cc.egui_ctx);
        let settings: Settings = platform::settings_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            // first start: follow Windows' own folder options
            .unwrap_or_else(crate::settings::defaults);
        let saved_settings = serde_json::to_string(&settings).unwrap_or_default();
        archive::set_enabled(settings.archives_as_folders);
        let last = settings.last_folder.clone().filter(|p| p.is_dir() || (settings.archives_as_folders && archive::browsable(p)));
        let unasked = start.folder.is_none() && !start.home && !start.this_pc;
        let folder = match (&start.folder, settings.start_in, last) {
            (Some(p), _, _) => p.clone(),
            (None, StartIn::Last, Some(p)) => p,
            _ => platform::documents_dir(),
        };
        let start_loc = if start.home || (unasked && settings.start_in == StartIn::Home) {
            Location::Home
        } else if start.this_pc || (unasked && settings.start_in == StartIn::ThisPc) {
            Location::ThisPc
        } else {
            Location::Folder(folder.clone())
        };
        // the right pane: its last folder when the app starts where it left off, or where the
        // left one starts
        let right_loc = match (&settings.last_folder_right, unasked && settings.start_in == StartIn::Last) {
            (Some(p), true) if p.is_dir() || (settings.archives_as_folders && archive::browsable(p)) => Location::Folder(p.clone()),
            _ => start_loc.clone(),
        };
        let mut right = Tab::new(right_loc.clone());
        right.seen = Some(right_loc);
        (right.sort_key, right.sort_asc) = pane_sort(&settings, 1);
        right.load(&settings);
        let mut tab = Tab::new(start_loc.clone());
        // the folder the app opens in isn't a visit (fman skips the first one too)
        tab.seen = Some(start_loc);
        (tab.sort_key, tab.sort_asc) = pane_sort(&settings, 0);
        tab.load(&settings);
        if let Some(sel) = &start.select {
            if tab.loading.is_some() {
                tab.wanted = vec![sel.clone()];
            } else if let Some(i) = tab.index_of(sel) {
                tab.select_only(i);
                tab.scroll_to = Some(i);
            }
        }
        let mut expanded = HashSet::new();
        // expand the tree down to the opened folder
        let mut cur = folder.parent();
        while let Some(p) = cur {
            expanded.insert(p.to_path_buf());
            cur = p.parent();
        }
        let (jobs_tx, jobs_rx) = channel();
        // the key-binding file: made empty on first start so the person has one to edit
        let keys_path = platform::keybindings_path();
        if let (Some(p), None) = (&keys_path, &screenshot) {
            if !p.exists() {
                if let Some(dir) = p.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(p, crate::commands::STARTER_FILE);
            }
        }
        let keymap = crate::commands::KeyMap::load(keys_path.as_deref());
        let goto_engine = crate::goto::Engine::new(
            cc.egui_ctx.clone(),
            if screenshot.is_some() { None } else { platform::visits_path() },
            platform::known_folders()
                .into_iter()
                .map(|k| (k.path.to_string_lossy().to_string(), k.name.to_string()))
                .collect(),
        );
        remote::worker::set_repaint(cc.egui_ctx.clone());
        let (notices_tx, notices_rx) = channel();
        let (questions_tx, questions_rx) = channel();
        Self {
            settings_window: None,
            look: None,
            windows_dark: false,
            theme_checked_at: f64::NEG_INFINITY,
            zoom_set: 1.0,
            list_rules: list_rules(&settings),
            archives_on: settings.archives_as_folders,
            notices_tx,
            notices_rx,
            tabs: vec![tab, right],
            active: 0,
            drawing_unfocused: false,
            focus_request: None,
            pane_rects: [Rect::NOTHING; 2],
            sites_window: None,
            host_keys: std::collections::VecDeque::new(),
            remote_ops: Vec::new(),
            after_connect: HashMap::new(),
            remote_homes: HashMap::new(),
            remote_open: true,
            filter_spot: Rect::NOTHING,
            tiles: [Vec::new(), Vec::new()],
            tile_scroll: None,
            login_asked: None,
            network_open: false,
            network_found: Vec::new(),
            network_search: None,
            named_new: HashSet::new(),
            settings,
            saved_settings,
            outbox: Outbox::new(),
            pasting: Vec::new(),
            questions_tx,
            questions_rx,
            asking: None,
            addr_editing: false,
            addr_text: String::new(),
            addr_focus: false,
            search_focus: false,
            dialog: None,
            status_note: None,
            known: platform::known_folders(),
            drives: platform::drives(),
            drives_at: 0.0,
            root: start.root,
            rename: None,
            thumbs: Thumbs::new(cc.egui_ctx.clone()),
            expanded,
            tree_cache: HashMap::new(),
            pc_expanded: true,
            dragging: None,
            drop_target: None,
            pending_menu: None,
            keys_watched: false,
            keymap,
            keymap_reported: false,
            palette: None,
            palette_last: None,
            goto: None,
            goto_engine,
            previewer: None,
            hwnd: 0,
            jobs_tx,
            jobs_rx,
            jobs: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            fullscreen: false,
            focus_cycle: 0,
            zoom_at: 0.0,
            last_title: String::new(),
            last_poll: 0.0,
            screenshot,
            frame: 0,
        }
    }

    fn tab(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    fn note(&mut self, ctx: &Context, s: impl Into<String>) {
        self.status_note = Some((s.into(), ctx.input(|i| i.time)));
    }

    fn current_dir(&self) -> Option<PathBuf> {
        self.tabs[self.active].loc.path().cloned()
    }

    // ---------- actions ----------
    fn navigate(&mut self, loc: Location, push: bool) {
        if let (Some(root), Location::Folder(p)) = (&self.root, &loc) {
            if !p.starts_with(root) {
                return;
            }
        }
        if let Location::Folder(p) = &loc {
            // network places are checked by their listing, off the window's thread
            let in_archive = (self.settings.archives_as_folders && archive::browsable(p)) || is_network(p) || remote::is_remote(p);
            if !in_archive && !p.exists() {
                self.dialog = Some(Dialog::Message(format!(
                    "'{}'을(를) 찾을 수 없습니다. 철자를 확인하고 다시 시도하세요.",
                    p.display()
                )));
                return;
            }
            if !in_archive && p.is_file() {
                if let Err(e) = platform::open_path(p) {
                    self.dialog = Some(Dialog::Message(e));
                }
                return;
            }
            // reveal it in the tree
            let mut cur = p.parent();
            while let Some(a) = cur {
                self.expanded.insert(a.to_path_buf());
                cur = a.parent();
            }
        }
        self.rename = None;
        self.addr_editing = false;
        // a network place may ask for a login again
        self.login_asked = None;
        let settings = self.settings.clone();
        let tab = self.tab();
        if tab.loc == loc && push {
            tab.load(&settings);
            return;
        }
        let prev = std::mem::replace(&mut tab.loc, loc);
        // another folder starts without the typing filter (fman's _on_location_changed)
        tab.filter = Default::default();
        tab.composing.clear();
        if push {
            tab.back.push(prev.clone());
            tab.fwd.clear();
        }
        tab.search = None;
        tab.search_text.clear();
        tab.deselect();
        tab.anchor = None;
        tab.focus = None;
        tab.scroll_to = Some(0);
        tab.entries.clear();
        tab.load(&settings);
        // coming back up: select the folder we came from
        if let (Location::Folder(prev_p), Location::Folder(now)) = (&prev, &tab.loc) {
            if prev_p.parent() == Some(now.as_path()) {
                if tab.loading.is_some() {
                    tab.wanted = vec![prev_p.clone()];
                } else if let Some(i) = tab.index_of(prev_p) {
                    tab.select_only(i);
                    tab.scroll_to = Some(i);
                }
            }
        }
    }

    fn reload_select(&mut self, select: &[PathBuf]) {
        let settings = self.settings.clone();
        let tab = self.tab();
        tab.load(&settings);
        if tab.loading.is_some() {
            tab.wanted = select.to_vec();
        } else if !select.is_empty() {
            tab.deselect();
            tab.selected = select.iter().cloned().collect();
            tab.just_selected = true;
            if let Some(i) = tab.index_of(&select[0]) {
                tab.anchor = Some(i);
                tab.focus = Some(i);
                tab.scroll_to = Some(i);
            }
        }
    }

    /// Whether an item is a folder, also inside an archive where the disk can't say.
    fn is_folder_item(&self, p: &Path) -> bool {
        match self.tabs[self.active].visible.iter().find(|e| e.path == p) {
            Some(e) => e.is_dir,
            None => p.is_dir(),
        }
    }

    /// Opens several items: the first folder or archive in this pane, the next in the other
    /// pane, any more in new windows; files in their programs.
    fn open_many(&mut self, ctx: &Context, paths: Vec<PathBuf>, folders_too: bool) {
        let items: Vec<(PathBuf, bool)> = paths.into_iter().map(|p| (self.is_folder_item(&p), p)).map(|(d, p)| (p, d)).collect();
        let mut places = Vec::new();
        for (p, is_dir) in items {
            if is_dir && !folders_too {
                continue;
            }
            if opens_here(&p, is_dir) {
                places.push(p);
            } else if remote::is_remote(&p) {
                self.remote_open(ctx, p);
            } else if archive::inside(&p) {
                self.invoke_in_background(ctx, p, None);
            } else if let Err(e) = platform::open_path(&p) {
                self.dialog = Some(Dialog::Message(e));
            }
        }
        let mut places = places.into_iter();
        let (first, second) = (places.next(), places.next());
        for p in places {
            platform::new_window(&p);
        }
        if let Some(p) = second {
            self.apply(ctx, Action::OpenInOtherPane(Location::Folder(p)));
        }
        if let Some(p) = first {
            self.navigate(Location::Folder(p), true);
        }
    }

    /// Runs `f` with pane `i` standing in for the focused one, then gives the focus back.
    fn in_pane<R>(&mut self, i: usize, f: impl FnOnce(&mut Self) -> R) -> R {
        let keep = self.active;
        self.active = i;
        let out = f(self);
        self.active = keep;
        out
    }

    fn other_pane(&self) -> usize {
        1 - self.active
    }

    /// What F4 / F5 / F6 act on: the selection (Space-marked or not), or else the cursor's item.
    /// Nothing outside a folder (홈, 내 PC and its drives) or when a drive is among them.
    fn picked_items(&self) -> Vec<PathBuf> {
        let tab = &self.tabs[self.active];
        if !matches!(tab.loc, Location::Folder(_)) {
            return Vec::new();
        }
        let mut items = tab.selected_paths();
        if items.is_empty() {
            items = tab.cursor_path().into_iter().collect();
        }
        if items.iter().any(|p| p.parent().is_none()) {
            return Vec::new();
        }
        items
    }

    /// The focus moves to pane `i`; whatever was being typed in the other one ends.
    fn focus_pane(&mut self, ctx: &Context, i: usize) {
        if i == self.active || i >= self.tabs.len() {
            return;
        }
        if self.rename.is_some() {
            self.apply(ctx, Action::CommitRename);
        }
        self.active = i;
        self.addr_editing = false;
        ctx.memory_mut(|m| m.stop_text_input());
        ctx.request_repaint();
    }

    /// Runs one of Windows' menu commands for an item off the window's thread.
    fn invoke_in_background(&mut self, ctx: &Context, path: PathBuf, verb: Option<&'static str>) {
        let (tx, ctx, hwnd) = (self.notices_tx.clone(), ctx.clone(), self.hwnd);
        std::thread::spawn(move || {
            if let Err(e) = archive::invoke(&path, verb, hwnd) {
                let _ = tx.send(e);
                ctx.request_repaint();
            }
        });
    }

    /// Ctrl+C / Ctrl+X: onto Windows' clipboard, where every program finds it.
    fn copy_items(&mut self, ctx: &Context, items: Vec<PathBuf>, cut: bool) {
        if items.is_empty() {
            return;
        }
        let n = items.len();
        match self.outbox.put(ctx, items, cut, self.hwnd) {
            Ok(()) => self.note(ctx, format!("{}개 항목을 {}", n, if cut { "잘라냈습니다" } else { "복사했습니다" })),
            Err(e) => self.dialog = Some(Dialog::Message(e)),
        }
    }

    /// Ctrl+V: whatever program put the files on the clipboard.
    fn paste_into(&mut self, ctx: &Context, dest: PathBuf) {
        self.outbox.refresh();
        let (seq, what) = (self.outbox.seq(), self.outbox.now.clone());
        if what.is_empty() {
            self.note(ctx, "붙여넣을 파일이 없습니다");
            return;
        }
        // a second Ctrl+V during a move would find the first one's files "already there"
        let id = what.note.as_ref().map(|n| n.id.clone());
        if self.pasting.iter().any(|p| p.seq == seq || (id.is_some() && p.id == id)) {
            self.note(ctx, "붙여넣는 중입니다");
            return;
        }
        if remote::is_remote(&dest) {
            if what.streamed {
                self.dialog = Some(Dialog::Message("이 항목은 이 컴퓨터의 폴더에 먼저 붙여넣은 다음 올려 주세요.".to_string()));
            } else {
                self.remote_transfer(ctx, what.items().to_vec(), dest, !what.cut);
            }
            return;
        }
        if what.streamed {
            if archive::browsable(&dest) {
                self.dialog = Some(Dialog::Message("이 항목은 일반 폴더에 먼저 붙여넣은 다음 압축파일에 넣어 주세요.".to_string()));
                return;
            }
            let (tx, ctx, hwnd) = (self.notices_tx.clone(), ctx.clone(), self.hwnd);
            std::thread::spawn(move || {
                if let Err(e) = crate::clipboard::shell_paste(&dest, hwnd) {
                    let _ = tx.send(e);
                    ctx.request_repaint();
                }
            });
            return;
        }
        let items = what.items().to_vec();
        if self.transfer(ctx, items.clone(), dest.clone(), !what.cut) && what.cut {
            if let Some(id) = &id {
                self.outbox.pasting_here(id);
            }
            self.pasting.push(Pasting { seq, id, items, dest });
        }
    }

    /// Copies or moves. False when nothing started.
    fn transfer(&mut self, ctx: &Context, paths: Vec<PathBuf>, dest: PathBuf, copy: bool) -> bool {
        if paths.is_empty() {
            return false;
        }
        if paths.iter().any(|p| remote::is_remote(p)) || remote::is_remote(&dest) {
            return self.remote_transfer(ctx, paths, dest, copy);
        }
        // pasted where it was cut
        if !copy && paths.iter().all(|p| p.parent() == Some(dest.as_path())) {
            return false;
        }
        let into_archive = archive::browsable(&dest);
        let from_archive = paths.iter().any(|p| archive::inside(p));
        let refusal = if into_archive && !archive::can_add(&dest) {
            Some("이 압축파일은 읽기 전용입니다.\nWindows는 ZIP 파일에만 파일을 넣을 수 있습니다.")
        } else if !copy && from_archive && paths.iter().any(|p| archive::inside(p) && !archive::can_remove(p)) {
            Some("읽기 전용 압축파일 안의 항목은 잘라내거나 이동할 수 없습니다.\n복사를 사용해 주세요.")
        } else {
            None
        };
        if let Some(why) = refusal {
            self.dialog = Some(Dialog::Message(why.to_string()));
            return false;
        }
        if into_archive {
            self.note(ctx, "압축파일에 쓰는 중...");
        } else if from_archive {
            self.note(ctx, "압축파일에서 꺼내는 중...");
        }
        let op = if copy { Op::Copy { items: paths, dest } } else { Op::Move { items: paths, dest } };
        self.start_job(ctx, op, Origin::Normal);
        true
    }

    fn delete_items(&mut self, ctx: &Context, items: Vec<PathBuf>, forever: bool) {
        if items.is_empty() {
            return;
        }
        if items.iter().any(|p| remote::is_remote(p)) {
            // a server has no Recycle Bin
            self.dialog = Some(Dialog::DeleteRemote(items));
            return;
        }
        if items.iter().any(|p| archive::inside(p)) {
            self.dialog = Some(if items.iter().all(|p| archive::can_remove(p)) {
                // Ezplorer takes them out itself (Windows can't with Korean names), so it asks itself
                Dialog::DeletePacked(items)
            } else {
                Dialog::Message("읽기 전용 압축파일 안의 항목은 삭제할 수 없습니다.".to_string())
            });
            return;
        }
        // Windows asks its own question (always for a permanent delete; for the
        // Recycle Bin only when its "삭제 확인" setting is on)
        let op = if forever { Op::Delete { items } } else { Op::Recycle { items, quiet: false } };
        self.start_job(ctx, op, Origin::Normal);
    }
    /// The archive "압축 모두 풀기" works on: the selected one, or the one that is open.
    fn extract_target(&self) -> Option<PathBuf> {
        let tab = &self.tabs[self.active];
        if tab.selected.len() == 1 {
            let picked = tab.selected.iter().next()?;
            if let Some(found) = archive::extractable(picked).filter(|a| a == picked) {
                return Some(found);
            }
        }
        archive::extractable(tab.loc.path()?)
    }

    fn start_rename_for(&mut self, path: PathBuf) {
        if archive::inside(&path) {
            self.dialog = Some(Dialog::Message("압축파일 안의 항목은 이름을 바꿀 수 없습니다.".to_string()));
            return;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let text = if !self.settings.show_ext && path.is_file() {
            split_stem(&name).0
        } else {
            name
        };
        self.rename = Some(Rename { path, text, init: true });
    }

    fn apply(&mut self, ctx: &Context, a: Action) {
        if let Some(why) = self.remote_refusal(&a) {
            self.note(ctx, why);
            return;
        }
        let settings = self.settings.clone();
        match a {
            Action::Navigate(loc) => self.navigate(loc, true),
            Action::Back => {
                let tab = self.tab();
                if let Some(prev) = tab.back.pop() {
                    let cur = tab.loc.clone();
                    tab.fwd.push(cur);
                    self.navigate(prev, false);
                }
            }
            Action::Forward => {
                let tab = self.tab();
                if let Some(next) = tab.fwd.pop() {
                    let cur = tab.loc.clone();
                    tab.back.push(cur);
                    self.navigate(next, false);
                }
            }
            Action::Up => {
                let loc = self.tab().loc.clone();
                match loc {
                    Location::Folder(p) => {
                        if self.root.as_ref() == Some(&p) {
                            return;
                        }
                        // a share goes up to its computer, a computer to 내 PC
                        let up = if remote::is_remote(&p) { remote::parent(&p) } else if is_network(&p) { network_parent(&p) } else { p.parent().map(Path::to_path_buf) };
                        match up.as_deref() {
                            Some(parent) => self.navigate(Location::Folder(parent.to_path_buf()), true),
                            None => self.navigate(Location::ThisPc, true),
                        }
                    }
                    Location::ThisPc => self.navigate(Location::Home, true),
                    Location::Home => {}
                }
            }
            Action::Refresh => {
                self.login_asked = None;
                let tab = self.tab();
                if let Some(job) = &tab.search {
                    let q = job.query.clone();
                    tab.search = None;
                    tab.search_text = q;
                    tab.search_changed_at = -10.0;
                }
                self.drives = platform::drives();
                self.tree_cache.clear();
                self.reload_select(&[]);
            }
            Action::Open(p, is_dir) => {
                if opens_here(&p, is_dir) {
                    self.navigate(Location::Folder(p), true);
                } else if remote::is_remote(&p) {
                    self.remote_open(ctx, p);
                } else if archive::inside(&p) {
                    self.note(ctx, "압축파일에서 여는 중...");
                    self.invoke_in_background(ctx, p, None);
                } else if let Err(e) = platform::open_path(&p) {
                    self.dialog = Some(Dialog::Message(e));
                }
            }
            Action::OpenFocused => {
                // 홈 / 내 PC: Enter opens the picked tile
                if let Some(p) = self.tile_pick() {
                    self.navigate(Location::Folder(p), true);
                    return;
                }
                let tab = self.tab();
                let mut sel = tab.selected_paths();
                // fman opens the item under the cursor, whatever is selected
                if tab.marking() || sel.is_empty() {
                    sel = tab.cursor_path().into_iter().collect();
                }
                if sel.len() == 1 {
                    let is_dir = self.is_folder_item(&sel[0]);
                    self.apply(ctx, Action::Open(sel[0].clone(), is_dir));
                } else {
                    self.open_many(ctx, sel, false);
                }
            }
            Action::OpenInOtherPane(loc) => {
                let other = self.other_pane();
                // the address bar's own edits belong to the focused pane and stay
                let editing = self.addr_editing;
                self.in_pane(other, |app| app.navigate(loc, true));
                self.addr_editing = editing;
            }
            Action::OpenNewWindow(p) => platform::new_window(&p),
            Action::SwitchPane => {
                let other = self.other_pane();
                self.focus_pane(ctx, other);
            }
            Action::FocusPane(i) => self.focus_pane(ctx, i),
            Action::ToggleSidebar => {
                self.settings.show_nav = !self.settings.show_nav;
                ctx.request_repaint();
            }
            Action::EditPicked => {
                let files: Vec<PathBuf> = self.picked_items().into_iter().filter(|p| !self.is_folder_item(p)).collect();
                if files.is_empty() {
                    return;
                }
                if files.iter().any(|p| archive::inside(p)) {
                    self.note(ctx, "압축파일 안의 파일은 편집할 수 없습니다. 먼저 밖으로 복사해 주세요");
                    return;
                }
                let editor = crate::settings::editor_program(&self.settings);
                match platform::edit_files(&editor, &files) {
                    Ok(()) => self.note(ctx, format!("{}개 파일을 편집기로 열었습니다", files.len())),
                    Err(e) => self.dialog = Some(Dialog::Message(e)),
                }
            }
            Action::ToOtherPane(moving) => {
                let items = self.picked_items();
                if items.is_empty() {
                    return;
                }
                let Location::Folder(dest) = self.tabs[self.other_pane()].loc.clone() else {
                    self.note(ctx, "반대편 창에 폴더를 열어 주세요");
                    return;
                };
                if items.iter().all(|p| p.parent() == Some(dest.as_path())) {
                    self.note(ctx, "반대편 창이 같은 폴더입니다");
                    return;
                }
                if items.iter().any(|p| dest.starts_with(p)) {
                    self.dialog = Some(Dialog::Message("대상 폴더가 옮길 폴더 안에 있습니다.".to_string()));
                    return;
                }
                self.transfer(ctx, items, dest, !moving);
            }
            Action::AskNewFolder => {
                let Some(dir) = self.current_dir() else { return };
                if archive::browsable(&dir) {
                    self.dialog = Some(Dialog::Message("압축파일 안에는 새로 만들 수 없습니다.".to_string()));
                    return;
                }
                self.rename = None;
                self.addr_editing = false;
                self.dialog = Some(Dialog::NewFolder(String::new(), true));
            }
            Action::NewFolderNamed(name) => {
                self.dialog = None;
                let Some(dir) = self.current_dir() else { return };
                let name = name.trim().to_string();
                if name.is_empty() {
                    return;
                }
                if let Err(e) = fsops::validate_name(&name) {
                    self.dialog = Some(Dialog::Message(e));
                    return;
                }
                let path = dir.join(&name);
                if path.exists() {
                    self.dialog = Some(Dialog::Message(format!("'{}'(이)라는 항목이 이미 있습니다.", name)));
                    return;
                }
                if self.tab().searching() {
                    self.tab().search = None;
                    self.tab().search_text.clear();
                }
                // named already: no renaming after it is made
                self.named_new.insert(path);
                self.start_job(ctx, Op::New { dest: dir, name, folder: true }, Origin::Normal);
            }
            Action::NewFolder | Action::NewTextFile => {
                let Some(dir) = self.current_dir() else { return };
                if archive::browsable(&dir) {
                    self.dialog = Some(Dialog::Message("압축파일 안에는 새로 만들 수 없습니다.".to_string()));
                    return;
                }
                let folder = matches!(a, Action::NewFolder);
                if self.tab().searching() {
                    self.tab().search = None;
                    self.tab().search_text.clear();
                }
                let name = if folder { "새 폴더" } else { "새 텍스트 문서.txt" };
                self.start_job(ctx, Op::New { dest: dir, name: name.to_string(), folder }, Origin::Normal);
            }
            Action::Cut | Action::Copy => {
                let sel = self.tab().selected_paths();
                self.copy_items(ctx, sel, matches!(a, Action::Cut));
            }
            Action::Paste => {
                let Some(dir) = self.current_dir() else { return };
                self.paste_into(ctx, dir);
            }
            Action::Move(paths, dest, copy) => {
                self.transfer(ctx, paths, dest, copy);
            }            Action::OpenSettings => {
                self.addr_editing = false;
                ctx.memory_mut(|m| m.stop_text_input());
                self.settings_window = Some(SettingsWindow::new());
                ctx.request_repaint();
            }
            Action::Setting(request) => self.settings_request(ctx, request),
            Action::Extract(path) => self.invoke_in_background(ctx, path, Some("extract")),
            Action::SelectionMenu => {
                let mut sel = self.tab().selected_paths();
                sel.extend(self.tile_pick());
                let req = if sel.is_empty() {
                    ShellRequest::for_place(self.tab().loc.clone())
                } else {
                    ShellRequest::for_paths(sel, false)
                };
                self.apply(ctx, Action::ShellMenu(req));
            }
            Action::ShellMenu(req) => {
                self.pending_menu = Some((req, 2));
                ctx.request_repaint();
            }
            Action::NewWindowAt(loc) => match loc {
                Location::Folder(p) => platform::new_window(&p),
                Location::Home => platform::new_window(Path::new("::home")),
                Location::ThisPc => platform::new_window(Path::new("::thispc")),
            },
            Action::RenameAsk(p) => {
                if archive::inside(&p) {
                    self.dialog = Some(Dialog::Message("압축파일 안의 항목은 이름을 바꿀 수 없습니다.".to_string()));
                    return;
                }
                let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.dialog = Some(Dialog::Rename(p, name, true));
            }
            Action::RenameTo(p, text) => {
                self.dialog = None;
                self.rename = Some(Rename { path: p, text, init: false });
                // the dialog edits the whole name, extension included
                let show_ext = self.settings.show_ext;
                self.settings.show_ext = true;
                self.apply(ctx, Action::CommitRename);
                self.settings.show_ext = show_ext;
            }
            Action::TogglePin(p) => {
                let mut pins = self.pins();
                if let Some(i) = pins.iter().position(|x| x == &p) {
                    pins.remove(i);
                    self.note(ctx, "즐겨찾기에서 제거했습니다");
                } else {
                    pins.push(p);
                    self.note(ctx, "즐겨찾기에 고정했습니다");
                }
                self.settings.pins = Some(pins);
            }
            Action::DropFiles(paths) => {
                // like File Explorer: same drive moves, another drive copies
                if let Some(dir) = self.current_dir() {
                    // into an archive a drop copies, as in File Explorer
                    let copy = archive::browsable(&dir) || !paths.iter().all(|p| same_drive(p, &dir));
                    self.apply(ctx, Action::Move(paths, dir, copy));
                }
            }
            Action::CopyPath => {
                let sel = self.tab().selected_paths();
                let text = if sel.is_empty() {
                    self.current_dir().map(|d| format!("\"{}\"", d.display())).unwrap_or_default()
                } else {
                    sel.iter()
                        .map(|p| format!("\"{}\"", p.display()))
                        .collect::<Vec<_>>()
                        .join("\r\n")
                };
                ctx.copy_text(text);
                self.note(ctx, "경로를 복사했습니다");
            }
            Action::StartRename => {
                let tab = self.tab();
                let target = if tab.marking() { tab.cursor_path() } else { tab.selected_paths().first().cloned() };
                if let Some(p) = target {
                    self.start_rename_for(p);
                }
            }
            Action::CancelRename => self.rename = None,
            Action::CommitRename => {
                let Some(r) = self.rename.take() else { return };
                let old_name = r
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let mut new_name = r.text.trim().to_string();
                if !settings.show_ext && r.path.is_file() {
                    new_name.push_str(&split_stem(&old_name).1);
                }
                if new_name == old_name {
                    return;
                }
                if let Err(e) = fsops::validate_name(&new_name) {
                    self.dialog = Some(Dialog::Message(e));
                    return;
                }
                // File Explorer warns before a file's extension changes
                let ext_changed = r.path.is_file()
                    && !split_stem(&old_name).1.eq_ignore_ascii_case(&split_stem(&new_name).1);
                if ext_changed {
                    self.dialog = Some(Dialog::ConfirmExt(r.path, new_name));
                } else {
                    self.start_job(ctx, Op::Rename { item: r.path, new_name }, Origin::Normal);
                }
            }
            Action::RenameConfirmed(p, new_name) => {
                self.dialog = None;
                self.start_job(ctx, Op::Rename { item: p, new_name }, Origin::Normal);
            }
            Action::Delete { forever } => {
                let sel = self.tab().selected_paths();
                self.delete_items(ctx, sel, forever);
            }
            Action::OpenSites => self.open_sites(ctx, None, None),
            Action::DeleteRemoteConfirmed(items) => {
                self.dialog = None;
                self.remote_delete(ctx, items);
            }
            Action::DeletePackedConfirmed(items) => {
                self.dialog = None;
                self.note(ctx, "압축파일에서 삭제하는 중...");
                self.start_job(ctx, Op::Delete { items }, Origin::Normal);
            }            Action::ToggleFullscreen => {
                self.fullscreen = !self.fullscreen;
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.fullscreen));
            }
            Action::RevealCurrent => {
                if let Some(d) = self.current_dir() {
                    let mut cur = Some(d.as_path());
                    while let Some(p) = cur {
                        self.expanded.insert(p.to_path_buf());
                        cur = p.parent();
                    }
                    self.pc_expanded = true;
                }
            }
            Action::CycleFocus => {
                self.focus_cycle = (self.focus_cycle + 1) % 3;
                match self.focus_cycle {
                    1 => self.start_address_edit(),
                    2 => {
                        self.addr_editing = false;
                        self.search_focus = true;
                    }
                    _ => {
                        self.addr_editing = false;
                        ctx.memory_mut(|m| m.stop_text_input());
                    }
                }
            }
            Action::ToggleFocused => {
                let tab = self.tab();
                tab.toggle_at_cursor();
                tab.scroll_to = tab.focus;
            }
            Action::MoveFocusOnly(delta) => {
                let tab = self.tab();
                let n = tab.visible.len() as i64;
                if n > 0 {
                    let cur = tab.focus.map(|f| f as i64).unwrap_or(0);
                    let next = (cur + delta).clamp(0, n - 1) as usize;
                    tab.move_cursor(next);
                    tab.scroll_to = Some(next);
                }
            }
            Action::ZoomView(bigger) => {
                let order = [ViewMode::Details, ViewMode::List, ViewMode::Medium, ViewMode::Large];
                let i = order.iter().position(|v| *v == self.settings.view).unwrap_or(0);
                let j = if bigger { (i + 1).min(order.len() - 1) } else { i.saturating_sub(1) };
                self.settings.view = order[j];
            }
            Action::Undo => match self.undo.pop() {
                Some(op) => self.start_job(ctx, op, Origin::Undo),
                None => self.note(ctx, "되돌릴 작업이 없습니다"),
            },
            Action::Redo => match self.redo.pop() {
                Some(op) => self.start_job(ctx, op, Origin::Redo),
                None => self.note(ctx, "다시 실행할 작업이 없습니다"),
            },
            Action::Properties(p) => {
                let target = p
                    .or_else(|| self.tab().selected_paths().first().cloned())
                    .or_else(|| self.current_dir());
                if let Some(t) = target {
                    if archive::inside(&t) {
                        self.invoke_in_background(ctx, t, Some("properties"));
                    } else {
                        platform::show_properties(&t);
                    }
                }
            }
            Action::OpenTerminal => {
                if let Some(d) = self.current_dir() {
                    // a terminal can't stand inside an archive: it opens beside it
                    let d = archive::archive_of(&d).and_then(|a| a.parent().map(Path::to_path_buf)).unwrap_or(d);
                    platform::open_terminal(&d);
                }
            }
            Action::SetSort(k) => {
                // only the focused pane: the same key again flips its order, another starts upward
                let (key, asc) = pane_sort(&self.settings, self.active);
                let sort = if key == k { (k, !asc) } else { (k, true) };
                if self.active == 0 {
                    // the right pane keeps what it shows instead of following the left one
                    self.settings.right_sort.get_or_insert((key, asc));
                    (self.settings.sort_key, self.settings.sort_asc) = sort;
                } else {
                    self.settings.right_sort = Some(sort);
                }
                let tab = self.tab();
                (tab.sort_key, tab.sort_asc) = sort;
                tab.rebuild(&settings);
            }
            Action::SetView(v) => self.settings.view = v,
            Action::ToggleHidden => {
                self.settings.show_hidden = !self.settings.show_hidden;
                self.tree_cache.clear();
                self.rebuild_all();
            }
            Action::ToggleExt => self.settings.show_ext = !self.settings.show_ext,
            Action::ToggleDetailsPane => {
                self.settings.details_pane = !self.settings.details_pane;
                if self.settings.details_pane {
                    self.settings.preview_pane = false;
                }
            }
            Action::OpenKeyBindings => {
                if let Some(p) = platform::keybindings_path() {
                    if !p.exists() {
                        if let Some(dir) = p.parent() {
                            let _ = std::fs::create_dir_all(dir);
                        }
                        let _ = std::fs::write(&p, crate::commands::STARTER_FILE);
                    }
                    if let Err(e) = platform::open_path(&p) {
                        self.dialog = Some(Dialog::Message(e));
                    }
                }
            }
            Action::ReloadKeyBindings => self.reload_keymap(ctx, true),
            Action::ShowCommands => self.dialog = Some(Dialog::Commands),
            Action::OpenPalette => {
                // only commands that can do something here (like fman's visible commands)
                let visible = crate::commands::COMMANDS
                    .iter()
                    .filter(|c| !self.command_actions(c.id).is_empty())
                    .collect();
                self.palette = Some(crate::palette::Palette::new(visible, self.palette_last.as_ref()));
                self.addr_editing = false;
                ctx.request_repaint();
            }
            Action::OpenGoTo => {
                self.palette = None;
                self.goto = Some(crate::goto::GoTo::new(&mut self.goto_engine));
                self.addr_editing = false;
                ctx.request_repaint();
            }
            Action::GoTo(path) => self.go_to(ctx, path),
            Action::GoToTyped(text) => {
                let current = self.current_dir();
                match crate::goto::typed_target(&text, current.as_deref()) {
                    Some(path) => self.go_to(ctx, path),
                    None => self.note(ctx, format!("'{}'와(과) 일치하는 폴더가 없습니다", text.trim())),
                }
            }
            Action::RunCommand(id) => {
                for action in self.command_actions(id) {
                    self.apply(ctx, action);
                }
                ctx.request_repaint();
            }
            Action::TogglePreviewPane => {
                self.settings.preview_pane = !self.settings.preview_pane;
                if self.settings.preview_pane {
                    self.settings.details_pane = false;
                }
            }
            Action::SelectAll => self.tab().select_all(),
            Action::SelectNone => self.tab().deselect(),
            Action::InvertSelection => self.tab().invert_selection(),
            Action::FocusAddress => {
                self.start_address_edit();
            }
            Action::FocusSearch => self.search_focus = true,
            Action::CloseDialog => self.dialog = None,
            Action::MoveFocus(delta, extend) => {
                let tab = self.tab();
                let n = tab.visible.len() as i64;
                if n == 0 {
                    return;
                }
                let cur = tab.focus.map(|f| f as i64).unwrap_or(-1);
                let next = if cur < 0 { 0 } else { (cur + delta).clamp(0, n - 1) } as usize;
                if extend {
                    let m = Modifiers { shift: true, ..Default::default() };
                    if tab.anchor.is_none() {
                        tab.anchor = Some(cur.max(0) as usize);
                    }
                    tab.click(next, m);
                } else {
                    tab.move_to(next);
                }
                tab.scroll_to = Some(next);
            }
            Action::Page(down, extend, cursor_only) => {
                let tab = self.tab();
                let Some(target) = tab.page_target(down) else { return };
                if cursor_only {
                    tab.move_cursor(target);
                } else if extend {
                    if tab.anchor.is_none() {
                        tab.anchor = Some(tab.focus.unwrap_or(0));
                    }
                    tab.click(target, Modifiers { shift: true, ..Default::default() });
                } else {
                    tab.move_to(target);
                }
                tab.scroll_to = Some(target);
            }
            Action::DragOut(paths) => {
                self.dragging = None;
                self.drop_target = None;
                ctx.stop_dragging();
                #[cfg(test)]
                {
                    DRAGGED_OUT.lock().unwrap().push(paths);
                }
                #[cfg(all(windows, not(test)))]
                match crate::clipboard::drag_out(&paths, self.hwnd) {
                    Ok(effect) if effect.0 & windows::Win32::System::Ole::DROPEFFECT_MOVE.0 != 0 => {
                        self.note(ctx, format!("{}개 항목을 옮겼습니다", paths.len()));
                        self.reload_select(&[]);
                    }
                    Ok(effect) if effect.0 != 0 => self.note(ctx, format!("{}개 항목을 놓았습니다", paths.len())),
                    Ok(_) => {}
                    Err(e) => self.note(ctx, e),
                }
            }
            Action::FocusEdge(end, extend) => {
                let tab = self.tab();
                let n = tab.visible.len();
                if n == 0 {
                    return;
                }
                let target = if end { n - 1 } else { 0 };
                if extend {
                    tab.click(target, Modifiers { shift: true, ..Default::default() });
                } else {
                    tab.move_to(target);
                }
                tab.scroll_to = Some(target);
            }
            Action::Tile(step) => self.move_tile(step),
            Action::Filter(edit) => {
                // only a folder's list is filtered (not 홈 or 내 PC)
                if !matches!(self.tab().loc, Location::Folder(_)) {
                    return;
                }
                let tab = self.tab();
                let mut text = tab.filter.text().to_string();
                match edit {
                    FilterEdit::Type(t) => {
                        tab.composing.clear();
                        text.push_str(&t);
                    }
                    FilterEdit::Compose(t) => {
                        tab.composing = t;
                        return;
                    }
                    FilterEdit::Back => {
                        text.pop();
                    }
                    FilterEdit::Clear => {
                        tab.composing.clear();
                        text.clear();
                    }
                }
                tab.set_filter(&text, &settings);
            }
        }
    }

    /// Runs a waiting right-click menu once the view has been drawn.
    fn run_pending_menu(&mut self, ctx: &Context) {
        let Some((req, wait)) = self.pending_menu.take() else { return };
        if wait > 0 {
            self.pending_menu = Some((req, wait - 1));
            ctx.request_repaint();
            return;
        }
        #[cfg(windows)]
        {
            use crate::shellmenu::{show, Outcome};
            let mut own = vec!["open", "explore", "opennewwindow", "rename"];
            if !req.paths.is_empty() {
                // these go through Ezplorer, so the clipboard and archives work the same everywhere
                own.extend(["cut", "copy", "paste"]);
                if req.paths.iter().any(|p| archive::inside(p)) {
                    own.push("delete");
                }
            }
            let names: Vec<String> = if req.paths.is_empty() {
                req.names.clone()
            } else {
                req.paths.iter().map(|p| archive::real(p).to_string_lossy().to_string()).collect()
            };
            let in_archive = req.paths.iter().any(|p| archive::inside(p));
            let any_folder = in_archive && (req.place.is_some() || req.paths.iter().any(|p| self.is_folder_item(p)));
            match show(&names, &own, in_archive, any_folder) {
                Ok(Outcome::Nothing) => {}
                Ok(Outcome::Own(verb)) => match verb.as_str() {
                    "open" | "explore" => {
                        if let Some(loc) = req.place.clone() {
                            self.navigate(loc, true);
                        } else if req.paths.len() == 1 {
                            let is_dir = self.is_folder_item(&req.paths[0]);
                            self.apply(ctx, Action::Open(req.paths[0].clone(), is_dir));
                        } else {
                            self.open_many(ctx, req.paths.clone(), true);
                        }
                    }
                    "opennewwindow" => {
                        let loc = req
                            .place
                            .clone()
                            .or_else(|| req.paths.first().map(|p| Location::Folder(p.clone())));
                        if let Some(loc) = loc {
                            self.apply(ctx, Action::NewWindowAt(loc));
                        }
                    }
                    "rename" => {
                        if let Some(p) = req.paths.first().cloned() {
                            if req.from_nav {
                                self.apply(ctx, Action::RenameAsk(p));
                            } else {
                                self.start_rename_for(p);
                            }
                        }
                    }
                    "cut" | "copy" => self.copy_items(ctx, req.paths.clone(), verb == "cut"),
                    "delete" => self.delete_items(ctx, req.paths.clone(), false),
                    "paste" => {
                        if let [dir] = req.paths.as_slice() {
                            self.paste_into(ctx, dir.clone());
                        }
                    }
                    _ => {}
                },
                Ok(Outcome::Ran(verb)) => {

                    if verb == "pintohome" || verb == "unpinfromhome" {
                        if let Some(p) = req.paths.first() {
                            let pinned = self.pins().contains(p);
                            if pinned == (verb == "unpinfromhome") {
                                self.apply(ctx, Action::TogglePin(p.clone()));
                            }
                        }
                    }

                    self.tree_cache.clear();
                    self.reload_select(&[]);
                    self.drives = platform::drives();
                }
                Err(e) => self.note(ctx, e),
            }
        }
        #[cfg(not(windows))]
        let _ = req;
    }

    /// Windows' icon or thumbnail for a path or shell name, `pt` points tall.
    fn pic(&mut self, ctx: &Context, name: &str, is_file: bool, pt: f32, kind: ThumbKind) -> Pic {
        let px = pt * ctx.pixels_per_point();
        // an archive inside an archive is known to Windows by its temporary copy
        let real = archive::real(Path::new(name));
        self.thumbs.get(&real.to_string_lossy(), is_file, px, kind).map(|t| (t.id(), t.size_vec2()))
    }

    fn entry_pic(&mut self, ctx: &Context, e: &Entry, pt: f32, kind: ThumbKind) -> Pic {
        if remote::is_remote(&e.path) {
            let stand_in = if e.is_dir { std::env::temp_dir() } else { crate::remote_ui::icon_stand_in(&e.ext) };
            return self.pic(ctx, &stand_in.to_string_lossy(), !e.is_dir, pt, ThumbKind::Icon);
        }
        let name = e.path.to_string_lossy().to_string();
        // a thumbnail would make Windows unpack the file
        let kind = if kind != ThumbKind::Icon && archive::inside(&e.path) { ThumbKind::Icon } else { kind };
        self.pic(ctx, &name, !e.is_dir, pt, kind)
    }

    /// Hands a file job to Windows (shell32 IFileOperation) on a worker thread.
    fn start_job(&mut self, ctx: &Context, op: Op, origin: Origin) {
        if self.remote_job(ctx, &op) {
            return;
        }
        self.jobs += 1;
        if origin == Origin::Undo {
            self.note(ctx, format!("되돌리는 중: {}", op.describe()));
        }
        shellops::run(op, origin, self.hwnd, self.jobs_tx.clone(), ctx.clone(), self.questions_tx.clone());
    }

    /// A file job finished: refresh, select what it made, and keep the undo list.
    fn job_done(&mut self, ctx: &Context, d: Done) {
        self.jobs = self.jobs.saturating_sub(1);
        if let Op::Move { items, dest } = &d.op {
            if let Some(at) = self.pasting.iter().position(|p| p.items == *items && p.dest == *dest) {
                let pasted = self.pasting.remove(at);
                // pasted: it can't be pasted again; one that was cancelled still can
                if d.error.is_none() && !d.pairs.is_empty() {
                    crate::clipboard::finish_cut(pasted.seq, pasted.id.as_deref());
                    self.outbox.refresh();
                }
            }
        }
        if let Some(e) = &d.error {
            if crate::transfer::handles(&d.op) {
                self.dialog = Some(Dialog::Message(format!("{} 실패\n\n{}", d.op.describe(), e)));
            } else {
                self.note(ctx, format!("{} 실패: {}", d.op.describe(), e));
            }
        } else if let Some(warning) = &d.warning {
            self.dialog = Some(Dialog::Message(warning.clone()));
        } else if d.aborted && d.pairs.is_empty() {
            self.note(ctx, format!("{}을(를) 취소했습니다", d.op.describe()));
        }
        if let Some(inverse) = d.op.inverse(&d.pairs) {
            match d.origin {
                Origin::Normal => {
                    self.undo.push(inverse);
                    self.redo.clear();
                }
                Origin::Redo => self.undo.push(inverse),
                Origin::Undo => self.redo.push(inverse),
            }
            if self.undo.len() > 50 {
                self.undo.remove(0);
            }
            match d.origin {
                Origin::Undo => self.note(ctx, "실행을 취소했습니다"),
                Origin::Redo => self.note(ctx, "다시 실행했습니다"),
                Origin::Normal => {}
            }
        }
        for (before, after) in &d.pairs {
            self.thumbs.forget(before);
            self.thumbs.forget(after);
        }
        // tabs, pins and the tree follow a renamed or moved folder
        if matches!(d.op, Op::Rename { .. } | Op::Move { .. } | Op::MoveTo { .. }) {
            let settings = self.settings.clone();
            for (before, after) in &d.pairs {
                let moved = |p: &Path| -> Option<PathBuf> { p.strip_prefix(before).ok().map(|rest| after.join(rest)) };
                for t in &mut self.tabs {
                    if let Location::Folder(p) = &t.loc {
                        if let Some(np) = moved(p) {
                            t.loc = Location::Folder(np);
                            t.load(&settings);
                        }
                    }
                }
                if let Some(pins) = &mut self.settings.pins {
                    for p in pins.iter_mut() {
                        if let Some(np) = moved(p) {
                            *p = np;
                        }
                    }
                }
                if self.expanded.remove(before) {
                    self.expanded.insert(after.clone());
                }
            }
        }
        // a deleted folder that is open in a pane: that pane goes to its parent; the pane
        // without the focus shows what changed too
        let removed = matches!(d.op, Op::Recycle { .. } | Op::Delete { .. });
        let other = self.other_pane();
        let editing = self.addr_editing;
        let rename = self.rename.take();
        for i in [self.active, other] {
            self.in_pane(i, |app| {
                let gone = app
                    .current_dir()
                    .filter(|_| removed)
                    .and_then(|cur| d.pairs.iter().find(|(b, _)| cur.starts_with(b)).map(|(b, _)| b.clone()));
                if let Some(gone) = gone {
                    let parent = gone.parent().map(|x| x.to_path_buf());
                    app.navigate(parent.map(Location::Folder).unwrap_or(Location::ThisPc), true);
                } else if i == other && !app.tab().searching() && matches!(app.tab().loc, Location::Folder(_)) {
                    app.reload_select(&[]);
                }
            });
        }
        self.rename = rename;
        self.addr_editing = editing;
        self.tree_cache.clear();
        self.drives_at = 0.0;
        let tab = self.tab();
        if let Some(job) = &mut tab.search {
            let gone: Vec<&PathBuf> = d.pairs.iter().map(|p| &p.0).collect();
            if matches!(d.op, Op::Recycle { .. } | Op::Delete { .. } | Op::Move { .. } | Op::MoveTo { .. }) {
                job.results.retain(|e| !gone.contains(&&e.path));
            }
        }
        let made: Vec<PathBuf> = match d.op {
            Op::Recycle { .. } | Op::Delete { .. } => Vec::new(),
            _ => d
                .pairs
                .iter()
                .map(|p| p.1.clone())
                .filter(|p| p.parent() == self.current_dir().as_deref())
                .collect(),
        };
        if matches!(d.op, Op::Recycle { .. } | Op::Delete { .. }) {
            let removed: Vec<PathBuf> = d.pairs.iter().map(|p| p.0.clone()).collect();
            self.after_delete(&removed);
        } else if matches!(d.op, Op::Rename { .. }) && self.tab().marking() {
            // renaming the cursor's item keeps the Space selection, under its new name
            let mut kept = self.tab().selected.clone();
            for (before, after) in &d.pairs {
                if kept.remove(before) {
                    kept.insert(after.clone());
                }
            }
            self.reload_select(&[]);
            let tab = self.tab();
            kept.retain(|p| tab.index_of(p).is_some());
            tab.selected = kept;
            tab.marked = !tab.selected.is_empty();
            tab.just_selected = false;
            if let Some(i) = made.first().and_then(|p| tab.index_of(p)) {
                tab.focus = Some(i);
                tab.anchor = Some(i);
                tab.scroll_to = Some(i);
            }
        } else {
            self.reload_select(&made);
        }
        // a new folder or file goes straight into renaming, like File Explorer, unless it was
        // named first (F7)
        if let (Op::New { dest, name, .. }, Origin::Normal) = (&d.op, d.origin) {
            let named = self.named_new.remove(&dest.join(name));
            if let Some(p) = made.first().filter(|_| !named) {
                self.start_rename_for(p.clone());
            }
        }
    }

    fn after_delete(&mut self, paths: &[PathBuf]) {
        for p in paths {
            self.thumbs.forget(p);
        }
        self.tree_cache.clear();
        let tab = self.tab();
        if let Some(job) = &mut tab.search {
            job.results.retain(|e| !paths.contains(&e.path));
        }
        self.reload_select(&[]);
        let tab = self.tab();
        // a cancelled delete keeps the selection; a finished one selects the cursor's item, or
        // the one that moved into its row when that item was deleted
        if paths.is_empty() || !tab.selected.is_empty() {
            return;
        }
        if let Some(f) = tab.focus {
            if !tab.visible.is_empty() {
                let i = f.min(tab.visible.len() - 1);
                tab.select_only(i);
            }
        }
    }

    fn rebuild_all(&mut self) {
        let s = self.settings.clone();
        for t in &mut self.tabs {
            t.rebuild(&s);
        }
    }

    fn start_address_edit(&mut self) {
        let tab = &self.tabs[self.active];
        self.addr_text = match &tab.loc {
            Location::Folder(p) => p.display().to_string(),
            Location::Home => "홈".to_string(),
            Location::ThisPc => "내 PC".to_string(),
        };
        self.addr_editing = true;
        self.addr_focus = true;
    }

    fn submit_address(&mut self) {
        let text = self.addr_text.trim().trim_matches('"').to_string();
        self.addr_editing = false;
        if text.is_empty() {
            return;
        }
        let loc = match text.as_str() {
            "홈" | "home" => Location::Home,
            "내 PC" | "this pc" | "thispc" => Location::ThisPc,
            _ => {
                let mut p = PathBuf::from(platform::expand_env(&text));
                // `\\PC` alone counts as relative to Rust, but it is a computer on the network
                if p.is_relative() && !is_network(&p) {
                    if let Some(cur) = self.current_dir() {
                        p = cur.join(p);
                    }
                }
                if text.len() == 2 && text.ends_with(':') {
                    p = PathBuf::from(format!("{}\\", text));
                }
                Location::Folder(p)
            }
        };
        self.settings.typed.retain(|t| t != &text);
        self.settings.typed.insert(0, text);
        self.settings.typed.truncate(TYPED_HISTORY);
        self.navigate(loc, true);
    }

    // ---------- background work ----------
    /// Where Ctrl+P leads. A folder that is gone also leaves the history, as in fman.
    fn go_to(&mut self, ctx: &Context, path: PathBuf) {
        if self.root.as_ref().is_some_and(|root| !path.starts_with(root)) {
            self.note(ctx, "이 창에서는 시작한 폴더 밖으로 이동할 수 없습니다");
        } else if path.is_dir() || (self.settings.archives_as_folders && !path.is_file() && archive::browsable(&path)) {
            self.navigate(Location::Folder(path), true);
        } else if path.is_file() {
            // a file: show it in its folder rather than starting it
            if let Some(dir) = path.parent() {
                self.navigate(Location::Folder(dir.to_path_buf()), true);
                self.reload_select(std::slice::from_ref(&path));
            }
        } else {
            self.goto_engine.forget(&path);
            self.note(ctx, format!("'{}' 폴더를 찾을 수 없습니다", path.display()));
        }
        ctx.request_repaint();
    }

    /// Counts a visit whenever a tab shows another folder, however it got there.
    /// Network places: Windows' login window for a share that asks for one, the computers
    /// opened (kept for the sidebar), and the computers network discovery found.
    fn network_poll(&mut self, ctx: &Context) {
        if let Some(rx) = &self.network_search {
            if let Ok(found) = rx.try_recv() {
                self.network_found = found;
                self.network_search = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
        #[cfg(windows)]
        for i in 0..self.tabs.len() {
            let Location::Folder(p) = self.tabs[i].loc.clone() else { continue };
            if !is_network(&p) || self.tabs[i].loading.is_some() {
                continue;
            }
            if self.tabs[i].error.is_none() {
                // remembered for the sidebar's 네트워크
                if let Some(host) = crate::network::server(&p) {
                    let hosts = &mut self.settings.network_hosts;
                    if !hosts.iter().any(|h| h.eq_ignore_ascii_case(&host)) {
                        hosts.insert(0, host);
                        hosts.truncate(NETWORK_HOSTS_KEPT);
                    }
                }
                continue;
            }
            let wants_login = self.tabs[i].error.as_deref() == Some(crate::network::LOGIN_NEEDED);
            // never in tests or screenshots: Windows' login window would wait for a person
            if wants_login && self.screenshot.is_none() && !cfg!(test) && self.login_asked.as_ref() != Some(&p) {
                self.login_asked = Some(p.clone());
                match crate::network::connect(&p, self.hwnd) {
                    Ok(()) => {
                        self.login_asked = None;
                        let settings = self.settings.clone();
                        self.tabs[i].load(&settings);
                        self.tree_cache.clear();
                    }
                    Err(e) => self.tabs[i].error = Some(e),
                }
            }
        }
    }

    /// Looks for computers on the network again (seconds; on a thread of its own).
    fn search_network(&mut self, ctx: &Context) {
        #[cfg(windows)]
        if self.network_search.is_none() && self.screenshot.is_none() {
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(crate::network::discover());
                ctx.request_repaint();
            });
            self.network_search = Some(rx);
        }
        #[cfg(not(windows))]
        let _ = ctx;
    }

    fn note_visits(&mut self) {
        for tab in &mut self.tabs {
            if tab.seen.as_ref() == Some(&tab.loc) {
                continue;
            }
            tab.seen = Some(tab.loc.clone());
            if let (Location::Folder(path), None) = (&tab.loc, &tab.error) {
                // the jump list is for real folders, as in fman
                if !archive::browsable(path) && !remote::is_remote(path) {
                    self.goto_engine.visited(path);
                }
            }
        }
    }

    fn poll(&mut self, ctx: &Context) {
        let now = ctx.input(|i| i.time);
        let settings = self.settings.clone();
        while let Ok(notice) = self.notices_rx.try_recv() {
            self.dialog = Some(Dialog::Message(notice));
        }
        if self.asking.is_none() {
            self.asking = self.questions_rx.try_recv().ok().map(|q| (q, false));
        }
        for news in self.outbox.poll(ctx) {
            match news {
                News::Info(text) => self.note(ctx, text),
                News::Problem(text) => self.dialog = Some(Dialog::Message(text)),
                News::ZipChanged => {
                    for t in self.tabs.iter_mut().filter(|t| t.loc.path().is_some_and(|p| archive::browsable(p))) {
                        t.load(&settings);
                    }
                }
            }
        }
        // search: start after a short pause in typing, then gather results
        for tab in &mut self.tabs {
            tab.finish_loading(&settings);
            if tab.loading.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            let wanted = tab.search_text.trim().to_string();
            let running = tab.search.as_ref().map(|j| j.query.clone());
            if wanted.is_empty() {
                if running.is_some() {
                    tab.search = None;
                    tab.rebuild(&settings);
                }
            } else if running.as_deref() != Some(wanted.as_str()) && now - tab.search_changed_at > 0.35 {
                if let (Location::Folder(root), false) = (&tab.loc, matches!(&tab.loc, Location::Folder(p) if remote::is_remote(p))) {
                    let (tx, rx) = channel();
                    let cancel = Arc::new(AtomicBool::new(false));
                    if archive::browsable(root) {
                        archive::spawn_search(root.clone(), wanted.clone(), cancel.clone(), tx, ctx.clone());
                    } else {
                        fsops::spawn_search(root.clone(), wanted.clone(), settings.show_hidden, cancel.clone(), tx, ctx.clone());
                    }
                    tab.search = Some(SearchJob {
                        query: wanted,
                        rx,
                        cancel,
                        results: Vec::new(),
                        done: false,
                    });
                    tab.deselect();
                    tab.focus = None;
                    tab.anchor = None;
                    tab.rebuild(&settings);
                }
            } else if running.as_deref() != Some(wanted.as_str()) {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            let mut changed = false;
            if let Some(job) = &mut tab.search {
                while let Ok(msg) = job.rx.try_recv() {
                    match msg {
                        SearchMsg::Found(v) => {
                            job.results.extend(v);
                            changed = true;
                        }
                        SearchMsg::Done => job.done = true,
                    }
                }
            }
            if changed {
                tab.rebuild(&settings);
            }
        }
        // auto refresh when the folder changes
        if now - self.last_poll > AUTO_REFRESH_SECS && self.keymap.changed_on_disk() {
            // the settings window lists skipped entries itself
            self.reload_keymap(ctx, self.settings_window.is_none());
        }
        if now - self.last_poll > AUTO_REFRESH_SECS {
            self.last_poll = now;
            // both panes follow changes to their folders
            for i in 0..self.tabs.len() {
                let tab = &self.tabs[i];
                // network folders aren't watched: asking a slow computer would hold the window up
                let network = matches!(&tab.loc, Location::Folder(p) if is_network(p) || remote::is_remote(p));
                if let (Location::Folder(p), false) = (&tab.loc, tab.searching() || network) {
                    let m = folder_stamp(p);
                    if m != tab.dir_mtime && self.rename.is_none() && tab.loading.is_none() {
                        self.in_pane(i, |app| app.reload_select(&[]));
                        self.tree_cache.clear();
                    }
                }
            }
            if now - self.drives_at > 5.0 {
                self.drives_at = now;
                self.drives = platform::drives();
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(AUTO_REFRESH_SECS));
    }

    fn handle_input(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        // while the palette or the folder jump is open every key and mouse shortcut belongs to it
        if self.palette.is_some() || self.goto.is_some() || self.sites_window.is_some() || !self.host_keys.is_empty() {
            #[cfg(windows)]
            crate::keyhook::drain();
            return;
        }
        if self.asking.is_some() {
            #[cfg(windows)]
            crate::keyhook::drain();
            return;
        }
        if let Some(window) = &mut self.settings_window {
            let was_recording = window.recording();
            #[cfg(windows)]
            for k in crate::keyhook::drain() {
                if k.repeat {
                    continue;
                }
                let chord = crate::commands::Chord { vk: k.vk, ctrl: k.ctrl, shift: k.shift, alt: k.alt };
                if window.recording() {
                    actions.extend(window.key(chord).map(Action::Setting));
                } else if self.keymap.lookup(chord) == Some("open_settings") {
                    actions.push(Action::Setting(Request::Close));
                }
            }
            if was_recording {
                // the keys being recorded mustn't also press buttons or close the window
                ctx.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_))));
            }
            return;
        }
        // files dropped onto the window from elsewhere are copied here
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            actions.push(Action::DropFiles(dropped));
        }
        let (back, fwd) = ctx.input(|i| (i.pointer.button_pressed(PointerButton::Extra1), i.pointer.button_pressed(PointerButton::Extra2)));
        if back {
            actions.push(Action::Back);
        }
        if fwd {
            actions.push(Action::Forward);
        }
        #[cfg(windows)]
        let raw = crate::keyhook::drain();
        if self.dialog.is_some() {
            return;
        }
        let typing = ctx.wants_keyboard_input();
        // Ctrl + mouse wheel: bigger or smaller icons
        let (zoom, now) = ctx.input(|i| (i.zoom_delta(), i.time));
        if !typing && zoom != 1.0 && now - self.zoom_at > 0.2 && matches!(self.tabs[self.active].loc, Location::Folder(_)) {
            actions.push(Action::ZoomView(zoom > 1.0));
            self.zoom_at = now;
        }
        // Every shortcut goes through the key-binding table (commands.rs): the person's own
        // "Key Bindings.json" first, then the built-in File Explorer keys. Keys come from the
        // window's real key presses (keyhook), which the window library can't misread.
        // The typing filter (fman's order): while it shows, Backspace takes a letter off and Esc
        // closes it, before any shortcut; then shortcuts; then every other letter typed goes
        // into the filter. Keys that ran a shortcut never become filter letters.
        let filtering = !typing && self.tabs[self.active].filtering();
        let mut plain_shortcut = false;
        #[cfg(windows)]
        for k in raw {
            let chord = crate::commands::Chord { vk: k.vk, ctrl: k.ctrl, shift: k.shift, alt: k.alt };
            let bare = !chord.ctrl && !chord.alt && !chord.shift;
            if filtering && bare && (chord.vk == 0x08 || chord.vk == 0x1B) {
                actions.push(Action::Filter(if chord.vk == 0x08 { FilterEdit::Back } else { FilterEdit::Clear }));
                continue;
            }
            let Some(id) = self.keymap.lookup(chord) else { continue };
            plain_shortcut |= !chord.ctrl && !chord.alt;
            let Some(info) = crate::commands::find(id) else { continue };
            if k.repeat && !info.repeat {
                continue;
            }
            // while a text box has the keyboard, only Ctrl/Alt/function-key shortcuts of
            // commands that make sense there may run, so typing is never taken over
            if typing && !(info.while_typing && (chord.ctrl || chord.alt || chord.is_function_key())) {
                continue;
            }
            actions.extend(self.command_actions(id));
        }
        if typing {
            return;
        }
        for ev in ctx.input(|i| i.events.clone()) {
            match ev {
                // a space can't be typed: Space selects (as in fman)
                Event::Text(t) if !plain_shortcut && !t.trim().is_empty() => {
                    actions.push(Action::Filter(FilterEdit::Type(t)));
                }
                // Korean and other input methods: shown while composed, filtering once done
                Event::Ime(egui::ImeEvent::Preedit(t)) => actions.push(Action::Filter(FilterEdit::Compose(t))),
                Event::Ime(egui::ImeEvent::Commit(t)) if !t.trim().is_empty() => {
                    actions.push(Action::Filter(FilterEdit::Type(t)));
                }
                _ => {}
            }
        }
    }

    /// What a command does, as actions (see commands::COMMANDS for the list).
    fn command_actions(&self, id: &str) -> Vec<Action> {
        // 홈 and 내 PC show tiles, not a list: the cursor keys move between them
        if !matches!(self.tabs[self.active].loc, Location::Folder(_)) {
            let step = match id {
                "move_up" | "extend_up" | "cursor_up" => Some(TileStep::Up),
                "move_down" | "extend_down" | "cursor_down" => Some(TileStep::Down),
                "move_left" | "extend_left" | "cursor_left" => Some(TileStep::Left),
                "move_right" | "extend_right" | "cursor_right" => Some(TileStep::Right),
                "go_first" | "extend_first" | "page_up" | "extend_page_up" | "cursor_page_up" => Some(TileStep::First),
                "go_last" | "extend_last" | "page_down" | "extend_page_down" | "cursor_page_down" => Some(TileStep::Last),
                _ => None,
            };
            if let Some(step) = step {
                return vec![Action::Tile(step)];
            }
        }
        let grid = matches!(self.settings.view, ViewMode::Medium | ViewMode::Large | ViewMode::List);
        let step = if grid { self.tabs[self.active].per_row.max(1) as i64 } else { 1 };
        let a = match id {
            "open_selected" => Action::OpenFocused,
            "go_back" => Action::Back,
            "go_forward" => Action::Forward,
            "go_up" => Action::Up,
            "refresh" => Action::Refresh,
            "focus_address" => Action::FocusAddress,
            "focus_search" => Action::FocusSearch,
            "cycle_focus" => Action::CycleFocus,
            "reveal_in_tree" => Action::RevealCurrent,
            "switch_pane" => Action::SwitchPane,
            "same_folder_in_other_pane" => Action::OpenInOtherPane(self.tabs[self.active].loc.clone()),
            "toggle_sidebar" => Action::ToggleSidebar,
            "edit_file" => Action::EditPicked,
            "copy_to_other_pane" => Action::ToOtherPane(false),
            "move_to_other_pane" => Action::ToOtherPane(true),
            "new_folder_named" => Action::AskNewFolder,
            "new_window" => match self.current_dir() {
                Some(d) => Action::OpenNewWindow(d),
                None => Action::NewWindowAt(self.tabs[self.active].loc.clone()),
            },
            "fullscreen" => Action::ToggleFullscreen,
            "rename" => Action::StartRename,
            "delete" => Action::Delete { forever: false },
            "delete_permanently" => Action::Delete { forever: true },
            "cut" => Action::Cut,
            "copy" => Action::Copy,
            "paste" => Action::Paste,
            "copy_path" => Action::CopyPath,
            "undo" => Action::Undo,
            "redo" => Action::Redo,
            "new_folder" => Action::NewFolder,
            "new_text_file" => Action::NewTextFile,
            "properties" => Action::Properties(None),
            "context_menu" => Action::SelectionMenu,
            "open_terminal" => Action::OpenTerminal,
            "extract_all" => match self.extract_target() {
                Some(path) => Action::Extract(path),
                None => return Vec::new(),
            },
            "open_settings" => Action::OpenSettings,
            "remote_sites" => Action::OpenSites,
            "select_all" => Action::SelectAll,
            "select_none" => Action::SelectNone,
            "invert_selection" => Action::InvertSelection,
            "toggle_selection" => Action::ToggleFocused,
            // fman's Insert: select, then on to the next item (the next one along in icon views)
            "toggle_selection_down" => return vec![Action::ToggleFocused, Action::MoveFocusOnly(1)],
            "move_up" => Action::MoveFocus(-step, false),
            "move_down" => Action::MoveFocus(step, false),
            "move_left" if grid => Action::MoveFocus(-1, false),
            "move_right" if grid => Action::MoveFocus(1, false),
            "extend_up" => Action::MoveFocus(-step, true),
            "extend_down" => Action::MoveFocus(step, true),
            "extend_left" if grid => Action::MoveFocus(-1, true),
            "extend_right" if grid => Action::MoveFocus(1, true),
            "cursor_up" => Action::MoveFocusOnly(-step),
            "cursor_down" => Action::MoveFocusOnly(step),
            "cursor_left" if grid => Action::MoveFocusOnly(-1),
            "cursor_right" if grid => Action::MoveFocusOnly(1),
            "page_up" => Action::Page(false, false, false),
            "page_down" => Action::Page(true, false, false),
            "extend_page_up" => Action::Page(false, true, false),
            "extend_page_down" => Action::Page(true, true, false),
            "cursor_page_up" => Action::Page(false, false, true),
            "cursor_page_down" => Action::Page(true, false, true),
            "go_first" => Action::FocusEdge(false, false),
            "go_last" => Action::FocusEdge(true, false),
            "extend_first" => Action::FocusEdge(false, true),
            "extend_last" => Action::FocusEdge(true, true),
            "view_large" => Action::SetView(ViewMode::Large),
            "view_medium" => Action::SetView(ViewMode::Medium),
            "view_list" => Action::SetView(ViewMode::List),
            "view_details" => Action::SetView(ViewMode::Details),
            "toggle_preview_pane" => Action::TogglePreviewPane,
            "toggle_details_pane" => Action::ToggleDetailsPane,
            "toggle_hidden_files" => Action::ToggleHidden,
            "toggle_extensions" => Action::ToggleExt,
            "go_to" => Action::OpenGoTo,
            "command_palette" => Action::OpenPalette,
            "show_commands" => Action::ShowCommands,
            "open_key_bindings" => Action::OpenKeyBindings,
            "reload_key_bindings" => Action::ReloadKeyBindings,
            _ => return Vec::new(),
        };
        vec![a]
    }

    /// " (Ctrl+X)" for a command's key, from the current key bindings; "" when it has none.
    fn hint(&self, id: &str) -> String {
        self.keymap.shortcut_for(id).map(|k| format!(" ({})", k)).unwrap_or_default()
    }

    /// Reads the key-binding file again and says what was skipped.
    fn reload_keymap(&mut self, ctx: &Context, loud: bool) {
        let path = platform::keybindings_path();
        self.keymap = crate::commands::KeyMap::load(path.as_deref());
        if !self.keymap.errors.is_empty() {
            let msg = format!(
                "단축키 설정 파일에서 {}개 항목을 건너뛰었습니다:\n{}",
                self.keymap.errors.len(),
                self.keymap.errors.join("\n")
            );
            if loud {
                self.dialog = Some(Dialog::Message(msg));
            } else {
                self.note(ctx, format!("단축키 설정 파일에서 {}개 항목을 건너뛰었습니다", self.keymap.errors.len()));
            }
        } else if loud {
            self.note(ctx, "단축키를 다시 불러왔습니다");
        }
    }

    // ---------- settings ----------
    fn settings_request(&mut self, ctx: &Context, request: Request) {
        let path = platform::keybindings_path();
        let changed = match (request, path.as_deref()) {
            (Request::Close, _) => {
                self.settings_window = None;
                ctx.memory_mut(|m| m.stop_text_input());
                ctx.request_repaint();
                return;
            }
            (Request::OpenKeyFile, _) => return self.apply(ctx, Action::OpenKeyBindings),
            (_, None) => Err("단축키 설정 파일의 위치를 찾을 수 없습니다.".to_string()),
            (Request::SetKey(id, chord), Some(p)) => crate::commands::edit_file(p, |list| crate::commands::set_key(list, id, chord)),
            (Request::ResetKey(id), Some(p)) => crate::commands::edit_file(p, |list| crate::commands::reset_key(list, id)),
            (Request::ResetAllKeys, Some(p)) => crate::commands::reset_file(p),
        };
        let error = changed.err();
        if error.is_none() {
            self.reload_keymap(ctx, false);
        }
        if let Some(window) = &mut self.settings_window {
            window.error = error;
        }
        ctx.request_repaint();
    }

    /// Puts the current settings into effect, whoever changed them.
    fn follow_settings(&mut self, ctx: &Context) {
        let now = ctx.input(|i| i.time);
        let s = &mut self.settings;
        if s.theme == Theme::System {
            if now - self.theme_checked_at > THEME_CHECK_SECS {
                self.theme_checked_at = now;
                self.windows_dark = platform::windows_uses_dark();
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(THEME_CHECK_SECS));
        }
        let dark = s.theme == Theme::Dark || (s.theme == Theme::System && self.windows_dark);
        if self.look != Some((s.theme, dark, s.accent)) {
            self.look = Some((s.theme, dark, s.accent));
            theme::install(ctx, dark, s.accent);
            // the title bar follows
            let title_bar = match s.theme {
                Theme::System => egui::SystemTheme::SystemDefault,
                Theme::Light => egui::SystemTheme::Light,
                Theme::Dark => egui::SystemTheme::Dark,
            };
            ctx.send_viewport_cmd(ViewportCommand::SetTheme(title_bar));
            ctx.request_repaint();
        }
        s.zoom = s.zoom.clamp(0.5, 3.0);
        if s.zoom != self.zoom_set {
            ctx.set_zoom_factor(s.zoom);
            self.zoom_set = s.zoom;
        } else if (ctx.zoom_factor() - self.zoom_set).abs() > 0.001 {
            // Ctrl++ / Ctrl+- changed it
            s.zoom = ctx.zoom_factor();
            self.zoom_set = s.zoom;
        }
        if s.start_in == StartIn::Last {
            if let Location::Folder(p) = &self.tabs[0].loc {
                if s.last_folder.as_ref() != Some(p) && !remote::is_remote(p) {
                    s.last_folder = Some(p.clone());
                }
            }
            if let Some(Location::Folder(p)) = self.tabs.get(1).map(|t| &t.loc) {
                if s.last_folder_right.as_ref() != Some(p) && !remote::is_remote(p) {
                    s.last_folder_right = Some(p.clone());
                }
            }
        }
        let rules = list_rules(&self.settings);
        if rules != self.list_rules {
            self.list_rules = rules;
            self.tree_cache.clear();
            self.rebuild_all();
        }
        // each pane's own sort, whoever changed it (a column title, the menus, the settings)
        for i in 0..self.tabs.len() {
            let sort = pane_sort(&self.settings, i);
            let tab = &mut self.tabs[i];
            if (tab.sort_key, tab.sort_asc) != sort {
                (tab.sort_key, tab.sort_asc) = sort;
                tab.rebuild(&self.settings);
            }
        }
        if self.archives_on != self.settings.archives_as_folders {
            self.archives_on = self.settings.archives_as_folders;
            archive::set_enabled(self.archives_on);
            if !self.archives_on {
                self.leave_archives();
            }
        }
    }

    /// Archives stop being folders: tabs in one go to the folder it is in.
    fn leave_archives(&mut self) {
        let settings = self.settings.clone();
        let is_archive = |l: &Location| l.path().is_some_and(|p| archive::browsable(p));
        for tab in &mut self.tabs {
            tab.back.retain(|l| !is_archive(l));
            tab.fwd.retain(|l| !is_archive(l));
            let outside = tab.loc.path().and_then(|p| archive::archive_of(p)).and_then(|a| a.parent().map(Path::to_path_buf));
            if let Some(folder) = outside {
                tab.loc = Location::Folder(folder);
                tab.filter = Default::default();
                tab.composing.clear();
                tab.search = None;
                tab.search_text.clear();
                tab.deselect();
                tab.entries.clear();
                tab.load(&settings);
            }
        }
    }

    // ---------- UI pieces ----------
    fn address_row(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let hints: Vec<String> = ["go_back", "go_forward", "go_up", "refresh"].iter().map(|c| self.hint(c)).collect();
        let (can_back, can_fwd, can_up) = {
            let t = &self.tabs[self.active];
            let up = match &t.loc {
                Location::Home => false,
                Location::Folder(p) => self.root.as_ref() != Some(p),
                Location::ThisPc => true,
            };
            (!t.back.is_empty(), !t.fwd.is_empty(), up)
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if icon_button(ui, G_BACK, &format!("뒤로{}", hints[0]), can_back).clicked() {
                actions.push(Action::Back);
            }
            if icon_button(ui, G_FORWARD, &format!("앞으로{}", hints[1]), can_fwd).clicked() {
                actions.push(Action::Forward);
            }
            if icon_button(ui, G_UP, &format!("위로{}", hints[2]), can_up).clicked() {
                actions.push(Action::Up);
            }
            if icon_button(ui, G_REFRESH, &format!("새로 고침{}", hints[3]), true).clicked() {
                actions.push(Action::Refresh);
            }
            ui.add_space(4.0);
            let search_w = 260.0_f32.min(ui.available_width() * 0.35);
            let addr_w = ui.available_width() - search_w - 8.0;
            let (rect, resp) = ui.allocate_exact_size(vec2(addr_w, 32.0), Sense::click());
            let editing = self.addr_editing;
            ui.painter().rect_filled(rect, 4.0, theme::surface());
            ui.painter().rect_stroke(
                rect,
                4.0,
                Stroke::new(1.0_f32, if editing { theme::accent() } else { theme::border() }),
                egui::StrokeKind::Inside,
            );
            if editing {
                let id = Id::new("address_edit");
                let te = TextEdit::singleline(&mut self.addr_text)
                    .id(id)
                    .frame(false)
                    .margin(Margin::symmetric(8, 6))
                    .font(TextStyle::Body);
                let r = ui.put(rect.shrink(1.0), te);
                if self.addr_focus {
                    r.request_focus();
                    if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
                        let n = self.addr_text.chars().count();
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(n),
                        )));
                        state.store(ui.ctx(), id);
                    }
                    self.addr_focus = false;
                } else if r.lost_focus() {
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        self.submit_address();
                    } else {
                        self.addr_editing = false;
                    }
                }
            } else {
                let crumbs = self.crumbs();
                let ctx = ui.ctx().clone();
                let n = loc_name(&self.tabs[self.active].loc);
                let pic = self.pic(&ctx, &n, false, 18.0, ThumbKind::Icon);
                self.draw_crumbs(ui, rect, &crumbs, pic, actions);
                if resp.clicked() {
                    actions.push(Action::FocusAddress);
                }
            }
            ui.add_space(4.0);
            // search box
            let (srect, _) = ui.allocate_exact_size(vec2(search_w, 32.0), Sense::hover());
            let title = self.tabs[self.active].title(&self.drives);
            let searchable = matches!(self.tabs[self.active].loc, Location::Folder(_));
            ui.painter().rect_filled(srect, 4.0, theme::surface());
            let sid = Id::new(("search", self.active));
            let focused = ui.ctx().memory(|m| m.has_focus(sid));
            ui.painter().rect_stroke(
                srect,
                4.0,
                Stroke::new(1.0_f32, if focused { theme::accent() } else { theme::border() }),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                pos2(srect.right() - 16.0, srect.center().y),
                Align2::CENTER_CENTER,
                G_SEARCH,
                icon_font(13.0),
                theme::subtext(),
            );
            let edit_rect = Rect::from_min_max(srect.min, pos2(srect.right() - 30.0, srect.bottom())).shrink(1.0);
            let tab = &mut self.tabs[self.active];
            let te = TextEdit::singleline(&mut tab.search_text)
                .id(sid)
                .frame(false)
                .hint_text(format!("{} 검색", title))
                .margin(Margin::symmetric(8, 6))
                .interactive(searchable);
            let r = ui.put(edit_rect, te);
            if r.changed() {
                tab.search_changed_at = ui.input(|i| i.time);
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                tab.search_text.clear();
            }
            if self.search_focus {
                r.request_focus();
                self.search_focus = false;
            }
        });
    }

    fn crumbs(&self) -> Vec<(String, Location)> {
        let tab = &self.tabs[self.active];
        let mut v = Vec::new();
        match &tab.loc {
            Location::Home => v.push(("홈".to_string(), Location::Home)),
            Location::ThisPc => v.push(("내 PC".to_string(), Location::ThisPc)),
            // a site's name, then its folders
            Location::Folder(p) if remote::is_remote(p) => {
                if let Some((site, path)) = remote::split(p) {
                    v.push((app_remote::remote_title(&remote::place(&site, "/")), Location::Folder(remote::place(&site, "/"))));
                    let mut at = String::new();
                    for part in path.split('/').filter(|s| !s.is_empty()) {
                        at = remote::join(&at, part);
                        v.push((part.to_string(), Location::Folder(remote::place(&site, &at))));
                    }
                }
            }
            #[cfg(windows)]
            Location::Folder(p) if crate::network::is_unc(p) => {
                // the computer, its share, then folders
                v.push(("네트워크".to_string(), Location::ThisPc));
                for (name, at) in crate::network::chain(p) {
                    v.push((name, Location::Folder(at)));
                }
            }
            Location::Folder(p) => {
                if self.root.is_none() {
                    v.push(("내 PC".to_string(), Location::ThisPc));
                }
                let mut chain: Vec<PathBuf> = p.ancestors().map(|a| a.to_path_buf()).collect();
                chain.reverse();
                for a in chain {
                    if let Some(root) = &self.root {
                        if !a.starts_with(root) {
                            continue;
                        }
                    }
                    v.push((folder_title(&a, &self.drives), Location::Folder(a)));
                }
            }
        }
        v
    }

    fn draw_crumbs(&self, ui: &mut Ui, rect: Rect, crumbs: &[(String, Location)], pic: Pic, actions: &mut Vec<Action>) {
        let font = FontId::proportional(13.5);
        let icon_w = 30.0;
        let sep_w = 18.0;
        let widths: Vec<f32> = crumbs
            .iter()
            .map(|(t, _)| ui.fonts(|f| f.layout_no_wrap(t.clone(), font.clone(), theme::text()).size().x) + 12.0)
            .collect();
        let avail = rect.width() - icon_w - 40.0;
        let mut first = 0;
        let total = |from: usize| -> f32 { widths[from..].iter().sum::<f32>() + sep_w * (crumbs.len() - from) as f32 };
        while first + 1 < crumbs.len() && total(first) > avail {
            first += 1;
        }
        let painter = ui.painter().with_clip_rect(rect);
        let icon_r = Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(18.0, 18.0));
        if !paint_pic(&painter, icon_r, pic, false) {
            match &self.tabs[self.active].loc {
                Location::Home => icons::home(&painter, icon_r),
                Location::ThisPc => icons::pc(&painter, icon_r),
                Location::Folder(_) => icons::folder(&painter, icon_r),
            }
        }
        let mut x = rect.left() + icon_w;
        if first > 0 {
            painter.text(pos2(x + 4.0, rect.center().y), Align2::LEFT_CENTER, "«", font.clone(), theme::subtext());
            x += 18.0;
        }
        for (i, (text, loc)) in crumbs.iter().enumerate().skip(first) {
            if i > first || first == 0 {
                icons::chevron(&painter, pos2(x + sep_w / 2.0, rect.center().y), false, theme::subtext());
                x += sep_w;
            }
            let w = widths[i];
            let r = Rect::from_min_size(pos2(x, rect.top() + 4.0), vec2(w, rect.height() - 8.0));
            let resp = ui.interact(r.intersect(rect), Id::new(("crumb", i)), Sense::click());
            if resp.hovered() {
                painter.rect_filled(r, 3.0, theme::wash(12));
            }
            painter.text(pos2(x + 6.0, rect.center().y), Align2::LEFT_CENTER, text, font.clone(), theme::text());
            if resp.clicked() {
                actions.push(Action::Navigate(loc.clone()));
            }
            if resp.middle_clicked() {
                actions.push(Action::OpenInOtherPane(loc.clone()));
            }
            x += w;
        }
    }

    fn command_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let hints: Vec<String> = ["cut", "copy", "paste", "rename", "delete", "select_all", "copy_path", "delete_permanently", "select_none"]
            .iter()
            .map(|c| self.hint(c))
            .collect();
        let dir = self.current_dir();
        let in_folder = dir.is_some();
        let in_archive = dir.as_deref().is_some_and(archive::browsable);
        let has_sel = !self.tabs[self.active].selected.is_empty();
        let one_sel = self.tabs[self.active].selected.len() == 1;
        let can_paste = in_folder && !self.outbox.now.is_empty() && (!in_archive || dir.as_deref().is_some_and(archive::can_add));
        let extract = self.extract_target();
        let settings_hint = self.hint("open_settings");
        // in a narrow window the buttons keep their icons and drop their words
        let width = ui.available_width();
        let (narrow, tiny) = (width < 900.0, width < 760.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.add_enabled_ui(in_folder && !in_archive, |ui| {
                ui.menu_button(icon_text(G_ADD, if tiny { "" } else { "새로 만들기" }), |ui| {
                    if ui.button("폴더").clicked() {
                        actions.push(Action::NewFolder);
                        ui.close_menu();
                    }
                    if ui.button("텍스트 문서").clicked() {
                        actions.push(Action::NewTextFile);
                        ui.close_menu();
                    }
                });
            });
            separator(ui);
            if icon_button(ui, G_CUT, &format!("잘라내기{}", hints[0]), has_sel).clicked() {
                actions.push(Action::Cut);
            }
            if icon_button(ui, G_COPY, &format!("복사{}", hints[1]), has_sel).clicked() {
                actions.push(Action::Copy);
            }
            if icon_button(ui, G_PASTE, &format!("붙여넣기{}", hints[2]), can_paste).clicked() {
                actions.push(Action::Paste);
            }
            if icon_button(ui, G_RENAME, &format!("이름 바꾸기{}", hints[3]), one_sel && !in_archive).clicked() {
                actions.push(Action::StartRename);
            }
            if icon_button(ui, G_DELETE, &format!("삭제{}", hints[4]), has_sel).clicked() {
                actions.push(Action::Delete { forever: false });
            }
            separator(ui);
            ui.menu_button(icon_text(G_SORT, if tiny { "" } else { "정렬" }), |ui| {
                let (sort_key, sort_asc) = pane_sort(&self.settings, self.active);
                for (k, label) in [
                    (SortKey::Name, "이름"),
                    (SortKey::Modified, "수정한 날짜"),
                    (SortKey::Type, "유형"),
                    (SortKey::Size, "크기"),
                ] {
                    if ui.radio(sort_key == k, label).clicked() {
                        if sort_key != k {
                            actions.push(Action::SetSort(k));
                        }
                        ui.close_menu();
                    }
                }
                ui.separator();
                if ui.radio(sort_asc, "오름차순").clicked() {
                    if !sort_asc {
                        actions.push(Action::SetSort(sort_key));
                    }
                    ui.close_menu();
                }
                if ui.radio(!sort_asc, "내림차순").clicked() {
                    if sort_asc {
                        actions.push(Action::SetSort(sort_key));
                    }
                    ui.close_menu();
                }
            });
            ui.menu_button(icon_text(G_VIEW, if tiny { "" } else { "보기" }), |ui| {
                let v = self.settings.view;
                for (m, label) in [
                    (ViewMode::Large, "큰 아이콘"),
                    (ViewMode::Medium, "보통 아이콘"),
                    (ViewMode::List, "목록"),
                    (ViewMode::Details, "자세히"),
                ] {
                    if ui.radio(v == m, label).clicked() {
                        actions.push(Action::SetView(m));
                        ui.close_menu();
                    }
                }
                ui.separator();
                if ui.checkbox(&mut self.settings.preview_pane.clone(), "미리 보기 창    Alt+P").clicked() {
                    actions.push(Action::TogglePreviewPane);
                    ui.close_menu();
                }
                if ui.checkbox(&mut self.settings.details_pane.clone(), "세부 정보 창    Alt+Shift+P").clicked() {
                    actions.push(Action::ToggleDetailsPane);
                    ui.close_menu();
                }
                if ui.checkbox(&mut self.settings.show_ext.clone(), "파일 확장명").clicked() {
                    actions.push(Action::ToggleExt);
                    ui.close_menu();
                }
                if ui.checkbox(&mut self.settings.show_hidden.clone(), "숨긴 항목").clicked() {
                    actions.push(Action::ToggleHidden);
                    ui.close_menu();
                }
            });
            if let Some(path) = &extract {
                separator(ui);
                let clicked = if narrow {
                    icon_button(ui, G_EXTRACT, "압축 모두 풀기", true).clicked()
                } else {
                    ui.button(icon_text(G_EXTRACT, "압축 모두 풀기")).clicked()
                };
                if clicked {
                    actions.push(Action::Extract(path.clone()));
                }
            }
            separator(ui);
            ui.menu_button(RichText::new(G_MORE).font(icon_font(14.0)), |ui| {
                if ui.button(format!("모두 선택{}", hints[5])).clicked() {
                    actions.push(Action::SelectAll);
                    ui.close_menu();
                }
                if ui.button(format!("선택 해제{}", hints[8])).clicked() {
                    actions.push(Action::SelectNone);
                    ui.close_menu();
                }
                if ui.button("선택 영역 반전").clicked() {
                    actions.push(Action::InvertSelection);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(format!("경로로 복사{}", hints[6])).clicked() {
                    actions.push(Action::CopyPath);
                    ui.close_menu();
                }
                if ui.add_enabled(in_folder, egui::Button::new("터미널에서 열기")).clicked() {
                    actions.push(Action::OpenTerminal);
                    ui.close_menu();
                }
                if ui.add_enabled(has_sel, egui::Button::new(format!("영구적으로 삭제{}", hints[7]))).clicked() {
                    actions.push(Action::Delete { forever: true });
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(format!("폴더로 바로 가기{}", self.hint("go_to"))).clicked() {
                    actions.push(Action::OpenGoTo);
                    ui.close_menu();
                }
                if ui.button(format!("명령 팔레트{}", self.hint("command_palette"))).clicked() {
                    actions.push(Action::OpenPalette);
                    ui.close_menu();
                }
                if ui.button("단축키 목록").clicked() {
                    actions.push(Action::ShowCommands);
                    ui.close_menu();
                }
                if ui.button("단축키 설정 파일 열기").clicked() {
                    actions.push(Action::OpenKeyBindings);
                    ui.close_menu();
                }
                if ui.button("단축키 다시 불러오기").clicked() {
                    actions.push(Action::ReloadKeyBindings);
                    ui.close_menu();
                }
                if ui.button(format!("설정{}", settings_hint)).clicked() {
                    actions.push(Action::OpenSettings);
                    ui.close_menu();
                }
                ui.separator();
                if ui.add_enabled(in_folder || has_sel, egui::Button::new("속성")).clicked() {
                    actions.push(Action::Properties(None));
                    ui.close_menu();
                }
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, G_SETTINGS, &format!("설정{}", settings_hint), true).clicked() {
                    actions.push(Action::OpenSettings);
                }
                let on = self.settings.details_pane;
                let r = ui.add(
                    egui::Button::new(icon_text(G_INFO, if narrow { "" } else { "세부 정보" }))
                        .fill(if on { theme::nav_sel() } else { Color32::TRANSPARENT })
                        .frame(on),
                );
                if r.clicked() {
                    actions.push(Action::ToggleDetailsPane);
                }
            });
        });
    }

    fn pins(&self) -> Vec<PathBuf> {
        match &self.settings.pins {
            Some(p) => p.clone(),
            None => self.known.iter().map(|k| k.path.clone()).collect(),
        }
    }

    fn pin_label(&self, p: &Path) -> (String, NodeIcon) {
        if let Some(k) = self.known.iter().find(|k| k.path == p) {
            return (k.name.to_string(), NodeIcon::Known(k.kind));
        }
        if p.parent().is_none() {
            return (folder_title(p, &self.drives), NodeIcon::Drive);
        }
        (folder_title(p, &self.drives), NodeIcon::Folder)
    }

    fn nav_pane(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ScrollArea::vertical().id_salt("nav").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(6.0);
            let current = self.tabs[self.active].loc.clone();
            if let Some(root) = self.root.clone() {
                let title = folder_title(&root, &self.drives);
                self.tree_node(ui, &root, title, 0, NodeIcon::Folder, &current, actions);
                return;
            }
            let ctx = ui.ctx().clone();
            let pic = self.pic(&ctx, &loc_name(&Location::Home), false, 18.0, ThumbKind::Icon);
            let r = nav_row(ui, "홈", 0, None, NodeIcon::Home, pic, current == Location::Home, false);
            if r.clicked || r.secondary {
                actions.push(Action::Navigate(Location::Home));
            }
            if r.middle {
                actions.push(Action::OpenInOtherPane(Location::Home));
            }
            if r.secondary {
                actions.push(Action::ShellMenu(ShellRequest::for_place(Location::Home)));
            }
            ui.add_space(6.0);
            for p in self.pins() {
                let (label, icon) = self.pin_label(&p);
                let sel = current.path() == Some(&p);
                let drop = self.is_drop_target(&p);
                let pic = self.pic(&ctx, &p.to_string_lossy(), false, 18.0, ThumbKind::Icon);
                let r = nav_row(ui, &label, 0, None, icon, pic, sel, drop);
                self.handle_nav_row(&r, &p, actions);
                if r.secondary {
                    actions.push(Action::ShellMenu(ShellRequest::for_paths(vec![p.clone()], true)));
                }
            }
            ui.add_space(4.0);
            let sep = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover()).0;
            ui.painter().line_segment(
                [pos2(sep.left() + 12.0, sep.center().y), pos2(sep.right() - 12.0, sep.center().y)],
                Stroke::new(1.0_f32, theme::border()),
            );
            let pic = self.pic(&ctx, &loc_name(&Location::ThisPc), false, 18.0, ThumbKind::Icon);
            let r = nav_row(ui, "내 PC", 0, Some(self.pc_expanded), NodeIcon::Pc, pic, current == Location::ThisPc, false);
            if r.toggle {
                self.pc_expanded = !self.pc_expanded;
            } else if r.clicked || r.secondary {
                actions.push(Action::Navigate(Location::ThisPc));
            }
            if r.middle {
                actions.push(Action::OpenInOtherPane(Location::ThisPc));
            }
            if r.secondary {
                actions.push(Action::ShellMenu(ShellRequest::for_place(Location::ThisPc)));
            }
            if self.pc_expanded {
                for d in self.drives.clone() {
                    self.tree_node(ui, &d.root, d.title(), 1, NodeIcon::Drive, &current, actions);
                }
            }
            self.network_nodes(ui, &current, actions);
            self.remote_nodes(ui, &current);
            ui.add_space(8.0);
        });
    }

    /// The sidebar's 네트워크: the computers opened before and the ones network discovery finds
    /// (looked for again each time it is opened); each opens to the folders it shares.
    fn network_nodes(&mut self, ui: &mut Ui, current: &Location, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        let pic = self.pic(&ctx, NETWORK_FOLDER, false, 18.0, ThumbKind::Icon);
        let r = nav_row(ui, "네트워크", 0, Some(self.network_open), NodeIcon::Network, pic, false, false);
        if r.toggle || r.clicked {
            self.network_open = !self.network_open;
            if self.network_open {
                self.search_network(&ctx);
            }
        }
        if !self.network_open {
            return;
        }
        let mut hosts: Vec<String> = self.settings.network_hosts.clone();
        for found in &self.network_found {
            if !hosts.iter().any(|h| h.eq_ignore_ascii_case(found)) {
                hosts.push(found.clone());
            }
        }
        for host in hosts {
            let path = PathBuf::from(format!(r"\\{host}"));
            self.tree_node(ui, &path, host.clone(), 1, NodeIcon::Network, current, actions);
        }
        if self.network_search.is_some() {
            nav_note(ui, "컴퓨터를 찾는 중...");
        } else if self.settings.network_hosts.is_empty() && self.network_found.is_empty() {
            nav_note(ui, "찾은 컴퓨터가 없습니다. 주소 표시줄에 \\\\컴퓨터이름 을 입력해 보세요.");
        }
    }

    fn is_drop_target(&self, path: &Path) -> bool {
        self.dragging.is_some() && self.drop_target.as_deref() == Some(path)
    }

    /// Clicks on a sidebar row. Like the original, a right-click also opens the item
    /// before its menu shows (observed in File Explorer's navigation pane).
    fn handle_nav_row(&mut self, r: &NavRowResult, path: &Path, actions: &mut Vec<Action>) {
        if r.clicked || r.secondary {
            actions.push(Action::Navigate(Location::Folder(path.to_path_buf())));
        }
        if r.middle {
            actions.push(Action::OpenInOtherPane(Location::Folder(path.to_path_buf())));
        }
        if self.dragging.is_some() && r.pointer_inside {
            self.drop_target = Some(path.to_path_buf());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn tree_node(
        &mut self,
        ui: &mut Ui,
        path: &PathBuf,
        label: String,
        depth: usize,
        icon: NodeIcon,
        current: &Location,
        actions: &mut Vec<Action>,
    ) {
        let open = self.expanded.contains(path);
        let has_kids = self
            .tree_cache
            .get(path)
            .map(|k| !k.is_empty())
            .unwrap_or(true);
        let sel = current.path() == Some(path);
        let drop = self.is_drop_target(path);
        let ctx = ui.ctx().clone();
        let pic = self.pic(&ctx, &path.to_string_lossy(), false, 18.0, ThumbKind::Icon);
        let r = nav_row(ui, &label, depth, if has_kids { Some(open) } else { None }, icon, pic, sel, drop);
        if r.toggle {
            if open {
                self.expanded.remove(path);
            } else {
                self.expanded.insert(path.clone());
            }
        } else {
            self.handle_nav_row(&r, path, actions);
        }
        if r.secondary {
            actions.push(Action::ShellMenu(ShellRequest::for_paths(vec![path.clone()], true)));
        }
        if !self.expanded.contains(path) {
            return;
        }
        if !self.tree_cache.contains_key(path) {
            let show_hidden = self.settings.show_hidden;
            let mut kids: Vec<PathBuf> = fsops::list_dir(path)
                .unwrap_or_default()
                .into_iter()
                .filter(|e| e.is_dir && (show_hidden || !e.hidden))
                .map(|e| e.path)
                .collect();
            kids.sort_by(|a, b| {
                fsops::natural_cmp(
                    &a.file_name().unwrap_or_default().to_string_lossy(),
                    &b.file_name().unwrap_or_default().to_string_lossy(),
                )
            });
            self.tree_cache.insert(path.clone(), kids);
        }
        let kids = self.tree_cache.get(path).cloned().unwrap_or_default();
        for k in kids {
            let name = k.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            self.tree_node(ui, &k, name, depth + 1, NodeIcon::Folder, current, actions);
        }
    }

    /// The two panes side by side, with a line between them that can be dragged.
    fn panes(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let full = ui.available_rect_before_wrap();
        let gap = PANE_GAP;
        let split = self.settings.pane_split.clamp(PANE_MIN_SHARE, 1.0 - PANE_MIN_SHARE);
        let left_w = ((full.width() - gap) * split).round();
        let rects = [
            Rect::from_min_size(full.min, vec2(left_w, full.height())),
            Rect::from_min_max(pos2(full.left() + left_w + gap, full.top()), full.max),
        ];
        self.pane_rects = rects;
        let divider = Rect::from_min_max(pos2(rects[0].right(), full.top()), pos2(rects[1].left(), full.bottom()));
        let line = ui.interact(divider, Id::new("pane_split"), Sense::click_and_drag());
        if line.hovered() || line.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if line.dragged() {
            if let Some(p) = line.interact_pointer_pos() {
                let share = (p.x - full.left() - gap / 2.0) / (full.width() - gap).max(1.0);
                self.settings.pane_split = share.clamp(PANE_MIN_SHARE, 1.0 - PANE_MIN_SHARE);
            }
        }
        if line.double_clicked() {
            self.settings.pane_split = 0.5;
        }
        let strong = line.hovered() || line.dragged();
        ui.painter().line_segment(
            [pos2(divider.center().x, full.top()), pos2(divider.center().x, full.bottom())],
            Stroke::new(if strong { 2.0_f32 } else { 1.0 }, if strong { theme::accent() } else { theme::border() }),
        );
        // a press in a pane (not on a menu lying over it) gives that pane the focus
        let ctx = ui.ctx().clone();
        let pressed = ctx.input(|i| if i.pointer.any_pressed() { i.pointer.press_origin() } else { None });
        let focused = self.active;
        for (i, rect) in rects.into_iter().enumerate() {
            if let Some(p) = pressed {
                if rect.contains(p) && ctx.layer_id_at(p) == Some(ui.layer_id()) {
                    self.focus_request = Some(i);
                }
            }
            self.active = i;
            self.drawing_unfocused = i != focused;
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(("pane", i)).layout(*ui.layout()));
            child.set_clip_rect(rect.intersect(ui.clip_rect()));
            self.pane_header(&mut child, i == focused);
            self.content(&mut child, actions);
            let spot = self.filter_box(ui, rect, i == focused);
            if i == focused {
                self.filter_spot = spot;
            }
            if self.pane_takes_drop(&ctx, rect) {
                ui.painter().rect_stroke(rect.shrink(1.0), 4.0, Stroke::new(2.0_f32, theme::accent()), egui::StrokeKind::Inside);
            }
        }
        self.active = focused;
        self.drawing_unfocused = false;
    }

    /// The typing filter's box, over the list's bottom-right corner (5 px in, clear of the
    /// scroll bar), as in fman; shown while something is typed or being composed. Returns where
    /// it is (or would be), for the input method's window.
    fn filter_box(&self, ui: &Ui, pane: Rect, focused: bool) -> Rect {
        let tab = &self.tabs[self.active];
        let font = FontId::proportional(13.0);
        let painter = ui.painter().with_clip_rect(pane.intersect(ui.clip_rect()));
        let typed = painter.layout_no_wrap(tab.filter.text().to_string(), font.clone(), theme::text());
        let composing = painter.layout_no_wrap(tab.composing.clone(), font, theme::accent());
        let text_w = typed.size().x + composing.size().x;
        let width = (text_w + 44.0).clamp(FILTER_BOX_MIN_W, (pane.width() - 40.0).max(FILTER_BOX_MIN_W));
        let corner = pane.max - vec2(FILTER_BOX_GAP + FILTER_SCROLL_BAR, FILTER_BOX_GAP);
        let rect = Rect::from_min_max(corner - vec2(width, FILTER_BOX_H), corner);
        if !tab.filtering() {
            return rect;
        }
        painter.rect(
            rect,
            4.0,
            theme::surface(),
            Stroke::new(if focused { 1.5_f32 } else { 1.0 }, if focused { theme::accent() } else { theme::border() }),
            egui::StrokeKind::Inside,
        );
        painter.text(pos2(rect.left() + 14.0, rect.center().y), Align2::CENTER_CENTER, G_SEARCH, icon_font(11.0), theme::subtext());
        let x = rect.left() + 28.0;
        let y = rect.center().y - typed.size().y / 2.0;
        let typed_w = typed.size().x;
        painter.galley(pos2(x, y), typed, theme::text());
        if !tab.composing.is_empty() {
            let at = pos2(x + typed_w, y);
            let under = at.y + composing.size().y;
            painter.line_segment([pos2(at.x, under), pos2(at.x + composing.size().x, under)], Stroke::new(1.0_f32, theme::accent()));
            painter.galley(at, composing, theme::accent());
        }
        rect
    }

    /// The strip on top of a pane: where it is, marked in the accent colour when it has the focus.
    fn pane_header(&mut self, ui: &mut Ui, focused: bool) {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), PANE_HEADER_H), Sense::hover());
        let loc = self.tabs[self.active].loc.clone();
        let title = self.tabs[self.active].title(&self.drives);
        let path = match &loc {
            Location::Folder(p) if remote::is_remote(p) => crate::remote_ui::display(p, &self.settings.remote_sites),
            Location::Folder(p) => p.display().to_string(),
            Location::Home => "홈".to_string(),
            Location::ThisPc => "내 PC".to_string(),
        };
        let p = ui.painter();
        if focused {
            p.rect_filled(rect, 0.0, theme::wash(8));
            p.rect_filled(Rect::from_min_size(rect.min, vec2(rect.width(), 2.0)), 0.0, theme::accent());
        }
        p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, theme::border()));
        let ctx = ui.ctx().clone();
        let pic = self.pic(&ctx, &loc_name(&loc), false, 16.0, ThumbKind::Icon);
        let icon_r = Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y + 1.0), vec2(16.0, 16.0));
        let p = ui.painter();
        if !paint_pic(p, icon_r, pic, false) {
            match &loc {
                Location::Home => icons::home(p, icon_r),
                Location::ThisPc => icons::pc(p, icon_r),
                Location::Folder(f) if f.parent().is_none() => icons::drive(p, icon_r),
                Location::Folder(_) => icons::folder(p, icon_r),
            }
        }
        let color = if focused { theme::text() } else { theme::subtext() };
        let room = rect.width() - 44.0;
        let name = elided(ui, &title, FontId::proportional(13.0), color, room, 1, false);
        let name_w = name.size().x;
        ui.painter().galley(pos2(rect.left() + 34.0, rect.center().y + 1.0 - name.size().y / 2.0), name, color);
        if path != title && room - name_w > 60.0 {
            let rest = elided(ui, &path, FontId::proportional(11.5), theme::subtext(), room - name_w - 12.0, 1, false);
            ui.painter().galley(pos2(rect.left() + 34.0 + name_w + 12.0, rect.center().y + 1.0 - rest.size().y / 2.0), rest, theme::subtext());
        }
        resp.on_hover_text(path);
    }

    /// While items are dragged over a pane's empty space, its folder is where they go.
    fn pane_takes_drop(&mut self, ctx: &Context, rect: Rect) -> bool {
        let Some(drag) = &self.dragging else { return false };
        if self.drop_target.is_some() || !ctx.pointer_latest_pos().is_some_and(|p| rect.contains(p)) {
            return false;
        }
        let Location::Folder(dir) = &self.tabs[self.active].loc else { return false };
        let already_here = drag.iter().all(|p| p.parent() == Some(dir.as_path()));
        let into_itself = drag.iter().any(|p| dir.starts_with(p));
        let can_take = !archive::browsable(dir) || archive::can_add(dir);
        if already_here || into_itself || !can_take {
            return false;
        }
        self.drop_target = Some(dir.clone());
        true
    }

    fn content(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let loc = self.tabs[self.active].loc.clone();
        match loc {
            Location::Home => self.home_view(ui, actions),
            Location::ThisPc => self.pc_view(ui, actions),
            Location::Folder(_) => {
                let tab = &self.tabs[self.active];
                if let Some(err) = &tab.error {
                    centered_note(ui, err);
                    return;
                }
                if tab.searching() || self.settings.view == ViewMode::Details {
                    self.details_view(ui, actions);
                } else {
                    self.grid_view(ui, actions);
                }
            }
        }
    }

    fn home_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.tiles[self.active].clear();
        ScrollArea::vertical().id_salt("home").auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(12.0);
            section_title(ui, "빠른 액세스");
            struct Pin {
                path: PathBuf,
                name: String,
                icon: NodeIcon,
            }
            let known: Vec<Pin> = self
                .pins()
                .into_iter()
                .map(|p| {
                    let (name, icon) = self.pin_label(&p);
                    Pin { path: p, name, icon }
                })
                .collect();
            let tile = vec2(250.0, 64.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                for k in &known {
                    let (rect, resp) = ui.allocate_exact_size(tile, Sense::click());
                    self.tile_drawn(&k.path, rect, &resp);
                    let sel = self.tabs[self.active].selected.contains(&k.path);
                    tile_bg(ui, rect, sel, resp.hovered());
                    let ir = Rect::from_center_size(pos2(rect.left() + 34.0, rect.center().y), vec2(40.0, 40.0));
                    let ctx = ui.ctx().clone();
                    let pic = self.pic(&ctx, &k.path.to_string_lossy(), false, 40.0, ThumbKind::Icon);
                    if !paint_pic(ui.painter(), ir, pic, false) {
                        draw_node_icon(ui.painter(), ir, k.icon);
                    }
                    let g = elided(ui, &k.name, FontId::proportional(14.0), theme::text(), rect.width() - 72.0, 1, false);
                    ui.painter().galley(pos2(rect.left() + 64.0, rect.center().y - 9.0 - g.size().y / 2.0), g, theme::text());
                    ui.painter().text(pos2(rect.left() + 64.0, rect.center().y + 11.0), Align2::LEFT_CENTER, "로컬에 저장됨", FontId::proportional(12.0), theme::subtext());
                    if resp.clicked() {
                        let t = &mut self.tabs[self.active];
                        t.selected.clear();
                        t.selected.insert(k.path.clone());
                    }
                    if resp.double_clicked() {
                        actions.push(Action::Navigate(Location::Folder(k.path.clone())));
                    }
                    if resp.middle_clicked() {
                        actions.push(Action::OpenInOtherPane(Location::Folder(k.path.clone())));
                    }
                    if resp.secondary_clicked() {
                        let t = &mut self.tabs[self.active];
                        t.selected.clear();
                        t.selected.insert(k.path.clone());
                        actions.push(Action::ShellMenu(ShellRequest::for_paths(vec![k.path.clone()], false)));
                    }
                }
            });
            ui.add_space(20.0);
            section_title(ui, "장치 및 드라이브");
            self.drive_tiles(ui, actions);
        });
    }

    fn pc_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.tiles[self.active].clear();
        ScrollArea::vertical().id_salt("pc").auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(12.0);
            section_title(ui, "장치 및 드라이브");
            self.drive_tiles(ui, actions);
        });
    }

    /// The picked tile on 홈 / 내 PC (they have no list rows); None elsewhere.
    fn tile_pick(&self) -> Option<PathBuf> {
        let tab = &self.tabs[self.active];
        if matches!(tab.loc, Location::Folder(_)) {
            return None;
        }
        self.tiles[self.active].iter().map(|(p, _)| p).find(|p| tab.selected.contains(*p)).cloned()
    }

    /// Notes a tile of 홈 / 내 PC for the arrow keys, and brings it into view after a key move.
    fn tile_drawn(&mut self, path: &Path, rect: Rect, resp: &egui::Response) {
        self.tiles[self.active].push((path.to_path_buf(), rect));
        if !self.drawing_unfocused && self.tile_scroll.as_deref() == Some(path) {
            resp.scroll_to_me(None);
            self.tile_scroll = None;
        }
    }

    /// Moves the selection between the tiles: left / right go one along, up / down to the
    /// nearest tile in the row above or below, Home / End to the first or last.
    fn move_tile(&mut self, step: TileStep) {
        let tiles = &self.tiles[self.active];
        if tiles.is_empty() {
            return;
        }
        let tab = &self.tabs[self.active];
        let now = tiles.iter().position(|(p, _)| tab.selected.contains(p));
        let next = match (now, step) {
            (_, TileStep::First) => 0,
            (_, TileStep::Last) => tiles.len() - 1,
            // nothing picked yet: any key starts on the first tile
            (None, _) => 0,
            (Some(i), TileStep::Left) => i.saturating_sub(1),
            (Some(i), TileStep::Right) => (i + 1).min(tiles.len() - 1),
            (Some(i), TileStep::Up | TileStep::Down) => {
                let here = tiles[i].1.center();
                let up = step == TileStep::Up;
                let row = |r: &Rect| if up { here.y - r.center().y } else { r.center().y - here.y };
                // the nearest row that way, then the tile in it nearest across
                let nearest_row = tiles.iter().map(|(_, r)| row(r)).filter(|d| *d > 1.0).fold(f32::INFINITY, f32::min);
                tiles
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, r))| (row(r) - nearest_row).abs() < 1.0)
                    .min_by(|a, b| (a.1 .1.center().x - here.x).abs().total_cmp(&(b.1 .1.center().x - here.x).abs()))
                    .map(|(j, _)| j)
                    .unwrap_or(i)
            }
        };
        let path = tiles[next].0.clone();
        let tab = &mut self.tabs[self.active];
        tab.selected.clear();
        tab.selected.insert(path.clone());
        self.tile_scroll = Some(path);
    }

    fn drive_tiles(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let drives = self.drives.clone();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for d in &drives {
                let (rect, resp) = ui.allocate_exact_size(vec2(300.0, 76.0), Sense::click());
                self.tile_drawn(&d.root, rect, &resp);
                let sel = self.tabs[self.active].selected.contains(&d.root);
                tile_bg(ui, rect, sel, resp.hovered());
                let ir = Rect::from_center_size(pos2(rect.left() + 36.0, rect.center().y), vec2(48.0, 48.0));
                let ctx = ui.ctx().clone();
                let pic = self.pic(&ctx, &d.root.to_string_lossy(), false, 48.0, ThumbKind::Icon);
                if !paint_pic(ui.painter(), ir, pic, false) {
                    icons::drive(ui.painter(), ir);
                }
                let x = rect.left() + 72.0;
                ui.painter().text(pos2(x, rect.top() + 18.0), Align2::LEFT_CENTER, d.title(), FontId::proportional(14.0), theme::text());
                if d.total > 0 {
                    let bar = Rect::from_min_size(pos2(x, rect.top() + 34.0), vec2(200.0, 7.0));
                    ui.painter().rect_filled(bar, 1.0, theme::track());
                    let used = 1.0 - d.free as f64 / d.total as f64;
                    let color = if used * 100.0 >= DRIVE_RED_PERCENT {
                        Color32::from_rgb(218, 38, 38)
                    } else {
                        Color32::from_rgb(38, 160, 218)
                    };
                    let mut fill = bar;
                    fill.set_width(bar.width() * used as f32);
                    ui.painter().rect_filled(fill, 1.0, color);
                    ui.painter().text(
                        pos2(x, rect.top() + 56.0),
                        Align2::LEFT_CENTER,
                        format!("{} 중 {} 사용 가능", fsops::format_bytes(d.total), fsops::format_bytes(d.free)),
                        FontId::proportional(12.0),
                        theme::subtext(),
                    );
                }
                if resp.clicked() {
                    let t = &mut self.tabs[self.active];
                    t.selected.clear();
                    t.selected.insert(d.root.clone());
                }
                if resp.double_clicked() {
                    actions.push(Action::Navigate(Location::Folder(d.root.clone())));
                }
                if resp.middle_clicked() {
                    actions.push(Action::OpenInOtherPane(Location::Folder(d.root.clone())));
                }
                if resp.secondary_clicked() {
                    let t = &mut self.tabs[self.active];
                    t.selected.clear();
                    t.selected.insert(d.root.clone());
                    actions.push(Action::ShellMenu(ShellRequest::for_paths(vec![d.root.clone()], false)));
                }
            }
        });
    }

    fn details_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let searching = self.tabs[self.active].searching();
        // the size right after the name, at the person's request
        let mut cols: Vec<(SortKey, &str, usize)> = vec![
            (SortKey::Name, "이름", 0),
            (SortKey::Size, "크기", 3),
            (SortKey::Modified, "수정한 날짜", 1),
            (SortKey::Type, "유형", 2),
        ];
        if searching {
            cols.insert(2, (SortKey::Location, "위치", 4));
        }
        // header: this pane's own column widths and sort
        let col_w = self.pane_col_w();
        let (sort_key, sort_asc) = pane_sort(&self.settings, self.active);
        let header_h = 32.0;
        let (hrect, _) = ui.allocate_exact_size(vec2(ui.available_width(), header_h), Sense::hover());
        let mut x = hrect.left() + 8.0;
        let mut col_x = Vec::new();
        for (key, label, wi) in &cols {
            let w = col_w[*wi];
            let r = Rect::from_min_size(pos2(x, hrect.top()), vec2(w, header_h));
            col_x.push((x, w, *key));
            let resp = ui.interact(r, Id::new(("hdr", *wi, self.active)), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, 0.0, theme::hover());
            }
            ui.painter().with_clip_rect(r).text(
                pos2(r.left() + 8.0, r.center().y),
                Align2::LEFT_CENTER,
                *label,
                FontId::proportional(12.5),
                theme::subtext(),
            );
            if sort_key == *key {
                let c = pos2(r.center().x, r.top() + 5.0);
                icons::chevron(ui.painter(), c, true, theme::subtext());
                if sort_asc {
                    // a small up-pointing mark
                    ui.painter().rect_filled(Rect::from_center_size(c, vec2(9.0, 5.0)), 0.0, if resp.hovered() { theme::hover() } else { theme::surface() });
                    ui.painter().line_segment([pos2(c.x - 4.0, c.y + 2.0), pos2(c.x, c.y - 2.0)], Stroke::new(1.3_f32, theme::subtext()));
                    ui.painter().line_segment([pos2(c.x, c.y - 2.0), pos2(c.x + 4.0, c.y + 2.0)], Stroke::new(1.3_f32, theme::subtext()));
                }
            }
            if resp.clicked() {
                actions.push(Action::SetSort(*key));
            }
            // resize handle
            let handle = Rect::from_center_size(pos2(r.right(), r.center().y), vec2(8.0, header_h));
            let hr = ui.interact(handle, Id::new(("hdr_resize", *wi, self.active)), Sense::drag());
            ui.painter().line_segment(
                [pos2(r.right(), r.top() + 6.0), pos2(r.right(), r.bottom() - 6.0)],
                Stroke::new(1.0_f32, if hr.hovered() || hr.dragged() { theme::subtext() } else { theme::border() }),
            );
            if hr.hovered() || hr.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if hr.dragged() {
                let nw = (col_w[*wi] + hr.drag_delta().x).clamp(50.0, 900.0);
                self.pane_col_w_mut()[*wi] = nw;
            }
            x += w;
        }
        let total_w = x - hrect.left();
        let row_h = self.settings.row_height();

        self.list_area(ui, actions, |app, ui, idx, e, rect, actions| {
            let painter = ui.painter().with_clip_rect(rect);
            let color = app.entry_color(e);
            for (cx, w, key) in &col_x {
                let cell = Rect::from_min_size(pos2(*cx, rect.top()), vec2(*w - 4.0, rect.height()));
                match key {
                    SortKey::Name => {
                        let ir = Rect::from_center_size(pos2(cell.left() + 16.0, cell.center().y), vec2(18.0, 18.0));
                        let ctx = ui.ctx().clone();
                        let pic = app.entry_pic(&ctx, e, 18.0, ThumbKind::Icon);
                        if !paint_pic(&painter, ir, pic, color.a() < 255) {
                            draw_entry_icon(&painter, ir, e, color.a() < 255);
                        }
                        if app.is_renaming(&e.path) {
                            let rr = Rect::from_min_max(pos2(cell.left() + 30.0, cell.top() + 2.0), pos2(cell.right(), cell.bottom() - 2.0));
                            app.rename_box(ui, rr, actions);
                        } else {
                            let font = FontId::proportional(app.settings.font_size());
                            let g = elided(ui, &display_name(e, app.settings.show_ext), font, color, cell.width() - 36.0, 1, false);
                            painter.galley(pos2(cell.left() + 32.0, cell.center().y - g.size().y / 2.0), g, color);
                        }
                    }
                    _ => {
                        let text = match key {
                            SortKey::Modified => fsops::format_time(e.modified),
                            SortKey::Type => fsops::type_name(e),
                            SortKey::Size => {
                                if e.is_dir {
                                    String::new()
                                } else {
                                    fsops::format_kb(e.size)
                                }
                            }
                            SortKey::Location => e.location.clone().unwrap_or_default(),
                            SortKey::Name => unreachable!(),
                        };
                        let sub = if color.a() < 255 { color } else { theme::subtext() };
                        let right = *key == SortKey::Size;
                        let font = FontId::proportional(app.settings.font_size() - 0.5);
                        let g = elided(ui, &text, font, sub, cell.width() - 16.0, 1, false);
                        let px = if right { cell.right() - 8.0 - g.size().x } else { cell.left() + 8.0 };
                        painter.galley(pos2(px, cell.center().y - g.size().y / 2.0), g, sub);
                    }
                }
            }
            let _ = idx;
        }, row_h, total_w);
    }

    fn grid_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let view = self.settings.view;
        let font = self.settings.font_size();
        let more = (font - 13.0).max(0.0);
        let (cell, icon) = match view {
            ViewMode::Large => (vec2(150.0, 160.0 + more * 3.0), 96.0),
            ViewMode::Medium => (vec2(104.0, 116.0 + more * 3.0), 52.0),
            _ => (vec2(260.0 + more * 12.0, self.settings.row_height() - 4.0), 18.0),
        };
        ui.add_space(6.0);
        let avail = ui.available_width() - 16.0;
        let per_row = ((avail / cell.x).floor() as usize).max(1);
        self.tabs[self.active].per_row = per_row;
        self.grid_area(ui, actions, cell, per_row, |app, ui, e, rect, actions| {
            let color = app.entry_color(e);
            let faded = color.a() < 255;
            if view == ViewMode::List {
                let ir = Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), vec2(icon, icon));
                let ctx = ui.ctx().clone();
                let pic = app.entry_pic(&ctx, e, icon, ThumbKind::Icon);
                if !paint_pic(ui.painter(), ir, pic, faded) {
                    draw_entry_icon(ui.painter(), ir, e, faded);
                }
                if app.is_renaming(&e.path) {
                    let rr = Rect::from_min_max(pos2(rect.left() + 30.0, rect.top() + 2.0), pos2(rect.right() - 4.0, rect.bottom() - 2.0));
                    app.rename_box(ui, rr, actions);
                } else {
                    let g = elided(ui, &display_name(e, app.settings.show_ext), FontId::proportional(font), color, rect.width() - 40.0, 1, false);
                    ui.painter().galley(pos2(rect.left() + 32.0, rect.center().y - g.size().y / 2.0), g, color);
                }
                return;
            }
            let ir = Rect::from_center_size(pos2(rect.center().x, rect.top() + 8.0 + icon / 2.0), vec2(icon, icon));
            // thumbnails (photos, videos, PDF, Office...) or the icon, from Windows
            let ctx = ui.ctx().clone();
            let pic = app.entry_pic(&ctx, e, icon, ThumbKind::Thumb);
            if !paint_pic(ui.painter(), ir, pic, faded) {
                draw_entry_icon(ui.painter(), ir, e, faded);
            }
            let text_top = ir.bottom() + 6.0;
            if app.is_renaming(&e.path) {
                let rr = Rect::from_min_max(pos2(rect.left() + 4.0, text_top), pos2(rect.right() - 4.0, text_top + 24.0));
                app.rename_box(ui, rr, actions);
            } else {
                let g = elided(ui, &display_name(e, app.settings.show_ext), FontId::proportional(font - 0.5), color, rect.width() - 10.0, 2, true);
                ui.painter().galley(pos2(rect.center().x, text_top), g, color);
            }
        });
    }

    /// The column widths of the pane being drawn (the right one has its own once it changes).
    fn pane_col_w(&self) -> [f32; 5] {
        match (self.active, self.settings.right_col_w) {
            (1, Some(own)) => own,
            _ => self.settings.col_w,
        }
    }

    fn pane_col_w_mut(&mut self) -> &mut [f32; 5] {
        if self.active == 1 {
            let left = self.settings.col_w;
            self.settings.right_col_w.get_or_insert(left)
        } else {
            // the right pane keeps its widths instead of following the left one
            let left = self.settings.col_w;
            self.settings.right_col_w.get_or_insert(left);
            &mut self.settings.col_w
        }
    }

    fn entry_color(&self, e: &Entry) -> Color32 {
        let cut = self.outbox.now.cut && self.outbox.now.items().contains(&e.path);
        if e.hidden || cut {
            theme::faded()
        } else {
            theme::text()
        }
    }

    fn is_renaming(&self, p: &Path) -> bool {
        // the name is edited in the pane with the focus only, even when both show the folder
        !self.drawing_unfocused && self.rename.as_ref().map(|r| r.path == p).unwrap_or(false)
    }

    fn rename_box(&mut self, ui: &mut Ui, rect: Rect, actions: &mut Vec<Action>) {
        let Some(r) = self.rename.as_mut() else { return };
        let id = Id::new("rename_box");
        ui.painter().rect_filled(rect, 2.0, theme::surface());
        let te = TextEdit::singleline(&mut r.text)
            .id(id)
            .margin(Margin::symmetric(4, 2))
            .font(FontId::proportional(13.0));
        let resp = ui.put(rect, te);
        if r.init {
            resp.request_focus();
            if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
                let n = if r.path.is_dir() || !self.settings.show_ext {
                    r.text.chars().count()
                } else {
                    split_stem(&r.text).0.chars().count()
                };
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(n),
                )));
                state.store(ui.ctx(), id);
            }
            r.init = false;
        } else if resp.lost_focus() {
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                actions.push(Action::CancelRename);
            } else {
                actions.push(Action::CommitRename);
            }
        }
    }

    /// Shared row list (details view): background clicks, selection, menus, drag and drop.
    #[allow(clippy::type_complexity)]
    fn list_area(
        &mut self,
        ui: &mut Ui,
        actions: &mut Vec<Action>,
        mut draw: impl FnMut(&mut App, &mut Ui, usize, &Entry, Rect, &mut Vec<Action>),
        row_h: f32,
        min_w: f32,
    ) {
        let n = self.tabs[self.active].visible.len();
        self.tabs[self.active].per_row = 1;
        self.tabs[self.active].row_h = row_h;
        let area = ui.available_rect_before_wrap();
        let bg = ui.interact(area, Id::new(("list_bg", self.active)), Sense::click());
        self.background_input(&bg, actions);
        if n == 0 {
            self.empty_note(ui, area);
            return;
        }
        let scroll = self.scroll_target(row_h, 1);
        let mut sa = ScrollArea::vertical().id_salt(("list", self.active)).auto_shrink([false, false]);
        if let Some(y) = scroll {
            sa = sa.vertical_scroll_offset(y);
        }
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let out = sa.show_rows(ui, row_h, n, |ui, range| {
            for idx in range {
                let e = self.tabs[self.active].visible[idx].clone();
                let w = ui.available_width().max(min_w);
                let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click_and_drag());
                let row = Rect::from_min_max(pos2(rect.left() + 4.0, rect.top() + 1.0), pos2(rect.right() - 4.0, rect.bottom() - 1.0));
                self.row_background(ui, row, &e, &resp);
                draw(self, ui, idx, &e, rect, actions);
                self.mark_badge(ui, row, &e);
                self.item_input(ui, idx, &e, &resp, row, actions);
            }
        });
        self.tabs[self.active].last_scroll = (out.state.offset.y, out.inner_rect.height());
    }

    fn grid_area(
        &mut self,
        ui: &mut Ui,
        actions: &mut Vec<Action>,
        cell: Vec2,
        per_row: usize,
        mut draw: impl FnMut(&mut App, &mut Ui, &Entry, Rect, &mut Vec<Action>),
    ) {
        let n = self.tabs[self.active].visible.len();
        let area = ui.available_rect_before_wrap();
        let bg = ui.interact(area, Id::new(("list_bg", self.active)), Sense::click());
        self.background_input(&bg, actions);
        if n == 0 {
            self.empty_note(ui, area);
            return;
        }
        let rows = n.div_ceil(per_row);
        self.tabs[self.active].row_h = cell.y;
        let scroll = self.scroll_target(cell.y, per_row);
        let mut sa = ScrollArea::vertical().id_salt(("grid", self.active)).auto_shrink([false, false]);
        if let Some(y) = scroll {
            sa = sa.vertical_scroll_offset(y);
        }
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let out = sa.show_rows(ui, cell.y, rows, |ui, range| {
            for r in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    ui.add_space(8.0);
                    for c in 0..per_row {
                        let idx = r * per_row + c;
                        if idx >= n {
                            break;
                        }
                        let e = self.tabs[self.active].visible[idx].clone();
                        let (rect, resp) = ui.allocate_exact_size(cell, Sense::click_and_drag());
                        let inner = rect.shrink(2.0);
                        self.row_background(ui, inner, &e, &resp);
                        draw(self, ui, &e, inner, actions);
                        self.mark_badge(ui, inner, &e);
                        self.item_input(ui, idx, &e, &resp, inner, actions);
                    }
                });
            }
        });
        self.tabs[self.active].last_scroll = (out.state.offset.y, out.inner_rect.height());
    }

    fn scroll_target(&mut self, row_h: f32, per_row: usize) -> Option<f32> {
        let tab = &mut self.tabs[self.active];
        let i = tab.scroll_to.take()?;
        let row = (i / per_row.max(1)) as f32;
        let top = row * row_h;
        let bottom = top + row_h;
        let (off, h) = tab.last_scroll;
        if i == 0 && tab.focus.is_none() {
            return Some(0.0);
        }
        if top < off {
            Some(top)
        } else if h > 0.0 && bottom > off + h {
            Some(bottom - h)
        } else {
            None
        }
    }

    fn empty_note(&self, ui: &mut Ui, area: Rect) {
        let tab = &self.tabs[self.active];
        let text = match &tab.search {
            Some(j) if !j.done => "검색 중...",
            Some(_) => "검색 결과와 일치하는 항목이 없습니다.",
            None if tab.loading.is_some() && matches!(&tab.loc, Location::Folder(p) if remote::is_remote(p)) => "원격 서버에서 읽는 중...",
            None if tab.loading.is_some() && matches!(&tab.loc, Location::Folder(p) if is_network(p)) => "네트워크에서 읽는 중...",
            None if tab.loading.is_some() => "압축파일을 읽는 중...",
            #[cfg(windows)]
            None if matches!(&tab.loc, Location::Folder(p) if crate::network::is_server(p)) => "이 컴퓨터가 공유한 폴더가 없습니다.",
            None => "이 폴더는 비어 있습니다.",
        };
        ui.painter().text(
            pos2(area.center().x, area.top() + 60.0),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(13.0),
            theme::subtext(),
        );
    }

    fn row_background(&self, ui: &Ui, rect: Rect, e: &Entry, resp: &egui::Response) {
        let selected = self.tabs[self.active].selected.contains(&e.path);
        let drop = self.dragging.is_some() && self.drop_target.as_ref() == Some(&e.path);
        if selected && !drop && self.drawing_unfocused {
            // a selection in the pane without the focus is grey, as in an inactive window
            ui.painter().rect_filled(rect, 4.0, theme::wash(22));
        } else if selected || drop {
            ui.painter().rect_filled(rect, 4.0, theme::sel_fill());
            ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.0_f32, theme::sel_stroke()), egui::StrokeKind::Inside);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 4.0, theme::hover());
        }
        let tab = &self.tabs[self.active];
        // the cursor shows in the pane with the focus
        if !self.drawing_unfocused && tab.focus.and_then(|f| tab.visible.get(f)).is_some_and(|x| x.path == e.path) {
            // with a Space selection the cursor must show on selected items too
            let cursor = if tab.marking() {
                Some(Stroke::new(1.5_f32, theme::accent()))
            } else if !selected {
                Some(Stroke::new(1.0_f32, theme::sel_stroke()))
            } else {
                None
            };
            if let Some(stroke) = cursor {
                ui.painter().rect_stroke(rect, 4.0, stroke, egui::StrokeKind::Inside);
            }
        }
    }

    /// The tick on items picked with Space.
    fn mark_badge(&self, ui: &Ui, rect: Rect, e: &Entry) {
        let tab = &self.tabs[self.active];
        if !tab.marking() || !tab.selected.contains(&e.path) {
            return;
        }
        // on the icon's corner in rows, in the top corner of a tile
        let c = if rect.height() > 40.0 {
            pos2(rect.left() + 12.0, rect.top() + 12.0)
        } else {
            pos2(rect.left() + 10.0, rect.center().y + 5.0)
        };
        let p = ui.painter();
        p.circle_filled(c, 6.0, theme::accent());
        let white = Stroke::new(1.4_f32, theme::on_accent());
        p.line_segment([c + vec2(-2.8, 0.0), c + vec2(-0.8, 2.1)], white);
        p.line_segment([c + vec2(-0.8, 2.1), c + vec2(2.8, -2.1)], white);
    }

    fn item_input(&mut self, ui: &Ui, idx: usize, e: &Entry, resp: &egui::Response, rect: Rect, actions: &mut Vec<Action>) {
        let mods = ui.input(|i| i.modifiers);
        if resp.clicked() {
            if self.rename.is_some() && !self.is_renaming(&e.path) {
                actions.push(Action::CommitRename);
            }
            self.tabs[self.active].click(idx, mods);
        }
        if resp.double_clicked() {
            actions.push(Action::Open(e.path.clone(), e.is_dir));
        }
        if resp.middle_clicked() && opens_here(&e.path, e.is_dir) {
            actions.push(Action::OpenInOtherPane(Location::Folder(e.path.clone())));
        }
        if resp.secondary_clicked() && !self.tabs[self.active].selected.contains(&e.path) {
            self.tabs[self.active].select_only(idx);
        }
        // drag and drop onto folders
        if resp.drag_started() {
            let tab = &mut self.tabs[self.active];
            if !tab.selected.contains(&e.path) {
                tab.select_only(idx);
            }
            self.dragging = Some(tab.selected_paths());
        }
        if let Some(drag) = &self.dragging {
            let takes = !drag.contains(&e.path)
                && ui.rect_contains_pointer(rect)
                && (e.is_dir || (archive::is_archive_name(&e.path) && !archive::inside(&e.path) && archive::can_add(&e.path)));
            if takes {
                self.drop_target = Some(e.path.clone());
            }
        }
        if resp.secondary_clicked() {
            // the clicked item plus the other selected items in the same folder
            let tab = &self.tabs[self.active];
            let parent = e.path.parent().map(|p| p.to_path_buf());
            let mut paths: Vec<PathBuf> = tab
                .selected_paths()
                .into_iter()
                .filter(|p| p.parent().map(|x| x.to_path_buf()) == parent)
                .collect();
            if !paths.contains(&e.path) {
                paths = vec![e.path.clone()];
            }
            actions.push(Action::ShellMenu(ShellRequest::for_paths(paths, false)));
        }
    }
    fn background_input(&mut self, bg: &egui::Response, actions: &mut Vec<Action>) {
        if bg.clicked() {
            if self.rename.is_some() {
                actions.push(Action::CommitRename);
            }
            self.tabs[self.active].deselect();
        }
        if bg.secondary_clicked() {
            self.tabs[self.active].deselect();
        }
        let dir = self.current_dir();
        let in_archive = dir.as_deref().is_some_and(archive::browsable);
        let can_paste = !self.outbox.now.is_empty() && (!in_archive || dir.as_deref().is_some_and(archive::can_add));
        let view = self.settings.view;
        let key = pane_sort(&self.settings, self.active).0;
        bg.context_menu(|ui| {
            ui.menu_button("보기", |ui| {
                for (m, label) in [
                    (ViewMode::Large, "큰 아이콘"),
                    (ViewMode::Medium, "보통 아이콘"),
                    (ViewMode::List, "목록"),
                    (ViewMode::Details, "자세히"),
                ] {
                    if ui.radio(view == m, label).clicked() {
                        actions.push(Action::SetView(m));
                        ui.close_menu();
                    }
                }
            });
            ui.menu_button("정렬 기준", |ui| {
                for (k, label) in [
                    (SortKey::Name, "이름"),
                    (SortKey::Modified, "수정한 날짜"),
                    (SortKey::Type, "유형"),
                    (SortKey::Size, "크기"),
                ] {
                    if ui.radio(key == k, label).clicked() {
                        actions.push(Action::SetSort(k));
                        ui.close_menu();
                    }
                }
            });
            if ui.button("새로 고침").clicked() {
                actions.push(Action::Refresh);
                ui.close_menu();
            }
            ui.separator();
            if ui.add_enabled(can_paste, egui::Button::new("붙여넣기    Ctrl+V")).clicked() {
                actions.push(Action::Paste);
                ui.close_menu();
            }
            ui.add_enabled_ui(!in_archive, |ui| {
                ui.menu_button("새로 만들기", |ui| {
                    if ui.button("폴더").clicked() {
                        actions.push(Action::NewFolder);
                        ui.close_menu();
                    }
                    if ui.button("텍스트 문서").clicked() {
                        actions.push(Action::NewTextFile);
                        ui.close_menu();
                    }
                });
            });
            ui.separator();
            if ui.button("터미널에서 열기").clicked() {
                actions.push(Action::OpenTerminal);
                ui.close_menu();
            }
            if ui.button("속성").clicked() {
                actions.push(Action::Properties(self.current_dir()));
                ui.close_menu();
            }
        });
    }

    /// The details pane (Alt+Shift+P): Windows' large thumbnail and the item's properties.
    fn details_pane(&mut self, ui: &mut Ui) {
        let (sel, files): (Vec<PathBuf>, Vec<Entry>) = {
            let tab = &self.tabs[self.active];
            let files = tab.visible.iter().filter(|e| tab.selected.contains(&e.path)).cloned().collect();
            (tab.selected_paths(), files)
        };
        let ctx = ui.ctx().clone();
        ui.add_space(12.0);
        if sel.len() == 1 {
            let Some(e) = files.first().cloned() else { return };
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 170.0), Sense::hover());
            let ir = Rect::from_center_size(rect.center(), vec2(rect.width().min(220.0), 160.0));
            let pic = self.entry_pic(&ctx, &e, 160.0, ThumbKind::Thumb);
            if !paint_pic(ui.painter(), ir, pic, false) {
                draw_entry_icon(ui.painter(), Rect::from_center_size(ir.center(), vec2(120.0, 120.0)), &e, false);
            }
            ui.add_space(8.0);
            ui.label(RichText::new(&e.name).size(15.0).strong().color(theme::text()));
            ui.label(RichText::new(fsops::type_name(&e)).color(theme::subtext()));
            ui.add_space(10.0);
            ui.label(RichText::new("속성").strong().color(theme::text()));
            egui::Grid::new("props").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
                if !e.is_dir {
                    ui.label(RichText::new("크기").color(theme::subtext()));
                    ui.label(format!("{} ({}바이트)", fsops::format_bytes(e.size), e.size));
                    ui.end_row();
                }
                ui.label(RichText::new("수정한 날짜").color(theme::subtext()));
                ui.label(fsops::format_time(e.modified));
                ui.end_row();
                ui.label(RichText::new("만든 날짜").color(theme::subtext()));
                ui.label(fsops::format_time(e.created));
                ui.end_row();
                ui.label(RichText::new("위치").color(theme::subtext()));
                ui.label(e.path.parent().map(|p| p.display().to_string()).unwrap_or_default());
                ui.end_row();
            });
        } else if sel.len() > 1 {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 150.0), Sense::hover());
            for (i, off) in [(0usize, -12.0), (1, 0.0), (2, 12.0)] {
                if let Some(e) = files.get(i) {
                    let ir = Rect::from_center_size(rect.center() + vec2(off, off), vec2(96.0, 96.0));
                    let pic = self.entry_pic(&ctx, e, 96.0, ThumbKind::Thumb);
                    if !paint_pic(ui.painter(), ir, pic, false) {
                        draw_entry_icon(ui.painter(), ir, e, false);
                    }
                }
            }
            ui.label(RichText::new(format!("{}개 항목 선택함", sel.len())).size(15.0).strong());
            let size: u64 = files.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
            if files.iter().any(|e| !e.is_dir) {
                ui.label(RichText::new(format!("파일 크기 합계: {}", fsops::format_bytes(size))).color(theme::subtext()));
            }
        } else {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(G_INFO).font(icon_font(28.0)).color(theme::subtext()));
                ui.add_space(6.0);
                ui.label(RichText::new("세부 정보를 보려면 파일을 선택하세요.").color(theme::subtext()));
            });
        }
    }

    /// The preview pane (Alt+P): the file type's own Windows preview handler draws into a
    /// child window placed over this area, as in File Explorer.
    fn preview_pane(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, Sense::hover());
        let sel = self.tabs[self.active].selected_paths();
        // nothing is unpacked just to preview it
        let packed = sel.len() == 1 && archive::inside(&sel[0]);
        let path = if sel.len() == 1 && !packed && sel[0].is_file() { Some(sel[0].clone()) } else { None };
        let ppp = ui.ctx().pixels_per_point();
        let inner = area.shrink(4.0);
        let px = (
            (inner.left() * ppp).round() as i32,
            (inner.top() * ppp).round() as i32,
            (inner.width() * ppp).round() as i32,
            (inner.height() * ppp).round() as i32,
        );
        // egui pop-ups and dialogs would be hidden under the preview window
        // button and right-click menus aren't "popups" to egui: they are foreground layers
        let menu_open = ui.ctx().memory(|m| {
            m.any_popup_open() || m.areas().visible_layer_ids().iter().any(|l| l.order == egui::Order::Foreground)
        });
        let covered = self.dialog.is_some() || self.palette.is_some() || self.goto.is_some() || self.settings_window.is_some() || self.asking.is_some() || menu_open;
        if covered {
            // look again soon, so the preview comes back as soon as the menu closes
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        if self.previewer.is_none() && self.hwnd != 0 {
            self.previewer = crate::preview::Previewer::new(self.hwnd);
        }
        let state = match &mut self.previewer {
            Some(p) => p.show(path.as_deref(), px, covered),
            None => crate::preview::State::Unavailable,
        };
        // no preview handler: like File Explorer, show Windows' large thumbnail (pictures, videos...)
        if let (crate::preview::State::Unavailable, Some(p)) = (state, &path) {
            let name = p.to_string_lossy().to_string();
            let side = inner.width().min(inner.height()).min(256.0 / ppp * 2.0);
            let pic = self.pic(ui.ctx(), &name, true, side, ThumbKind::ThumbOnly);
            let fit = Rect::from_center_size(inner.center(), vec2(inner.width() - 24.0, inner.height() - 24.0));
            if paint_pic(ui.painter(), fit, pic, false) {
                return;
            }
            if !self.thumbs.failed(&name, side * ppp, ThumbKind::ThumbOnly) {
                return; // still loading
            }
        }
        let text = match state {
            crate::preview::State::Showing => return,
            crate::preview::State::Empty => {
                if packed {
                    "압축파일 안의 파일은 미리 볼 수 없습니다."
                } else if sel.len() > 1 {
                    "여러 항목이 선택되어 있습니다."
                } else {
                    "미리 볼 파일을 선택하세요."
                }
            }
            crate::preview::State::Unavailable => "미리 볼 수 없습니다.",
        };
        ui.painter().text(area.center(), Align2::CENTER_CENTER, text, FontId::proportional(13.0), theme::subtext());
    }
    fn status_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let now = ui.input(|i| i.time);
        ui.horizontal(|ui| {
            let tab = &self.tabs[self.active];
            let n = match &tab.loc {
                Location::Folder(_) => tab.visible.len(),
                Location::Home => self.known.len() + self.drives.len(),
                Location::ThisPc => self.drives.len(),
            };
            let mut text = format!("{}개 항목", n);
            if let Some(job) = &tab.search {
                if !job.done {
                    text.push_str("   검색 중...");
                } else if job.results.len() >= fsops::SEARCH_LIMIT {
                    text.push_str(&format!("   (처음 {}개 결과만 표시)", fsops::SEARCH_LIMIT));
                }
            }
            let k = tab.selected.len();
            if k > 0 {
                text.push_str(&format!("   {}개 항목 선택함", k));
                let files: Vec<&Entry> = tab.visible.iter().filter(|e| tab.selected.contains(&e.path)).collect();
                if !files.is_empty() && files.iter().all(|e| !e.is_dir) {
                    let size: u64 = files.iter().map(|e| e.size).sum();
                    text.push_str(&format!(" {}", fsops::format_bytes(size)));
                }
            }
            if self.outbox.is_preparing() {
                text.push_str("   다른 프로그램에 붙여넣을 파일 준비 중...");
            }
            ui.label(RichText::new(text).size(12.5).color(theme::text()));
            if let Some((note, t)) = &self.status_note {
                if now - t < 4.0 {
                    ui.add_space(16.0);
                    ui.label(RichText::new(note).size(12.5).color(theme::accent()));
                }
            }
            if !self.remote_ops.is_empty() {
                self.remote_status(ui);
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let large = matches!(self.settings.view, ViewMode::Large | ViewMode::Medium);
                if view_toggle(ui, true, large, "큰 아이콘").clicked() {
                    actions.push(Action::SetView(ViewMode::Large));
                }
                if view_toggle(ui, false, self.settings.view == ViewMode::Details, "자세히").clicked() {
                    actions.push(Action::SetView(ViewMode::Details));
                }
            });
        });
    }

    fn dialogs(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let command_rows: Vec<(&str, &str, String)> = if matches!(self.dialog, Some(Dialog::Commands)) {
            crate::commands::COMMANDS
                .iter()
                .map(|c| (c.id, c.title, self.keymap.shortcuts_for(c.id).join(", ")))
                .collect()
        } else {
            Vec::new()
        };
        let Some(d) = &mut self.dialog else { return };
        let mut open = true;
        let title = match d {
            Dialog::ConfirmExt(..) => "이름 바꾸기",
            Dialog::DeleteRemote(_) => "원격 사이트에서 삭제",
            Dialog::DeletePacked(_) => "압축파일에서 삭제",
            Dialog::Message(_) => "Ezplorer",
            Dialog::Rename(..) => "이름 바꾸기",
            Dialog::NewFolder(..) => "새 폴더",
            Dialog::Commands => "단축키 목록",
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_min_width(340.0);
                match d {
                    Dialog::ConfirmExt(path, new_name) => {
                        ui.label("확장명을 변경하면 파일을 사용하지 못하게 될 수도 있습니다.");
                        ui.label("변경하시겠습니까?");
                        ui.add_space(10.0);
                        ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("  아니요  ").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                                actions.push(Action::CloseDialog);
                            }
                            if ui.button("  예  ").clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                                actions.push(Action::RenameConfirmed(path.clone(), new_name.clone()));
                            }
                        });
                    }
                    Dialog::DeleteRemote(items) => {
                        let what = match items.as_slice() {
                            [one] => format!("'{}'을(를)", one.to_string_lossy().replace('\\', "/").rsplit('/').next().unwrap_or_default()),
                            _ => format!("{}개 항목을", items.len()),
                        };
                        ui.label(format!("{} 완전히 삭제하시겠습니까?", what));
                        ui.label(RichText::new("원격 사이트에는 휴지통이 없어 되돌릴 수 없습니다. 폴더는 안의 내용까지 지워집니다.").color(theme::danger()));
                        ui.add_space(10.0);
                        ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("  아니요  ").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                                actions.push(Action::CloseDialog);
                            } else if ui.button("  예  ").clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                                actions.push(Action::DeleteRemoteConfirmed(items.clone()));
                            }
                        });
                    }
                    Dialog::DeletePacked(items) => {
                        let what = match items.as_slice() {
                            [one] => format!("'{}'을(를)", one.to_string_lossy().rsplit('\\').next().unwrap_or_default()),
                            _ => format!("{}개 항목을", items.len()),
                        };
                        ui.label(format!("{} 완전히 삭제하시겠습니까?", what));
                        ui.label(RichText::new("압축파일에는 휴지통이 없어 되돌릴 수 없습니다.").color(theme::danger()));
                        ui.add_space(10.0);
                        ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("  아니요  ").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                                actions.push(Action::CloseDialog);
                            } else if ui.button("  예  ").clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                                actions.push(Action::DeletePackedConfirmed(items.clone()));
                            }
                        });
                    }
                    Dialog::Message(m) => {
                        ui.label(m.as_str());
                        ui.add_space(10.0);
                        ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("  확인  ").clicked()
                                || ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Escape))
                            {
                                actions.push(Action::CloseDialog);
                            }
                        });
                    }
                    Dialog::Commands => {
                        ui.label(RichText::new("단축키는 설정(Ctrl+,)의 '단축키'나 설정 파일에서 바꿀 수 있어요. 저장하면 바로 적용돼요.").color(theme::subtext()));
                        ui.label(
                            RichText::new("예: [ { \"keys\": [\"Ctrl+K\"], \"command\": \"new_folder\" } ]")
                                .monospace()
                                .color(theme::subtext()),
                        );
                        ui.add_space(6.0);
                        ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                            egui::Grid::new("commands").num_columns(3).striped(true).spacing(vec2(16.0, 4.0)).show(ui, |ui| {
                                ui.label(RichText::new("명령").strong());
                                ui.label(RichText::new("하는 일").strong());
                                ui.label(RichText::new("단축키").strong());
                                ui.end_row();
                                for (id, title, keys) in &command_rows {
                                    ui.label(RichText::new(*id).monospace());
                                    ui.label(*title);
                                    ui.label(keys.as_str());
                                    ui.end_row();
                                }
                            });
                        });
                        ui.add_space(8.0);
                        ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("  닫기  ").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                                actions.push(Action::CloseDialog);
                            }
                            if ui.button("  설정 파일 열기  ").clicked() {
                                actions.push(Action::CloseDialog);
                                actions.push(Action::OpenKeyBindings);
                            }
                        });
                    }
                    Dialog::Rename(path, text, first) => {
                        ui.label("새 이름:");
                        let id = Id::new("rename_dialog");
                        let r = ui.add(TextEdit::singleline(text).id(id).desired_width(320.0));
                        if *first {
                            r.request_focus();
                            *first = false;
                        }
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        ui.add_space(10.0);
                        ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("  취소  ").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                                actions.push(Action::CloseDialog);
                            }
                            if ui.button("  확인  ").clicked() || enter {
                                actions.push(Action::RenameTo(path.clone(), text.clone()));
                            }
                        });
                    }
                    Dialog::NewFolder(text, first) => {
                        ui.label("새 폴더 이름:");
                        let id = Id::new("new_folder_dialog");
                        let r = ui.add(TextEdit::singleline(text).id(id).hint_text("새 폴더").desired_width(320.0));
                        if *first {
                            r.request_focus();
                            *first = false;
                        }
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        ui.add_space(10.0);
                        ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("  취소  ").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                                actions.push(Action::CloseDialog);
                            }
                            let ok = ui.add_enabled(!text.trim().is_empty(), egui::Button::new("  만들기  "));
                            if ok.clicked() || (enter && !text.trim().is_empty()) {
                                actions.push(Action::NewFolderNamed(text.clone()));
                            }
                        });
                    }
                }
            });
        if !open {
            actions.push(Action::CloseDialog);
        }
    }

    /// "There's already a file of that name" in a ZIP.
    fn question_box(&mut self, ctx: &Context) {
        let Some((question, all)) = &mut self.asking else { return };
        let mut choice = None;
        let frame = Frame::popup(&ctx.style()).inner_margin(Margin::same(18));
        egui::Modal::new(Id::new("zip_question")).frame(frame).show(ctx, |ui| {
            ui.set_width(430.0);
            // edges, so the choices read as buttons and the box as a box
            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0_f32, theme::border());
            ui.visuals_mut().widgets.inactive.bg_fill = theme::surface();
            ui.visuals_mut().widgets.inactive.weak_bg_fill = theme::bar();
            ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1.0_f32, theme::accent());
            ui.label(RichText::new("파일 바꾸기 또는 건너뛰기").size(17.0).color(theme::text()));
            ui.add_space(8.0);
            ui.label(format!("'{}'에 같은 이름의 파일이 이미 있습니다.", question.archive));
            ui.label(RichText::new(&question.name).color(theme::accent()));
            ui.add_space(10.0);
            for (what, label) in [
                (Choice::Replace, "대상 파일 바꾸기"),
                (Choice::Skip, "이 파일 건너뛰기"),
                (Choice::KeepBoth, "두 파일 모두 유지"),
            ] {
                if ui.add(egui::Button::new(label).min_size(vec2(ui.available_width(), 34.0))).clicked() {
                    choice = Some(what);
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.checkbox(all, "나머지에도 똑같이 적용");
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("  취소  ").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                });
            });
        });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            choice = Some(Choice::Cancel);
        }
        if let Some(choice) = choice {
            let _ = question.reply.send(Answer { choice, all: *all });
            self.asking = None;
            ctx.request_repaint();
        }
    }

    fn drag_overlay(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let Some(paths) = &self.dragging else { return };
        // out of the window, or over another program's window lying on top of this one:
        // Windows' drag and drop takes over, to any program
        let (down, outside) = ctx.input(|i| {
            let inside = i.screen_rect().shrink(1.0);
            (i.pointer.primary_down(), i.pointer.latest_pos().is_some_and(|p| !inside.contains(p)))
        });
        let left = down && (outside || platform::pointer_over_other_window(self.hwnd));
        if left && !paths.is_empty() {
            actions.push(Action::DragOut(paths.clone()));
            return;
        }
        let released = ctx.input(|i| i.pointer.any_released());
        if released {
            if let Some(target) = self.drop_target.take() {
                // between an archive and a folder a drag copies, as in File Explorer
                // to another drive a drag copies, as in File Explorer
                let copy = ctx.input(|i| i.modifiers.command)
                    || drag_crosses_archive(paths, &target)
                    || !paths.iter().all(|p| same_drive(p, &target));
                actions.push(Action::Move(paths.clone(), target, copy));
            }
            self.dragging = None;
            return;
        }
        if let Some(pos) = ctx.pointer_latest_pos() {
            let copy = ctx.input(|i| i.modifiers.command)
                || self.drop_target.as_ref().is_some_and(|t| drag_crosses_archive(paths, t) || !paths.iter().all(|p| same_drive(p, t)));
            let text = match &self.drop_target {
                Some(t) => format!(
                    "{}개 항목을 '{}'(으)로 {}",
                    paths.len(),
                    t.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| t.display().to_string()),
                    if copy { "복사" } else { "이동" }
                ),
                None => format!("{}개 항목", paths.len()),
            };
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::new("drag")));
            let g = painter.layout_no_wrap(text, FontId::proportional(12.5), theme::text());
            let r = Rect::from_min_size(pos + vec2(14.0, 14.0), g.size() + vec2(16.0, 10.0));
            painter.rect_filled(r, 4.0, theme::surface());
            painter.rect_stroke(r, 4.0, Stroke::new(1.0_f32, theme::border()), egui::StrokeKind::Inside);
            painter.galley(r.min + vec2(8.0, 5.0), g, theme::text());
        }
        // the target is found again every frame
        self.drop_target = None;
    }

    fn screenshot_step(&mut self, ctx: &Context) {
        let Some(path) = self.screenshot.clone() else { return };
        self.frame += 1;
        ctx.request_repaint();
        if self.frame == 120 {
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
        }
        let shot = ctx.input(|i| {
            i.raw
                .events
                .iter()
                .chain(i.events.iter())
                .find_map(|e| match e {
                    Event::Screenshot { image, .. } => Some(image.clone()),
                    _ => None,
                })
        });
        if let Some(img) = shot {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let [w, h] = img.size;
            let mut buf = Vec::with_capacity(w * h * 4);
            for p in &img.pixels {
                buf.extend_from_slice(&p.to_array());
            }
            if let Err(e) = image::save_buffer(&path, &buf, w as u32, h as u32, image::ExtendedColorType::Rgba8) {
                eprintln!("could not save screenshot: {e}");
            }
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else if self.frame > 900 {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn save_settings(&mut self) {
        if self.screenshot.is_some() {
            return;
        }
        let Ok(s) = serde_json::to_string(&self.settings) else { return };
        if s == self.saved_settings {
            return;
        }
        if let Some(p) = platform::settings_path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            // another window may have changed other settings since this one read them
            let out = std::fs::read_to_string(&p)
                .ok()
                .and_then(|on_disk| Settings::merged(&on_disk, &self.saved_settings, &s))
                .unwrap_or_else(|| s.clone());
            let _ = std::fs::write(p, out);
        }
        self.saved_settings = s;
    }
}

impl eframe::App for App {
    /// Tab belongs to the panes (switch_pane) whenever nothing is being typed and no box or
    /// window of Ezplorer's is open: egui mustn't also use it to move between buttons and
    /// boxes, which would put the keyboard into the address bar.
    fn raw_input_hook(&mut self, ctx: &Context, raw_input: &mut egui::RawInput) {
        let own_window = self.sites_window.is_some() || !self.host_keys.is_empty() || self.palette.is_some()
            || self.goto.is_some()
            || self.settings_window.is_some()
            || self.dialog.is_some()
            || self.asking.is_some();
        if own_window || ctx.wants_keyboard_input() {
            return;
        }
        raw_input.events.retain(|e| !matches!(e, Event::Key { key: Key::Tab, .. }));
    }

    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        if !self.keys_watched {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = frame.window_handle() {
                if let RawWindowHandle::Win32(w) = h.as_raw() {
                    self.hwnd = w.hwnd.get();
                    self.keys_watched = crate::keyhook::install(self.hwnd);
                }
            }
        }
        #[cfg(not(windows))]
        let _ = frame;
        self.follow_settings(ctx);
        self.thumbs.poll(ctx);
        // problems in the key-binding file are shown once the window is up, like fman does
        if !self.keymap_reported {
            self.keymap_reported = true;
            if !self.keymap.errors.is_empty() && self.screenshot.is_none() {
                self.dialog = Some(Dialog::Message(format!(
                    "단축키 설정 파일에서 {}개 항목을 건너뛰었습니다:\n{}",
                    self.keymap.errors.len(),
                    self.keymap.errors.join("\n")
                )));
            }
        }
        while let Ok(d) = self.jobs_rx.try_recv() {
            self.job_done(ctx, d);
        }
        self.poll(ctx);
        self.network_poll(ctx);
        let mut actions = Vec::new();
        self.handle_input(ctx, &mut actions);

        let title = format!("{} - Ezplorer", self.tabs[self.active].title(&self.drives));
        if title != self.last_title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }

        egui::TopBottomPanel::top("address")
            .frame(Frame::default().fill(theme::bar()).inner_margin(Margin::symmetric(10, 6)))
            .show_separator_line(false)
            .show(ctx, |ui| self.address_row(ui, &mut actions));
        egui::TopBottomPanel::top("commands")
            .frame(Frame::default().fill(theme::bar()).inner_margin(Margin::symmetric(10, 5)).stroke(Stroke::new(1.0_f32, theme::border())))
            .show_separator_line(false)
            .show(ctx, |ui| self.command_bar(ui, &mut actions));
        if self.settings.show_status {
            egui::TopBottomPanel::bottom("status")
                .frame(Frame::default().fill(theme::surface()).inner_margin(Margin::symmetric(12, 3)))
                .show_separator_line(false)
                .show(ctx, |ui| self.status_bar(ui, &mut actions));
        }
        if self.settings.show_nav {
            egui::SidePanel::left("nav")
                .resizable(true)
                .default_width(230.0)
                .width_range(150.0..=480.0)
                .frame(Frame::default().fill(theme::surface()).inner_margin(Margin { left: 4, right: 4, top: 0, bottom: 0 }))
                .show(ctx, |ui| self.nav_pane(ui, &mut actions));
        }
        if self.settings.details_pane {
            egui::SidePanel::right("details")
                .resizable(true)
                .default_width(280.0)
                .width_range(200.0..=520.0)
                .frame(Frame::default().fill(theme::surface()).inner_margin(Margin::symmetric(14, 0)))
                .show(ctx, |ui| self.details_pane(ui));
        }
        if self.settings.preview_pane && self.screenshot.is_none() {
            egui::SidePanel::right("preview")
                .resizable(true)
                .default_width(380.0)
                .width_range(220.0..=900.0)
                .frame(Frame::default().fill(theme::surface()))
                .show(ctx, |ui| self.preview_pane(ui));
        } else if let Some(p) = &mut self.previewer {
            p.hide();
        }
        egui::CentralPanel::default()
            .frame(Frame::default().fill(theme::surface()).inner_margin(Margin { left: 4, right: 0, top: 0, bottom: 0 }))
            .show(ctx, |ui| self.panes(ui, &mut actions));
        if let Some(i) = self.focus_request.take() {
            // before the click's own actions run, so they act on the pane clicked
            actions.insert(0, Action::FocusPane(i));
        }
        if self.asking.is_none() {
            self.dialogs(ctx, &mut actions);
        }
        // a message window takes the palette's and the settings' place
        if self.dialog.is_some() || self.asking.is_some() {
            self.palette = None;
            self.goto = None;
            self.settings_window = None;
        }
        if let Some(mut window) = self.settings_window.take() {
            let requests = window.show(ctx, &mut self.settings, &self.keymap);
            if !requests.is_empty() {
                ctx.request_repaint();
            }
            actions.extend(requests.into_iter().map(Action::Setting));
            self.settings_window = Some(window);
        }
        self.question_box(ctx);
        self.remote_poll(ctx);
        if let Some(mut goto) = self.goto.take() {
            use crate::goto::Outcome;
            let picked = match goto.show(ctx, &mut self.goto_engine) {
                Outcome::Open => {
                    self.goto = Some(goto);
                    None
                }
                Outcome::Cancelled => Some(None),
                Outcome::Go(path) => Some(Some(Action::GoTo(path))),
                Outcome::Typed(text) => Some(Some(Action::GoToTyped(text))),
            };
            if let Some(action) = picked {
                ctx.memory_mut(|m| m.stop_text_input());
                actions.extend(action);
                ctx.request_repaint();
            }
        }
        if let Some(mut palette) = self.palette.take() {
            use crate::palette::Outcome;
            match palette.show(ctx, &self.keymap) {
                Outcome::Open => self.palette = Some(palette),
                Outcome::Cancelled => {
                    self.palette_last = None;
                    ctx.memory_mut(|m| m.stop_text_input());
                    ctx.request_repaint();
                }
                Outcome::Run(last) => {
                    ctx.memory_mut(|m| m.stop_text_input());
                    actions.push(Action::RunCommand(last.command));
                    self.palette_last = Some(last);
                }
            }
        }
        self.drag_overlay(ctx, &mut actions);
        // the input method stays on while the file list has the keyboard, so Korean names can
        // be typed into the filter (a focused text box asks for it itself)
        let list_has_keys = self.sites_window.is_none() && self.host_keys.is_empty() && !ctx.wants_keyboard_input()
            && self.palette.is_none()
            && self.goto.is_none()
            && self.settings_window.is_none()
            && self.dialog.is_none()
            && self.asking.is_none()
            && matches!(self.tabs[self.active].loc, Location::Folder(_));
        if list_has_keys && self.filter_spot.is_positive() {
            let spot = self.filter_spot;
            ctx.output_mut(|o| {
                if o.ime.is_none() {
                    o.ime = Some(egui::output::IMEOutput { rect: spot, cursor_rect: spot });
                }
            });
        }

        for a in actions {
            self.apply(ctx, a);
        }
        self.note_visits();
        self.run_pending_menu(ctx);
        self.screenshot_step(ctx);
        self.save_settings();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        remote::worker::disconnect_all();
        // a question that can't be answered any more counts as "cancel"
        self.asking = None;
        self.questions_rx = channel().1;
        self.questions_tx = channel().0;
        self.outbox.close();
        // a ZIP being written is allowed to finish
        archive::finish();
    }
}

/// Drags handed to Windows, seen by the tests instead of starting a real one.
#[cfg(test)]
pub static DRAGGED_OUT: std::sync::Mutex<Vec<Vec<PathBuf>>> = std::sync::Mutex::new(Vec::new());

// ---------- helpers ----------
/// A change here re-sorts or re-filters every tab.
/// `\\PC` and `\\PC\share\...`.
fn is_network(p: &Path) -> bool {
    #[cfg(windows)]
    return crate::network::is_unc(p);
    #[cfg(not(windows))]
    {
        let _ = p;
        false
    }
}

fn network_parent(p: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    return crate::network::parent(p);
    #[cfg(not(windows))]
    p.parent().map(Path::to_path_buf)
}

fn list_rules(s: &Settings) -> (bool, bool) {
    (s.show_hidden, s.folders_first)
}

/// A pane's sort from the settings: the left pane's is `sort_key`/`sort_asc`, the right one's
/// its own when it has one.
fn pane_sort(s: &Settings, pane: usize) -> (SortKey, bool) {
    match (pane, s.right_sort) {
        (1, Some(own)) => own,
        _ => (s.sort_key, s.sort_asc),
    }
}

/// When a folder, or the archive a place is in, last changed.
fn folder_stamp(p: &Path) -> Option<SystemTime> {
    if archive::browsable(p) {
        archive::stamp(p)
    } else {
        std::fs::metadata(p).and_then(|m| m.modified()).ok()
    }
}

/// Opens inside this window: a folder, or an archive while that setting is on.
fn opens_here(p: &Path, is_dir: bool) -> bool {
    is_dir || (archive::is_archive_name(p) && (p.is_file() || archive::inside(p)))
}

fn drag_crosses_archive(paths: &[PathBuf], target: &Path) -> bool {
    // inside one ZIP a drag moves, like inside one drive
    let to = archive::archive_of(target);
    paths.iter().any(|p| {
        let from = if archive::inside(p) { archive::archive_of(p) } else { None };
        from != to
    })
}

/// Whether two paths are on the same drive (File Explorer moves within a drive, copies across).
fn same_drive(a: &Path, b: &Path) -> bool {
    let root = |p: &Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase());
    root(a) == root(b)
}

fn split_stem(name: &str) -> (String, String) {
    match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

fn display_name(e: &Entry, show_ext: bool) -> String {
    if show_ext || e.is_dir {
        e.name.clone()
    } else {
        split_stem(&e.name).0
    }
}

fn elided(ui: &Ui, text: &str, font: FontId, color: Color32, max_w: f32, rows: usize, center: bool) -> Arc<Galley> {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, max_w.max(10.0));
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = rows == 1;
    job.wrap.overflow_character = Some('…');
    if center {
        job.halign = Align::Center;
    }
    ui.fonts(|f| f.layout_job(job))
}

fn icon_button(ui: &mut Ui, glyph: &str, tip: &str, enabled: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(34.0, 32.0), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, theme::wash(14));
    }
    let color = if enabled { theme::text() } else { theme::disabled() };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, glyph, icon_font(15.0), color);
    resp.on_hover_text(tip)
}

fn icon_text(glyph: &str, label: &str) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.append(glyph, 0.0, egui::TextFormat { font_id: icon_font(14.0), color: theme::text(), valign: Align::Center, ..Default::default() });
    job.append(label, 8.0, egui::TextFormat { font_id: FontId::proportional(13.5), color: theme::text(), valign: Align::Center, ..Default::default() });
    job
}

fn separator(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(13.0, 26.0), Sense::hover());
    ui.painter().line_segment([pos2(r.center().x, r.top() + 3.0), pos2(r.center().x, r.bottom() - 3.0)], Stroke::new(1.0_f32, theme::border()));
}

fn section_title(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.label(RichText::new(text).size(15.0).strong().color(theme::text()));
    });
    ui.add_space(8.0);
}

fn tile_bg(ui: &Ui, rect: Rect, selected: bool, hovered: bool) {
    if selected {
        ui.painter().rect_filled(rect, 6.0, theme::sel_fill());
        ui.painter().rect_stroke(rect, 6.0, Stroke::new(1.0_f32, theme::sel_stroke()), egui::StrokeKind::Inside);
    } else if hovered {
        ui.painter().rect_filled(rect, 6.0, theme::hover());
    }
}

fn centered_note(ui: &mut Ui, text: &str) {
    ui.add_space(60.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(text).color(theme::subtext()));
    });
}

/// A picture from Windows (texture and its size in pixels).
type Pic = Option<(egui::TextureId, Vec2)>;

/// Paints a Windows icon or thumbnail fitted into `r`; false when it isn't loaded yet.
fn paint_pic(p: &egui::Painter, r: Rect, pic: Pic, faded: bool) -> bool {
    let Some((id, size)) = pic else { return false };
    if size.x <= 0.0 || size.y <= 0.0 {
        return false;
    }
    let scale = (r.width() / size.x).min(r.height() / size.y);
    let rr = Rect::from_center_size(r.center(), size * scale);
    let tint = if faded { Color32::from_white_alpha(130) } else { Color32::WHITE };
    p.image(id, rr, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
    true
}

/// The shell name Windows knows a place by.
fn loc_name(loc: &Location) -> String {
    match loc {
        Location::Home => crate::shellmenu::HOME.to_string(),
        Location::ThisPc => crate::shellmenu::THIS_PC.to_string(),
        Location::Folder(p) => p.to_string_lossy().to_string(),
    }
}

/// Drawn stand-in icon, shown only until Windows' own icon has loaded.
fn draw_entry_icon(p: &egui::Painter, r: Rect, e: &Entry, _faded: bool) {
    if e.is_dir {
        if e.path.parent().is_none() {
            icons::drive(p, r);
        } else {
            icons::folder(p, r);
        }
    } else {
        icons::file(p, r, fsops::kind_of(e), &e.ext);
    }
}

fn view_toggle(ui: &mut Ui, grid: bool, on: bool, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 24.0), Sense::click());
    if on {
        ui.painter().rect_filled(rect, 4.0, theme::nav_sel());
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, theme::wash(12));
    }
    let c = rect.center();
    let s = Stroke::new(1.2_f32, theme::text());
    if grid {
        for (dx, dy) in [(-3.5, -3.5), (3.5, -3.5), (-3.5, 3.5), (3.5, 3.5)] {
            ui.painter().rect_stroke(Rect::from_center_size(c + vec2(dx, dy), vec2(5.0, 5.0)), 1.0, s, egui::StrokeKind::Inside);
        }
    } else {
        for dy in [-4.0, 0.0, 4.0] {
            ui.painter().line_segment([c + vec2(-6.0, dy), c + vec2(6.0, dy)], s);
        }
    }
    resp.on_hover_text(tip)
}

#[derive(Clone, Copy)]
enum NodeIcon {
    Home,
    Pc,
    Drive,
    Folder,
    Known(platform::KnownKind),
    /// 네트워크 and the computers in it.
    Network,
}

struct NavRowResult {
    rect: Rect,
    clicked: bool,
    toggle: bool,
    middle: bool,
    secondary: bool,
    pointer_inside: bool,
}

fn draw_node_icon(p: &egui::Painter, r: Rect, icon: NodeIcon) {
    match icon {
        NodeIcon::Home => icons::home(p, r),
        NodeIcon::Pc => icons::pc(p, r),
        NodeIcon::Drive => icons::drive(p, r),
        NodeIcon::Folder => icons::folder(p, r),
        NodeIcon::Known(k) => icons::known(p, r, k),
        NodeIcon::Network => icons::pc(p, r),
    }
}

/// A grey line of text in the sidebar, under a node.
fn nav_note(ui: &mut Ui, text: &str) {
    let width = ui.available_width();
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.add_space(40.0);
        ui.add(egui::Label::new(RichText::new(text).size(12.0).color(theme::subtext())).wrap());
        ui.set_max_width(width);
    });
    ui.add_space(4.0);
}

#[allow(clippy::too_many_arguments)]
fn nav_row(ui: &mut Ui, label: &str, depth: usize, open: Option<bool>, icon: NodeIcon, pic: Pic, selected: bool, drop: bool) -> NavRowResult {
    let h = 30.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    let row = rect.shrink2(vec2(4.0, 1.0));
    if drop {
        ui.painter().rect_filled(row, 4.0, theme::sel_fill());
    } else if selected {
        ui.painter().rect_filled(row, 4.0, theme::nav_sel());
        let bar = Rect::from_center_size(pos2(row.left() + 2.0, row.center().y), vec2(3.0, 16.0));
        ui.painter().rect_filled(bar, 1.5, theme::accent());
    } else if resp.hovered() {
        ui.painter().rect_filled(row, 4.0, theme::wash(10));
    }
    let indent = 8.0 + depth as f32 * 14.0;
    let chev = Rect::from_center_size(pos2(row.left() + indent + 8.0, row.center().y), vec2(18.0, h));
    let mut toggle = false;
    if let Some(o) = open {
        let cr = ui.interact(chev, ui.id().with(("chev", label, depth, rect.top() as i32)), Sense::click());
        icons::chevron(ui.painter(), chev.center(), o, if cr.hovered() { theme::text() } else { theme::subtext() });
        toggle = cr.clicked();
    }
    let ir = Rect::from_center_size(pos2(chev.right() + 11.0, row.center().y), vec2(18.0, 18.0));
    if !paint_pic(ui.painter(), ir, pic, false) {
        draw_node_icon(ui.painter(), ir, icon);
    }
    let tx = ir.right() + 8.0;
    let g = elided(ui, label, FontId::proportional(13.5), theme::text(), (row.right() - tx - 4.0).max(10.0), 1, false);
    ui.painter().galley(pos2(tx, row.center().y - g.size().y / 2.0), g, theme::text());
    let pointer_inside = ui.rect_contains_pointer(row);
    let double = resp.double_clicked();
    NavRowResult {
        rect: row,
        clicked: resp.clicked() && !toggle,
        toggle: toggle || (double && open.is_some()),
        middle: resp.middle_clicked(),
        secondary: resp.secondary_clicked(),
        pointer_inside,
    }
}

fn setup_fonts(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    let fdir = PathBuf::from(windir).join("Fonts");
    let mut front = Vec::new();
    for (name, files) in [
        ("ui_latin", &["segoeui.ttf"][..]),
        ("ui_korean", &["malgun.ttf", "gulim.ttc"][..]),
    ] {
        for f in files {
            if let Ok(bytes) = std::fs::read(fdir.join(f)) {
                fonts.font_data.insert(name.to_string(), Arc::new(egui::FontData::from_owned(bytes)));
                front.push(name.to_string());
                break;
            }
        }
    }
    let defaults = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut prop = front.clone();
    prop.extend(defaults.iter().cloned());
    fonts.families.insert(FontFamily::Proportional, prop.clone());
    if front.iter().any(|f| f == "ui_korean") {
        fonts.families.entry(FontFamily::Monospace).or_default().push("ui_korean".to_string());
    }
    let mut icon_family = Vec::new();
    for f in ["SegoeIcons.ttf", "segmdl2.ttf"] {
        if let Ok(bytes) = std::fs::read(fdir.join(f)) {
            fonts.font_data.insert("ui_icons".to_string(), Arc::new(egui::FontData::from_owned(bytes)));
            icon_family.push("ui_icons".to_string());
            break;
        }
    }
    icon_family.extend(prop);
    fonts.families.insert(FontFamily::Name("icons".into()), icon_family);
    ctx.set_fonts(fonts);
}

fn setup_style(ctx: &Context) {
    theme::install(ctx, false, 0);
    ctx.all_styles_mut(|s| {
        s.text_styles.insert(TextStyle::Body, FontId::proportional(13.5));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(13.5));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(11.0));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.0));
        s.spacing.button_padding = vec2(10.0, 6.0);
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.interact_size.y = 28.0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(names: &[&str]) -> Vec<Entry> {
        names
            .iter()
            .map(|n| Entry {
                name: n.to_string(),
                path: PathBuf::from(format!(r"C:\test\{n}")),
                is_dir: false,
                size: 1,
                modified: None,
                created: None,
                hidden: false,
                ext: "txt".to_string(),
                location: None,
            })
            .collect()
    }

    fn tab() -> Tab {
        let mut t = Tab::new(Location::Home);
        t.entries = entries(&["a", "b", "c", "d", "e"]);
        t.rebuild(&Settings::default());
        t
    }

    fn picked(t: &Tab) -> Vec<String> {
        t.visible.iter().filter(|e| t.selected.contains(&e.path)).map(|e| e.name.clone()).collect()
    }

    /// Folders "old-dir", "new-dir" and files "old.txt", "mid.txt", "new.txt", dated in that order.
    fn dated() -> Tab {
        let mut t = Tab::new(Location::Home);
        let day = |n: u64| Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(86_400 * n));
        let mut list = entries(&["old-dir", "new-dir", "old.txt", "mid.txt", "new.txt"]);
        for (e, n) in list.iter_mut().zip([1, 5, 2, 3, 4]) {
            e.modified = day(n);
            e.is_dir = e.name.ends_with("-dir");
        }
        t.entries = list;
        t
    }

    fn order(t: &Tab) -> Vec<&str> {
        t.visible.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn folders_stay_on_top_in_both_directions() {
        let s = Settings::default();
        let mut t = dated();
        (t.sort_key, t.sort_asc) = (SortKey::Modified, false);
        t.rebuild(&s);
        assert_eq!(order(&t), ["new-dir", "old-dir", "new.txt", "mid.txt", "old.txt"]);
        (t.sort_key, t.sort_asc) = (SortKey::Modified, true);
        t.rebuild(&s);
        assert_eq!(order(&t), ["old-dir", "new-dir", "old.txt", "mid.txt", "new.txt"]);
        (t.sort_key, t.sort_asc) = (SortKey::Name, false);
        t.rebuild(&s);
        assert_eq!(order(&t), ["old-dir", "new-dir", "old.txt", "new.txt", "mid.txt"]);
        // with the setting off they mix, as before
        let mixed = Settings { folders_first: false, ..Settings::default() };
        (t.sort_key, t.sort_asc) = (SortKey::Modified, false);
        t.rebuild(&mixed);
        assert_eq!(order(&t), ["new-dir", "new.txt", "mid.txt", "old.txt", "old-dir"]);
    }

    #[test]
    fn each_pane_has_its_own_sort() {
        let mut s = Settings::default();
        assert_eq!(pane_sort(&s, 0), pane_sort(&s, 1));
        s.right_sort = Some((SortKey::Size, false));
        assert_eq!(pane_sort(&s, 0), (SortKey::Name, true));
        assert_eq!(pane_sort(&s, 1), (SortKey::Size, false));
        // an older settings file has no right_sort: the right pane starts like the left one
        let old: Settings = serde_json::from_str(r#"{"sort_key":"Modified","sort_asc":false}"#).unwrap();
        assert_eq!(pane_sort(&old, 1), (SortKey::Modified, false));
        assert!(old.right_col_w.is_none());
    }

    #[test]
    fn space_selection_stays_while_the_cursor_moves() {
        let mut t = tab();
        t.move_to(1);
        t.toggle_at_cursor();
        t.move_to(3);
        assert_eq!(picked(&t), ["b"]);
        t.toggle_at_cursor();
        t.move_to(4);
        assert_eq!(picked(&t), ["b", "d"]);
        assert_eq!(t.focus, Some(4));
    }

    #[test]
    fn space_again_unselects() {
        let mut t = tab();
        t.toggle_at_cursor(); // no cursor yet: the first row
        assert_eq!((picked(&t), t.focus), (vec!["a".to_string()], Some(0)));
        t.toggle_at_cursor();
        assert!(picked(&t).is_empty() && !t.marking());
        t.move_to(2); // the selection follows the cursor again
        assert_eq!(picked(&t), ["c"]);
    }

    #[test]
    fn space_keeps_all_of_a_range() {
        let mut t = tab();
        t.move_to(0);
        t.click(2, Modifiers { shift: true, ..Default::default() });
        t.toggle_at_cursor();
        assert_eq!(picked(&t), ["a", "b", "c"]);
        assert!(t.marking());
    }

    #[test]
    fn space_keeps_all_of_ctrl_clicks() {
        let mut t = tab();
        t.move_to(0);
        t.click(2, Modifiers { command: true, ..Default::default() });
        t.click(4, Modifiers { command: true, ..Default::default() });
        t.toggle_at_cursor();
        assert_eq!(picked(&t), ["a", "c", "e"]);
    }

    #[test]
    fn space_keeps_a_range_added_to_a_space_selection() {
        let mut t = tab();
        t.toggle_at_cursor();
        t.move_to(2);
        t.click(4, Modifiers { shift: true, ..Default::default() });
        t.toggle_at_cursor();
        assert_eq!(picked(&t), ["a", "c", "d", "e"]);
    }

    #[test]
    fn space_keeps_all_of_a_backwards_range() {
        let mut t = tab();
        t.move_to(3);
        t.click(1, Modifiers { shift: true, ..Default::default() });
        t.toggle_at_cursor();
        assert_eq!(picked(&t), ["b", "c", "d"]);
    }

    #[test]
    fn space_keeps_all_after_select_all() {
        for cursor in [None, Some(4)] {
            let mut t = tab();
            if let Some(i) = cursor {
                t.move_to(i);
            }
            t.select_all();
            t.toggle_at_cursor();
            assert_eq!(picked(&t), ["a", "b", "c", "d", "e"]);
        }
    }

    #[test]
    fn space_keeps_an_inverted_selection() {
        let mut t = tab();
        t.move_to(1);
        t.move_cursor(4);
        t.invert_selection();
        t.toggle_at_cursor();
        assert_eq!(picked(&t), ["a", "c", "d", "e"]);
    }

    #[test]
    fn space_twice_after_a_range_unselects_one() {
        let mut t = tab();
        t.move_to(0);
        t.click(2, Modifiers { shift: true, ..Default::default() });
        t.toggle_at_cursor();
        t.toggle_at_cursor();
        assert_eq!(picked(&t), ["a", "b"]);
    }

    #[test]
    fn space_unselects_after_the_cursor_moved_alone() {
        let mut t = tab();
        t.move_to(0);
        t.click(2, Modifiers { shift: true, ..Default::default() });
        t.move_cursor(1); // Ctrl+Up
        t.toggle_at_cursor();
        assert_eq!(picked(&t), ["a", "c"]);
    }

    #[test]
    fn space_after_ctrl_click_off_selects_it_again() {
        let mut t = tab();
        t.select_all();
        t.click(4, Modifiers { command: true, ..Default::default() });
        assert_eq!(picked(&t), ["a", "b", "c", "d"]);
        t.toggle_at_cursor();
        assert_eq!(picked(&t), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn insert_after_a_range_keeps_all_and_moves_on() {
        let mut t = tab();
        t.move_to(0);
        t.click(2, Modifiers { shift: true, ..Default::default() });
        t.toggle_at_cursor();
        t.move_cursor(3);
        assert_eq!((picked(&t), t.focus), (vec!["a".into(), "b".into(), "c".into()], Some(3)));
        t.toggle_at_cursor();
        assert_eq!(picked(&t), ["a", "b", "c", "d"]);
    }

    #[test]
    fn space_keeps_all_after_the_list_refreshes() {
        let mut t = tab();
        t.move_to(0);
        t.click(2, Modifiers { shift: true, ..Default::default() });
        t.entries = entries(&["0", "a", "b", "c", "d", "e"]);
        t.rebuild(&Settings::default());
        t.toggle_at_cursor();
        assert_eq!(picked(&t), ["a", "b", "c"]);
    }

    fn paged(rows_on_screen: usize) -> Tab {
        let mut t = Tab::new(Location::Home);
        t.entries = entries(&(0..40).map(|i| format!("f{i:02}")).collect::<Vec<_>>().iter().map(|s| s.as_str()).collect::<Vec<_>>());
        t.rebuild(&Settings::default());
        t.row_h = 30.0;
        t.last_scroll = (0.0, 30.0 * rows_on_screen as f32);
        t
    }

    #[test]
    fn page_down_goes_to_the_bottom_row_first_then_a_screen_on() {
        let mut t = paged(10);
        t.move_to(2);
        assert_eq!(t.page_target(true), Some(9));
        t.move_to(9);
        assert_eq!(t.page_target(true), Some(18));
        t.last_scroll = (300.0, 300.0); // scrolled so rows 10..19 show
        t.move_to(19);
        assert_eq!(t.page_target(true), Some(28));
        t.move_to(39);
        assert_eq!(t.page_target(true), Some(39));
    }

    #[test]
    fn page_up_goes_to_the_top_row_first_then_a_screen_back() {
        let mut t = paged(10);
        t.last_scroll = (300.0, 300.0);
        t.move_to(15);
        assert_eq!(t.page_target(false), Some(10));
        t.move_to(10);
        assert_eq!(t.page_target(false), Some(1));
        t.move_to(1);
        t.last_scroll = (0.0, 300.0);
        assert_eq!(t.page_target(false), Some(0));
    }

    #[test]
    fn pages_in_icon_views_keep_the_column() {
        let mut t = paged(4);
        t.per_row = 5;
        t.move_to(2);
        assert_eq!(t.page_target(true), Some(17));
        t.move_to(17);
        assert_eq!(t.page_target(true), Some(32));
        t.move_to(37);
        assert_eq!(t.page_target(true), Some(39), "on the last row: the last item");
        t.move_to(32);
        assert_eq!(t.page_target(true), Some(37), "the last row keeps the column");
    }

    #[test]
    fn a_page_before_the_list_was_drawn_is_one_row() {
        let mut t = paged(0);
        t.last_scroll = (0.0, 0.0);
        t.row_h = 0.0;
        t.move_to(3);
        assert_eq!((t.page_target(true), t.page_target(false)), (Some(4), Some(2)));
    }

    #[test]
    fn deselect_ends_space_selection() {
        let mut t = tab();
        t.toggle_at_cursor();
        t.move_to(2);
        t.deselect();
        assert!(picked(&t).is_empty());
        assert_eq!(t.focus, Some(2));
        t.move_to(3);
        assert_eq!(picked(&t), ["d"]);
    }

    #[test]
    fn a_range_adds_to_space_selection() {
        let mut t = tab();
        t.toggle_at_cursor();
        t.move_to(2);
        t.click(3, Modifiers { shift: true, ..Default::default() });
        assert_eq!(picked(&t), ["a", "c", "d"]);
        t.select_only(4); // a plain click starts over, as in File Explorer
        assert_eq!(picked(&t), ["e"]);
    }

    #[test]
    fn the_cursor_follows_its_item_when_the_list_changes() {
        let mut t = tab();
        t.move_to(1);
        t.toggle_at_cursor();
        t.move_to(3);
        t.entries = entries(&["0", "a", "b", "c", "d", "e"]);
        t.rebuild(&Settings::default());
        assert_eq!(t.cursor_path(), Some(PathBuf::from(r"C:\test\d")));
        assert_eq!(picked(&t), ["b"]);
        t.entries = entries(&["a"]);
        t.rebuild(&Settings::default());
        assert_eq!(t.focus, Some(0));
        assert!(!t.marking());
        t.click(0, Modifiers { shift: true, ..Default::default() }); // no stale range start
        assert_eq!(picked(&t), ["a"]);
    }
}
