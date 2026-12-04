//! Every command Ezplorer can run, and the key bindings that start them.
//!
//! Key bindings follow fman's format (see MECHANICS.md): a JSON list of
//! `{"keys": ["Ctrl+Shift+N"], "command": "new_folder"}` entries. Only the first key of each
//! entry is used; entries that are wrong are skipped with a message and the rest still load;
//! the person's own file comes before the built-in bindings, so it wins; the first binding
//! that matches a key press runs.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// In the file, `"command": "none"` takes a built-in key away (the settings window writes it).
pub const UNBOUND: &str = "none";

pub struct CommandInfo {
    /// The name used in the key-binding file (fman style: snake_case).
    pub id: &'static str,
    /// What the person sees.
    pub title: &'static str,
    /// May run while a text box (address, search, rename) has the keyboard — only from keys
    /// with Ctrl or Alt, or function keys, so typing is never taken over.
    pub while_typing: bool,
    /// Runs again while the key is held down.
    pub repeat: bool,
}

const fn c(id: &'static str, title: &'static str) -> CommandInfo {
    CommandInfo { id, title, while_typing: false, repeat: false }
}
const fn t(id: &'static str, title: &'static str) -> CommandInfo {
    CommandInfo { id, title, while_typing: true, repeat: false }
}
const fn r(id: &'static str, title: &'static str) -> CommandInfo {
    CommandInfo { id, title, while_typing: false, repeat: true }
}

/// The command list.
pub const COMMANDS: &[CommandInfo] = &[
    // opening and moving around
    c("open_selected", "선택한 항목 열기"),
    t("go_back", "뒤로"),
    t("go_forward", "앞으로"),
    t("go_up", "위로 (상위 폴더)"),
    t("refresh", "새로 고침"),
    t("focus_address", "주소 표시줄로 이동"),
    t("focus_search", "검색 상자로 이동"),
    t("cycle_focus", "주소 표시줄 · 검색 · 목록 사이 이동"),
    c("reveal_in_tree", "열린 폴더를 트리에 표시"),
    // the two panes and the window
    t("switch_pane", "왼쪽 · 오른쪽 창 전환"),
    c("same_folder_in_other_pane", "다른 쪽 창에 같은 폴더 열기"),
    t("toggle_sidebar", "사이드바 숨기기/보이기"),
    c("copy_to_other_pane", "선택한 항목을 반대편 창으로 복사"),
    c("move_to_other_pane", "선택한 항목을 반대편 창으로 이동"),
    c("new_window", "새 창"),
    t("fullscreen", "전체 화면"),
    // file actions
    c("rename", "이름 바꾸기"),
    c("delete", "삭제 (휴지통으로)"),
    c("delete_permanently", "영구적으로 삭제"),
    c("cut", "잘라내기"),
    c("copy", "복사"),
    c("paste", "붙여넣기"),
    c("copy_path", "경로로 복사"),
    c("undo", "실행 취소"),
    c("redo", "다시 실행"),
    c("new_folder", "새 폴더"),
    c("new_folder_named", "새 폴더 (이름을 묻고 만들기)"),
    c("new_text_file", "새 텍스트 문서"),
    c("edit_file", "선택한 파일 편집 (설정의 편집기로)"),
    c("properties", "속성"),
    c("context_menu", "오른쪽 클릭 메뉴"),
    c("open_terminal", "터미널에서 열기"),
    c("extract_all", "압축 모두 풀기"),
    // selection and the cursor
    c("select_all", "모두 선택"),
    c("select_none", "선택 해제"),
    c("invert_selection", "선택 영역 반전"),
    c("toggle_selection", "커서 항목 선택/해제"),
    r("toggle_selection_down", "커서 항목 선택/해제 후 다음으로"),
    r("move_up", "위 항목으로"),
    r("move_down", "아래 항목으로"),
    r("move_left", "왼쪽 항목으로"),
    r("move_right", "오른쪽 항목으로"),
    r("extend_up", "위로 선택 넓히기"),
    r("extend_down", "아래로 선택 넓히기"),
    r("extend_left", "왼쪽으로 선택 넓히기"),
    r("extend_right", "오른쪽으로 선택 넓히기"),
    r("cursor_up", "선택은 그대로 두고 커서만 위로"),
    r("cursor_down", "선택은 그대로 두고 커서만 아래로"),
    r("cursor_left", "선택은 그대로 두고 커서만 왼쪽으로"),
    r("cursor_right", "선택은 그대로 두고 커서만 오른쪽으로"),
    r("page_up", "한 화면 위로"),
    r("page_down", "한 화면 아래로"),
    r("extend_page_up", "한 화면 위까지 선택 넓히기"),
    r("extend_page_down", "한 화면 아래까지 선택 넓히기"),
    r("cursor_page_up", "선택은 그대로 두고 커서만 한 화면 위로"),
    r("cursor_page_down", "선택은 그대로 두고 커서만 한 화면 아래로"),
    c("go_first", "첫 항목으로"),
    c("go_last", "마지막 항목으로"),
    c("extend_first", "첫 항목까지 선택"),
    c("extend_last", "마지막 항목까지 선택"),
    // view
    c("view_large", "큰 아이콘"),
    c("view_medium", "보통 아이콘"),
    c("view_list", "목록"),
    c("view_details", "자세히"),
    t("toggle_preview_pane", "미리 보기 창"),
    t("toggle_details_pane", "세부 정보 창"),
    c("toggle_hidden_files", "숨긴 항목 표시"),
    c("toggle_extensions", "파일 확장명 표시"),
    // the bindings themselves
    t("go_to", "폴더로 바로 가기"),
    t("command_palette", "명령 팔레트"),
    t("open_settings", "설정"),
    t("remote_sites", "원격 사이트 관리자 (FTP·FTPS·SFTP)"),
    c("show_commands", "단축키 목록 보기"),
    c("open_key_bindings", "단축키 설정 파일 열기"),
    c("reload_key_bindings", "단축키 다시 불러오기"),
];

