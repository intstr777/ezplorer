//! What can be set, and the settings saved between runs.
//!
//! The settings window (settings_ui.rs) draws itself from `PAGES`: a new page is one more
//! `Page`, a new setting one more `Opt`, and search and "기본값으로" come with them.

use crate::app::{SortKey, ViewMode};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum StartIn {
    Documents,
    Home,
    ThisPc,
    Last,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Density {
    Compact,
    Normal,
    Roomy,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub view: ViewMode,
    pub sort_key: SortKey,
    pub sort_asc: bool,
    pub show_hidden: bool,
    pub show_ext: bool,
    pub details_pane: bool,
    /// The preview pane (Alt+P), which hosts Windows' preview handlers.
    pub preview_pane: bool,
    pub col_w: [f32; 5],
    /// The right pane's own sort and column widths; None = the same as the left pane's
    /// (`sort_key`, `sort_asc`, `col_w`), as in files from before the panes had their own.
    pub right_sort: Option<(SortKey, bool)>,
    pub right_col_w: Option<[f32; 5]>,
    pub typed: Vec<String>,
    /// Folders pinned to the sidebar's quick access ("즐겨찾기"); None = the standard folders.
    pub pins: Option<Vec<PathBuf>>,
    pub start_in: StartIn,
    /// Kept only while the app is set to start in the last folder.
    pub last_folder: Option<PathBuf>,
    /// The right pane's folder, kept the same way.
    pub last_folder_right: Option<PathBuf>,
    /// Where the line between the two panes is, as a share of their width.
    pub pane_split: f32,
    /// The program F4 opens files in; empty = Notepad.
    pub editor: String,
    /// Computers whose shares were opened (newest first), for the sidebar's 네트워크.
    pub network_hosts: Vec<String>,
    /// FTP / FTPS / SFTP sites (passwords are in the OS credential store, never here).
    pub remote_sites: Vec<crate::remote::Site>,
    pub folders_first: bool,
    pub archives_as_folders: bool,
    pub theme: Theme,
    pub accent: usize,
    pub zoom: f32,
    pub density: Density,
    pub list_font: f32,
    pub show_nav: bool,
    pub show_status: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            view: ViewMode::Details,
            sort_key: SortKey::Name,
            sort_asc: true,
            show_hidden: false,
            show_ext: true,
            details_pane: false,
            preview_pane: false,
            col_w: [330.0, 170.0, 150.0, 100.0, 320.0],
            right_sort: None,
            right_col_w: None,
            typed: Vec::new(),
            pins: None,
            start_in: StartIn::Documents,
            last_folder: None,
            last_folder_right: None,
            pane_split: 0.5,
            editor: String::new(),
            network_hosts: Vec::new(),
            remote_sites: Vec::new(),
            folders_first: true,
            archives_as_folders: true,
            theme: Theme::Light,
            accent: 0,
            zoom: 1.0,
            density: Density::Normal,
            list_font: 13.0,
            show_nav: true,
            show_status: true,
        }
    }
}

const ZOOMS: [f32; 6] = [0.8, 0.9, 1.0, 1.1, 1.25, 1.5];
const FONT_SIZES: [f32; 4] = [12.0, 13.0, 14.0, 16.0];

fn nearest(list: &[f32], value: f32) -> usize {
    (0..list.len()).min_by(|a, b| (list[*a] - value).abs().total_cmp(&(list[*b] - value).abs())).unwrap_or(0)
}

impl Settings {
    /// A details row's height.
    pub fn row_height(&self) -> f32 {
        let base = match self.density {
            Density::Compact => 24.0,
            Density::Normal => 30.0,
            Density::Roomy => 38.0,
        };
        base + (self.font_size() - 13.0).max(0.0)
    }

    pub fn font_size(&self) -> f32 {
        self.list_font.clamp(10.0, 20.0)
    }

    /// Settings as the file has them now, with only what this window changed put in, so two
    /// windows don't undo each other's changes.
    pub fn merged(on_disk: &str, before: &str, now: &str) -> Option<String> {
        use serde_json::Value;
        let before: Value = serde_json::from_str(before).ok()?;
        let now: Value = serde_json::from_str(now).ok()?;
        let mut out: Value = serde_json::from_str(on_disk).ok().filter(|v: &Value| v.is_object()).unwrap_or_else(|| before.clone());
        for (key, value) in now.as_object()? {
            if before.get(key) != Some(value) {
                out.as_object_mut()?.insert(key.clone(), value.clone());
            }
        }
        serde_json::to_string(&out).ok()
    }
}

/// What "기본값" means: as on a first start, where hidden files and extensions follow
/// Windows' own folder options.
pub fn defaults() -> Settings {
    static WINDOWS: std::sync::OnceLock<(bool, bool)> = std::sync::OnceLock::new();
    let (show_hidden, show_ext) = *WINDOWS.get_or_init(crate::shellops::shell_view_defaults);
    Settings { show_hidden, show_ext, ..Default::default() }
}

