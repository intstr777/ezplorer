//! Simple drawn icons (no artwork copied from the original).

use crate::fsops::Kind;
use eframe::egui::{self, pos2, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke};

pub fn folder(p: &Painter, r: Rect) {
    let w = r.width();
    let h = r.height();
    let x = r.left();
    let y = r.top();
    let rad = (w * 0.06).max(1.0);
    // back sheet with tab
    let tab = Rect::from_min_size(pos2(x + w * 0.04, y + h * 0.16), vec2(w * 0.40, h * 0.18));
    p.rect_filled(tab, rad, Color32::from_rgb(232, 170, 40));
    let back = Rect::from_min_size(pos2(x + w * 0.04, y + h * 0.24), vec2(w * 0.92, h * 0.62));
    p.rect_filled(back, rad, Color32::from_rgb(232, 170, 40));
    // paper peeking out
    let paper = Rect::from_min_size(pos2(x + w * 0.12, y + h * 0.30), vec2(w * 0.76, h * 0.40));
    p.rect_filled(paper, rad * 0.5, Color32::from_rgb(250, 250, 250));
    // front flap
    let front = Rect::from_min_size(pos2(x + w * 0.04, y + h * 0.38), vec2(w * 0.92, h * 0.48));
    p.rect_filled(front, rad, Color32::from_rgb(255, 205, 80));
}

fn kind_color(k: Kind) -> Option<Color32> {
    Some(match k {
        Kind::Image => Color32::from_rgb(46, 160, 90),
        Kind::Video => Color32::from_rgb(130, 80, 200),
        Kind::Audio => Color32::from_rgb(235, 120, 40),
        Kind::Archive => Color32::from_rgb(160, 110, 60),
        Kind::Code => Color32::from_rgb(40, 110, 200),
        Kind::Program => Color32::from_rgb(80, 100, 130),
        Kind::Document => Color32::from_rgb(30, 90, 180),
        Kind::Pdf => Color32::from_rgb(200, 40, 40),
        Kind::Text => Color32::from_rgb(120, 120, 120),
        Kind::Other | Kind::Folder => return None,
    })
}

pub fn file(p: &Painter, r: Rect, kind: Kind, ext: &str) {
    let w = r.width();
    let h = r.height();
    let page_w = w * 0.70;
    let left = r.center().x - page_w / 2.0;
    let top = r.top() + h * 0.06;
    let bottom = r.bottom() - h * 0.06;
    let right = left + page_w;
    let fold = page_w * 0.30;
    let outline = Color32::from_rgb(150, 150, 150);
    let pts = vec![
        pos2(left, top),
        pos2(right - fold, top),
        pos2(right, top + fold),
        pos2(right, bottom),
        pos2(left, bottom),
    ];
    p.add(Shape::convex_polygon(pts.clone(), Color32::WHITE, Stroke::NONE));
    p.add(Shape::closed_line(pts, Stroke::new(1.0_f32, outline)));
    p.add(Shape::convex_polygon(
        vec![pos2(right - fold, top), pos2(right, top + fold), pos2(right - fold, top + fold)],
        Color32::from_rgb(225, 225, 225),
        Stroke::new(1.0_f32, outline),
    ));
    if let Some(c) = kind_color(kind) {
        let band = Rect::from_min_max(
            pos2(left + page_w * 0.12, bottom - h * 0.32),
            pos2(right - page_w * 0.12, bottom - h * 0.10),
        );
        p.rect_filled(band, 2.0, c);
        if w >= 40.0 && !ext.is_empty() {
            let label: String = ext.to_uppercase().chars().take(4).collect();
            p.text(
                band.center(),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional((h * 0.13).clamp(8.0, 16.0)),
                Color32::WHITE,
            );
        }
    } else {
        // a few text lines
        let n = 3;
        for i in 0..n {
            let y = top + fold + (bottom - top - fold) * (0.2 + 0.2 * i as f32);
            p.line_segment(
                [pos2(left + page_w * 0.18, y), pos2(right - page_w * 0.18, y)],
                Stroke::new((h * 0.03).max(1.0), Color32::from_rgb(200, 200, 200)),
            );
        }
    }
}

pub fn drive(p: &Painter, r: Rect) {
    let body = Rect::from_center_size(r.center(), vec2(r.width() * 0.86, r.height() * 0.46));
    p.rect_filled(body, r.width() * 0.08, Color32::from_rgb(120, 130, 145));
    let face = body.shrink(r.width() * 0.05);
    p.rect_filled(face, r.width() * 0.05, Color32::from_rgb(200, 205, 212));
    p.circle_filled(
        pos2(face.right() - face.height() * 0.5, face.center().y),
        face.height() * 0.18,
        Color32::from_rgb(40, 200, 90),
    );
}