/// Built-in bindings (Windows File Explorer's keys). One entry per key.
pub const DEFAULT_BINDINGS: &[(&str, &str)] = &[
    ("Enter", "open_selected"),
    ("Backspace", "go_back"),
    ("Alt+Left", "go_back"),
    ("Alt+Right", "go_forward"),
    ("Alt+Up", "go_up"),
    ("Ctrl+R", "refresh"),
    ("Ctrl+L", "focus_address"),
    ("Alt+D", "focus_address"),
    ("Ctrl+F", "focus_search"),
    ("Ctrl+E", "focus_search"),
    ("F3", "focus_search"),
    ("Ctrl+Shift+E", "reveal_in_tree"),
    ("Ctrl+P", "go_to"),
    ("Ctrl+Shift+P", "command_palette"),
    ("Ctrl+,", "open_settings"),
    ("Ctrl+Shift+O", "remote_sites"),
    ("Ctrl+Tab", "switch_pane"),
    ("Ctrl+Shift+Tab", "switch_pane"),
    ("Tab", "switch_pane"),
    ("Shift+Tab", "switch_pane"),
    ("Ctrl+B", "toggle_sidebar"),
    ("F4", "edit_file"),
    ("F5", "copy_to_other_pane"),
    ("F6", "move_to_other_pane"),
    ("F7", "new_folder_named"),
    ("Ctrl+N", "new_window"),
    ("F11", "fullscreen"),
    ("F2", "rename"),
    ("Delete", "delete"),
    ("Shift+Delete", "delete_permanently"),
    ("Ctrl+X", "cut"),
    ("Ctrl+C", "copy"),
    ("Ctrl+Insert", "copy"),
    ("Ctrl+V", "paste"),
    ("Shift+Insert", "paste"),
    ("Ctrl+Shift+C", "copy_path"),
    ("Ctrl+Z", "undo"),
    ("Ctrl+Y", "redo"),
    ("Ctrl+Shift+N", "new_folder"),
    ("Alt+Enter", "properties"),
    ("Apps", "context_menu"),
    ("Shift+F10", "context_menu"),
    ("Ctrl+A", "select_all"),
    ("Ctrl+D", "select_none"),
    ("Escape", "select_none"),
    ("Space", "toggle_selection"),
    ("Ctrl+Space", "toggle_selection"),
    ("Insert", "toggle_selection_down"),
    ("Up", "move_up"),
    ("Down", "move_down"),
    ("Left", "move_left"),
    ("Right", "move_right"),
    ("Shift+Up", "extend_up"),
    ("Shift+Down", "extend_down"),
    ("Shift+Left", "extend_left"),
    ("Shift+Right", "extend_right"),
    ("Ctrl+Up", "cursor_up"),
    ("Ctrl+Down", "cursor_down"),
    ("Ctrl+Left", "cursor_left"),
    ("Ctrl+Right", "cursor_right"),
    ("PgUp", "page_up"),
    ("PgDown", "page_down"),
    ("Shift+PgUp", "extend_page_up"),
    ("Shift+PgDown", "extend_page_down"),
    ("Ctrl+PgUp", "cursor_page_up"),
    ("Ctrl+PgDown", "cursor_page_down"),
    ("Home", "go_first"),
    ("End", "go_last"),
    ("Shift+Home", "extend_first"),
    ("Shift+End", "extend_last"),
    ("Ctrl+Shift+1", "view_large"),
    ("Ctrl+Shift+2", "view_large"),
    ("Ctrl+Shift+3", "view_medium"),
    ("Ctrl+Shift+4", "view_medium"),
    ("Ctrl+Shift+5", "view_list"),
    ("Ctrl+Shift+6", "view_details"),
    ("Ctrl+Shift+7", "view_details"),
    ("Ctrl+Shift+8", "view_details"),
    ("Ctrl+.", "toggle_hidden_files"),
    ("Alt+P", "toggle_preview_pane"),
    ("Alt+Shift+P", "toggle_details_pane"),
];

