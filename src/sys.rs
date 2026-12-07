#![allow(non_camel_case_types)]

use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_ushort};

pub const STDIN_FILENO: c_int = 0;
pub const STDOUT_FILENO: c_int = 1;
pub const SIGINT: c_int = 2;

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct Winsize {
    pub ws_row: c_ushort,
    pub ws_col: c_ushort,
    pub ws_xpixel: c_ushort,
    pub ws_ypixel: c_ushort,
}

#[cfg(target_os = "linux")]
const TIOCGWINSZ: c_ulong = 0x5413;
#[cfg(target_os = "macos")]
const TIOCGWINSZ: c_ulong = 0x4008_7468;

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Copy, Clone)]
pub struct Statvfs {
    pub f_bsize: c_ulong,
    pub f_frsize: c_ulong,
    pub f_blocks: u64,
    pub f_bfree: u64,
    pub f_bavail: u64,
    pub f_files: u64,
    pub f_ffree: u64,
    pub f_favail: u64,
    pub f_fsid: c_ulong,
    pub f_flag: c_ulong,
    pub f_namemax: c_ulong,
    pub __f_spare: [c_int; 6],
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Copy, Clone)]
pub struct Statvfs {
    pub f_bsize: c_ulong,
    pub f_frsize: c_ulong,
    pub f_blocks: u32,
    pub f_bfree: u32,
    pub f_bavail: u32,
    pub f_files: u32,
    pub f_ffree: u32,
    pub f_favail: u32,
    pub f_fsid: c_ulong,
    pub f_flag: c_ulong,
    pub f_namemax: c_ulong,
}

// Termios
#[cfg(target_os = "linux")]
pub type tcflag_t = c_uint;
#[cfg(target_os = "macos")]
pub type tcflag_t = c_ulong;

#[cfg(target_os = "linux")]
const NCCS: usize = 32;
#[cfg(target_os = "macos")]
const NCCS: usize = 20;

#[cfg(target_os = "linux")]
pub const ICANON: tcflag_t = 0x0002;
#[cfg(target_os = "linux")]
pub const ECHO: tcflag_t = 0x0008;
#[cfg(target_os = "linux")]
pub const VTIME: usize = 5;
#[cfg(target_os = "linux")]
pub const VMIN: usize = 6;

#[cfg(target_os = "macos")]
pub const ICANON: tcflag_t = 0x0100;
#[cfg(target_os = "macos")]
pub const ECHO: tcflag_t = 0x0008;
#[cfg(target_os = "macos")]
pub const VMIN: usize = 16;
#[cfg(target_os = "macos")]
pub const VTIME: usize = 17;

pub const TCSANOW: c_int = 0;

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Copy, Clone)]
pub struct Termios {
    pub c_iflag: tcflag_t,
    pub c_oflag: tcflag_t,
    pub c_cflag: tcflag_t,
    pub c_lflag: tcflag_t,
    pub c_line: c_uchar,
    pub c_cc: [c_uchar; NCCS],
    pub c_ispeed: c_uint,
    pub c_ospeed: c_uint,
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Copy, Clone)]
pub struct Termios {
    pub c_iflag: tcflag_t,
    pub c_oflag: tcflag_t,
    pub c_cflag: tcflag_t,
    pub c_lflag: tcflag_t,
    pub c_cc: [c_uchar; NCCS],
    pub c_ispeed: c_ulong,
    pub c_ospeed: c_ulong,
}

