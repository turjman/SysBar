//! The shared memory block sysbar_sensor writes and SysBar reads (same user session). Its layout
//! is the C++ helper's too, so either helper works with either SysBar.

pub const MAPPING: &str = "Local\\SysBar.Sensors";

pub const MAGIC: u32 = 0x4253_5953; // "SYSB"

pub const OK: i32 = 0;
pub const NO_PAWNIO: i32 = 1; // the PawnIO driver is not installed or cannot be opened
pub const NO_MODULE: i32 = 2; // IntelMSR.bin is missing or PawnIO refused it
#[allow(dead_code)]
pub const READ_FAILED: i32 = 3; // the MSR read failed (not an Intel CPU?)

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Block {
    pub magic: u32,
    pub status: i32,
    pub cpu_temp: i32, // degrees C, -1 when unknown
    pub tj_max: i32,
    pub tick: u64, // GetTickCount64() of the last update: a stale block means the helper stopped
}