/// Commands of the tab version, skipped without a message in an older key-binding file.
const RETIRED: &[&str] = &[
    "new_tab", "close_tab", "next_tab", "previous_tab", "tab_1", "tab_2", "tab_3", "tab_4", "tab_5", "tab_6", "tab_7",
    "tab_8", "last_tab",
];

pub fn find(id: &str) -> Option<&'static CommandInfo> {
    COMMANDS.iter().find(|c| c.id == id)
}

/// One key with its modifiers, as Windows reports it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chord {
    pub vk: u16,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

const NAMED_KEYS: &[(&str, u16)] = &[
    ("enter", 0x0D),
    ("return", 0x0D),
    ("escape", 0x1B),
    ("esc", 0x1B),
    ("backspace", 0x08),
    ("tab", 0x09),
    ("space", 0x20),
    ("pgup", 0x21),
    ("pageup", 0x21),
    ("pgdown", 0x22),
    ("pagedown", 0x22),
    ("end", 0x23),
    ("home", 0x24),
    ("left", 0x25),
    ("up", 0x26),
    ("right", 0x27),
    ("down", 0x28),
    ("insert", 0x2D),
    ("ins", 0x2D),
    ("delete", 0x2E),
    ("del", 0x2E),
    ("apps", 0x5D),
    ("menu", 0x5D),
    ("plus", 0xBB),
    ("minus", 0xBD),
    ("comma", 0xBC),
    (",", 0xBC),
    ("period", 0xBE),
    (".", 0xBE),
    ("slash", 0xBF),
    ("backslash", 0xDC),
    ("backtick", 0xC0),
    ("semicolon", 0xBA),
    ("quote", 0xDE),
    ("openbracket", 0xDB),
    ("closebracket", 0xDD),
];