pub enum Control {
    Toggle { get: fn(&Settings) -> bool, set: fn(&mut Settings, bool) },
    Choice { names: &'static [&'static str], get: fn(&Settings) -> usize, set: fn(&mut Settings, usize) },
    /// The accent colours, as swatches.
    Accent,
    /// A program: its path, typed or picked, with the editors found on this computer offered.
    Program { get: fn(&Settings) -> &str, set: fn(&mut Settings, String) },
}

/// The editor F4 starts: the one set, or Notepad.
pub fn editor_program(s: &Settings) -> PathBuf {
    let set = s.editor.trim().trim_matches('"');
    if set.is_empty() {
        return notepad();
    }
    PathBuf::from(set)
}

fn notepad() -> PathBuf {
    let windows = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    windows.join("System32").join("notepad.exe")
}

/// Text editors found in their usual places, by name.
pub fn known_editors() -> Vec<(&'static str, PathBuf)> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut spots: Vec<(&'static str, Option<PathBuf>)> = vec![("메모장 (기본)", Some(notepad()))];
    for base in [env("LOCALAPPDATA").map(|p| p.join("Programs")), env("ProgramFiles"), env("ProgramFiles(x86)")] {
        let Some(base) = base else { continue };
        spots.push(("Visual Studio Code", Some(base.join("Microsoft VS Code").join("Code.exe"))));
        spots.push(("Notepad++", Some(base.join("Notepad++").join("notepad++.exe"))));
        spots.push(("Sublime Text", Some(base.join("Sublime Text").join("sublime_text.exe"))));
        spots.push(("Cursor", Some(base.join("cursor").join("Cursor.exe"))));
        spots.push(("Zed", Some(base.join("Zed").join("Zed.exe"))));
    }
    let mut out: Vec<(&'static str, PathBuf)> = Vec::new();
    for (name, path) in spots {
        if let Some(p) = path.filter(|p| p.is_file()) {
            if !out.iter().any(|(n, _)| *n == name) {
                out.push((name, p));
            }
        }
    }
    out
}

pub struct Opt {
    pub group: &'static str,
    pub title: &'static str,
    pub help: &'static str,
    /// More words the search finds it by.
    pub words: &'static str,
    pub control: Control,
}

impl Opt {
    pub fn changed(&self, s: &Settings) -> bool {
        let d = defaults();
        match &self.control {
            Control::Toggle { get, .. } => get(s) != get(&d),
            Control::Choice { get, .. } => get(s) != get(&d),
            Control::Accent => s.accent != d.accent,
            Control::Program { get, .. } => get(s) != get(&d),
        }
    }

    pub fn reset(&self, s: &mut Settings) {
        let d = defaults();
        match &self.control {
            Control::Toggle { get, set } => set(s, get(&d)),
            Control::Choice { get, set, .. } => set(s, get(&d)),
            Control::Accent => s.accent = d.accent,
            Control::Program { get, set } => set(s, get(&d).to_string()),
        }
    }

    pub fn matches(&self, query: &str) -> bool {
        let text = format!("{} {} {} {}", self.group, self.title, self.help, self.words).to_lowercase();
        query.to_lowercase().split_whitespace().all(|word| text.contains(word))
    }
}

