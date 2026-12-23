//! The readings, taken on a thread of their own so the window never waits for them: a disk that
//! is busy (Defender, OneDrive, a build) can hold the NVMe query for seconds, and the NVIDIA
//! driver can be slow after the PC wakes. The window only paints the latest values.
//!
//! Every source is what Windows gives a normal user: the network counters (GetIfTable2), the
//! CPU's load (GetSystemTimes), the GPU's temperature through the NVIDIA driver's NVML, the SSD's
//! from its NVMe health log, and the CPU's from the elevated helper's shared block.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{mem, ptr, thread};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::*;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::SystemInformation::{GetTickCount64, GetWindowsDirectoryW};
use windows_sys::Win32::System::Threading::GetSystemTimes;
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::sensor_block as block;
use crate::settings::{self, wide};

/// Posted to the window after each round of readings.
pub const WM_READINGS: u32 = WM_APP + 1;

/// `Readings::gpu_temp` while Windows keeps the card switched off: no temperature to read.
pub const GPU_ASLEEP: i32 = -2;

#[derive(Clone)]
pub struct Readings {
    pub up: f64,
    pub down: f64,
    pub day: String,
    pub today_in: u64,
    pub today_out: u64,
    pub cpu_load: i32,
    pub cpu_temp: i32,
    pub cpu_why: String,
    pub gpu_temp: i32, // degrees C, -1 when unknown, GPU_ASLEEP while the card is switched off
    pub gpu_name: String,
    pub disk_temp: i32,
    pub adapters: Vec<String>,
    pub light: bool,
    pub centred: bool,
    pub widgets: bool,
}

impl Readings {
    pub fn load() -> Self {
        Readings {
            up: 0.0,
            down: 0.0,
            day: settings::get_str(settings::KEY, "day").unwrap_or_default(),
            today_in: settings::get_num(settings::KEY, "todayIn").unwrap_or(0) as u64,
            today_out: settings::get_num(settings::KEY, "todayOut").unwrap_or(0) as u64,
            cpu_load: -1,
            cpu_temp: -1,
            cpu_why: String::new(),
            gpu_temp: -1,
            gpu_name: String::new(),
            disk_temp: -1,
            adapters: Vec::new(),
            light: settings::taskbar_light(),
            centred: settings::explorer_flag("TaskbarAl"),
            widgets: settings::explorer_flag("TaskbarDa"),
        }
    }
}

/// The readings' loop, once a second, for the life of the process.
pub fn run(shared: Arc<Mutex<Readings>>, hwnd: isize) {
    let mut net = Net::default();
    let mut cpu = CpuLoad::default();
    let mut gpu = NvGpu::open();
    let mut disk = Disk::default();
    let mut temp = CpuTemp::default();
    net.sample(); // the first sample only sets the counters' base
    cpu.sample();
    let mut tick: u64 = 0;
    let mut next = Instant::now();
    loop {
        // The slow sources first, outside the lock.
        let gpu_t = tick.is_multiple_of(2).then(|| gpu.temperature());
        let disk_t = tick.is_multiple_of(5).then(|| disk.temperature());
        let looks = tick.is_multiple_of(5)
            .then(|| (settings::taskbar_light(), settings::explorer_flag("TaskbarAl"), settings::explorer_flag("TaskbarDa")));
        let (down, up, adapters) = net.sample();
        let load = cpu.sample();
        let (cpu_t, why) = temp.read();
        let today = settings::today();
        let mut save = None;
        {
            let mut r = shared.lock().unwrap();
            if r.day != today {
                r.day = today;
                r.today_in = 0;
                r.today_out = 0;
                save = Some(());
            }
            r.down = down as f64;
            r.up = up as f64;
            r.today_in += down;
            r.today_out += up;
            r.adapters = adapters;
            r.cpu_load = load;
            r.cpu_temp = cpu_t;
            r.cpu_why = why.to_string();
            if let Some(t) = gpu_t {
                r.gpu_temp = t;
                r.gpu_name = gpu.name.clone();
            }
            if let Some(t) = disk_t {
                r.disk_temp = t;
            }
            if let Some((light, centred, widgets)) = looks {
                r.light = light;
                r.centred = centred;
                r.widgets = widgets;
            }
            if tick % 60 == 59 {
                save = Some(());
            }
            if save.is_some() {
                let (d, i, o) = (r.day.clone(), r.today_in, r.today_out);
                drop(r);
                settings::save_totals(&d, i, o);
            }
        }
        unsafe {
            PostMessageW(hwnd as HWND, WM_READINGS, 0, 0);
        }
        tick += 1;
        next += Duration::from_secs(1);
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        } else {
            next = now; // a slow read or a resume: carry on, no burst of catch-up rounds
        }
    }
}