const LABELS: &[(u16, &str)] = &[
    (0x0D, "Enter"),
    (0x1B, "Esc"),
    (0x08, "Backspace"),
    (0x09, "Tab"),
    (0x20, "Space"),
    (0x21, "PgUp"),
    (0x22, "PgDown"),
    (0x23, "End"),
    (0x24, "Home"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x2D, "Insert"),
    (0x2E, "Delete"),
    (0x5D, "Apps"),
    (0xBB, "Plus"),
    (0xBD, "Minus"),
    (0xBC, ","),
    (0xBE, "."),
    (0xBF, "Slash"),
    (0xDC, "Backslash"),
    (0xC0, "Backtick"),
    (0xBA, "Semicolon"),
    (0xDE, "Quote"),
    (0xDB, "OpenBracket"),
    (0xDD, "CloseBracket"),
];

impl Chord {
    /// Reads "Ctrl+Shift+N", "Alt+Left", "Shift+Delete", "F2"... (any case).
    pub fn parse(text: &str) -> Result<Chord, String> {
        let parts: Vec<&str> = text.split('+').map(|p| p.trim()).collect();
        let (key, mods) = parts.split_last().ok_or_else(|| "빈 키".to_string())?;
        let mut ch = Chord { vk: 0, ctrl: false, shift: false, alt: false };
        for m in mods {
            match m.to_lowercase().as_str() {
                "ctrl" | "control" | "cmd" => ch.ctrl = true,
                "shift" => ch.shift = true,
                "alt" => ch.alt = true,
                "" => return Err(format!("'{}'의 형식이 잘못되었습니다", text)),
                other => return Err(format!("알 수 없는 보조 키 '{}'", other)),
            }
        }
        let k = key.to_lowercase();
        ch.vk = if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) {
            k.to_ascii_uppercase().as_bytes()[0] as u16
        } else if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()) {
            if (1..=24).contains(&n) {
                0x70 + n - 1
            } else {
                return Err(format!("알 수 없는 키 '{}'", key));
            }
        } else if let Some((_, vk)) = NAMED_KEYS.iter().find(|(n, _)| *n == k) {
            *vk
        } else {
            return Err(format!("알 수 없는 키 '{}'", key));
        };
        Ok(ch)
    }

    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        let key = match self.vk {
            0x30..=0x39 | 0x41..=0x5A => (self.vk as u8 as char).to_string(),
            0x70..=0x87 => format!("F{}", self.vk - 0x70 + 1),
            vk => LABELS
                .iter()
                .find(|(v, _)| *v == vk)
                .map(|(_, n)| n.to_string())
                .unwrap_or_else(|| format!("0x{:02X}", vk)),
        };
        s.push_str(&key);
        s
    }

    pub fn is_function_key(&self) -> bool {
        (0x70..=0x87).contains(&self.vk)
    }
}

pub struct Binding {
    pub chord: Chord,
    pub command: &'static str,
}

pub struct KeyMap {
    /// The person's bindings first, then the built-in ones.
    pub bindings: Vec<Binding>,
    /// Messages about entries that were skipped.
    pub errors: Vec<String>,
    pub path: Option<PathBuf>,
    pub modified: Option<SystemTime>,
}

/// Checks one file's entries like fman does: wrong entries are left out with a message.
fn sanitize(json: &Value, errors: &mut Vec<String>) -> Vec<Binding> {
    let mut out = Vec::new();
    let Some(list) = json.as_array() else {
        errors.push("파일 전체가 [ ... ] 목록이어야 합니다.".to_string());
        return out;
    };
    for (i, entry) in list.iter().enumerate() {
        let n = i + 1;
        let Some(obj) = entry.as_object() else {
            errors.push(format!("{}번째 항목: {{ \"keys\": [...], \"command\": \"...\" }} 형태여야 합니다.", n));
            continue;
        };
        let Some(keys) = obj.get("keys") else {
            errors.push(format!("{}번째 항목: \"keys\"가 없습니다.", n));
            continue;
        };
        let Some(keys) = keys.as_array().filter(|k| !k.is_empty()) else {
            errors.push(format!("{}번째 항목: \"keys\"는 비어 있지 않은 목록이어야 합니다.", n));
            continue;
        };
        let Some(first) = keys[0].as_str() else {
            errors.push(format!("{}번째 항목: \"keys\"의 값은 글자여야 합니다.", n));
            continue;
        };
        let Some(command) = obj.get("command") else {
            errors.push(format!("{}번째 항목: \"command\"가 없습니다.", n));
            continue;
        };
        let Some(command) = command.as_str() else {
            errors.push(format!("{}번째 항목: \"command\"는 글자여야 합니다.", n));
            continue;
        };
        let id = if command == UNBOUND {
            UNBOUND
        } else if let Some(info) = find(command) {
            info.id
        } else if RETIRED.contains(&command) {
            // the tab commands went with the tabs; an older file still loads quietly
            continue;
        } else {
            errors.push(format!("{}번째 항목: '{}'라는 명령은 없습니다.", n, command));
            continue;
        };
        if let Some(args) = obj.get("args") {
            if !args.is_object() {
                errors.push(format!("{}번째 항목: \"args\"는 {{ ... }} 형태여야 합니다.", n));
                continue;
            }
        }
        match Chord::parse(first) {
            Ok(chord) => out.push(Binding { chord, command: id }),
            Err(e) => errors.push(format!("{}번째 항목: {}", n, e)),
        }
    }
    out
}

