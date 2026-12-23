//! SysBar: network speed, today's traffic, CPU, GPU and SSD readings in a small window that sits
//! on the taskbar.
//!
//! It replaces TrafficMonitor without its two problems:
//! - No kernel driver of its own. TrafficMonitor loads a renamed WinRing0 driver, which Defender
//!   flags. SysBar reads what Windows gives a normal user (see sensors.rs); the CPU temperature
//!   comes from a separate elevated helper through the signed PawnIO driver.
//! - Nothing inside Explorer. TrafficMonitor puts its window into the taskbar (SetParent into
//!   Shell_TrayWnd), so a slow paint of its window stalls Explorer. SysBar is its own top-most
//!   window placed over the taskbar; it only reads the taskbar's position and sends Explorer no
//!   messages.
//!
//! It stands on its own: one exe with the C runtime linked in (no Qt, no DLLs beside it), the
//! readings on a thread of their own so the window never waits for a busy disk or driver, and a
//! priority above normal so it keeps painting while the PC is loaded.

#![windows_subsystem = "windows"]

mod sensor_block;
mod sensors;
mod settings;

use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::{mem, ptr, thread};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use sensors::{Readings, GPU_ASLEEP, WM_READINGS};
use settings::{wide, KEY, RUN_KEY};

const WM_RELAYOUT: u32 = WM_APP + 2;
const TIMER_TICK: usize = 1;
const TIMER_RAISE: usize = 2;
const PAD: i32 = 2;

const ID_DOCK_LEFT: usize = 1;
const ID_DOCK_RIGHT: usize = 2;
const ID_SIZE_9PT: usize = 10; // 10..=13 for 9..=12 pt
const ID_AUTOSTART: usize = 20;
const ID_RESET: usize = 21;
const ID_EXIT: usize = 22;

fn bytes_text(b: f64) -> String {
    // The next unit from 1000 on, so a value never needs four digits and the columns stay narrow.
    const K: f64 = 1024.0;
    if b < 1000.0 {
        format!("{} B", b.round() as u64)
    } else if b < 1000.0 * K {
        format!("{:.1} KB", b / K)
    } else if b < 1000.0 * K * K {
        format!("{:.1} MB", b / (K * K))
    } else {
        format!("{:.2} GB", b / (K * K * K))
    }
}

fn no_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

struct App {
    hwnd: HWND,
    tip: HWND,
    tip_text: Vec<u16>,
    shared: Arc<Mutex<Readings>>,
    shown: Readings,
    font: HFONT,
    font_pt: i32,
    dpi: u32,
    col_w: [i32; 3],
    gap: i32,
    width: i32,
    height: i32,
    dock: String, // "left" after the Widgets button, "right" beside the clock, or "free" where dragged
    free_pos: POINT,
    hidden: bool,
    drag: Option<(POINT, POINT)>, // the cursor and the window's corner when the button went down
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// The app, unless a handler further up the stack has it (a message sent while it runs): then
/// None, and the message is dropped or posted again.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

impl App {
    fn cells(&self) -> [[String; 2]; 3] {
        let r = &self.shown;
        let deg = |t: i32| if t < 0 { "--".to_string() } else { format!("{t} °C") };
        // The temperature when the helper gives one; else the load, so the cell still says something.
        let cpu = if r.cpu_temp >= 0 {
            deg(r.cpu_temp)
        } else if r.cpu_load < 0 {
            "--".to_string()
        } else {
            format!("{} %", r.cpu_load)
        };
        let gpu = if r.gpu_temp == GPU_ASLEEP { "sleep".to_string() } else { deg(r.gpu_temp) };
        [
            [format!("↑: {}/s", bytes_text(r.up)), format!("↓: {}/s", bytes_text(r.down))],
            [format!("CPU: {cpu}"), format!("GPU: {gpu}")],
            [format!("SSD: {}", deg(r.disk_temp)), format!("Total traffic: {}", bytes_text((r.today_in + r.today_out) as f64))],
        ]
    }