/// Sums the traffic of the real network adapters (not loopback, filters or virtual switches).
/// Counted per adapter, so an adapter that appears or comes back adds nothing for that second
/// instead of its whole counter.
#[derive(Default)]
struct Net {
    last: HashMap<u64, (u64, u64)>,
}

impl Net {
    fn sample(&mut self) -> (u64, u64, Vec<String>) {
        let mut names = Vec::new();
        let mut now = HashMap::new();
        unsafe {
            let mut t: *mut MIB_IF_TABLE2 = ptr::null_mut();
            if GetIfTable2(&mut t) != NO_ERROR || t.is_null() {
                return (0, 0, names);
            }
            let rows = std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize);
            for r in rows {
                let flags = r.InterfaceAndOperStatusFlags._bitfield;
                let (hardware, filter) = (flags & 1 != 0, flags & 2 != 0);
                const LOOPBACK: u32 = 24; // IF_TYPE_SOFTWARE_LOOPBACK
                const UP: i32 = 1; // IfOperStatusUp
                if !hardware || filter || r.Type == LOOPBACK || r.OperStatus != UP {
                    continue;
                }
                now.insert(r.InterfaceLuid.Value, (r.InOctets, r.OutOctets));
                let end = r.Alias.iter().position(|&c| c == 0).unwrap_or(r.Alias.len());
                names.push(String::from_utf16_lossy(&r.Alias[..end]));
            }
            FreeMibTable(t.cast());
        }
        let (mut down, mut up) = (0, 0);
        for (luid, &(i, o)) in &now {
            if let Some(&(li, lo)) = self.last.get(luid) {
                if i >= li && o >= lo {
                    down += i - li;
                    up += o - lo;
                }
            }
        }
        self.last = now;
        (down, up, names)
    }
}

#[derive(Default)]
struct CpuLoad {
    idle: u64,
    total: u64,
}

impl CpuLoad {
    fn sample(&mut self) -> i32 {
        let (mut idle, mut kernel, mut user) = unsafe { (mem::zeroed(), mem::zeroed(), mem::zeroed()) };
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return -1;
        }
        let v = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        let (i, total) = (v(idle), v(kernel) + v(user)); // kernel time includes idle time
        let (di, dt) = (i.wrapping_sub(self.idle), total.wrapping_sub(self.total));
        self.idle = i;
        self.total = total;
        if dt == 0 || di > dt {
            return -1;
        }
        ((dt - di) * 100 / dt) as i32
    }
}

type NvInit = unsafe extern "C" fn() -> i32;
type NvHandle = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type NvName = unsafe extern "C" fn(*mut c_void, *mut u8, u32) -> i32;
type NvTemp = unsafe extern "C" fn(*mut c_void, i32, *mut u32) -> i32;

/// The NVIDIA driver's NVML, loaded at run time: no NVIDIA card or driver, no GPU reading.
struct NvGpu {
    init: Option<NvInit>,
    handle: Option<NvHandle>,
    get_name: Option<NvName>,
    temp: Option<NvTemp>,
    dev: *mut c_void,
    name: String,
    fails: u32,
}

