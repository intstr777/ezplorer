//! Puts Ezplorer's icon (assets/ezplorer.ico) into ezplorer.exe, so File Explorer, the taskbar
//! and shortcuts show it. The .ico is turned into a Windows resource file (.res) here, by hand,
//! so no resource compiler has to be installed; the MSVC linker takes the .res as it is.

use std::path::PathBuf;

const ICON: &str = "assets/ezplorer.ico";
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed={ICON}");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !(windows && msvc) {
        return;
    }
    let ico = std::fs::read(ICON).expect("assets/ezplorer.ico");
    let res = icon_resources(&ico).expect("assets/ezplorer.ico is not an icon file");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("ezplorer-icon.res");
    std::fs::write(&out, res).unwrap();
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// An .ico's images as RT_ICON resources 1..n plus the RT_GROUP_ICON 1 that lists them.
fn icon_resources(ico: &[u8]) -> Option<Vec<u8>> {
    let u16_at = |i: usize| Some(u16::from_le_bytes(ico.get(i..i + 2)?.try_into().ok()?));
    let u32_at = |i: usize| Some(u32::from_le_bytes(ico.get(i..i + 4)?.try_into().ok()?));
    if u16_at(0)? != 0 || u16_at(2)? != 1 {
        return None;
    }
    let count = u16_at(4)? as usize;
    let mut res = Vec::new();
    // a .res file starts with an empty entry
    entry(&mut res, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(count as u16).to_le_bytes());
    for n in 0..count {
        let at = 6 + 16 * n;
        let (size, offset) = (u32_at(at + 8)? as usize, u32_at(at + 12)? as usize);
        let image = ico.get(offset..offset + size)?;
        let id = (n + 1) as u16;
        entry(&mut res, RT_ICON, id, 0x1010, image);
        // width, height, colours, reserved, planes, bits per pixel, size: as in the .ico
        group.extend_from_slice(ico.get(at..at + 12)?);
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);
    Some(res)
}

/// One resource: its header (type and name as numbers, neutral language) and its data, each
/// padded to four bytes.
fn entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    let header_size: u32 = 32;
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&header_size.to_le_bytes());
    for number in [kind, name] {
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
        out.extend_from_slice(&number.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // data version
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // language: neutral
    out.extend_from_slice(&0u32.to_le_bytes()); // version
    out.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}