    /// The font and the window's size for the screen's scaling. Fixed column widths from the
    /// widest text each column can show: the numbers change every second and the window must
    /// not jump.
    unsafe fn relayout(&mut self) {
        self.dpi = GetDpiForWindow(self.hwnd).max(96);
        if !self.font.is_null() {
            DeleteObject(self.font);
        }
        let px = (self.font_pt as i64 * self.dpi as i64 + 36) / 72;
        self.font = CreateFontW(-(px as i32), 0, 0, 0, FW_NORMAL as i32, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32,
                                CLIP_DEFAULT_PRECIS as u32, ANTIALIASED_QUALITY as u32, DEFAULT_PITCH as u32, wide("Segoe UI").as_ptr());
        let dc = CreateCompatibleDC(ptr::null_mut());
        let old = SelectObject(dc, self.font);
        let width = |s: &str| {
            let w = no_nul(s);
            let mut sz = SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32, &mut sz);
            sz.cx
        };
        let widest = |a: &str, b: &str| width(a).max(width(b));
        self.gap = width("M");
        self.col_w = [
            widest("↓: 999.9 KB/s", "↓: 999.9 MB/s"),
            widest("CPU: 100 %", "GPU: 100 °C").max(width("GPU: sleep")),
            widest("SSD: 100 °C", "Total traffic: 999.9 MB"),
        ];
        let mut tm: TEXTMETRICW = mem::zeroed();
        GetTextMetricsW(dc, &mut tm);
        SelectObject(dc, old);
        DeleteDC(dc);
        self.width = PAD * 2 + self.col_w.iter().sum::<i32>() + self.gap * 2;
        self.height = tm.tmHeight * 2 + 2;
        SetWindowPos(self.hwnd, ptr::null_mut(), 0, 0, self.width, self.height, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    }

    /// Paints the text into a 32-bit picture and hands it to Windows with per-pixel alpha (a
    /// layered window), so the taskbar shows through around the letters. GDI draws white on
    /// black with grey anti-aliasing; that grey becomes each pixel's alpha.
    unsafe fn render(&self) {
        let (w, h) = (self.width, self.height);
        if w <= 0 || h <= 0 {
            return;
        }
        let screen = GetDC(ptr::null_mut());
        let mem_dc = CreateCompatibleDC(screen);
        let mut bi: BITMAPINFO = mem::zeroed();
        bi.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h; // top-down
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        let bmp = CreateDIBSection(mem_dc, &bi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(ptr::null_mut(), screen);
            return;
        }
        let px = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (w * h) as usize);
        px.fill(0);
        let old_bmp = SelectObject(mem_dc, bmp);
        let old_font = SelectObject(mem_dc, self.font);
        SetBkMode(mem_dc, TRANSPARENT as _);
        SetTextColor(mem_dc, 0x00FF_FFFF);
        let lh = h / 2;
        let mut x = PAD;
        for (c, col) in self.cells().iter().enumerate() {
            for (r, text) in col.iter().enumerate() {
                let t = no_nul(text);
                let mut rc = RECT { left: x, top: r as i32 * lh, right: x + self.col_w[c], bottom: (r as i32 + 1) * lh };
                // The speeds right-aligned, so their digits stay put as they change and the blank
                // of a short value falls at the window's edge, not inside the readings.
                let align = if c == 0 { DT_RIGHT } else { DT_LEFT };
                DrawTextW(mem_dc, t.as_ptr(), t.len() as i32, &mut rc, align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            }
            x += self.col_w[c] + self.gap;
        }
        GdiFlush();
        let (tr, tg, tb) = if self.shown.light { (0x1b_u32, 0x1b_u32, 0x1b_u32) } else { (0xf3, 0xf3, 0xf3) };
        for p in px.iter_mut() {
            let a = (*p & 0xff).max((*p >> 8) & 0xff).max((*p >> 16) & 0xff);
            // Not fully clear: Windows lets a click through pixels that are wholly transparent.
            *p = if a == 0 {
                0x0100_0000
            } else {
                (a << 24) | ((tr * a / 255) << 16) | ((tg * a / 255) << 8) | (tb * a / 255)
            };
        }
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let size = SIZE { cx: w, cy: h };
        let src = POINT { x: 0, y: 0 };
        UpdateLayeredWindow(self.hwnd, screen, ptr::null(), &size, mem_dc, &src, 0, &blend, ULW_ALPHA);
        SelectObject(mem_dc, old_font);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(mem_dc);
        ReleaseDC(ptr::null_mut(), screen);
    }

