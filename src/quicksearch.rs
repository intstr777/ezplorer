//! The search box with a list under it that the command palette and the folder jump share.
//!
//! The behaviour follows fman's quick search (see MECHANICS.md): typing selects the first row,
//! Up/Down/PgUp/PgDown move, Tab completes, Enter or a click accepts, Esc cancels.

use eframe::egui::{
    self, pos2, text::LayoutJob, vec2, Align2, Color32, Context, FontId, Frame, Id, Key, Margin,
    Modifiers, Rect, ScrollArea, Sense, Shape, TextEdit, Vec2,
};
use crate::theme;
use std::rc::Rc;

const ROW_H: f32 = 30.0;
const INPUT_H: f32 = 42.0;
/// fman shows at least 7 rows when there are that many results.
const MIN_ROWS: usize = 7;
const MAX_ROWS: usize = 12;


/// Lower case, one character for each original one so highlight positions stay valid.
pub fn folded(text: &str) -> Vec<char> {
    text.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

/// Every letter of the query appears, in order.
pub fn in_order(text: &str, query: &str) -> Option<Vec<usize>> {
    let mut letters = folded(text).into_iter().enumerate();
    folded(query)
        .into_iter()
        .map(|wanted| letters.find(|(_, ch)| *ch == wanted).map(|(i, _)| i))
        .collect()
}

#[derive(Debug, Default)]
pub struct Row {
    /// What accepting the row means to the caller.
    pub value: String,
    pub title: String,
    pub title_hits: Vec<usize>,
    /// A second, dimmed name.
    pub sub: String,
    pub sub_hits: Vec<usize>,
    /// Shown on the right.
    pub hint: String,
    /// What Tab puts in the box.
    pub completion: String,
}

pub enum Event {
    Open,
    Cancel,
    Tab,
    Enter,
    Click(usize),
}

pub struct QuickSearch {
    id: &'static str,
    width: f32,
    pub placeholder: &'static str,
    pub query: String,
    pub selected: usize,
    /// The person moved the selection since they last typed.
    pub moved: bool,
    /// Select the whole text (a remembered search) or put the caret at its end.
    set_caret: Option<bool>,
    follow: bool,
    offset: f32,
}

impl QuickSearch {
    pub fn new(id: &'static str, width: f32, placeholder: &'static str, query: String) -> Self {
        Self {
            id,
            width,
            placeholder,
            query,
            selected: 0,
            moved: false,
            set_caret: Some(true),
            follow: true,
            offset: 0.0,
        }
    }

    pub fn select(&mut self, index: usize) {
        self.selected = index;
        self.follow = true;
    }

    /// Tab: the box gets `text`, with the caret at its end.
    pub fn complete(&mut self, text: String) {
        self.query = text;
        self.moved = false;
        self.set_caret = Some(false);
        self.select(0);
    }

    /// `rows_for` gets the text and whether it was edited just now, and gives the rows to list.
    pub fn show(
        &mut self,
        ctx: &Context,
        empty: &str,
        rows_for: impl FnOnce(&str, bool) -> Rc<Vec<Row>>,
    ) -> Event {
        // taken before the text box and the widgets underneath can use them
        let (down, up, page_down, page_up, tab, enter, escape) = ctx.input_mut(|i| {
            (
                i.count_and_consume_key(Modifiers::NONE, Key::ArrowDown) as i64,
                i.count_and_consume_key(Modifiers::NONE, Key::ArrowUp) as i64,
                i.count_and_consume_key(Modifiers::NONE, Key::PageDown) as i64,
                i.count_and_consume_key(Modifiers::NONE, Key::PageUp) as i64,
                i.consume_key(Modifiers::NONE, Key::Tab),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if escape {
            return Event::Cancel;
        }

        let screen = ctx.screen_rect();
        let mut event = Event::Open;
        egui::Area::new(Id::new(self.id))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .fade_in(false)
            .show(ctx, |ui| {
                // everything behind the box: a click there cancels
                let (_, behind) = ui.allocate_exact_size(screen.size(), Sense::click());
                if behind.clicked() || behind.secondary_clicked() {
                    event = Event::Cancel;
                }

                let width = self.width.min(screen.width() - 32.0);
                let left = screen.center().x - width / 2.0;
                let input = Rect::from_min_size(pos2(left, screen.top() + 88.0), vec2(width, INPUT_H));
                let background = ui.painter().add(Shape::Noop); // sized once the rows are known
                ui.interact(input, ui.id().with("input"), Sense::click());

                let id = Id::new((self.id, "query"));
                if !ctx.memory(|m| m.has_focus(id)) {
                    ctx.memory_mut(|m| m.request_focus(id));
                }
                if let Some(all) = self.set_caret.take() {
                    use egui::text::{CCursor, CCursorRange};
                    let end = CCursor::new(self.query.chars().count());
                    let start = if all { CCursor::new(0) } else { end };
                    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
                    state.cursor.set_char_range(Some(CCursorRange::two(start, end)));
                    state.store(ctx, id);
                }
                let typed = ui.put(
                    input.shrink2(vec2(4.0, 2.0)),
                    TextEdit::singleline(&mut self.query)
                        .id(id)
                        .frame(false)
                        .lock_focus(true)
                        .font(FontId::proportional(16.0))
                        .margin(Margin::symmetric(8, 8))
                        .hint_text(self.placeholder),
                );
                if typed.changed() {
                    self.selected = 0;
                    self.moved = false;
                    self.follow = true;
                }
                let rows = rows_for(&self.query, typed.changed());

                let room = ((screen.bottom() - input.bottom() - 16.0) / ROW_H).floor().max(1.0) as usize;
                let most = MAX_ROWS.max(MIN_ROWS).min(room);
                let list_h = rows.len().clamp(1, most) as f32 * ROW_H;
                let list = Rect::from_min_size(pos2(left, input.bottom()), vec2(width, list_h));
                // clicks on the box itself don't reach the part behind it
                ui.interact(list.expand2(vec2(0.0, 4.0)), ui.id().with("list"), Sense::click());
                let whole = Rect::from_min_size(input.min, vec2(width, INPUT_H + list_h + 4.0));
                ui.painter().set(background, Frame::popup(ui.style()).inner_margin(Margin::ZERO).paint(whole));
                ui.painter().rect_filled(
                    Rect::from_min_max(pos2(input.left(), input.bottom() - 2.0), input.max),
                    0.0,
                    theme::accent(),
                );

                if !rows.is_empty() {
                    let page = (list_h / ROW_H) as i64;
                    let delta = down - up + (page_down - page_up) * page;
                    let last = rows.len() - 1;
                    self.selected = (self.selected.min(last) as i64 + delta).clamp(0, last as i64) as usize;
                    if delta != 0 {
                        self.follow = true;
                        self.moved = true;
                    }
                }
                if tab {
                    event = Event::Tab;
                } else if enter {
                    event = Event::Enter;
                }
                if rows.is_empty() {
                    ui.painter().text(list.center(), Align2::CENTER_CENTER, empty, FontId::proportional(13.5), theme::subtext());
                    return;
                }

                let mut area = ScrollArea::vertical().id_salt((self.id, "list")).auto_shrink([false, false]);
                if std::mem::take(&mut self.follow) {
                    let row_top = self.selected as f32 * ROW_H;
                    self.offset = self.offset.min(row_top).max(row_top + ROW_H - list_h);
                    area = area.vertical_scroll_offset(self.offset);
                }
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(list), |ui| {
                    ui.set_clip_rect(list);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let out = area.max_height(list_h).show_rows(ui, ROW_H, rows.len(), |ui, range| {
                        for i in range {
                            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                            let back = rect.shrink2(vec2(4.0, 1.0));
                            if i == self.selected {
                                ui.painter().rect_filled(back, 4.0, theme::sel_fill());
                            } else if resp.hovered() {
                                ui.painter().rect_filled(back, 4.0, theme::hover());
                            }
                            paint_row(ui, rect, &rows[i]);
                            if resp.clicked() {
                                event = Event::Click(i);
                            }
                        }
                    });
                    self.offset = out.state.offset.y;
                });
            });
        event
    }
}

/// `text` with its marks, shortened in the middle to `max` points so a path keeps its start
/// and the folder name at its end.
fn fit(text: &str, hits: &[usize], max: f32, width_of: impl Fn(char) -> f32) -> Vec<(char, bool)> {
    let mut all: Vec<(char, bool)> = text.chars().map(|c| (c, false)).collect();
    for &i in hits {
        if let Some(c) = all.get_mut(i) {
            c.1 = true;
        }
    }
    let widths: Vec<f32> = all.iter().map(|c| width_of(c.0)).collect();
    if widths.iter().sum::<f32>() <= max {
        return all;
    }
    let head = all.len().min(3);
    let mut used = widths[..head].iter().sum::<f32>() + width_of('…');
    let mut tail = all.len();
    while tail > head && used + widths[tail - 1] <= max {
        tail -= 1;
        used += widths[tail];
    }
    let mut out = all[..head].to_vec();
    out.push(('…', false));
    out.extend_from_slice(&all[tail..]);
    out
}

/// The name with the typed letters picked out, the second name dimmed, the hint on the right.
fn paint_row(ui: &egui::Ui, rect: Rect, row: &Row) {
    let hint = ui.painter().layout_no_wrap(row.hint.clone(), FontId::proportional(12.5), theme::subtext());
    let hint_pos = pos2(rect.right() - 16.0 - hint.size().x, rect.center().y - hint.size().y / 2.0);
    let name_area = Rect::from_min_max(rect.min, pos2(hint_pos.x - 10.0, rect.bottom()));

    let (big, small) = (FontId::proportional(14.0), FontId::proportional(12.0));
    let sub = if row.sub.is_empty() { String::new() } else { format!("   {}", row.sub) };
    let sub_hits: Vec<usize> = row.sub_hits.iter().map(|i| i + 3).collect();
    let name = ui.fonts(|f| {
        let sub_w: f32 = sub.chars().map(|c| f.glyph_width(&small, c)).sum();
        let room = (name_area.width() - 18.0 - sub_w).max(80.0);
        let title = fit(&row.title, &row.title_hits, room, |c| f.glyph_width(&big, c));
        let sub = sub.chars().enumerate().map(|(i, c)| (c, sub_hits.contains(&i)));

        let mut job = LayoutJob::default();
        let mut add = |ch: char, marked: bool, font: &FontId, color: Color32| {
            let format = egui::TextFormat {
                font_id: font.clone(),
                color: if marked { theme::accent() } else { color },
                underline: if marked { egui::Stroke::new(1.0_f32, theme::accent()) } else { egui::Stroke::NONE },
                valign: egui::Align::Center,
                ..Default::default()
            };
            job.append(&ch.to_string(), 0.0, format);
        };
        for (ch, marked) in title {
            add(ch, marked, &big, theme::text());
        }
        for (ch, marked) in sub {
            add(ch, marked, &small, theme::subtext());
        }
        job.wrap.max_width = f32::INFINITY;
        f.layout_job(job)
    });
    ui.painter()
        .with_clip_rect(name_area.intersect(ui.clip_rect()))
        .galley(pos2(rect.left() + 14.0, rect.center().y - name.size().y / 2.0), name, theme::text());
    ui.painter().galley(hint_pos, hint, theme::subtext());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_paths_keep_both_ends() {
        let short = fit(r"C:\aaaaaaaaaaaaaaaa\Downloads", &[], 14.0, |_| 1.0);
        let text: String = short.iter().map(|c| c.0).collect();
        assert_eq!(text, r"C:\…\Downloads");
        assert_eq!(fit("abc", &[1], 10.0, |_| 1.0), vec![('a', false), ('b', true), ('c', false)]);
    }
}