unsafe fn sym<T: Copy>(lib: HMODULE, name: &[u8]) -> Option<T> {
    GetProcAddress(lib, name.as_ptr()).map(|f| mem::transmute_copy(&f))
}

impl NvGpu {
    fn open() -> Self {
        let mut g = NvGpu { init: None, handle: None, get_name: None, temp: None, dev: ptr::null_mut(), name: String::new(), fails: 0 };
        unsafe {
            let lib = LoadLibraryW(wide("nvml.dll").as_ptr());
            if lib.is_null() {
                return g;
            }
            g.init = sym(lib, b"nvmlInit_v2\0");
            g.handle = sym(lib, b"nvmlDeviceGetHandleByIndex_v2\0");
            g.get_name = sym(lib, b"nvmlDeviceGetName\0");
            g.temp = sym(lib, b"nvmlDeviceGetTemperature\0");
        }
        g.connect();
        g
    }

    fn connect(&mut self) {
        self.dev = ptr::null_mut();
        let (Some(init), Some(handle)) = (self.init, self.handle) else { return };
        unsafe {
            let mut dev = ptr::null_mut();
            if init() != 0 || handle(0, &mut dev) != 0 {
                return;
            }
            self.dev = dev;
            let mut buf = [0u8; 96];
            if let Some(get_name) = self.get_name {
                if get_name(dev, buf.as_mut_ptr(), buf.len() as u32) == 0 {
                    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    self.name = String::from_utf8_lossy(&buf[..end]).into_owned();
                }
            }
        }
    }

    fn temperature(&mut self) -> i32 {
        let Some(temp) = self.temp else { return -1 };
        if self.dev.is_null() {
            // After a wake the driver may need a new start: try again now and then.
            self.fails += 1;
            if !self.fails.is_multiple_of(15) {
                return -1;
            }
            self.connect();
            if self.dev.is_null() {
                return -1;
            }
        }
        let mut t = 0u32;
        if unsafe { temp(self.dev, 0 /* NVML_TEMPERATURE_GPU */, &mut t) } == 0 {
            self.fails = 0;
            // A laptop's card that Windows has switched off (nothing uses it) answers "success,
            // 0 °C": say it sleeps rather than show a false 0, and do not wake it to ask.
            return if t == 0 { GPU_ASLEEP } else { t as i32 };
        }
        self.fails += 1;
        if self.fails >= 3 {
            self.dev = ptr::null_mut();
            self.fails = 0;
        }
        -1
    }
}

/// The temperature of the disk that holds Windows, from the NVMe SMART / health log (page 2).
/// The query needs no access rights on the disk, so no admin. A SATA disk gives no reading.
struct Disk {
    h: HANDLE,
    fails: u32,
}

impl Default for Disk {
    fn default() -> Self {
        Disk { h: INVALID_HANDLE_VALUE, fails: 0 }
    }
}

impl Disk {
    fn open() -> HANDLE {
        unsafe {
            let mut win = [0u16; 260];
            GetWindowsDirectoryW(win.as_mut_ptr(), win.len() as u32);
            let letter = char::from_u32(win[0] as u32).unwrap_or('C');
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
            let vol = wide(&format!("\\\\.\\{letter}:"));
            let v = CreateFileW(vol.as_ptr(), 0, share, ptr::null(), OPEN_EXISTING, 0, ptr::null_mut());
            let mut number = 0;
            if v != INVALID_HANDLE_VALUE {
                let mut n: STORAGE_DEVICE_NUMBER = mem::zeroed();
                let mut got = 0;
                if DeviceIoControl(v, IOCTL_STORAGE_GET_DEVICE_NUMBER, ptr::null(), 0, (&mut n as *mut STORAGE_DEVICE_NUMBER).cast(),
                                   mem::size_of::<STORAGE_DEVICE_NUMBER>() as u32, &mut got, ptr::null_mut()) != 0 {
                    number = n.DeviceNumber;
                }
                CloseHandle(v);
            }
            let disk = wide(&format!("\\\\.\\PhysicalDrive{number}"));
            CreateFileW(disk.as_ptr(), 0, share, ptr::null(), OPEN_EXISTING, 0, ptr::null_mut())
        }
    }

