//! The settings window (Ctrl+,), laid out like VS Code's: a search box on top, the pages on
//! the left, the settings on the right. A change applies and is saved at once; a changed
//! setting has a coloured edge and a button back to its default.

use crate::commands::{Chord, CommandInfo, KeyMap, COMMANDS};
use crate::settings::{Body, Control, Opt, Settings, PAGES};
use crate::theme;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, Context, FontFamily, FontId, Frame, Id, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
};

const SIZE: egui::Vec2 = vec2(980.0, 660.0);
const HEAD: f32 = 106.0;

pub enum Request {
    Close,
    SetKey(&'static str, Option<Chord>),
    ResetKey(&'static str),
    ResetAllKeys,
    OpenKeyFile,
}

struct Recording {
    command: &'static str,
    chord: Option<Chord>,
    /// Why the last key pressed can't be used.
    refused: Option<&'static str>,
}

pub struct SettingsWindow {
    page: usize,
    query: String,
    focus_search: bool,
    to_top: bool,
    recording: Option<Recording>,
    confirm_reset: bool,
    /// Why the key-binding file couldn't be changed.
    pub error: Option<String>,
}

fn icon(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

fn shortcut_matches(c: &CommandInfo, keys: &KeyMap, query: &str) -> bool {
    let text = format!("{} {} {}", c.title, c.id.replace('_', " "), keys.shortcuts_for(c.id).join(" ")).to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

fn primary(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    let button = egui::Button::new(RichText::new(label).color(theme::on_accent())).fill(theme::accent());
    ui.add_enabled(enabled, button).clicked()
}

fn bordered(ui: &mut Ui, label: &str) -> egui::Response {
    ui.add(egui::Button::new(label).stroke(Stroke::new(1.0_f32, theme::border())))
}

impl SettingsWindow {
    pub fn new() -> Self {
        Self {
            page: 0,
            query: String::new(),
            focus_search: true,
            to_top: false,
            recording: None,
            confirm_reset: false,
            error: None,
        }
    }

    pub fn recording(&self) -> bool {
        self.recording.is_some()
    }

    /// A key pressed while a new shortcut is being recorded.
    pub fn key(&mut self, chord: Chord) -> Option<Request> {
        let rec = self.recording.as_mut()?;
        let plain = !chord.ctrl && !chord.shift && !chord.alt;
        match chord.vk {
            // Shift, Ctrl, Alt and the Windows key on their own
            0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5 => None,
            0x1B if plain => {
                self.recording = None;
                None
            }
            0x0D if plain => {
                let (command, key) = (rec.command, rec.chord?);
                self.recording = None;
                Some(Request::SetKey(command, Some(key)))
            }
            0xE5 => {
                rec.refused = Some("한/영 키를 눌러 영문 상태로 바꾼 뒤 다시 눌러 주세요.");
                None
            }
            _ => {
                if Chord::parse(&chord.label()).ok() == Some(chord) {
                    rec.chord = Some(chord);
                    rec.refused = None;
                } else {
                    rec.refused = Some("이 키는 단축키로 쓸 수 없습니다.");
                }
                None
            }
        }
    }

    pub fn show(&mut self, ctx: &Context, s: &mut Settings, keys: &KeyMap) -> Vec<Request> {
        let mut out = Vec::new();
        // an open list of choices takes Esc first
        let popup = ctx.memory(|m| m.any_popup_open());
        let screen = ctx.screen_rect();
        let size = SIZE.min(screen.size() - vec2(32.0, 32.0)).max(vec2(300.0, 240.0));
        let frame = Frame::default()
            .fill(theme::surface())
            .corner_radius(8)
            .inner_margin(Margin::ZERO)
            .stroke(Stroke::new(1.0_f32, theme::border()));
        let shown = egui::Modal::new(Id::new("settings")).frame(frame).show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let nav_w = if size.x < 760.0 { 150.0 } else { 200.0 };
            let side = Rect::from_min_max(pos2(rect.left(), rect.top() + HEAD), pos2(rect.left() + nav_w, rect.bottom()));
            let body = Rect::from_min_max(pos2(side.right() + 1.0, side.top()), rect.max).shrink2(vec2(18.0, 10.0));
            self.header(ui, rect, &mut out);
            ui.painter().line_segment([pos2(rect.left(), side.top()), pos2(rect.right(), side.top())], Stroke::new(1.0_f32, theme::border()));
            ui.painter().line_segment([side.right_top(), side.right_bottom()], Stroke::new(1.0_f32, theme::border()));
            self.menu(ui, side, keys);
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(body), |ui| {
                ui.set_clip_rect(body);
                self.body(ui, s, keys, &mut out);
            });
        });
        let escape = ctx.input(|i| i.key_pressed(Key::Escape));
        if self.recording.is_none() && !popup && (escape || shown.backdrop_response.clicked()) {
            out.push(Request::Close);
        }
        out
    }

    fn header(&mut self, ui: &mut Ui, rect: Rect, out: &mut Vec<Request>) {
        ui.painter().text(pos2(rect.left() + 22.0, rect.top() + 28.0), Align2::LEFT_CENTER, "설정", FontId::proportional(19.0), theme::text());
        let close = Rect::from_center_size(pos2(rect.right() - 26.0, rect.top() + 28.0), vec2(32.0, 32.0));
        let resp = ui.interact(close, Id::new("settings_close"), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(close, 4.0, theme::wash(18));
        }
        ui.painter().text(close.center(), Align2::CENTER_CENTER, "\u{E8BB}", icon(12.0), theme::text());
        if resp.on_hover_text("닫기 (Esc)").clicked() {
            out.push(Request::Close);
        }

        let found = Rect::from_min_max(pos2(rect.left() + 20.0, rect.top() + 56.0), pos2(rect.right() - 20.0, rect.top() + 92.0));
        let id = Id::new("settings_search");
        let focused = ui.memory(|m| m.has_focus(id));
        ui.painter().rect_stroke(
            found,
            4.0,
            Stroke::new(1.0_f32, if focused { theme::accent() } else { theme::border() }),
            StrokeKind::Inside,
        );
        let resp = ui.put(
            found.shrink(2.0),
            TextEdit::singleline(&mut self.query).id(id).frame(false).hint_text("설정 검색").margin(Margin::symmetric(8, 7)),
        );
        if std::mem::take(&mut self.focus_search) {
            resp.request_focus();
        }
        if resp.changed() {
            self.recording = None;
            self.to_top = true;
        }
    }

    /// How many settings on a page fit the search.
    fn hits(&self, page: usize, keys: &KeyMap) -> usize {
        let q = self.query.trim();
        match PAGES[page].body {
            Body::Options(list) => list.iter().filter(|o| o.matches(q)).count(),
            Body::Shortcuts => COMMANDS.iter().filter(|c| shortcut_matches(c, keys, q)).count(),
        }
    }

    fn menu(&mut self, ui: &mut Ui, side: Rect, keys: &KeyMap) {
        for (i, page) in PAGES.iter().enumerate() {
            let row = Rect::from_min_size(side.min + vec2(8.0, 10.0 + i as f32 * 42.0), vec2(side.width() - 16.0, 38.0));
            let resp = ui.interact(row, Id::new(("settings_page", i)), Sense::click());
            let searching = !self.query.trim().is_empty();
            let on = !searching && i == self.page;
            if on {
                ui.painter().rect_filled(row, 4.0, theme::nav_sel());
                let mark = Rect::from_center_size(pos2(row.left() + 2.0, row.center().y), vec2(3.0, 18.0));
                ui.painter().rect_filled(mark, 1.5, theme::accent());
            } else if resp.hovered() {
                ui.painter().rect_filled(row, 4.0, theme::wash(12));
            }
            ui.painter().text(pos2(row.left() + 22.0, row.center().y), Align2::CENTER_CENTER, page.glyph, icon(15.0), theme::text());
            ui.painter().text(pos2(row.left() + 42.0, row.center().y), Align2::LEFT_CENTER, page.title, FontId::proportional(14.0), theme::text());
            if searching {
                let n = self.hits(i, keys).to_string();
                ui.painter().text(pos2(row.right() - 10.0, row.center().y), Align2::RIGHT_CENTER, n, FontId::proportional(12.0), theme::subtext());
            }
            if resp.clicked() {
                self.page = i;
                self.query.clear();
                self.recording = None;
                self.confirm_reset = false;
                self.to_top = true;
            }
        }
    }

    fn body(&mut self, ui: &mut Ui, s: &mut Settings, keys: &KeyMap, out: &mut Vec<Request>) {
        let query = self.query.trim().to_string();
        let mut area = ScrollArea::vertical().id_salt(("settings_body", self.page)).auto_shrink([false, false]);
        if std::mem::take(&mut self.to_top) {
            area = area.vertical_scroll_offset(0.0);
        }
        area.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let mut any = false;
            for (i, page) in PAGES.iter().enumerate() {
                let wanted = if query.is_empty() { i == self.page } else { self.hits(i, keys) > 0 };
                if !wanted {
                    continue;
                }
                any = true;
                ui.add_space(8.0);
                ui.label(RichText::new(page.title).size(21.0).color(theme::text()));
                ui.add_space(6.0);
                match page.body {
                    Body::Options(list) => {
                        for opt in list.iter().filter(|o| o.matches(&query)) {
                            option(ui, opt, s);
                        }
                    }
                    Body::Shortcuts => self.shortcuts(ui, keys, &query, out),
                }
            }
            if !any {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| ui.label(RichText::new("일치하는 설정이 없습니다.").color(theme::subtext())));
            }
            ui.add_space(20.0);
        });
    }

    fn shortcuts(&mut self, ui: &mut Ui, keys: &KeyMap, query: &str, out: &mut Vec<Request>) {
        if query.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("바꾸려면 '변경'을 누르거나 줄을 두 번 클릭하세요.").color(theme::subtext()));
                if bordered(ui, "설정 파일 열기").clicked() {
                    out.push(Request::OpenKeyFile);
                }
                if self.confirm_reset {
                    if primary(ui, "모든 단축키를 되돌립니다", true) {
                        out.push(Request::ResetAllKeys);
                        self.confirm_reset = false;
                    }
                    if bordered(ui, "취소").clicked() {
                        self.confirm_reset = false;
                    }
                } else if bordered(ui, "모두 기본값으로").clicked() {
                    self.confirm_reset = true;
                }
            });
            ui.add_space(6.0);
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(theme::danger()));
        }
        if !keys.errors.is_empty() {
            let text = format!("설정 파일에서 {}개 항목을 건너뛰었습니다.\n{}", keys.errors.len(), keys.errors.join("\n"));
            ui.label(RichText::new(text).color(theme::danger()));
        }
        for c in COMMANDS.iter().filter(|c| shortcut_matches(c, keys, query)) {
            self.shortcut_row(ui, c, keys, out);
        }
    }

    fn shortcut_row(&mut self, ui: &mut Ui, c: &'static CommandInfo, keys: &KeyMap, out: &mut Vec<Request>) {
        let width = ui.available_width() - 8.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 36.0), Sense::click());
        let changed = keys.is_changed(c.id);
        let recording = self.recording.as_ref().is_some_and(|r| r.command == c.id);
        if recording {
            ui.painter().rect_filled(rect, 3.0, theme::sel_fill());
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 3.0, theme::wash(8));
        }
        if changed {
            ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(3.0, rect.height())), 1.0, theme::accent());
        }
        let name_w = (width * 0.42).max(120.0);
        let name = Rect::from_min_size(rect.min, vec2(name_w, rect.height()));
        ui.painter().with_clip_rect(name.intersect(ui.clip_rect())).text(
            pos2(name.left() + 10.0, name.center().y),
            Align2::LEFT_CENTER,
            c.title,
            FontId::proportional(13.0),
            theme::text(),
        );
        let buttons_w = 188.0;
        let key_area = Rect::from_min_max(pos2(name.right() + 4.0, rect.top()), pos2(rect.right() - buttons_w, rect.bottom()));
        let clip = ui.painter().with_clip_rect(key_area.intersect(ui.clip_rect()));
        let mut x = key_area.left();
        let shortcuts = keys.shortcuts_for(c.id);
        if shortcuts.is_empty() {
            clip.text(pos2(x, rect.center().y), Align2::LEFT_CENTER, "—", FontId::proportional(13.0), theme::subtext());
        }
        for key in shortcuts {
            let galley = clip.layout_no_wrap(key, FontId::proportional(12.0), theme::text());
            let cap = Rect::from_min_size(pos2(x, rect.center().y - 11.0), vec2(galley.size().x + 14.0, 22.0));
            clip.rect(cap, 3.0, theme::bar(), Stroke::new(1.0_f32, theme::border()), StrokeKind::Inside);
            clip.galley(pos2(cap.left() + 7.0, cap.center().y - galley.size().y / 2.0), galley, theme::text());
            x = cap.right() + 5.0;
        }
        let area = Rect::from_min_max(pos2(rect.right() - buttons_w, rect.top() + 4.0), pos2(rect.right() - 2.0, rect.bottom() - 4.0));
        let mut edit = resp.double_clicked();
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(area).layout(Layout::right_to_left(Align::Center)), |ui| {
            ui.spacing_mut().button_padding = vec2(6.0, 2.0);
            ui.spacing_mut().interact_size.y = 24.0;
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.push_id(c.id, |ui| {
                edit |= bordered(ui, "변경").clicked();
                if !keys.shortcuts_for(c.id).is_empty() && bordered(ui, "해제").on_hover_text("이 명령의 단축키를 없앱니다").clicked() {
                    out.push(Request::SetKey(c.id, None));
                }
                if changed && bordered(ui, "기본값").on_hover_text("이 명령의 원래 단축키로 되돌립니다").clicked() {
                    out.push(Request::ResetKey(c.id));
                }
            });
        });
        // the row was given its space before the buttons were laid over it
        ui.advance_cursor_after_rect(rect);
        if edit {
            self.recording = Some(Recording { command: c.id, chord: None, refused: None });
            self.error = None;
            ui.ctx().memory_mut(|m| m.stop_text_input());
        }
        if !self.recording.as_ref().is_some_and(|r| r.command == c.id) {
            return;
        }
        let mut done = false;
        if let Some(rec) = &self.recording {
            Frame::default().fill(theme::bar()).inner_margin(Margin::same(12)).show(ui, |ui| {
                ui.set_width(width - 24.0);
                ui.label("원하는 키 조합을 누른 다음 Enter를 누르세요. 취소는 Esc입니다.");
                let pressed = rec.chord.map(|k| k.label()).unwrap_or_else(|| "키 입력 대기 중...".to_string());
                ui.label(RichText::new(pressed).size(18.0).color(theme::accent()));
                if let Some(why) = rec.refused {
                    ui.label(RichText::new(why).color(theme::danger()));
                }
                if let Some(other) = rec.chord.and_then(|k| keys.lookup(k)).filter(|id| *id != c.id) {
                    let other = crate::commands::find(other).map(|o| o.title).unwrap_or(other);
                    ui.label(RichText::new(format!("이 키는 '{}'에서 쓰고 있습니다. 저장하면 이 명령으로 옮겨집니다.", other)).color(theme::danger()));
                }
                ui.horizontal(|ui| {
                    if primary(ui, "저장", rec.chord.is_some()) {
                        out.push(Request::SetKey(c.id, rec.chord));
                        done = true;
                    }
                    if bordered(ui, "취소").clicked() {
                        done = true;
                    }
                });
            });
        }
        if done {
            self.recording = None;
        }
    }
}

