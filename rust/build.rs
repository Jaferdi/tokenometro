//! Puts `assets/icon.ico` in the Windows executable.
//!
//! The linker accepts a compiled resource file, so it is written here by hand:
//! that avoids a build dependency and the need for `rc.exe`.

use std::path::Path;
use std::{env, fs};

const ICON: &str = "assets/icon.ico";
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const ICO_HEADER: usize = 6;
const ICO_ENTRY: usize = 16;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    let target = |key: &str| env::var(key).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") != "windows" || target("CARGO_CFG_TARGET_ENV") != "msvc" {
        return;
    }
    let ico = fs::read(ICON).expect("assets/icon.ico can be read");
    let out = Path::new(&env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("icon.res");
    fs::write(&out, resource_file(&ico)).expect("icon.res can be written");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

fn resource_file(ico: &[u8]) -> Vec<u8> {
    let u32_at = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes([ico[4], ico[5]]);

    let mut res = Vec::new();
    // An empty entry marks the file as a 32-bit resource file.
    push_resource(&mut res, 0, 0, &[]);
    let mut group = ico[..ICO_HEADER].to_vec();
    for id in 1..=count {
        let entry = ICO_HEADER + (id as usize - 1) * ICO_ENTRY;
        let (size, offset) = (u32_at(entry + 8), u32_at(entry + 12));
        push_resource(&mut res, RT_ICON, id, &ico[offset..offset + size]);
        // The same entry as in the .ico, with the resource id in place of the file offset.
        group.extend_from_slice(&ico[entry..entry + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    push_resource(&mut res, RT_GROUP_ICON, 1, &group);
    res
}

fn push_resource(res: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    const HEADER_SIZE: u32 = 32;
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&HEADER_SIZE.to_le_bytes());
    for ordinal in [kind, id] {
        res.extend_from_slice(&0xffff_u16.to_le_bytes());
        res.extend_from_slice(&ordinal.to_le_bytes());
    }
    // Data version, flags, language, version and characteristics: none is needed.
    res.extend_from_slice(&[0; 16]);
    res.extend_from_slice(data);
    res.resize(res.len().next_multiple_of(4), 0);
}