pub fn pc(p: &Painter, r: Rect) {
    let screen = Rect::from_min_max(
        pos2(r.left() + r.width() * 0.08, r.top() + r.height() * 0.14),
        pos2(r.right() - r.width() * 0.08, r.top() + r.height() * 0.70),
    );
    p.rect_filled(screen, r.width() * 0.06, Color32::from_rgb(60, 70, 85));
    p.rect_filled(screen.shrink(r.width() * 0.06), 1.0, Color32::from_rgb(80, 160, 230));
    let stand = Rect::from_center_size(
        pos2(r.center().x, r.top() + r.height() * 0.80),
        vec2(r.width() * 0.12, r.height() * 0.14),
    );
    p.rect_filled(stand, 0.0, Color32::from_rgb(90, 100, 115));
    let base = Rect::from_center_size(
        pos2(r.center().x, r.top() + r.height() * 0.88),
        vec2(r.width() * 0.46, r.height() * 0.06),
    );
    p.rect_filled(base, 2.0, Color32::from_rgb(90, 100, 115));
}

pub fn home(p: &Painter, r: Rect) {
    let c = Color32::from_rgb(230, 120, 60);
    let w = r.width();
    let h = r.height();
    let roof = vec![
        pos2(r.center().x, r.top() + h * 0.12),
        pos2(r.right() - w * 0.06, r.top() + h * 0.50),
        pos2(r.left() + w * 0.06, r.top() + h * 0.50),
    ];
    p.add(Shape::convex_polygon(roof, c, Stroke::NONE));
    let body = Rect::from_min_max(
        pos2(r.left() + w * 0.20, r.top() + h * 0.46),
        pos2(r.right() - w * 0.20, r.bottom() - h * 0.10),
    );
    p.rect_filled(body, 1.0, c);
    let door = Rect::from_min_max(
        pos2(r.center().x - w * 0.09, r.top() + h * 0.62),
        pos2(r.center().x + w * 0.09, r.bottom() - h * 0.10),
    );
    p.rect_filled(door, 1.0, Color32::WHITE);
}

/// Folder icon with a small coloured mark for the well-known folders.
pub fn known(p: &Painter, r: Rect, kind: crate::platform::KnownKind) {
    use crate::platform::KnownKind as K;
    let c = match kind {
        K::Desktop => Color32::from_rgb(40, 140, 220),
        K::Downloads => Color32::from_rgb(30, 160, 110),
        K::Documents => Color32::from_rgb(90, 110, 140),
        K::Pictures => Color32::from_rgb(60, 150, 220),
        K::Music => Color32::from_rgb(230, 100, 60),
        K::Videos => Color32::from_rgb(140, 80, 200),
    };
    folder(p, r);
    let mark = Rect::from_center_size(
        pos2(r.center().x, r.top() + r.height() * 0.62),
        vec2(r.width() * 0.34, r.height() * 0.26),
    );
    p.rect_filled(mark, r.width() * 0.05, c);
    let s = Stroke::new((r.width() * 0.05).max(1.0), Color32::WHITE);
    let m = mark.center();
    let d = mark.height() * 0.28;
    match kind {
        K::Downloads => {
            p.line_segment([pos2(m.x, m.y - d), pos2(m.x, m.y + d)], s);
            p.line_segment([pos2(m.x - d, m.y), pos2(m.x, m.y + d)], s);
            p.line_segment([pos2(m.x + d, m.y), pos2(m.x, m.y + d)], s);
        }
        K::Music => {
            p.circle_filled(pos2(m.x - d * 0.4, m.y + d * 0.5), d * 0.45, Color32::WHITE);
            p.line_segment([pos2(m.x, m.y + d * 0.5), pos2(m.x, m.y - d)], s);
        }
        K::Videos => {
            p.add(Shape::convex_polygon(
                vec![pos2(m.x - d * 0.6, m.y - d), pos2(m.x + d, m.y), pos2(m.x - d * 0.6, m.y + d)],
                Color32::WHITE,
                Stroke::NONE,
            ));
        }
        K::Pictures => {
            p.add(Shape::convex_polygon(
                vec![pos2(m.x - d * 1.2, m.y + d), pos2(m.x - d * 0.2, m.y - d * 0.6), pos2(m.x + d * 0.8, m.y + d)],
                Color32::WHITE,
                Stroke::NONE,
            ));
            p.circle_filled(pos2(m.x + d * 0.9, m.y - d * 0.5), d * 0.3, Color32::WHITE);
        }
        K::Documents => {
            for i in 0..3 {
                let y = m.y - d + d * i as f32;
                p.line_segment([pos2(m.x - d, y), pos2(m.x + d, y)], s);
            }
        }
        K::Desktop => {
            let scr = Rect::from_center_size(m, vec2(d * 2.4, d * 1.6));
            p.rect_stroke(scr, 1.0, s, egui::StrokeKind::Inside);
        }
    }
}

pub fn chevron(p: &Painter, center: Pos2, open: bool, color: Color32) {
    let s = Stroke::new(1.3_f32, color);
    let d = 3.5;
    if open {
        p.line_segment([pos2(center.x - d, center.y - d * 0.5), pos2(center.x, center.y + d * 0.5)], s);
        p.line_segment([pos2(center.x, center.y + d * 0.5), pos2(center.x + d, center.y - d * 0.5)], s);
    } else {
        p.line_segment([pos2(center.x - d * 0.5, center.y - d), pos2(center.x + d * 0.5, center.y)], s);
        p.line_segment([pos2(center.x + d * 0.5, center.y), pos2(center.x - d * 0.5, center.y + d)], s);
    }
}