    unsafe fn add_tip(&mut self) {
        self.tip_text = wide("SysBar");
        let ti = self.tool_info();
        SendMessageW(self.tip, TTM_ADDTOOLW, 0, &ti as *const TTTOOLINFOW as LPARAM);
        SendMessageW(self.tip, TTM_SETMAXTIPWIDTH, 0, 2000);
        SendMessageW(self.tip, TTM_SETDELAYTIME, TTDT_AUTOPOP as WPARAM, 30_000);
    }

    fn tool_info(&mut self) -> TTTOOLINFOW {
        TTTOOLINFOW {
            // The size without lpReserved: accepted by every version of the common controls.
            cbSize: (mem::size_of::<TTTOOLINFOW>() - mem::size_of::<usize>()) as u32,
            uFlags: TTF_IDISHWND | TTF_SUBCLASS,
            hwnd: self.hwnd,
            uId: self.hwnd as usize,
            rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            hinst: ptr::null_mut(),
            lpszText: self.tip_text.as_mut_ptr(),
            lParam: 0,
            lpReserved: ptr::null_mut(),
        }
    }

    unsafe fn update_tip(&mut self) {
        let r = &self.shown;
        let cpu = if r.cpu_temp >= 0 {
            format!("{} °C (package), load {} %", r.cpu_temp, r.cpu_load)
        } else {
            format!("load {} % (no temperature: {})", r.cpu_load, r.cpu_why)
        };
        let text = format!(
            "Download {}/s, upload {}/s\nToday: {} down, {} up\nAdapters: {}\nCPU: {}\nGPU: {}\nSSD: the Windows disk\n\n\
             Drag to move. Right-click for the options.",
            bytes_text(r.down),
            bytes_text(r.up),
            bytes_text(r.today_in as f64),
            bytes_text(r.today_out as f64),
            if r.adapters.is_empty() { "none connected".to_string() } else { r.adapters.join(", ") },
            cpu,
            if r.gpu_name.is_empty() {
                "no NVIDIA reading".to_string()
            } else if r.gpu_temp == GPU_ASLEEP {
                format!("{} (switched off while nothing uses it)", r.gpu_name)
            } else {
                r.gpu_name.clone()
            },
        );
        let w = wide(&text);
        if w != self.tip_text {
            self.tip_text = w;
            let ti = self.tool_info();
            SendMessageW(self.tip, TTM_UPDATETIPTEXTW, 0, &ti as *const TTTOOLINFOW as LPARAM);
        }
    }

    unsafe fn on_readings(&mut self) {
        self.shown = self.shared.lock().unwrap().clone();
        self.render();
        self.update_tip();
    }

    unsafe fn on_tick(&mut self) {
        if GetDpiForWindow(self.hwnd).max(96) != self.dpi {
            self.relayout();
            self.render();
        }
        if self.dock != "free" {
            self.place(); // the taskbar moved, the scaling changed, Explorer restarted
        }
    }