fn defaults() -> Vec<Binding> {
    DEFAULT_BINDINGS
        .iter()
        .filter_map(|(k, c)| Some(Binding { chord: Chord::parse(k).ok()?, command: find(c)?.id }))
        .collect()
}

impl KeyMap {
    /// Built-in bindings, with the person's file (if any) in front.
    pub fn load(path: Option<&Path>) -> KeyMap {
        let mut errors = Vec::new();
        let mut bindings = Vec::new();
        let mut modified = None;
        if let Some(p) = path {
            if let Ok(md) = std::fs::metadata(p) {
                modified = md.modified().ok();
                match std::fs::read_to_string(p) {
                    Ok(text) => {
                        let text = text.trim_start_matches('\u{feff}');
                        if !text.trim().is_empty() {
                            match serde_json::from_str::<Value>(text) {
                                Ok(json) => bindings = sanitize(&json, &mut errors),
                                Err(e) => errors.push(format!("JSON 형식 오류 ({}줄 {}칸): {}", e.line(), e.column(), e)),
                            }
                        }
                    }
                    Err(e) => errors.push(format!("파일을 읽지 못했습니다: {}", e)),
                }
            }
        }
        bindings.extend(defaults());
        KeyMap { bindings, errors, path: path.map(|p| p.to_path_buf()), modified }
    }

    /// The command for a key press: the first binding that matches.
    pub fn lookup(&self, chord: Chord) -> Option<&'static str> {
        self.bindings.iter().find(|b| b.chord == chord).map(|b| b.command).filter(|c| *c != UNBOUND)
    }

    /// Whether a command's keys differ from the built-in ones.
    pub fn is_changed(&self, command: &str) -> bool {
        let mut now = self.shortcuts_for(command);
        let mut built_in: Vec<String> = default_keys(command).map(|c| c.label()).collect();
        now.sort();
        built_in.sort();
        now != built_in
    }

    /// All the keys that start a command: its bindings, minus keys taken by an earlier
    /// binding (fman's rule for shortcut hints).
    pub fn shortcuts_for(&self, command: &str) -> Vec<String> {
        self.bindings
            .iter()
            .enumerate()
            .filter(|(i, b)| b.command == command && !self.bindings[..*i].iter().any(|e| e.chord == b.chord))
            .map(|(_, b)| b.chord.label())
            .collect()
    }

    /// The key shown in tooltips and menus: the first of them.
    pub fn shortcut_for(&self, command: &str) -> Option<String> {
        self.shortcuts_for(command).into_iter().next()
    }

    /// Whether the file changed since it was read.
    pub fn changed_on_disk(&self) -> bool {
        match &self.path {
            Some(p) => std::fs::metadata(p).and_then(|m| m.modified()).ok() != self.modified,
            None => false,
        }
    }
}

fn default_keys(command: &str) -> impl Iterator<Item = Chord> + '_ {
    DEFAULT_BINDINGS.iter().filter(move |(_, c)| *c == command).filter_map(|(k, _)| Chord::parse(k).ok())
}