impl Default for Termios {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct Tm {
    pub tm_sec: c_int,
    pub tm_min: c_int,
    pub tm_hour: c_int,
    pub tm_mday: c_int,
    pub tm_mon: c_int,
    pub tm_year: c_int,
    pub tm_wday: c_int,
    pub tm_yday: c_int,
    pub tm_isdst: c_int,
    pub tm_gmtoff: c_long,
    pub tm_zone: *const c_char,
}

extern "C" {
    pub fn getuid() -> u32;
    pub fn isatty(fd: c_int) -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    #[cfg_attr(target_os = "linux", link_name = "statvfs64")]
    fn statvfs(path: *const c_char, buf: *mut Statvfs) -> c_int;
    pub fn tcgetattr(fd: c_int, termios_p: *mut Termios) -> c_int;
    pub fn tcsetattr(fd: c_int, optional_actions: c_int, termios_p: *const Termios) -> c_int;
    pub fn read(fd: c_int, buf: *mut u8, count: usize) -> isize;
    fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
    pub fn signal(sig: c_int, handler: extern "C" fn(c_int)) -> usize;
    fn __errno_location() -> *mut c_int;
}

#[cfg(target_os = "macos")]
extern "C" {
    fn clonefile(src: *const c_char, dst: *const c_char, flags: u32) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn __error() -> *mut c_int;
}

#[cfg(target_os = "linux")]
pub fn last_errno() -> i32 {
    unsafe { *__errno_location() }
}

#[cfg(target_os = "macos")]
pub fn last_errno() -> i32 {
    unsafe { *__error() }
}

pub fn uid() -> u32 {
    unsafe { getuid() }
}

pub fn is_tty_stdout() -> bool {
    unsafe { isatty(STDOUT_FILENO) != 0 }
}

pub fn is_tty_stdin() -> bool {
    unsafe { isatty(STDIN_FILENO) != 0 }
}

pub fn term_size() -> Option<(usize, usize)> {
    let mut w = Winsize::default();
    let rc = unsafe { ioctl(STDOUT_FILENO, TIOCGWINSZ, &mut w as *mut Winsize) };
    if rc == 0 && w.ws_col > 0 && w.ws_row > 0 {
        Some((w.ws_col as usize, w.ws_row as usize))
    } else {
        None
    }
}

pub fn disk_space(path: &str) -> Option<(i64, i64)> {
    let cpath = CString::new(path).ok()?;
    let mut s: Statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { statvfs(cpath.as_ptr(), &mut s) };
    if rc != 0 {
        return None;
    }
    let fr = if s.f_frsize > 0 {
        s.f_frsize as i64
    } else {
        s.f_bsize as i64
    };
    let total = (s.f_blocks as i64).saturating_mul(fr);
    let free = (s.f_bavail as i64).saturating_mul(fr);
    Some((total, free))
}

/// Local broken-down time `(year, month 1..12, day 1..31, hour 0..23, min 0..59)`.
pub fn local_time(epoch_secs: i64) -> (i32, u32, u32, u32, u32) {
    let mut tm: Tm = unsafe { std::mem::zeroed() };
    let ptr = unsafe { localtime_r(&epoch_secs, &mut tm) };
    if ptr.is_null() {
        let (y, m, d) = crate::json::civil_from_days(epoch_secs.div_euclid(86400));
        let rem = epoch_secs.rem_euclid(86400);
        return (y, m, d, (rem / 3600) as u32, ((rem % 3600) / 60) as u32);
    }
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
    )
}

pub fn format_local_hhmm(epoch_secs: f64) -> String {
    let (_, _, _, h, m) = local_time(epoch_secs as i64);
    format!("{:02}:{:02}", h, m)
}

pub fn format_local_12h(epoch_secs: f64) -> String {
    let (_, _, _, h, m) = local_time(epoch_secs as i64);
    let ampm = if h >= 12 { "PM" } else { "AM" };
    let h12 = match h % 12 {
        0 => 12,
        x => x,
    };
    format!("{}:{:02} {}", h12, m, ampm)
}

pub fn format_local_mmm_d(epoch_secs: f64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (_, m, d, _, _) = local_time(epoch_secs as i64);
    let idx = (m.saturating_sub(1) as usize).min(11);
    format!("{} {}", MONTHS[idx], d)
}

// MARK: - CoW Reflink (Linux FICLONE + FIEMAP / macOS clonefile + F_LOG2PHYS_EXT)

#[cfg(target_os = "linux")]
pub mod cow {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::os::unix::io::AsRawFd;

    // _IOW(0x94, 9, int) = 0x40049409
    const FICLONE: c_ulong = 0x4004_9409;
    // _IOWR('f', 11, struct fiemap) = 0xC020660B
    const FS_IOC_FIEMAP: c_ulong = 0xC020_660B;

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct FiemapExtent {
        fe_logical: u64,
        fe_physical: u64,
        fe_length: u64,
        fe_reserved64: [u64; 2],
        fe_flags: u32,
        fe_reserved: [u32; 3],
    }

    #[repr(C)]
    struct Fiemap1 {
        fm_start: u64,
        fm_length: u64,
        fm_flags: u32,
        fm_mapped_extents: u32,
        fm_extent_count: u32,
        fm_reserved: u32,
        fm_extents: [FiemapExtent; 1],
    }