    fn temperature(&mut self) -> i32 {
        if self.h == INVALID_HANDLE_VALUE {
            if !self.fails.is_multiple_of(12) {
                self.fails += 1;
                return -1;
            }
            self.h = Disk::open();
            if self.h == INVALID_HANDLE_VALUE {
                self.fails += 1;
                return -1;
            }
        }
        // STORAGE_PROPERTY_QUERY (8 bytes) + STORAGE_PROTOCOL_SPECIFIC_DATA (40) + the log page.
        const LOG: usize = 512;
        const LEN: usize = 8 + 40 + LOG;
        let mut words = [0u64; LEN / 8];
        let buf = unsafe { std::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), LEN) };
        let put = |b: &mut [u8], at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(buf, 0, StorageDeviceProtocolSpecificProperty as u32);
        put(buf, 4, PropertyStandardQuery as u32);
        put(buf, 8, ProtocolTypeNvme as u32);
        put(buf, 12, NVMeDataTypeLogPage as u32);
        put(buf, 16, 2); // the SMART / health log
        put(buf, 24, 40); // ProtocolDataOffset: the log follows the 40-byte header
        put(buf, 28, LOG as u32);
        let mut got = 0;
        let ok = unsafe {
            DeviceIoControl(self.h, IOCTL_STORAGE_QUERY_PROPERTY, buf.as_ptr().cast(), LEN as u32, buf.as_mut_ptr().cast(),
                            LEN as u32, &mut got, ptr::null_mut())
        } != 0;
        if !ok {
            unsafe { CloseHandle(self.h) };
            self.h = INVALID_HANDLE_VALUE;
            self.fails = 1;
            return -1;
        }
        // The answer: STORAGE_PROTOCOL_DATA_DESCRIPTOR (Version, Size), then the same header, whose
        // ProtocolDataOffset counts from the header's start (byte 8).
        let offset = u32::from_le_bytes(buf[24..28].try_into().unwrap()) as usize;
        let log = 8 + offset;
        if log + 3 > LEN {
            return -1;
        }
        let kelvin = buf[log + 1] as i32 | (buf[log + 2] as i32) << 8; // the composite temperature
        if kelvin > 0 { kelvin - 273 } else { -1 }
    }
}

/// The CPU package temperature from sysbar_sensor, the elevated helper that reads it through
/// PawnIO (its driver opens only for administrators, so SysBar itself does not use it).
struct CpuTemp {
    map: HANDLE,
    view: *const block::Block,
}

impl Default for CpuTemp {
    fn default() -> Self {
        CpuTemp { map: ptr::null_mut(), view: ptr::null() }
    }
}

impl CpuTemp {
    fn read(&mut self) -> (i32, &'static str) {
        unsafe {
            if self.view.is_null() {
                self.map = OpenFileMappingW(FILE_MAP_READ, 0, wide(block::MAPPING).as_ptr());
                if !self.map.is_null() {
                    self.view = MapViewOfFile(self.map, FILE_MAP_READ, 0, 0, mem::size_of::<block::Block>()).Value.cast();
                }
                if self.view.is_null() {
                    if !self.map.is_null() {
                        CloseHandle(self.map);
                    }
                    self.map = ptr::null_mut();
                    return (-1, "the sensor helper is not running");
                }
            }
            let b = ptr::read_volatile(self.view);
            if b.magic != block::MAGIC || GetTickCount64().wrapping_sub(b.tick) > 20_000 {
                return (-1, "the sensor helper stopped");
            }
            match b.status {
                block::OK => (b.cpu_temp, ""),
                block::NO_PAWNIO => (-1, "PawnIO is not installed or cannot be opened"),
                block::NO_MODULE => (-1, "PawnIO refused IntelMSR.bin or it is missing"),
                _ => (-1, "the CPU's temperature register cannot be read"),
            }
        }
    }
}