fn option(ui: &mut Ui, opt: &Opt, s: &mut Settings) {
    let changed = opt.changed(s);
    let width = ui.available_width() - 8.0;
    let shown = Frame::default().inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
        ui.set_width(width - 28.0);
        ui.push_id(opt.title, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new(format!("{}:", opt.group)).size(14.0).color(theme::subtext()));
                ui.label(RichText::new(opt.title).size(14.0).strong().color(theme::text()));
                if changed {
                    ui.add_space(8.0);
                    let reset = egui::Button::new(RichText::new("기본값으로").size(12.0).color(theme::accent())).min_size(vec2(0.0, 20.0)).frame(false);
                    if ui.add(reset).clicked() {
                        opt.reset(s);
                    }
                }
            });
            match &opt.control {
                Control::Toggle { get, set } => {
                    let mut on = get(s);
                    ui.horizontal_wrapped(|ui| {
                        if check_box(ui, &mut on, opt.help) {
                            set(s, on);
                        }
                    });
                }
                Control::Choice { names, get, set } => {
                    ui.label(RichText::new(opt.help).color(theme::subtext()));
                    let now = get(s).min(names.len() - 1);
                    let mut picked = now;
                    ui.scope(|ui| {
                        // a bordered box, so it reads as a list of choices
                        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0_f32, theme::border());
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = theme::bar();
                        ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1.0_f32, theme::accent());
                        egui::ComboBox::from_id_salt("choice").width(260.0).selected_text(names[now]).show_ui(ui, |ui| {
                            for (i, name) in names.iter().enumerate() {
                                ui.selectable_value(&mut picked, i, *name);
                            }
                        });
                    });
                    if picked != now {
                        set(s, picked);
                    }
                }
                Control::Program { get, set } => {
                    ui.label(RichText::new(opt.help).color(theme::subtext()));
                    let mut text = get(s).to_string();
                    let mut picked = None;
                    ui.horizontal(|ui| {
                        ui.scope(|ui| {
                            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0_f32, theme::border());
                            ui.visuals_mut().widgets.inactive.weak_bg_fill = theme::bar();
                            ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1.0_f32, theme::accent());
                            let found = crate::settings::known_editors();
                            let now = found.iter().find(|(_, p)| p.to_string_lossy().eq_ignore_ascii_case(text.trim())).map(|(n, _)| *n);
                            let label = match (now, text.trim().is_empty()) {
                                (Some(name), _) => name,
                                (None, true) => "메모장 (기본)",
                                (None, false) => "직접 지정",
                            };
                            egui::ComboBox::from_id_salt("editor").width(200.0).selected_text(label).show_ui(ui, |ui| {
                                for (name, path) in &found {
                                    if ui.selectable_label(now == Some(*name), *name).clicked() {
                                        // the built-in default stays "empty", so it follows Windows
                                        picked = Some(if path.ends_with("notepad.exe") { String::new() } else { path.to_string_lossy().to_string() });
                                    }
                                }
                            });
                        });
                        if bordered(ui, "찾아보기...").clicked() {
                            #[cfg(windows)]
                            if let Some(p) = crate::platform::pick_program("편집기 프로그램 선택") {
                                picked = Some(p.to_string_lossy().to_string());
                            }
                        }
                    });
                    ui.scope(|ui| {
                        // an edge, so it reads as a box to type the program's path into
                        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0_f32, theme::border());
                        ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1.0_f32, theme::accent());
                        let field = TextEdit::singleline(&mut text)
                            .hint_text("프로그램 경로 (비워 두면 메모장)")
                            .desired_width(ui.available_width().min(560.0));
                        if ui.add(field).changed() {
                            picked = Some(text.clone());
                        }
                    });
                    if let Some(p) = picked {
                        set(s, p);
                    }
                    let program = crate::settings::editor_program(s);
                    if !s.editor.trim().is_empty() && !program.is_file() {
                        ui.label(RichText::new("이 위치에 프로그램이 없습니다.").color(theme::danger()));
                    }
                }
                Control::Accent => {
                    ui.label(RichText::new(opt.help).color(theme::subtext()));
                    ui.horizontal(|ui| {
                        for (i, (name, colour, _)) in theme::ACCENTS.iter().enumerate() {
                            let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                            ui.painter().circle_filled(rect.center(), 11.0, *colour);
                            if s.accent == i {
                                ui.painter().circle_stroke(rect.center(), 14.0, Stroke::new(1.5_f32, theme::text()));
                            }
                            if resp.on_hover_text(*name).clicked() {
                                s.accent = i;
                            }
                        }
                    });
                }
            }
        });
    });
    if changed {
        let r = shown.response.rect;
        ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(3.0, r.height())), 1.0, theme::accent());
    }
}