pub enum Body {
    Options(&'static [Opt]),
    Shortcuts,
}

pub struct Page {
    pub title: &'static str,
    pub glyph: &'static str,
    pub body: Body,
}

/// The menu on the left. Add a page here and it appears in the window and in its search.
pub const PAGES: &[Page] = &[
    Page { title: "일반", glyph: "\u{E713}", body: Body::Options(GENERAL) },
    Page { title: "모양", glyph: "\u{E790}", body: Body::Options(APPEARANCE) },
    Page { title: "단축키", glyph: "\u{E765}", body: Body::Shortcuts },
];

const GENERAL: &[Opt] = &[
    Opt {
        group: "시작",
        title: "시작 위치",
        help: "Ezplorer를 열 때 처음 보여 줄 위치입니다.",
        words: "startup open folder",
        control: Control::Choice {
            names: &["문서", "홈", "내 PC", "마지막으로 본 폴더"],
            get: |s| s.start_in as usize,
            set: |s, i| s.start_in = [StartIn::Documents, StartIn::Home, StartIn::ThisPc, StartIn::Last][i],
        },
    },
    Opt {
        group: "편집",
        title: "편집기",
        help: "F4로 선택한 파일을 열 프로그램입니다. 비워 두면 메모장으로 엽니다.",
        words: "editor edit f4 메모장 notepad code 에디터",
        control: Control::Program { get: |s| &s.editor, set: |s, v| s.editor = v },
    },
    Opt {
        group: "압축파일",
        title: "압축파일을 폴더처럼 열기",
        help: "ZIP, 7Z, RAR, TAR, GZ, CAB 등을 이 창 안에서 엽니다. Windows에서 다른 앱을 기본 앱으로 지정한 형식은 그 앱으로 열립니다.",
        words: "archive zip compressed",
        control: Control::Toggle { get: |s| s.archives_as_folders, set: |s, v| s.archives_as_folders = v },
    },
    Opt {
        group: "파일",
        title: "숨긴 항목 표시",
        help: "숨김으로 표시된 파일과 폴더도 보여 줍니다.",
        words: "hidden",
        control: Control::Toggle { get: |s| s.show_hidden, set: |s, v| s.show_hidden = v },
    },
    Opt {
        group: "파일",
        title: "파일 확장명 표시",
        help: ".txt, .zip 같은 확장명을 이름 뒤에 보여 줍니다.",
        words: "extension",
        control: Control::Toggle { get: |s| s.show_ext, set: |s, v| s.show_ext = v },
    },
    Opt {
        group: "정렬",
        title: "폴더를 파일보다 먼저 표시",
        help: "어떤 기준, 어떤 순서로 정렬해도 폴더가 위에 옵니다. 끄면 폴더와 파일을 섞어서 정렬합니다.",
        words: "sort folders first",
        control: Control::Toggle { get: |s| s.folders_first, set: |s, v| s.folders_first = v },
    },
    Opt {
        group: "정렬",
        title: "정렬 기준",
        help: "두 창 모두의 정렬 기준입니다. 열 제목을 누르면 그 창만 바뀝니다.",
        words: "sort",
        control: Control::Choice {
            names: &["이름", "수정한 날짜", "유형", "크기"],
            get: |s| match s.sort_key {
                SortKey::Modified => 1,
                SortKey::Type => 2,
                SortKey::Size => 3,
                SortKey::Name | SortKey::Location => 0,
            },
            set: |s, i| {
                s.sort_key = [SortKey::Name, SortKey::Modified, SortKey::Type, SortKey::Size][i];
                // both panes follow this setting
                s.right_sort = None;
            },
        },
    },
    Opt {
        group: "정렬",
        title: "정렬 순서",
        help: "두 창 모두, 작은 것부터 또는 큰 것부터 보여 줍니다. 열 제목을 다시 누르면 그 창만 바뀝니다.",
        words: "sort ascending descending",
        control: Control::Choice {
            names: &["오름차순", "내림차순"],
            get: |s| usize::from(!s.sort_asc),
            set: |s, i| {
                s.sort_asc = i == 0;
                s.right_sort = None;
            },
        },
    },
];

const APPEARANCE: &[Opt] = &[
    Opt {
        group: "색",
        title: "테마",
        help: "'Windows 설정 따름'은 Windows의 앱 모드를 따라 바뀝니다.",
        words: "theme dark light 다크 라이트",
        control: Control::Choice {
            names: &["Windows 설정 따름", "밝게", "어둡게"],
            get: |s| s.theme as usize,
            set: |s, i| s.theme = [Theme::System, Theme::Light, Theme::Dark][i],
        },
    },
    Opt {
        group: "색",
        title: "강조 색",
        help: "선택한 항목과 커서에 쓰는 색입니다.",
        words: "accent colour color 파랑 청록 초록 보라 분홍 주황",
        control: Control::Accent,
    },
    Opt {
        group: "크기",
        title: "화면 배율",
        help: "Ezplorer의 글자와 버튼을 함께 키우거나 줄입니다.",
        words: "zoom scale",
        control: Control::Choice {
            names: &["80%", "90%", "100%", "110%", "125%", "150%"],
            get: |s| nearest(&ZOOMS, s.zoom),
            set: |s, i| s.zoom = ZOOMS[i],
        },
    },
    Opt {
        group: "파일 목록",
        title: "글자 크기",
        help: "파일 목록의 글자 크기만 바꿉니다.",
        words: "font size",
        control: Control::Choice {
            names: &["작게", "보통", "크게", "아주 크게"],
            get: |s| nearest(&FONT_SIZES, s.list_font),
            set: |s, i| s.list_font = FONT_SIZES[i],
        },
    },
    Opt {
        group: "파일 목록",
        title: "줄 간격",
        help: "자세히 보기와 목록 보기의 줄 높이입니다.",
        words: "density compact spacing",
        control: Control::Choice {
            names: &["좁게", "보통", "넓게"],
            get: |s| s.density as usize,
            set: |s, i| s.density = [Density::Compact, Density::Normal, Density::Roomy][i],
        },
    },
    Opt {
        group: "파일 목록",
        title: "보기 방식",
        help: "폴더의 내용을 보여 주는 방식입니다.",
        words: "view icons details list",
        control: Control::Choice {
            names: &["자세히", "목록", "보통 아이콘", "큰 아이콘"],
            get: |s| s.view as usize,
            set: |s, i| s.view = [ViewMode::Details, ViewMode::List, ViewMode::Medium, ViewMode::Large][i],
        },
    },
    Opt {
        group: "창 구성",
        title: "사이드바 표시",
        help: "왼쪽의 즐겨찾기와 폴더 트리입니다. 두 창이 함께 씁니다. 단축키(기본 Ctrl+B)로도 숨기고 보일 수 있습니다.",
        words: "sidebar navigation 탐색 창 tree 트리",
        control: Control::Toggle { get: |s| s.show_nav, set: |s, v| s.show_nav = v },
    },
    Opt {
        group: "창 구성",
        title: "오른쪽 창",
        help: "선택한 파일의 미리 보기나 세부 정보를 보여 줍니다.",
        words: "preview details pane",
        control: Control::Choice {
            names: &["없음", "미리 보기", "세부 정보"],
            get: |s| if s.preview_pane { 1 } else if s.details_pane { 2 } else { 0 },
            set: |s, i| {
                s.preview_pane = i == 1;
                s.details_pane = i == 2;
            },
        },
    },
    Opt {
        group: "창 구성",
        title: "상태 표시줄 표시",
        help: "아래쪽의 항목 수와 선택한 크기입니다.",
        words: "status bar",
        control: Control::Toggle { get: |s| s.show_status, set: |s, v| s.show_status = v },
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> impl Iterator<Item = &'static Opt> {
        PAGES.iter().flat_map(|p| match p.body {
            Body::Options(list) => list.iter(),
            Body::Shortcuts => [].iter(),
        })
    }

    #[test]
    fn the_three_pages() {
        let titles: Vec<&str> = PAGES.iter().map(|p| p.title).collect();
        assert_eq!(titles, ["일반", "모양", "단축키"]);
    }

    #[test]
    fn the_editor_is_notepad_until_one_is_set() {
        let mut s = defaults();
        assert!(editor_program(&s).ends_with("notepad.exe"));
        s.editor = "  \"C:\\Program Files\\Ed\\ed.exe\" ".to_string();
        assert_eq!(editor_program(&s), PathBuf::from(r"C:\Program Files\Ed\ed.exe"));
        assert!(known_editors().iter().any(|(n, _)| *n == "메모장 (기본)"));
    }

    #[test]
    fn every_setting_changes_is_saved_and_resets() {
        for o in options() {
            let mut s = defaults();
            assert!(!o.changed(&s), "{}", o.title);
            match &o.control {
                Control::Toggle { get, set } => set(&mut s, !get(&defaults())),
                Control::Choice { names, get, set } => {
                    for i in 0..names.len() {
                        set(&mut s, i);
                        assert_eq!(get(&s), i, "{} / {}", o.title, names[i]);
                    }
                    set(&mut s, (get(&defaults()) + 1) % names.len());
                }
                Control::Accent => s.accent = 2,
                Control::Program { get, set } => {
                    set(&mut s, r"C:\Tools\editor.exe".to_string());
                    assert_eq!(get(&s), r"C:\Tools\editor.exe");
                }
            }
            assert!(o.changed(&s), "{}", o.title);
            let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
            assert!(back == s, "{} is not saved", o.title);
            o.reset(&mut s);
            assert!(!o.changed(&s), "{}", o.title);
        }
    }

    #[test]
    fn older_settings_files_still_load() {
        let old = r#"{"view":"Medium","sort_key":"Size","sort_asc":false,"show_hidden":true,"show_ext":false}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert!(s.view == ViewMode::Medium && s.show_hidden && s.archives_as_folders && s.theme == Theme::Light);
    }

    #[test]
    fn two_windows_keep_each_others_changes() {
        let start = serde_json::to_string(&Settings::default()).unwrap();
        let dark = serde_json::to_string(&Settings { theme: Theme::Dark, ..Default::default() }).unwrap();
        let hidden = serde_json::to_string(&Settings { show_hidden: true, ..Default::default() }).unwrap();
        let both: Settings = serde_json::from_str(&Settings::merged(&dark, &start, &hidden).unwrap()).unwrap();
        assert!(both.theme == Theme::Dark && both.show_hidden);
    }

    #[test]
    fn search_finds_settings_by_either_language() {
        let found = |q: &str| options().filter(|o| o.matches(q)).map(|o| o.title).collect::<Vec<_>>();
        assert_eq!(found("압축"), ["압축파일을 폴더처럼 열기"]);
        assert_eq!(found("DARK"), ["테마"]);
        assert!(found("없는설정").is_empty());
    }
}