fn entry_chord(entry: &Value) -> Option<Chord> {
    Chord::parse(entry.get("keys")?.get(0)?.as_str()?).ok()
}

fn entry_command(entry: &Value) -> Option<&str> {
    entry.get("command")?.as_str()
}

/// Gives a command one key (or none) in the person's list: its other keys stop starting it, and
/// a command that had this key loses it. Entries that don't matter here are left as they are.
pub fn set_key(list: &mut Vec<Value>, command: &str, chord: Option<Chord>) {
    list.retain(|e| {
        let own = entry_command(e) == Some(command);
        let same_key = chord.is_some() && entry_chord(e) == chord;
        !own && !same_key
    });
    for old in default_keys(command).filter(|c| Some(*c) != chord) {
        // a key another entry took is off this command already
        if !list.iter().any(|e| entry_chord(e) == Some(old)) {
            list.push(json!({"keys": [old.label()], "command": UNBOUND}));
        }
    }
    if let Some(key) = chord {
        if !default_keys(command).any(|c| c == key) {
            list.insert(0, json!({"keys": [key.label()], "command": command}));
        }
    }
}

/// Back to a command's built-in keys.
pub fn reset_key(list: &mut Vec<Value>, command: &str) {
    let built_in: Vec<Chord> = default_keys(command).collect();
    list.retain(|e| entry_command(e) != Some(command) && !entry_chord(e).is_some_and(|c| built_in.contains(&c)));
}

/// Changes the key-binding file. A file that can't be understood is never overwritten.
pub fn edit_file(path: &Path, change: impl FnOnce(&mut Vec<Value>)) -> Result<(), String> {
    let mut list = match std::fs::read_to_string(path) {
        Ok(text) if text.trim_start_matches('\u{feff}').trim().is_empty() => Vec::new(),
        Ok(text) => serde_json::from_str::<Vec<Value>>(text.trim_start_matches('\u{feff}')).map_err(|_| {
            "단축키 설정 파일의 형식이 잘못되어 여기서 바꿀 수 없습니다. '설정 파일 열기'로 먼저 고쳐 주세요.".to_string()
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("단축키 설정 파일을 읽지 못했습니다: {}", e)),
    };
    change(&mut list);
    write_file(path, &list)
}

/// Every key back to the built-in one; the old file is kept beside it as ".bak".
pub fn reset_file(path: &Path) -> Result<(), String> {
    if path.exists() {
        std::fs::copy(path, path.with_extension("json.bak")).map_err(|e| format!("예전 설정을 보관하지 못했습니다: {}", e))?;
    }
    write_file(path, &[])
}

fn write_file(path: &Path, list: &[Value]) -> Result<(), String> {
    let mut text = String::from("[\n");
    for (i, entry) in list.iter().enumerate() {
        let comma = if i + 1 < list.len() { "," } else { "" };
        text.push_str(&format!("  {}{}\n", entry, comma));
    }
    text.push_str("]\n");
    let saved = (|| -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // written beside it first, so a failed write can't leave half a file
        let fresh = path.with_extension("json.new");
        std::fs::write(&fresh, text)?;
        std::fs::rename(&fresh, path)
    })();
    saved.map_err(|e| format!("단축키 설정 파일을 저장하지 못했습니다: {}", e))
}