/// A tick box that still shows on white.
fn check_box(ui: &mut Ui, on: &mut bool, help: &str) -> bool {
    let (rect, box_resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    let text = ui.add(egui::Label::new(RichText::new(help).color(theme::subtext())).wrap().sense(Sense::click()));
    let r = rect.shrink(2.0);
    if *on {
        ui.painter().rect_filled(r, 3.0, theme::accent());
        ui.painter().text(r.center(), Align2::CENTER_CENTER, "\u{E73E}", icon(12.0), theme::on_accent());
    } else {
        let edge = if box_resp.hovered() { theme::accent() } else { theme::subtext() };
        ui.painter().rect(r, 3.0, Color32::TRANSPARENT, Stroke::new(1.0_f32, edge), StrokeKind::Inside);
    }
    let flip = box_resp.clicked() || text.clicked();
    if flip {
        *on = !*on;
    }
    flip
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_a_key() {
        let mut w = SettingsWindow::new();
        let chord = |vk, ctrl| Chord { vk, ctrl, shift: false, alt: false };
        assert!(w.key(chord(0x4B, true)).is_none()); // not recording
        w.recording = Some(Recording { command: "copy", chord: None, refused: None });
        assert!(w.key(chord(0x11, true)).is_none()); // Ctrl by itself
        assert!(w.key(chord(0x0D, false)).is_none()); // Enter before any key
        assert!(w.recording());
        assert!(w.key(chord(0x4B, true)).is_none());
        match w.key(chord(0x0D, false)) {
            Some(Request::SetKey("copy", Some(k))) => assert_eq!(k.label(), "Ctrl+K"),
            _ => panic!("not saved"),
        }
        w.recording = Some(Recording { command: "copy", chord: None, refused: None });
        assert!(w.key(chord(0x1B, false)).is_none() && !w.recording());
    }
}
