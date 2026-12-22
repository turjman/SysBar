//! Settings in HKCU\Software\SysBar (the same values the Qt version kept), the Run key,
//! and the few Windows settings SysBar follows.

use std::ptr;

use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

pub const KEY: &str = "Software\\SysBar";
pub const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const EXPLORER: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn read(sub: &str, name: &str) -> Option<(u32, Vec<u8>)> {
    let (s, n) = (wide(sub), wide(name));
    let (mut ty, mut len) = (0u32, 0u32);
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, s.as_ptr(), n.as_ptr(), RRF_RT_ANY, &mut ty, ptr::null_mut(), &mut len) != 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize + 2];
        let mut got = buf.len() as u32;
        if RegGetValueW(HKEY_CURRENT_USER, s.as_ptr(), n.as_ptr(), RRF_RT_ANY, &mut ty, buf.as_mut_ptr().cast(), &mut got) != 0 {
            return None;
        }
        buf.truncate(got as usize);
        Some((ty, buf))
    }
}

fn text(b: &[u8]) -> String {
    let w: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0).collect();
    String::from_utf16_lossy(&w)
}

/// A number, whichever way it was stored: Qt wrote some as text, a DWORD or a QWORD.
pub fn get_num(sub: &str, name: &str) -> Option<i64> {
    let (ty, b) = read(sub, name)?;
    match ty {
        REG_DWORD if b.len() >= 4 => Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64),
        REG_QWORD if b.len() >= 8 => Some(i64::from_le_bytes(b[..8].try_into().ok()?)),
        REG_SZ | REG_EXPAND_SZ => text(&b).trim().parse().ok(),
        _ => None,
    }
}

pub fn get_str(sub: &str, name: &str) -> Option<String> {
    match read(sub, name)? {
        (REG_SZ | REG_EXPAND_SZ, b) => Some(text(&b)),
        _ => None,
    }
}

fn set(sub: &str, name: &str, ty: u32, data: &[u8]) {
    let (s, n) = (wide(sub), wide(name));
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, s.as_ptr(), n.as_ptr(), ty, data.as_ptr().cast(), data.len() as u32);
    }
}

pub fn set_str(sub: &str, name: &str, v: &str) {
    let w = wide(v);
    let bytes: Vec<u8> = w.iter().flat_map(|c| c.to_le_bytes()).collect();
    set(sub, name, REG_SZ, &bytes);
}

pub fn set_dword(sub: &str, name: &str, v: i32) {
    set(sub, name, REG_DWORD, &v.to_le_bytes());
}

pub fn set_qword(sub: &str, name: &str, v: u64) {
    set(sub, name, REG_QWORD, &v.to_le_bytes());
}

pub fn delete(sub: &str, name: &str) {
    let (s, n) = (wide(sub), wide(name));
    unsafe {
        RegDeleteKeyValueW(HKEY_CURRENT_USER, s.as_ptr(), n.as_ptr());
    }
}

pub fn save_totals(day: &str, down: u64, up: u64) {
    set_str(KEY, "day", day);
    set_qword(KEY, "todayIn", down);
    set_qword(KEY, "todayOut", up);
}

pub fn taskbar_light() -> bool {
    get_num(PERSONALIZE, "SystemUsesLightTheme") == Some(1)
}

/// Explorer's taskbar settings: TaskbarAl (centred) and TaskbarDa (the Widgets button), both on
/// when the value is missing.
pub fn explorer_flag(name: &str) -> bool {
    get_num(EXPLORER, name).unwrap_or(1) != 0
}

pub fn today() -> String {
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
}