    pub fn physical_offset(path: &str) -> Option<u64> {
        let f = File::open(path).ok()?;
        let mut fm = Fiemap1 {
            fm_start: 0,
            fm_length: 4096,
            fm_flags: 0,
            fm_mapped_extents: 0,
            fm_extent_count: 1,
            fm_reserved: 0,
            fm_extents: [FiemapExtent::default()],
        };
        let rc = unsafe { ioctl(f.as_raw_fd(), FS_IOC_FIEMAP, &mut fm as *mut Fiemap1) };
        if rc == 0 && fm.fm_mapped_extents >= 1 && fm.fm_extents[0].fe_physical > 0 {
            Some(fm.fm_extents[0].fe_physical)
        } else {
            None
        }
    }

    pub fn clone_file(src: &str, dst: &str) -> Result<(), i32> {
        let sf = File::open(src).map_err(|e| e.raw_os_error().unwrap_or(5))?;
        let df = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(dst)
            .map_err(|e| e.raw_os_error().unwrap_or(5))?;
        let rc = unsafe { ioctl(df.as_raw_fd(), FICLONE, sf.as_raw_fd()) };
        if rc == 0 {
            Ok(())
        } else {
            let err = last_errno();
            let _ = std::fs::remove_file(dst);
            Err(err)
        }
    }

    /// Probes whether the directory's filesystem supports CoW reflinks (`FICLONE`, e.g. Btrfs/XFS/bcachefs).
    pub fn supports_clone(dir: &str) -> bool {
        let pid = std::process::id();
        let a = format!("{}/.balle-cow-probe-{}-a", dir, pid);
        let b = format!("{}/.balle-cow-probe-{}-b", dir, pid);
        if std::fs::write(&a, vec![0x42u8; 4096]).is_err() {
            return false;
        }
        let ok = clone_file(&a, &b).is_ok();
        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
        ok
    }
}

#[cfg(target_os = "macos")]
pub mod cow {
    use super::*;
    use std::fs::File;
    use std::os::unix::io::AsRawFd;

    const F_LOG2PHYS_EXT: c_int = 65;

    #[repr(C)]
    struct Log2Phys {
        l2p_flags: u32,
        l2p_contigbytes: i64,
        l2p_devoffset: i64,
    }

    pub fn physical_offset(path: &str) -> Option<u64> {
        let f = File::open(path).ok()?;
        let mut l2p = Log2Phys {
            l2p_flags: 0,
            l2p_contigbytes: 1,
            l2p_devoffset: 0,
        };
        let rc = unsafe { fcntl(f.as_raw_fd(), F_LOG2PHYS_EXT, &mut l2p as *mut Log2Phys) };
        if rc != -1 && l2p.l2p_devoffset > 0 {
            Some(l2p.l2p_devoffset as u64)
        } else {
            None
        }
    }

    pub fn clone_file(src: &str, dst: &str) -> Result<(), i32> {
        let cs = CString::new(src).map_err(|_| 22)?;
        let cd = CString::new(dst).map_err(|_| 22)?;
        let rc = unsafe { clonefile(cs.as_ptr(), cd.as_ptr(), 0) };
        if rc == 0 {
            Ok(())
        } else {
            Err(last_errno())
        }
    }

    pub fn supports_clone(dir: &str) -> bool {
        let pid = std::process::id();
        let a = format!("{}/.balle-cow-probe-{}-a", dir, pid);
        let b = format!("{}/.balle-cow-probe-{}-b", dir, pid);
        if std::fs::write(&a, vec![0x42u8; 4096]).is_err() {
            return false;
        }
        let ok = clone_file(&a, &b).is_ok();
        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
        ok
    }
}

// MARK: - Linux inotify bindings for Cozy mode

#[cfg(target_os = "linux")]
pub mod inotify {
    use super::*;

    pub const IN_NONBLOCK: c_int = 0o0004000;
    pub const IN_CLOEXEC: c_int = 0o2000000;
    pub const IN_MODIFY: u32 = 0x0000_0002;
    pub const IN_CREATE: u32 = 0x0000_0100;
    pub const IN_MOVED_TO: u32 = 0x0000_0080;
    pub const IN_ISDIR: u32 = 0x4000_0000;

    extern "C" {
        pub fn inotify_init1(flags: c_int) -> c_int;
        pub fn inotify_add_watch(fd: c_int, pathname: *const c_char, mask: u32) -> c_int;
        pub fn close(fd: c_int) -> c_int;
    }
}