    /// Docked in the taskbar's free room: its left corner after the Widgets button (a centred
    /// taskbar), or left of the notification area. Runs every second so it follows a moved
    /// taskbar, a scaling change or an Explorer restart. Only window rectangles are read;
    /// Explorer gets no message.
    unsafe fn place(&mut self) {
        if self.dock == "free" {
            if !MonitorFromPoint(self.free_pos, MONITOR_DEFAULTTONULL).is_null() {
                self.move_to(self.free_pos.x, self.free_pos.y);
                return;
            }
            self.dock = "left".into(); // its screen is gone
        }
        let tray = FindWindowW(wide("Shell_TrayWnd").as_ptr(), ptr::null());
        let mut tb: RECT = mem::zeroed();
        if tray.is_null() || GetWindowRect(tray, &mut tb) == 0 {
            return;
        }
        // Fixed spots, never the Start button or the icons' edge: on a centred taskbar those
        // shift with every app opened or closed, and the readings would move with them.
        let scale = GetDpiForWindow(tray).max(96) as f64 / 96.0;
        let y = tb.top + (tb.bottom - tb.top - self.height) / 2;
        if self.dock == "left" && self.shown.centred {
            // After the Widgets (weather) button in the left corner, where TrafficMonitor sat.
            let after = if self.shown.widgets { 168.0 } else { 12.0 };
            self.move_to(tb.left + (after * scale).round() as i32, y);
            return;
        }
        let notify = FindWindowExW(tray, ptr::null_mut(), wide("TrayNotifyWnd").as_ptr(), ptr::null());
        let mut nr: RECT = mem::zeroed();
        let tray_left = if !notify.is_null() && GetWindowRect(notify, &mut nr) != 0 && nr.right > nr.left { nr.left } else { tb.right };
        self.move_to(tray_left - self.width - (8.0 * scale).round() as i32, y);
    }