/// What a new key-binding file starts with: an example the person can copy, kept inactive
/// (an empty list) so nothing changes until they edit it.
pub const STARTER_FILE: &str = "[\n]\n";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_label() {
        let c = Chord::parse("ctrl+shift+n").unwrap();
        assert_eq!(c, Chord { vk: 0x4E, ctrl: true, shift: true, alt: false });
        assert_eq!(c.label(), "Ctrl+Shift+N");
        assert_eq!(Chord::parse("Shift+Delete").unwrap().label(), "Shift+Delete");
        assert_eq!(Chord::parse("F11").unwrap().vk, 0x7A);
        assert_eq!(Chord::parse("Return").unwrap().vk, 0x0D);
        assert!(Chord::parse("Hyper+X").is_err());
        assert!(Chord::parse("Ctrl+Nope").is_err());
    }

    #[test]
    fn defaults_are_valid() {
        for (k, c) in DEFAULT_BINDINGS {
            assert!(Chord::parse(k).is_ok(), "{}", k);
            assert!(find(c).is_some(), "{}", c);
        }
    }

    #[test]
    fn user_file_wins_and_bad_entries_are_skipped() {
        let json: Value = serde_json::from_str(
            r#"[
                {"keys": ["Space"], "command": "open_selected"},
                {"keys": ["Ctrl+D"], "command": "delete"},
                {"keys": [], "command": "copy"},
                {"keys": ["Ctrl+Q"], "command": "no_such_command"},
                {"command": "copy"},
                "oops"
            ]"#,
        )
        .unwrap();
        let mut errors = Vec::new();
        let mut map = KeyMap { bindings: sanitize(&json, &mut errors), errors: Vec::new(), path: None, modified: None };
        map.bindings.extend(defaults());
        assert_eq!(errors.len(), 4);
        assert_eq!(map.lookup(Chord::parse("Space").unwrap()), Some("open_selected"));
        // the person's Ctrl+D comes first, so it wins over the built-in "select_none"
        assert_eq!(map.lookup(Chord::parse("Ctrl+D").unwrap()), Some("delete"));
        assert_eq!(map.shortcut_for("delete"), Some("Ctrl+D".to_string()));
        assert_eq!(map.shortcut_for("select_none"), Some("Esc".to_string()));
    }

    fn map_of(list: &[Value]) -> KeyMap {
        let mut errors = Vec::new();
        let mut bindings = sanitize(&Value::Array(list.to_vec()), &mut errors);
        assert!(errors.is_empty(), "{:?}", errors);
        bindings.extend(defaults());
        KeyMap { bindings, errors, path: None, modified: None }
    }

    fn key(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    #[test]
    fn ctrl_period_shows_hidden_items() {
        assert_eq!(map_of(&[]).lookup(key("Ctrl+.")), Some("toggle_hidden_files"));
        assert_eq!(key("Ctrl+Period"), key("Ctrl+."));
        assert_eq!(key("Ctrl+.").label(), "Ctrl+.");
    }

    #[test]
    fn ctrl_comma_opens_the_settings() {
        assert_eq!(map_of(&[]).lookup(key("Ctrl+,")), Some("open_settings"));
        assert_eq!(key("Ctrl+Comma"), key("Ctrl+,"));
        assert_eq!(key("Ctrl+,").label(), "Ctrl+,");
    }

    #[test]
    fn ctrl_tab_switches_panes_and_ctrl_b_hides_the_sidebar() {
        let map = map_of(&[]);
        assert_eq!(map.lookup(key("Ctrl+Tab")), Some("switch_pane"));
        assert_eq!(map.lookup(key("Ctrl+Shift+Tab")), Some("switch_pane"));
        assert_eq!(map.lookup(key("Tab")), Some("switch_pane"));
        assert_eq!(map.lookup(key("Shift+Tab")), Some("switch_pane"));
        // in a text box plain Tab stays the box's own
        assert!(find("switch_pane").is_some_and(|c| c.while_typing) && !key("Tab").ctrl);
        assert_eq!(map.lookup(key("Ctrl+B")), Some("toggle_sidebar"));
        assert_eq!(map.lookup(key("Ctrl+T")), None);
        // a file from the tab version still loads, without messages
        let mut list = vec![json!({"keys": ["Ctrl+Q"], "command": "close_tab"})];
        set_key(&mut list, "toggle_sidebar", Some(key("F9")));
        let map = map_of(&list);
        assert_eq!(map.lookup(key("F9")), Some("toggle_sidebar"));
        assert_eq!(map.lookup(key("Ctrl+B")), None);
        assert_eq!(map.lookup(key("Ctrl+Q")), None);
    }

    #[test]
    fn function_keys_work_on_the_two_panes() {
        let map = map_of(&[]);
        assert_eq!(map.lookup(key("F4")), Some("edit_file"));
        assert_eq!(map.lookup(key("F5")), Some("copy_to_other_pane"));
        assert_eq!(map.lookup(key("F6")), Some("move_to_other_pane"));
        assert_eq!(map.lookup(key("F7")), Some("new_folder_named"));
        // what they did before keeps its other keys
        assert_eq!(map.shortcut_for("refresh"), Some("Ctrl+R".to_string()));
        assert_eq!(map.shortcut_for("focus_address"), Some("Ctrl+L".to_string()));
    }

    #[test]
    fn every_label_reads_back() {
        for (k, _) in DEFAULT_BINDINGS {
            assert_eq!(key(&key(k).label()), key(k), "{}", k);
        }
        for (vk, _) in LABELS {
            let c = Chord { vk: *vk, ctrl: true, shift: false, alt: false };
            assert_eq!(key(&c.label()), c);
        }
    }

    #[test]
    fn changing_a_key_replaces_the_old_ones() {
        let mut list = Vec::new();
        set_key(&mut list, "copy", Some(key("Ctrl+K")));
        let map = map_of(&list);
        assert_eq!(map.shortcuts_for("copy"), ["Ctrl+K"]);
        assert_eq!(map.lookup(key("Ctrl+C")), None);
        assert!(map.is_changed("copy") && !map.is_changed("paste"));
        reset_key(&mut list, "copy");
        assert!(list.is_empty());
    }

    #[test]
    fn a_taken_key_moves_and_comes_back() {
        let mut list = Vec::new();
        set_key(&mut list, "new_folder", Some(key("F2")));
        let map = map_of(&list);
        assert_eq!(map.lookup(key("F2")), Some("new_folder"));
        assert!(map.shortcuts_for("rename").is_empty() && map.is_changed("rename"));
        reset_key(&mut list, "rename");
        assert_eq!(map_of(&list).lookup(key("F2")), Some("rename"));
    }

    #[test]
    fn keys_can_be_removed_and_set_back_by_hand() {
        let mut list = Vec::new();
        set_key(&mut list, "rename", None);
        assert!(map_of(&list).shortcuts_for("rename").is_empty());
        set_key(&mut list, "rename", Some(key("F2")));
        assert!(list.is_empty());
        set_key(&mut list, "copy", Some(key("Ctrl+Insert")));
        assert_eq!(map_of(&list).shortcuts_for("copy"), ["Ctrl+Insert"]);
    }

    #[test]
    fn unrelated_entries_survive_an_edit() {
        let mine = json!({"keys": ["Ctrl+Q"], "command": "close_tab", "args": {"a": 1}});
        let mut list = vec![mine.clone(), json!("a note")];
        set_key(&mut list, "copy", Some(key("Ctrl+K")));
        assert!(list.contains(&mine) && list.contains(&json!("a note")));
    }

    #[test]
    fn page_keys() {
        let map = KeyMap { bindings: defaults(), errors: Vec::new(), path: None, modified: None };
        let command = |keys: &str| map.lookup(Chord::parse(keys).unwrap());
        assert_eq!(command("PgDown"), Some("page_down"));
        assert_eq!(command("Shift+PgUp"), Some("extend_page_up"));
        assert_eq!(command("Ctrl+PgDown"), Some("cursor_page_down"));
        assert!(find("page_down").unwrap().repeat);
    }

    #[test]
    fn selection_keys() {
        let map = KeyMap { bindings: defaults(), errors: Vec::new(), path: None, modified: None };
        let command = |keys: &str| map.lookup(Chord::parse(keys).unwrap());
        assert_eq!(command("Space"), Some("toggle_selection"));
        assert_eq!(command("Insert"), Some("toggle_selection_down"));
        assert_eq!(command("Ctrl+D"), Some("select_none"));
        assert_eq!(command("Delete"), Some("delete"));
        assert_eq!(map.shortcuts_for("delete"), ["Delete"]);
        assert_eq!(map.shortcut_for("select_none").as_deref(), Some("Ctrl+D"));
    }
}
