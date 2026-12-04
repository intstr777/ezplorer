#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
#[cfg(windows)]
mod archive;
mod commands;
#[cfg(windows)]
mod clipboard;
mod fsops;
mod icons;
mod namefilter;
#[cfg(windows)]
mod network;
mod goto;
mod palette;
mod quicksearch;
mod remote;
mod remote_ui;
mod visits;
#[cfg(windows)]
mod winsearch;
#[cfg(windows)]
mod outbox;
mod platform;
mod settings;
mod settings_ui;
#[cfg(windows)]
mod staging;
mod theme;
#[cfg(windows)]
mod transfer;
#[cfg(windows)]
mod keyhook;
#[cfg(windows)]
mod preview;
#[cfg(windows)]
mod shellmenu;
#[cfg(windows)]
mod shellops;
mod thumbs;
#[cfg(windows)]
mod zipfile;

use eframe::egui;
use std::path::PathBuf;

/// What the command line asks for, following explorer.exe's own rules (see MECHANICS.md).
#[derive(Default, Debug)]
pub struct StartOptions {
    pub folder: Option<PathBuf>,
    pub select: Option<PathBuf>,
    pub root: Option<PathBuf>,
    /// Ezplorer's own "::home" / "::thispc" arguments (used by "새 창에서 열기").
    pub home: bool,
    pub this_pc: bool,
}

/// Splits explorer-style arguments on commas, keeping quoted text together and trimming blanks.
fn split_args(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for ch in line.chars() {
        match ch {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    out.push(cur.trim().to_string());
    out.into_iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(260).collect())
        .collect()
}

fn resolve(p: &str) -> PathBuf {
    let expanded = platform::expand_env(p);
    let path = PathBuf::from(&expanded);
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir().map(|d| d.join(&path)).unwrap_or(path)
    }
}

fn parse_start(args: &[String]) -> StartOptions {
    let mut opts = StartOptions::default();
    let mut tokens = Vec::new();
    for a in args {
        tokens.extend(split_args(a));
    }
    let mut select_next = false;
    let mut i = 0;
    while i < tokens.len() {
        let t = &tokens[i];
        let upper = t.to_uppercase();
        match upper.as_str() {
            "/N" | "/E" | "/EXPAND" | "/SEPARATE" => {}
            "/SELECT" => select_next = true,
            "::HOME" => opts.home = true,
            "::THISPC" => opts.this_pc = true,
            "/ROOT" => {
                if let Some(p) = tokens.get(i + 1) {
                    let root = resolve(p);
                    opts.folder = Some(root.clone());
                    opts.root = Some(root);
                    i += 1;
                }
            }
            _ => {
                if t.starts_with('/') {
                    // switches we don't support (/IDLIST, /FACTORY...) are skipped
                } else if opts.folder.is_none() || select_next {
                    let p = resolve(t);
                    if select_next {
                        opts.folder = p.parent().map(|x| x.to_path_buf());
                        opts.select = Some(p);
                        select_next = false;
                    } else {
                        opts.folder = Some(p);
                    }
                }
            }
        }
        i += 1;
    }
    opts
}

/// The window's icon (title bar, taskbar, Alt+Tab), from the drawn icon in assets/.
fn window_icon() -> egui::IconData {
    let png = include_bytes!("../assets/icon-256.png");
    match image::load_from_memory_with_format(png, image::ImageFormat::Png) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            let (width, height) = rgba.dimensions();
            egui::IconData { rgba: rgba.into_raw(), width, height }
        }
        Err(_) => egui::IconData::default(),
    }
}

fn main() -> eframe::Result<()> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut screenshot: Option<PathBuf> = None;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == "--screenshot" {
            screenshot = raw.get(i + 1).map(PathBuf::from);
            i += 2;
            continue;
        }
        rest.push(raw[i].clone());
        i += 1;
    }
    let start = parse_start(&rest);
    // the file clipboard needs OLE on the window's thread
    #[cfg(windows)]
    let _apartment = archive::Apartment::enter();
    #[cfg(windows)]
    archive::watch_background_work();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Ezplorer")
        .with_icon(window_icon())
        .with_inner_size([1200.0, 760.0])
        .with_min_inner_size([640.0, 420.0]);
    if screenshot.is_some() {
        viewport = viewport.with_active(false);
        #[cfg(windows)]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }

    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    if screenshot.is_some() {
        options.event_loop_builder = Some(Box::new(|builder| {
            use eframe::egui_winit::winit::platform::macos::EventLoopBuilderExtMacOS;
            builder.with_activate_ignoring_other_apps(false);
        }));
    }

    eframe::run_native(
        "Ezplorer",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, start, screenshot)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_icon_is_the_drawn_one() {
        let icon = window_icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        // see-through corners, an amber folder in the middle-bottom
        assert_eq!(icon.rgba[3], 0);
        let at = |x: usize, y: usize| &icon.rgba[(y * 256 + x) * 4..(y * 256 + x) * 4 + 4];
        let folder = at(24, 220);
        assert!(folder[0] > 200 && folder[1] > 140 && folder[2] < 80 && folder[3] == 255, "{folder:?}");
    }
    #[test]
    fn select_switch() {
        let o = parse_start(&["/select,C:\\Windows\\notepad.exe".to_string()]);
        assert_eq!(o.select, Some(PathBuf::from("C:\\Windows\\notepad.exe")));
        assert_eq!(o.folder, Some(PathBuf::from("C:\\Windows")));
    }
    #[test]
    fn root_switch() {
        let o = parse_start(&["/root,".to_string(), "C:\\Users".to_string()]);
        assert_eq!(o.root, Some(PathBuf::from("C:\\Users")));
    }
}
