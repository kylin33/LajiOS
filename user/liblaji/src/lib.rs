#![no_std]

extern crate alloc;

mod allocator;

use core::arch::asm;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicUsize, Ordering};

pub use lajios_abi::{
    CONSOLE_HANDLE, INHERIT_HANDLE, IPC_HANDLE, ProtFlags, Rights, STDIN_HANDLE, STDOUT_HANDLE,
    SysError, SyscallId, DirEntryInfo, StatInfo,
};
use lajios_abi::decode_result;

static ARGS_PTR: AtomicUsize = AtomicUsize::new(0);
static ARGS_LEN: AtomicUsize = AtomicUsize::new(0);

#[doc(hidden)]
pub fn _init_args(ptr: usize, len: usize) {
    ARGS_PTR.store(ptr, Ordering::Relaxed);
    ARGS_LEN.store(len, Ordering::Relaxed);
}

/// 获取父进程通过 Spawn 传入的命令行参数字符串
pub fn args() -> &'static str {
    let ptr = ARGS_PTR.load(Ordering::Relaxed);
    let len = ARGS_LEN.load(Ordering::Relaxed);
    if ptr == 0 || len == 0 {
        return "";
    }
    let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
    core::str::from_utf8(slice).unwrap_or("")
}

#[macro_export]
macro_rules! entry {
    ($main_fn:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text._start")]
        pub extern "C" fn _start(args_ptr: usize, args_len: usize) -> ! {
            $crate::_init_args(args_ptr, args_len);
            let f: fn() -> i32 = $main_fn;
            let code = f();
            $crate::exit(code);
        }
    };
}

pub fn write_handle(handle: u32, data: &[u8]) -> Result<usize, SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Write as u64,
            inlateout("x0") handle as u64 => raw,
            in("x1") data.as_ptr() as u64,
            in("x2") data.len() as u64,
            options(nostack)
        );
    }
    decode_result(raw)
}

pub fn read_handle(handle: u32, buf: &mut [u8]) -> Result<usize, SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Read as u64,
            inlateout("x0") handle as u64 => raw,
            in("x1") buf.as_mut_ptr() as u64,
            in("x2") buf.len() as u64,
            options(nostack)
        );
    }
    decode_result(raw)
}

pub fn open_raw(path: &str, rights: Rights, create: bool) -> Result<u32, SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Open as u64,
            inlateout("x0") path.as_ptr() as u64 => raw,
            in("x1") path.len() as u64,
            in("x2") rights.bits() as u64,
            in("x3") if create { 1u64 } else { 0u64 },
            options(nostack)
        );
    }
    decode_result(raw).map(|h| h as u32)
}

pub fn close_handle(handle: u32) -> Result<(), SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Close as u64,
            inlateout("x0") handle as u64 => raw,
            options(nomem, nostack)
        );
    }
    decode_result(raw).map(|_| ())
}

pub fn get_ticks() -> u64 {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::GetTicks as u64,
            lateout("x0") raw,
            options(nomem, nostack)
        );
    }
    raw
}

pub fn exit(code: i32) -> ! {
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Exit as u64,
            in("x0") code as i64 as u64,
            options(noreturn, nostack)
        );
    }
}

/// RAII 能力文件句柄，离开作用域自动关闭
pub struct File {
    handle: u32,
}

impl File {
    pub fn open(path: &str, rights: Rights, create: bool) -> Result<Self, SysError> {
        let handle = open_raw(path, rights, create)?;
        Ok(Self { handle })
    }

    pub fn read(&self, buf: &mut [u8]) -> Result<usize, SysError> {
        read_handle(self.handle, buf)
    }

    pub fn write(&self, data: &[u8]) -> Result<usize, SysError> {
        write_handle(self.handle, data)
    }

    pub fn truncate(&self, new_size: usize) -> Result<(), SysError> {
        let raw: u64;
        unsafe {
            asm!(
                "svc #0",
                in("x8") SyscallId::Truncate as u64,
                inlateout("x0") self.handle as u64 => raw,
                in("x1") new_size as u64,
                options(nostack)
            );
        }
        decode_result(raw).map(|_| ())
    }

    pub const fn raw(&self) -> u32 { self.handle }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = close_handle(self.handle);
    }
}

/// RAII 双向 IPC 通道封装
pub struct Channel {
    handle: u32,
}

impl Channel {
    pub const fn from_raw(handle: u32) -> Self {
        Self { handle }
    }

    pub fn send(&self, data: &[u8]) -> Result<usize, SysError> {
        write_handle(self.handle, data)
    }

    pub fn recv(&self, buf: &mut [u8]) -> Result<usize, SysError> {
        read_handle(self.handle, buf)
    }

    pub const fn raw(&self) -> u32 {
        self.handle
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        let _ = close_handle(self.handle);
    }
}

struct UserConsole;

impl Write for UserConsole {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        write_handle(CONSOLE_HANDLE, s.as_bytes())
            .map(|_| ())
            .map_err(|_| fmt::Error)
    }
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    let _ = UserConsole.write_fmt(args);
}

