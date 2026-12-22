//! sysbar_sensor: reads the CPU package temperature through PawnIO and shares it with SysBar.
//!
//! PawnIO's device opens only for administrators, so this small part runs elevated (a scheduled
//! task at logon, from Program Files where a normal user cannot replace it) and SysBar stays a
//! normal program. No window: it loads PawnIO's signed IntelMSR module (IntelMSR.bin, beside this
//! exe), reads two MSRs every second and writes the result into a shared memory block that SysBar
//! reads.
//!
//! MSRs (Intel SDM vol. 4): MSR_TEMPERATURE_TARGET 0x1A2 bits 23:16 = TjMax;
//! IA32_PACKAGE_THERM_STATUS 0x1B1 bits 22:16 = how far below TjMax the package is.

#![windows_subsystem = "windows"]

#[path = "../sensor_block.rs"]
mod sensor_block;

use std::ptr::{self, addr_of_mut};
use std::time::Duration;
use std::{mem, thread};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::CreateMutexW;

use sensor_block as block;

// PawnIO's IOCTLs, as LibreHardwareMonitor uses them (device type 41394, buffered).
const IOCTL_PIO_LOAD_BINARY: u32 = 0xA1B2_2084;
const IOCTL_PIO_EXECUTE_FN: u32 = 0xA1B2_2104;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

unsafe fn open_device() -> HANDLE {
    CreateFileW(wide("\\\\?\\GLOBALROOT\\Device\\PawnIO").as_ptr(), GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, ptr::null(), OPEN_EXISTING, 0, ptr::null_mut())
}

unsafe fn open_pawnio() -> HANDLE {
    let h = open_device();
    if h != INVALID_HANDLE_VALUE {
        return h;
    }
    // The driver is demand-start: start it once and try again.
    let scm = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT);
    if !scm.is_null() {
        let s = OpenServiceW(scm, wide("PawnIO").as_ptr(), SERVICE_START);
        if !s.is_null() {
            StartServiceW(s, 0, ptr::null());
            CloseServiceHandle(s);
        }
        CloseServiceHandle(scm);
    }
    open_device()
}

unsafe fn load_module(h: HANDLE) -> bool {
    let Some(path) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("IntelMSR.bin"))) else { return false };
    let Ok(blob) = std::fs::read(path) else { return false };
    let mut got = 0;
    DeviceIoControl(h, IOCTL_PIO_LOAD_BINARY, blob.as_ptr().cast(), blob.len() as u32, ptr::null_mut(), 0, &mut got, ptr::null_mut()) != 0
}

unsafe fn read_msr(h: HANDLE, msr: u32) -> Option<u64> {
    // The call: a 32-byte function name, then the inputs (here the MSR number).
    let mut input = [0u8; 32 + 8];
    let name = b"ioctl_read_msr";
    input[..name.len()].copy_from_slice(name);
    input[32..].copy_from_slice(&(msr as u64).to_le_bytes());
    let mut out = 0u64;
    let mut got = 0;
    let ok = DeviceIoControl(h, IOCTL_PIO_EXECUTE_FN, input.as_ptr().cast(), input.len() as u32, (&mut out as *mut u64).cast(), 8,
                             &mut got, ptr::null_mut()) != 0;
    (ok && got >= 8).then_some(out)
}

fn main() {
    unsafe {
        CreateMutexW(ptr::null(), 0, wide("SysBar.sensor.single").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }

        // SysBar runs without admin rights: let the interactive user read the block.
        let mut sa = SECURITY_ATTRIBUTES { nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: ptr::null_mut(), bInheritHandle: 0 };
        ConvertStringSecurityDescriptorToSecurityDescriptorW(wide("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;IU)").as_ptr(), SDDL_REVISION_1,
                                                             &mut sa.lpSecurityDescriptor, ptr::null_mut());
        let size = mem::size_of::<block::Block>() as u32;
        let map = CreateFileMappingW(INVALID_HANDLE_VALUE, &sa, PAGE_READWRITE, 0, size, wide(block::MAPPING).as_ptr());
        if map.is_null() {
            return;
        }
        let b: *mut block::Block = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, size as usize).Value.cast();
        if b.is_null() {
            return;
        }
        addr_of_mut!((*b).magic).write_volatile(block::MAGIC);
        addr_of_mut!((*b).cpu_temp).write_volatile(-1);

        let mut pio = INVALID_HANDLE_VALUE;
        let mut tj_max = 0;
        loop {
            if pio == INVALID_HANDLE_VALUE {
                pio = open_pawnio();
                if pio == INVALID_HANDLE_VALUE {
                    addr_of_mut!((*b).status).write_volatile(block::NO_PAWNIO);
                } else if !load_module(pio) {
                    addr_of_mut!((*b).status).write_volatile(block::NO_MODULE);
                    CloseHandle(pio);
                    pio = INVALID_HANDLE_VALUE;
                } else {
                    tj_max = read_msr(pio, 0x1A2).map(|v| ((v >> 16) & 0xFF) as i32).unwrap_or(0);
                    if !(70..=130).contains(&tj_max) {
                        tj_max = 100; // a CPU that does not report it: Intel's usual value
                    }
                }
            }
            if pio != INVALID_HANDLE_VALUE {
                match read_msr(pio, 0x1B1) {
                    Some(status) => {
                        addr_of_mut!((*b).cpu_temp).write_volatile(tj_max - ((status >> 16) & 0x7F) as i32);
                        addr_of_mut!((*b).tj_max).write_volatile(tj_max);
                        addr_of_mut!((*b).status).write_volatile(block::OK);
                    }
                    None => {
                        addr_of_mut!((*b).cpu_temp).write_volatile(-1);
                        addr_of_mut!((*b).status).write_volatile(block::READ_FAILED);
                    }
                }
            }
            addr_of_mut!((*b).tick).write_volatile(GetTickCount64());
            // After a failed open, try again less often.
            thread::sleep(Duration::from_millis(if pio == INVALID_HANDLE_VALUE { 15_000 } else { 1_000 }));
        }
    }
}