    unsafe fn move_to(&self, x: i32, y: i32) {
        let mut r: RECT = mem::zeroed();
        GetWindowRect(self.hwnd, &mut r);
        if r.left != x || r.top != y {
            SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Hidden while a full-screen program (a video, a game, a slide show) covers its screen.
    unsafe fn full_screen_on_my_screen(&self) -> bool {
        let fg = GetForegroundWindow();
        if fg.is_null() || fg == self.hwnd {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, cls.as_mut_ptr(), cls.len() as i32).max(0) as usize;
        let cls = String::from_utf16_lossy(&cls[..n]);
        if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&cls.as_str()) {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        if mon != MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) {
            return false;
        }
        let mut mi: MONITORINFO = mem::zeroed();
        mi.cbSize = mem::size_of::<MONITORINFO>() as u32;
        let mut r: RECT = mem::zeroed();
        if GetMonitorInfoW(mon, &mut mi) == 0 || GetWindowRect(fg, &mut r) == 0 {
            return false;
        }
        r.left <= mi.rcMonitor.left && r.top <= mi.rcMonitor.top && r.right >= mi.rcMonitor.right && r.bottom >= mi.rcMonitor.bottom
    }

    /// Win 11 lifts the taskbar over every top-most window when it is clicked: put this one back
    /// on top often enough that it hardly blinks. It touches only this window.
    unsafe fn keep_on_top(&mut self) {
        if self.drag.is_some() {
            return;
        }
        let hide = self.full_screen_on_my_screen();
        if hide != self.hidden {
            self.hidden = hide;
            ShowWindow(self.hwnd, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE });
        }
        // Not while the tooltip is open: the raise would put this window over it. Owned windows
        // (the tooltip) go up with it, so they stay above the readings.
        if !self.hidden && IsWindowVisible(self.tip) == 0 {
            SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    unsafe fn drag_start(&mut self) {
        let mut c: POINT = mem::zeroed();
        let mut r: RECT = mem::zeroed();
        GetCursorPos(&mut c);
        GetWindowRect(self.hwnd, &mut r);
        self.drag = Some((c, POINT { x: r.left, y: r.top }));
        SetCapture(self.hwnd);
    }

    unsafe fn drag_move(&self) {
        let Some((from, win)) = self.drag else { return };
        let mut c: POINT = mem::zeroed();
        GetCursorPos(&mut c);
        SetWindowPos(self.hwnd, HWND_TOPMOST, win.x + c.x - from.x, win.y + c.y - from.y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    }

    unsafe fn drag_end(&mut self) {
        let Some((from, _)) = self.drag.take() else { return };
        ReleaseCapture();
        let mut c: POINT = mem::zeroed();
        GetCursorPos(&mut c);
        if (c.x - from.x).abs() + (c.y - from.y).abs() < 3 {
            return;
        }
        let mut r: RECT = mem::zeroed();
        GetWindowRect(self.hwnd, &mut r);
        self.dock = "free".into();
        self.free_pos = POINT { x: r.left, y: r.top };
        settings::set_str(KEY, "dock", "free");
        settings::set_dword(KEY, "x", r.left);
        settings::set_dword(KEY, "y", r.top);
    }

    fn save_totals(&self) {
        let r = self.shared.lock().unwrap();
        settings::save_totals(&r.day, r.today_in, r.today_out);
    }
}

/// The right-click menu. The app is not held while the menu is open: its loop delivers the
/// window's other messages meanwhile.
unsafe fn context_menu(hwnd: HWND, lp: LPARAM) {
    let Some((dock, pt_now, tip)) = with_app(|a| (a.dock.clone(), a.font_pt, a.tip)) else { return };
    // No tooltip over the menu: closed now and off until the menu is gone.
    SendMessageW(tip, TTM_POP, 0, 0);
    SendMessageW(tip, TTM_ACTIVATE, 0, 0);
    let autostart = settings::get_str(RUN_KEY, "SysBar").is_some();
    let menu = CreatePopupMenu();
    let sizes = CreatePopupMenu();
    let item = |m: HMENU, id: usize, text: &str, checked: bool| {
        AppendMenuW(m, MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED }, id, wide(text).as_ptr());
    };
    item(menu, ID_DOCK_LEFT, "Dock at the left of the taskbar", dock == "left");
    item(menu, ID_DOCK_RIGHT, "Dock beside the clock", dock == "right");
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    for pt in 9..=12 {
        item(sizes, ID_SIZE_9PT + (pt - 9) as usize, &format!("{pt} pt"), pt == pt_now);
    }
    AppendMenuW(menu, MF_POPUP, sizes as usize, wide("Text size").as_ptr());
    item(menu, ID_AUTOSTART, "Start with Windows", autostart);
    item(menu, ID_RESET, "Reset today's total", false);
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    item(menu, ID_EXIT, "Exit", false);

    let (mut x, mut y) = ((lp & 0xffff) as i16 as i32, ((lp >> 16) & 0xffff) as i16 as i32);
    if lp == -1 {
        let mut c: POINT = mem::zeroed();
        GetCursorPos(&mut c);
        (x, y) = (c.x, c.y);
    }
    // Not lifted over its own menu while the menu is open: the 300 ms raise could put this window
    // between the menu and the click.
    KillTimer(hwnd, TIMER_RAISE);
    SetForegroundWindow(hwnd); // so a click elsewhere closes the menu
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, x, y, 0, hwnd, ptr::null()) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    SendMessageW(tip, TTM_ACTIVATE, 1, 0);
    SetTimer(hwnd, TIMER_RAISE, 300, None);

    match cmd {
        ID_DOCK_LEFT | ID_DOCK_RIGHT => {
            with_app(|a| {
                a.dock = if cmd == ID_DOCK_LEFT { "left" } else { "right" }.into();
                settings::set_str(KEY, "dock", &a.dock);
                a.place();
            });
        }
        id if (ID_SIZE_9PT..ID_SIZE_9PT + 4).contains(&id) => {
            let pt = 9 + (id - ID_SIZE_9PT) as i32;
            settings::set_dword(KEY, "fontPt", pt);
            with_app(|a| {
                a.font_pt = pt;
                a.relayout();
                a.render();
                a.place();
            });
        }
        ID_AUTOSTART => {
            if autostart {
                settings::delete(RUN_KEY, "SysBar");
            } else if let Ok(exe) = std::env::current_exe() {
                settings::set_str(RUN_KEY, "SysBar", &format!("\"{}\"", exe.display()));
            }
        }
        ID_RESET => {
            with_app(|a| {
                {
                    let mut r = a.shared.lock().unwrap();
                    r.today_in = 0;
                    r.today_out = 0;
                }
                a.save_totals();
                a.on_readings();
            });
        }
        ID_EXIT => {
            with_app(|a| a.save_totals());
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_READINGS => {
            with_app(|a| a.on_readings()); // when busy, the next round comes in a second
            0
        }
        WM_TIMER => {
            match wp {
                TIMER_TICK => with_app(|a| a.on_tick()),
                TIMER_RAISE => with_app(|a| a.keep_on_top()),
                _ => None,
            };
            0
        }
        WM_LBUTTONDOWN => {
            with_app(|a| a.drag_start());
            0
        }
        WM_MOUSEMOVE => {
            with_app(|a| a.drag_move());
            0
        }
        WM_LBUTTONUP => {
            with_app(|a| a.drag_end());
            0
        }
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(ptr::null_mut(), IDC_SIZEALL));
            1
        }
        WM_CONTEXTMENU => {
            context_menu(hwnd, lp);
            0
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_RELAYOUT => {
            let done = with_app(|a| {
                a.relayout();
                a.render();
                a.place();
            });
            if done.is_none() {
                PostMessageW(hwnd, WM_RELAYOUT, 0, 0); // sent while a handler ran: do it after
            }
            0
        }
        WM_QUERYENDSESSION => {
            with_app(|a| a.save_totals());
            1
        }
        WM_ENDSESSION => {
            if wp != 0 {
                with_app(|a| a.save_totals());
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn main() {
    unsafe {
        // One copy only: a second start (the Run key and a double-click) quietly does nothing.
        CreateMutexW(ptr::null(), 0, wide("SysBar.single").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
        let icc = INITCOMMONCONTROLSEX { dwSize: mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_WIN95_CLASSES };
        InitCommonControlsEx(&icc);

        let hinst = GetModuleHandleW(ptr::null());
        let class = wide("SysBar");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_SIZEALL),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class.as_ptr(),
                                   wide("SysBar").as_ptr(), WS_POPUP, 0, 0, 1, 1, ptr::null_mut(), ptr::null_mut(), hinst, ptr::null());
        if hwnd.is_null() {
            return;
        }
        let tip = CreateWindowExW(WS_EX_TOPMOST, TOOLTIPS_CLASSW, ptr::null(), WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX, CW_USEDEFAULT,
                                  CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, hwnd, ptr::null_mut(), hinst, ptr::null());

        let shared = Arc::new(Mutex::new(Readings::load()));
        let shown = shared.lock().unwrap().clone();
        let mut app = App {
            hwnd,
            tip,
            tip_text: Vec::new(),
            shared: shared.clone(),
            shown,
            font: ptr::null_mut(),
            font_pt: settings::get_num(KEY, "fontPt").map(|v| v as i32).unwrap_or(10).clamp(8, 14),
            dpi: 96,
            col_w: [0; 3],
            gap: 10,
            width: 0,
            height: 0,
            dock: settings::get_str(KEY, "dock").unwrap_or_else(|| "left".into()),
            free_pos: POINT {
                x: settings::get_num(KEY, "x").unwrap_or(0) as u32 as i32,
                y: settings::get_num(KEY, "y").unwrap_or(0) as u32 as i32,
            },
            hidden: false,
            drag: None,
        };
        app.add_tip();
        app.relayout();
        app.render();
        app.place();
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        APP.with(|a| *a.borrow_mut() = Some(app));

        let h = hwnd as isize;
        thread::spawn(move || sensors::run(shared, h));
        SetTimer(hwnd, TIMER_TICK, 1000, None);
        SetTimer(hwnd, TIMER_RAISE, 300, None);

        let mut msg: MSG = mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        with_app(|a| a.save_totals());
    }
}
