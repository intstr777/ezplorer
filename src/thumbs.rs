//! Icons and thumbnails from Windows itself: shell32's IShellItemImageFactory::GetImage, the
//! same source File Explorer uses. It returns the real icon of any file, folder, drive or
//! place (with the computer's file associations and custom folder icons), and thumbnails from
//! every thumbnail handler installed (photos, videos, PDF, Office files...).
//! Work happens on a worker thread; results become textures on the UI thread.

use eframe::egui::{self, ColorImage, TextureHandle};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    /// The icon only (lists, tree, tabs).
    Icon,
    /// A thumbnail when the file has one, otherwise its icon (icon views, side pane).
    Thumb,
    /// A thumbnail only, never an icon (the preview pane for files without a preview handler).
    ThumbOnly,
}

enum Slot {
    Loading,
    Ready(TextureHandle),
    Failed,
}

struct Request {
    key: String,
    name: String,
    size: u32,
    kind: Kind,
}

pub struct Thumbs {
    cache: HashMap<String, Slot>,
    req: Sender<Request>,
    res: Receiver<(String, Option<ColorImage>)>,
}

/// Sizes asked from Windows (pixels); a request is rounded up to one of these.
const SIZES: [u32; 9] = [16, 20, 24, 32, 48, 64, 96, 128, 256];

pub fn bucket(px: f32) -> u32 {
    let px = px.ceil().max(16.0) as u32;
    SIZES.iter().copied().find(|s| *s >= px).unwrap_or(256)
}

/// Files whose icon is their own (programs, shortcuts...); other files share their type's icon.
fn own_icon(name: &str) -> bool {
    let lower = name.to_lowercase();
    [".exe", ".lnk", ".ico", ".url", ".msi", ".scr", ".cpl", ".appref-ms", ".library-ms"]
        .iter()
        .any(|e| lower.ends_with(e))
}

impl Thumbs {
    pub fn new(ctx: egui::Context) -> Self {
        let (req, req_rx) = channel::<Request>();
        let (res_tx, res) = channel();
        std::thread::spawn(move || {
            #[cfg(windows)]
            unsafe {
                use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            while let Ok(r) = req_rx.recv() {
                let img = load(&r.name, r.size, r.kind);
                if res_tx.send((r.key, img)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self {
            cache: HashMap::new(),
            req,
            res,
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((key, img)) = self.res.try_recv() {
            let slot = match img {
                Some(img) => Slot::Ready(ctx.load_texture(key.clone(), img, egui::TextureOptions::LINEAR)),
                None => Slot::Failed,
            };
            self.cache.insert(key, slot);
        }
    }

    /// The picture for a path or shell name (e.g. "::{CLSID}"), loading it if needed.
    /// `is_file` lets plain files share one icon per type.
    pub fn get(&mut self, name: &str, is_file: bool, px: f32, kind: Kind) -> Option<&TextureHandle> {
        let size = bucket(px);
        let key = if kind == Kind::Icon && is_file && !own_icon(name) {
            let ext = std::path::Path::new(name)
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            format!("ext:{}|{}|i", ext, size)
        } else {
            format!("{}|{}|{}", name, size, match kind { Kind::Icon => "i", Kind::Thumb => "t", Kind::ThumbOnly => "o" })
        };
        if !self.cache.contains_key(&key) {
            self.cache.insert(key.clone(), Slot::Loading);
            let _ = self.req.send(Request { key, name: name.to_string(), size, kind });
            return None;
        }
        match self.cache.get(&key) {
            Some(Slot::Ready(t)) => Some(t),
            _ => None,
        }
    }

    /// Whether Windows had no picture for this request (after get asked for it).
    pub fn failed(&self, name: &str, px: f32, kind: Kind) -> bool {
        let key = format!("{}|{}|{}", name, bucket(px), match kind { Kind::Icon => "i", Kind::Thumb => "t", Kind::ThumbOnly => "o" });
        matches!(self.cache.get(&key), Some(Slot::Failed))
    }

    /// Forget pictures of a path (after it changed, moved or was deleted).
    pub fn forget(&mut self, path: &std::path::Path) {
        let p = format!("{}|", path.to_string_lossy());
        self.cache.retain(|k, _| !k.starts_with(&p));
    }
}

#[cfg(windows)]
fn load(name: &str, size: u32, kind: Kind) -> Option<ColorImage> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let flags = match kind {
            Kind::Icon => SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            Kind::Thumb => SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK,
            Kind::ThumbOnly => SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
        };
        let s = size as i32;
        let hbm = item.GetImage(SIZE { cx: s, cy: s }, flags).ok()?;
        let mut bm = BITMAP::default();
        GetObjectW(hbm, std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut BITMAP as *mut _));
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        if w <= 0 || h <= 0 {
            let _ = DeleteObject(hbm);
            return None;
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h; // top-down rows
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let lines = GetDIBits(dc, hbm, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(hbm);
        if lines == 0 {
            return None;
        }
        // BGRA -> RGBA; photos come without alpha (all zero), icons with premultiplied alpha
        let no_alpha = px.chunks_exact(4).all(|c| c[3] == 0);
        for c in px.chunks_exact_mut(4) {
            c.swap(0, 2);
            if no_alpha {
                c[3] = 255;
            }
        }
        Some(ColorImage::from_rgba_premultiplied([w as usize, h as usize], &px))
    }
}

#[cfg(not(windows))]
fn load(_name: &str, _size: u32, _kind: Kind) -> Option<ColorImage> {
    None
}
