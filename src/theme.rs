//! Ezplorer's colours: the Windows 11 light look, a dark one, and the chosen accent.

use eframe::egui::{self, Color32, Stroke};
use std::cell::Cell;

/// Accent colours: name, on light, on dark.
pub const ACCENTS: &[(&str, Color32, Color32)] = &[
    ("파랑", Color32::from_rgb(0, 103, 192), Color32::from_rgb(76, 194, 255)),
    ("청록", Color32::from_rgb(0, 120, 125), Color32::from_rgb(70, 205, 200)),
    ("초록", Color32::from_rgb(16, 124, 16), Color32::from_rgb(108, 203, 95)),
    ("보라", Color32::from_rgb(107, 70, 193), Color32::from_rgb(180, 150, 255)),
    ("분홍", Color32::from_rgb(191, 0, 119), Color32::from_rgb(255, 135, 195)),
    ("주황", Color32::from_rgb(188, 75, 9), Color32::from_rgb(255, 160, 90)),
];

#[derive(Clone, Copy)]
pub struct Colours {
    dark: bool,
    accent: Color32,
    sel_fill: Color32,
    sel_stroke: Color32,
    hover: Color32,
    bar: Color32,
    surface: Color32,
    text: Color32,
    subtext: Color32,
    disabled: Color32,
    faded: Color32,
    border: Color32,
    nav_sel: Color32,
    track: Color32,
    danger: Color32,
}

/// `share` of `top` over `base`.
fn mix(base: Color32, top: Color32, share: f32) -> Color32 {
    let one = |b: u8, t: u8| (b as f32 + (t as f32 - b as f32) * share).round() as u8;
    Color32::from_rgb(one(base.r(), top.r()), one(base.g(), top.g()), one(base.b(), top.b()))
}

fn colours(dark: bool, accent: usize) -> Colours {
    let index = if accent < ACCENTS.len() { accent } else { 0 };
    let (_, on_light, on_dark) = ACCENTS[index];
    if dark {
        let surface = Color32::from_rgb(25, 25, 25);
        Colours {
            dark,
            accent: on_dark,
            sel_fill: mix(surface, on_dark, 0.24),
            sel_stroke: mix(surface, on_dark, 0.42),
            hover: Color32::from_rgb(45, 45, 45),
            bar: Color32::from_rgb(44, 44, 44),
            surface,
            text: Color32::from_rgb(240, 240, 240),
            subtext: Color32::from_rgb(170, 170, 170),
            disabled: Color32::from_rgb(100, 100, 100),
            faded: Color32::from_rgba_unmultiplied(240, 240, 240, 120),
            border: Color32::from_rgb(62, 62, 62),
            nav_sel: Color32::from_rgb(56, 56, 56),
            track: Color32::from_rgb(70, 70, 70),
            danger: Color32::from_rgb(255, 153, 164),
        }
    } else {
        // Windows' own blues for the default accent
        let (sel_fill, sel_stroke, hover) = if index == 0 {
            (Color32::from_rgb(204, 232, 255), Color32::from_rgb(153, 209, 255), Color32::from_rgb(229, 243, 255))
        } else {
            let white = Color32::WHITE;
            (mix(white, on_light, 0.18), mix(white, on_light, 0.38), mix(white, on_light, 0.08))
        };
        Colours {
            dark,
            accent: on_light,
            sel_fill,
            sel_stroke,
            hover,
            bar: Color32::from_rgb(249, 250, 252),
            surface: Color32::WHITE,
            text: Color32::from_rgb(26, 26, 26),
            subtext: Color32::from_rgb(100, 100, 100),
            disabled: Color32::from_rgb(175, 175, 175),
            faded: Color32::from_rgba_unmultiplied(26, 26, 26, 130),
            border: Color32::from_rgb(222, 225, 230),
            nav_sel: Color32::from_rgb(225, 232, 241),
            track: Color32::from_rgb(220, 220, 220),
            danger: Color32::from_rgb(180, 30, 40),
        }
    }
}

thread_local! {
    // everything is drawn on the window's thread
    static NOW: Cell<Colours> = Cell::new(colours(false, 0));
}

macro_rules! getters {
    ($($name:ident),*) => {
        $(pub fn $name() -> Color32 {
            NOW.with(|now| now.get().$name)
        })*
    };
}
getters!(accent, sel_fill, sel_stroke, hover, bar, surface, text, subtext, disabled, faded, border, nav_sel, track, danger);

/// A see-through wash for hovered buttons: darker on light, lighter on dark.
pub fn wash(alpha: u8) -> Color32 {
    if NOW.with(|now| now.get().dark) {
        // not from_white_alpha: that brightens the colours themselves, so it glows on black
        Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha)
    } else {
        Color32::from_black_alpha(alpha)
    }
}

/// What to write on a patch of accent colour.
pub fn on_accent() -> Color32 {
    if NOW.with(|now| now.get().dark) {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

pub fn install(ctx: &egui::Context, dark: bool, accent_index: usize) {
    NOW.with(|now| now.set(colours(dark, accent_index)));
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = surface();
    v.window_fill = if dark { bar() } else { surface() };
    v.extreme_bg_color = surface();
    v.faint_bg_color = wash(8);
    v.window_stroke = Stroke::new(1.0_f32, border());
    v.hyperlink_color = accent();
    v.selection.bg_fill = if dark || accent_index != 0 { sel_stroke() } else { Color32::from_rgb(153, 201, 255) };
    v.selection.stroke = Stroke::new(1.0_f32, if dark { text() } else { accent() });
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, text());
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, border());
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, text());
    v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, text());
    v.widgets.hovered.weak_bg_fill = wash(14);
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.active.fg_stroke = Stroke::new(2.0_f32, text());
    v.widgets.active.weak_bg_fill = wash(24);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, text());
    v.widgets.open.weak_bg_fill = wash(18);
    ctx.all_styles_mut(move |style| style.visuals = v.clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light_of(c: Color32) -> f32 {
        let one = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * one(c.r()) + 0.7152 * one(c.g()) + 0.0722 * one(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (light_of(a), light_of(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_theme_and_accent_can_be_read() {
        for dark in [false, true] {
            for i in 0..ACCENTS.len() {
                let c = colours(dark, i);
                for back in [c.surface, c.bar, c.sel_fill, c.hover] {
                    assert!(contrast(c.text, back) >= 4.5, "text, dark={dark} accent={i}");
                }
                assert!(contrast(c.subtext, c.surface) >= 4.5, "subtext, dark={dark}");
                assert!(contrast(c.accent, c.surface) >= 4.5, "accent, dark={dark} accent={i}");
            }
        }
    }
}