#[macro_export]
macro_rules! uprint {
    ($($arg:tt)*) => {
        $crate::_print(format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! uprintln {
    () => ($crate::uprint!("\n"));
    ($($arg:tt)*) => {
        $crate::_print(format_args!("{}\n", format_args!($($arg)*)))
    };
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    uprintln!("[EL0 PANIC] {}", info);
    exit(-1);
}

pub fn read_stdin(buf: &mut [u8]) -> Result<usize, SysError> {
    read_handle(STDIN_HANDLE, buf)
}

pub fn read_console(buf: &mut [u8]) -> Result<usize, SysError> {
    read_stdin(buf)
}

pub fn spawn_with_io(
    name: &str,
    args: &str,
    stdin_handle: u32,
    stdout_handle: u32,
) -> Result<u64, SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Spawn as u64,
            inlateout("x0") name.as_ptr() as u64 => raw,
            in("x1") name.len() as u64,
            in("x2") args.as_ptr() as u64,
            in("x3") args.len() as u64,
            in("x4") stdin_handle as u64,
            in("x5") stdout_handle as u64,
            options(nostack)
        );
    }
    decode_result(raw).map(|pid| pid as u64)
}

pub fn spawn(name: &str) -> Result<u64, SysError> {
    spawn_with_io(name, "", INHERIT_HANDLE, INHERIT_HANDLE)
}

pub fn create_channel() -> Result<(Channel, Channel), SysError> {
    let mut pair = [0u32; 2];
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::CreateChannel as u64,
            inlateout("x0") (&mut pair as *mut [u32; 2]) as u64 => raw,
            options(nostack)
        );
    }
    decode_result(raw)?;
    Ok((Channel::from_raw(pair[0]), Channel::from_raw(pair[1])))
}

/// 阻塞等待指定 PID 进程退出，返回其退出码
pub fn wait(pid: u64) -> Result<i64, SysError> {
    let mut status: i64 = 0;
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Wait as u64,
            inlateout("x0") pid => raw,
            in("x1") (&mut status as *mut i64) as u64,
            options(nostack)
        );
    }
    decode_result(raw).map(|_| status)
}

/// 向内核申请匿名读写内存映射（按 4 KiB 向上对齐）
pub fn mmap(len: usize) -> Result<*mut u8, SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Mmap as u64,
            inlateout("x0") len as u64 => raw,
            options(nostack)
        );
    }
    decode_result(raw).map(|va| va as *mut u8)
}

/// 解除用户态匿名映射区间（addr 必须 4 KiB 对齐）
pub fn munmap(addr: *mut u8, len: usize) -> Result<(), SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Munmap as u64,
            inlateout("x0") addr as u64 => raw,
            in("x1") len as u64,
            options(nostack)
        );
    }
    decode_result(raw).map(|_| ())
}

/// 修改用户态虚拟内存区间保护权限（addr 必须 4 KiB 对齐，强制 W^X）
pub fn mprotect(addr: *mut u8, len: usize, prot: ProtFlags) -> Result<(), SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Mprotect as u64,
            inlateout("x0") addr as u64 => raw,
            in("x1") len as u64,
            in("x2") prot.bits() as u64,
            options(nostack)
        );
    }
    decode_result(raw).map(|_| ())
}

/// 删除指定路径的文件（支持 tmpfs 与 /disk/）
pub fn remove(path: &str) -> Result<(), SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Remove as u64,
            inlateout("x0") path.as_ptr() as u64 => raw,
            in("x1") path.len() as u64,
            options(nostack)
        );
    }
    decode_result(raw).map(|_| ())
}

pub fn get_cpu() -> usize {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::GetCpu as u64,
            lateout("x0") raw,
            options(nomem, nostack)
        );
    }
    raw as usize
}

pub fn mkdir(path: &str) -> Result<(), SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Mkdir as u64,
            inlateout("x0") path.as_ptr() as u64 => raw,
            in("x1") path.len() as u64,
            options(nostack)
        );
    }
    decode_result(raw).map(|_| ())
}

pub fn sync() -> Result<(), SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Sync as u64,
            lateout("x0") raw,
            options(nostack)
        );
    }
    decode_result(raw).map(|_| ())
}

pub fn stat(path: &str) -> Result<StatInfo, SysError> {
    let mut info = StatInfo::default();
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Stat as u64,
            inlateout("x0") path.as_ptr() as u64 => raw,
            in("x1") path.len() as u64,
            in("x2") (&mut info as *mut StatInfo) as u64,
            options(nostack)
        );
    }
    decode_result(raw).map(|_| info)
}

pub fn read_dir(path: &str, out: &mut [DirEntryInfo]) -> Result<usize, SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::ReadDir as u64,
            inlateout("x0") path.as_ptr() as u64 => raw,
            in("x1") path.len() as u64,
            in("x2") out.as_mut_ptr() as u64,
            in("x3") out.len() as u64,
            options(nostack)
        );
    }
    decode_result(raw)
}

pub fn getcwd(buf: &mut [u8]) -> Result<&str, SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::GetCwd as u64,
            inlateout("x0") buf.as_mut_ptr() as u64 => raw,
            in("x1") buf.len() as u64,
            options(nostack)
        );
    }
    let n = decode_result(raw)?;
    core::str::from_utf8(&buf[..n]).map_err(|_| SysError::InvalidUtf8)
}

pub fn chdir(path: &str) -> Result<(), SysError> {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::ChDir as u64,
            inlateout("x0") path.as_ptr() as u64 => raw,
            in("x1") path.len() as u64,
            options(nostack)
        );
    }
    decode_result(raw).map(|_| ())
}