use alloc::sync::Arc;
use core::arch::{asm, global_asm};

use hal_aarch64::mmu::{FLAGS_USER_CODE, FLAGS_USER_DATA, PAGE_SIZE, VirtAddr};
use hal_aarch64::timer;
use hal_aarch64::trap::TrapFrame;
use lajios_abi::{
    INHERIT_HANDLE, IPC_HANDLE, Rights, STDIN_HANDLE, STDOUT_HANDLE, SysError, SyscallId, ProtFlags,
    DirEntryInfo, StatInfo,
    encode_result,
};

use crate::cap::{HandleTable, KernelObject, OpenFile};
use crate::elf;
use crate::ipc::{self, ChannelEndpoint};
use crate::kprintln;
use crate::mm::address_space::AddressSpace;
use crate::task::{self, UserLaunchInfo};
use crate::vfs;

const USER_STACK_BASE: usize = 0x8010_0000;
const USER_STACK_PAGES: usize = 4;
const USER_STACK_TOP: usize = USER_STACK_BASE + USER_STACK_PAGES * PAGE_SIZE;
const FAULT_CODE_VA: usize = 0x8008_0000;

global_asm!(
    r#"
    .section .text
    .global enter_user_mode
enter_user_mode:
    msr daifset, #2
    msr sp_el0, x1
    msr elr_el1, x0
    msr spsr_el1, xzr
    mov x0, x2
    mov x1, x3
    eret

    .balign 4
    .global __user_fault_start
    .global __user_fault_end
__user_fault_start:
    movz x0, #0x4008, lsl #16
    ldr x1, [x0]
    mov x0, #0
    mov x8, #3
    svc #0
    .balign 4
__user_fault_end:
    "#
);

unsafe extern "C" {
    fn enter_user_mode(entry: usize, user_sp: usize, arg0: usize, arg1: usize) -> !;
    static __user_fault_start: u8;
    static __user_fault_end: u8;
}

pub fn user_task_entry(_entry_va: usize) {
    let info = task::current_launch_info().expect("missing user launch info");
    unsafe {
        enter_user_mode(info.entry_va, info.stack_top, info.args_ptr, info.args_len);
    }
}

fn map_user_stack_with_args(space: &mut AddressSpace, args: &[u8]) -> Result<(usize, usize, usize), SysError> {
    const MAX_ARGS_LEN: usize = 2048;
    if args.len() > MAX_ARGS_LEN {
        return Err(SysError::InvalidArg);
    }

    let mut top_page_pa = None;
    for i in 0..USER_STACK_PAGES {
        let pa = space.alloc_frame();
        space.map_page(VirtAddr::new(USER_STACK_BASE + i * PAGE_SIZE), pa, FLAGS_USER_DATA);
        if i + 1 == USER_STACK_PAGES {
            top_page_pa = Some(pa);
        }
    }
    space.add_user_range(USER_STACK_BASE, USER_STACK_TOP);

    if args.is_empty() {
        return Ok((USER_STACK_TOP, 0, 0));
    }

    let top_pa = top_page_pa.unwrap().as_usize();
    let sp = (USER_STACK_TOP - args.len()) & !0xF;
    let page_va_start = USER_STACK_TOP - PAGE_SIZE;
    let off = sp - page_va_start;

    unsafe {
        core::ptr::copy_nonoverlapping(args.as_ptr(), (top_pa + off) as *mut u8, args.len());
    }
    Ok((sp, sp, args.len()))
}

#[allow(dead_code)]
fn spawn_from_disk(
    name: &str,
    args: &[u8],
    stdin: Option<KernelObject>,
    stdout: Option<KernelObject>,
    channel: Option<Arc<ChannelEndpoint>>,
) -> Result<u64, SysError> {
    let elf_bytes = crate::fs::read_all(name).map_err(|_| SysError::NotFound)?;

    let mut space = AddressSpace::new_user();
    let entry_va = elf::load(&mut space, &elf_bytes).map_err(|_| SysError::NotSupported)?;
    drop(elf_bytes);

    let (stack_top, args_ptr, args_len) = map_user_stack_with_args(&mut space, args)?;

    let console = || KernelObject::File(Arc::new(OpenFile::new(vfs::console_node())));
    let mut handles = HandleTable::new_with_io(
        stdin.unwrap_or_else(console),
        stdout.unwrap_or_else(console),
    );
    if let Some(ep) = channel {
        handles.insert_fixed(
            IPC_HANDLE,
            KernelObject::Channel(ep),
            Rights::READ | Rights::WRITE | Rights::DUPLICATE,
        );
    }

    let launch = UserLaunchInfo {
        entry_va,
        stack_top,
        args_ptr,
        args_len,
    };
    let cwd = task::current_cwd();
    Ok(task::spawn_user(name, space, handles, launch, cwd))
}

pub fn exec(name: &str) -> Result<u64, SysError> {
    spawn_from_disk(name, &[], None, None, None)
}

#[allow(dead_code)]
pub fn spawn_hello_demo() {
    let _ = spawn_from_disk("hello", &[], None, None, None);
}

#[allow(dead_code)]
pub fn spawn_fault_demo() {
    let start = &raw const __user_fault_start as usize;
    let end = &raw const __user_fault_end as usize;
    let code = unsafe { core::slice::from_raw_parts(start as *const u8, end - start) };

    let mut space = AddressSpace::new_user();
    let pa = space.alloc_frame();
    unsafe {
        core::ptr::copy_nonoverlapping(code.as_ptr(), pa.as_usize() as *mut u8, code.len());
        asm!("dsb ish", "ic iallu", "dsb ish", "isb", options(nomem, nostack));
    }
    space.map_page(VirtAddr::new(FAULT_CODE_VA), pa, FLAGS_USER_CODE);
    space.add_user_range(FAULT_CODE_VA, FAULT_CODE_VA + PAGE_SIZE);

    let (stack_top, args_ptr, args_len) = map_user_stack_with_args(&mut space, &[])
        .expect("empty args cannot fail");

    let launch = UserLaunchInfo {
        entry_va: FAULT_CODE_VA,
        stack_top,
        args_ptr,
        args_len,
    };
    let cwd = task::current_cwd();
    task::spawn_user("fault-demo", space, HandleTable::new_with_console(), launch, cwd);
}

#[allow(dead_code)]
pub fn spawn_ipc_demo() {
    let (ep_server, ep_client) = ipc::create_pair();
    let _ = spawn_from_disk("ipc-server", &[], None, None, Some(ep_server));
    let _ = spawn_from_disk("ipc-client", &[], None, None, Some(ep_client));
}

fn check_user_read(ptr: usize, len: usize) -> bool {
    task::ensure_user_range(ptr, len, false)
}

fn check_user_write(ptr: usize, len: usize) -> bool {
    task::ensure_user_range(ptr, len, true)
}

pub fn handle_el0_sync(frame: &mut TrapFrame, esr: u64, far: u64) {
    let ec = (esr >> 26) & 0x3F;

    match ec {
        0x15 => {
            let res = match SyscallId::try_from(frame.regs[8]) {
                Ok(SyscallId::GetCpu) => Ok(hal_aarch64::cpu::cpu_id()),
                Ok(SyscallId::Write) => {
                    let handle = frame.regs[0] as u32;
                    let ptr = frame.regs[1] as usize;
                    let len = frame.regs[2] as usize;
                    if !check_user_read(ptr, len) {
                        Err(SysError::InvalidPointer)
                    } else {
                        let obj = task::current_handles()
                            .ok_or(SysError::InvalidHandle)
                            .and_then(|t| t.lock().get(handle, Rights::WRITE));
                        let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                        match obj {
                            Ok(KernelObject::File(file)) => file.write(slice),
                            Ok(KernelObject::Channel(ep)) => ep.send(slice),
                            Err(e) => Err(e),
                        }
                    }
                }
                Ok(SyscallId::GetTicks) => Ok(timer::ticks() as usize),
                Ok(SyscallId::Exit) => {
                    let code = frame.regs[0] as i64;
                    kprintln!(
                        "[KERNEL] Process '{}' exited cleanly with code {}",
                        task::current_name(),
                        code
                    );
                    task::exit_current(code);
                }
                Ok(SyscallId::Read) => {
                    let handle = frame.regs[0] as u32;
                    let ptr = frame.regs[1] as usize;
                    let len = frame.regs[2] as usize;
                    if !check_user_write(ptr, len) {
                        Err(SysError::InvalidPointer)
                    } else {
                        let obj = task::current_handles()
                            .ok_or(SysError::InvalidHandle)
                            .and_then(|t| t.lock().get(handle, Rights::READ));
                        let buf = unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len) };
                        match obj {
                            Ok(KernelObject::File(file)) => file.read(buf),
                            Ok(KernelObject::Channel(ep)) => ep.recv(buf),
                            Err(e) => Err(e),
                        }
                    }
                }
                Ok(SyscallId::Open) => {
                    let ptr = frame.regs[0] as usize;
                    let len = frame.regs[1] as usize;
                    let rights = Rights::from_bits(frame.regs[2] as u32);
                    let create = frame.regs[3] != 0;

                    if !check_user_read(ptr, len) {
                        Err(SysError::InvalidPointer)
                    } else if create && !rights.contains(Rights::WRITE) {
                        Err(SysError::PermissionDenied)
                    } else {
                        let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                        match core::str::from_utf8(slice) {
                            Ok(path) => vfs::open(&vfs::resolve_path(&task::current_cwd(), path), create).and_then(|node| {
                                let table = task::current_handles().ok_or(SysError::InvalidHandle)?;
                                let obj = KernelObject::File(Arc::new(OpenFile::new(node)));
                                Ok(table.lock().insert(obj, rights) as usize)
                            }),
                            Err(_) => Err(SysError::InvalidUtf8),
                        }
                    }
                }
                Ok(SyscallId::Close) => {
                    let handle = frame.regs[0] as u32;
                    task::current_handles()
                        .ok_or(SysError::InvalidHandle)
                        .and_then(|t| t.lock().close(handle))
                        .map(|()| 0)
                }
                Ok(SyscallId::Spawn) => {
                    let name_ptr = frame.regs[0] as usize;
                    let name_len = frame.regs[1] as usize;
                    let args_ptr = frame.regs[2] as usize;
                    let args_len = frame.regs[3] as usize;
                    let stdin_h = frame.regs[4] as u32;
                    let stdout_h = frame.regs[5] as u32;

                    if !check_user_read(name_ptr, name_len)
                        || (args_len > 0 && !check_user_read(args_ptr, args_len))
                    {
                        Err(SysError::InvalidPointer)
                    } else {
                        let name_slice = unsafe { core::slice::from_raw_parts(name_ptr as *const u8, name_len) };
                        let args_slice = if args_len == 0 {
                            &[]
                        } else {
                            unsafe { core::slice::from_raw_parts(args_ptr as *const u8, args_len) }
                        };

                        match (core::str::from_utf8(name_slice), core::str::from_utf8(args_slice)) {
                            (Ok(name), Ok(_)) => {
                                let resolve = |h: u32, default_h: u32, req: Rights| -> Result<Option<KernelObject>, SysError> {
                                    let Some(table) = task::current_handles() else {
                                        return Ok(None);
                                    };
                                    let target = if h == INHERIT_HANDLE { default_h } else { h };
                                    table.lock().get(target, req | Rights::DUPLICATE).map(Some)
                                };

                                match (
                                    resolve(stdin_h, STDIN_HANDLE, Rights::READ),
                                    resolve(stdout_h, STDOUT_HANDLE, Rights::WRITE),
                                ) {
                                    (Ok(stdin_obj), Ok(stdout_obj)) => {
                                        spawn_from_disk(name, args_slice, stdin_obj, stdout_obj, None)
                                            .map(|pid| pid as usize)
                                    }
                                    (Err(e), _) | (_, Err(e)) => Err(e),
                                }
                            }
                            _ => Err(SysError::InvalidUtf8),
                        }
                    }
                }
                Ok(SyscallId::CreateChannel) => {
                    let out_ptr = frame.regs[0] as usize;
                    if !check_user_write(out_ptr, core::mem::size_of::<[u32; 2]>()) || (out_ptr & 3) != 0 {
                        Err(SysError::InvalidPointer)
                    } else {
                        match task::current_handles() {
                            Some(table) => {
                                let (ep_a, ep_b) = ipc::create_pair();
                                let rights = Rights::READ | Rights::WRITE | Rights::DUPLICATE;
                                let mut guard = table.lock();
                                let h_a = guard.insert(KernelObject::Channel(ep_a), rights);
                                let h_b = guard.insert(KernelObject::Channel(ep_b), rights);
                                unsafe {
                                    (out_ptr as *mut [u32; 2]).write([h_a, h_b]);
                                }
                                Ok(0)
                            }
                            None => Err(SysError::InvalidHandle),
                        }
                    }
                }
                Ok(SyscallId::Mmap) => {
                    let len = frame.regs[0] as usize;
                    if len == 0 {
                        Err(SysError::InvalidArg)
                    } else {
                        let pages = len.div_ceil(PAGE_SIZE);
                        if pages > 1024 {
                            Err(SysError::OutOfMemory)
                        } else {
                            task::mmap_current(pages)
                        }
                    }
                }
                Ok(SyscallId::Munmap) => {
                    let addr = frame.regs[0] as usize;
                    let len = frame.regs[1] as usize;
                    task::munmap_current(addr, len).map(|()| 0)
                }
                Ok(SyscallId::Mprotect) => {
                    let addr = frame.regs[0] as usize;
                    let len = frame.regs[1] as usize;
                    let prot = ProtFlags::from_bits(frame.regs[2] as u32);
                    task::mprotect_current(addr, len, prot).map(|()| 0)
                }
                Ok(SyscallId::Wait) => {
                    let pid = frame.regs[0];
                    let status_ptr = frame.regs[1] as usize;
                    if status_ptr != 0
                        && (!check_user_write(status_ptr, core::mem::size_of::<i64>())
                            || (status_ptr & 7) != 0)
                    {
                        Err(SysError::InvalidPointer)
                    } else {
                        task::wait_pid(pid).map(|code| {
                            if status_ptr != 0 {
                                unsafe {
                                    (status_ptr as *mut i64).write(code);
                                }
                            }
                            0
                        })
                    }
                }
                Ok(SyscallId::Remove) => {
                    let ptr = frame.regs[0] as usize;
                    let len = frame.regs[1] as usize;
                    if !check_user_read(ptr, len) {
                        Err(SysError::InvalidPointer)
                    } else {
                        let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                        match core::str::from_utf8(slice) {
                            Ok(path) => vfs::remove(&vfs::resolve_path(&task::current_cwd(), path)).map(|()| 0),
                            Err(_) => Err(SysError::InvalidUtf8),
                        }
                    }
                }
                Ok(SyscallId::Mkdir) => {
                    let ptr = frame.regs[0] as usize;
                    let len = frame.regs[1] as usize;
                    if !check_user_read(ptr, len) {
                        Err(SysError::InvalidPointer)
                    } else {
                        let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                        match core::str::from_utf8(slice) {
                            Ok(path) => vfs::mkdir(&vfs::resolve_path(&task::current_cwd(), path)).map(|()| 0),
                            Err(_) => Err(SysError::InvalidUtf8),
                        }
                    }
                }
                Ok(SyscallId::Truncate) => {
                    let handle = frame.regs[0] as u32;
                    let new_size = frame.regs[1] as usize;
                    let obj = task::current_handles()
                        .ok_or(SysError::InvalidHandle)
                        .and_then(|t| t.lock().get(handle, Rights::WRITE));
                    match obj {
                        Ok(KernelObject::File(file)) => file.truncate(new_size).map(|()| 0),
                        Ok(KernelObject::Channel(_)) => Err(SysError::NotSupported),
                        Err(e) => Err(e),
                    }
                }
                Ok(SyscallId::Sync) => vfs::sync().map(|()| 0),
                Ok(SyscallId::Stat) => {
                    let ptr = frame.regs[0] as usize;
                    let len = frame.regs[1] as usize;
                    let out_ptr = frame.regs[2] as usize;
                    if !check_user_read(ptr, len)
                        || !check_user_write(out_ptr, core::mem::size_of::<StatInfo>())
                        || (out_ptr & 7) != 0
                    {
                        Err(SysError::InvalidPointer)
                    } else {
                        let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                        match core::str::from_utf8(slice) {
                            Ok(raw) => {
                                let full = vfs::resolve_path(&task::current_cwd(), raw);
                                vfs::stat(&full).map(|(is_dir, size)| {
                                    let info = StatInfo {
                                        is_dir: if is_dir { 1 } else { 0 },
                                        _pad: 0,
                                        size: size as u64,
                                    };
                                    unsafe { (out_ptr as *mut StatInfo).write(info) };
                                    0
                                })
                            }
                            Err(_) => Err(SysError::InvalidUtf8),
                        }
                    }
                }
                Ok(SyscallId::ReadDir) => {
                    let ptr = frame.regs[0] as usize;
                    let len = frame.regs[1] as usize;
                    let buf_ptr = frame.regs[2] as usize;
                    let max_entries = frame.regs[3] as usize;
                    let byte_len = max_entries
                        .checked_mul(core::mem::size_of::<DirEntryInfo>())
                        .unwrap_or(usize::MAX);
                    if !check_user_read(ptr, len)
                        || (max_entries > 0 && (!check_user_write(buf_ptr, byte_len) || (buf_ptr & 3) != 0))
                    {
                        Err(SysError::InvalidPointer)
                    } else {
                        let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                        match core::str::from_utf8(slice) {
                            Ok(raw) => {
                                let full = vfs::resolve_path(&task::current_cwd(), raw);
                                vfs::read_dir(&full).map(|entries| {
                                    let count = entries.len().min(max_entries);
                                    let out = unsafe {
                                        core::slice::from_raw_parts_mut(buf_ptr as *mut DirEntryInfo, count)
                                    };
                                    for (slot, (name, is_dir, size)) in out.iter_mut().zip(entries.into_iter()) {
                                        let mut ent = DirEntryInfo::empty();
                                        ent.is_dir = if is_dir { 1 } else { 0 };
                                        ent.size = size as u32;
                                        let bytes = name.as_bytes();
                                        let n = bytes.len().min(ent.name.len());
                                        ent.name_len = n as u32;
                                        ent.name[..n].copy_from_slice(&bytes[..n]);
                                        *slot = ent;
                                    }
                                    count
                                })
                            }
                            Err(_) => Err(SysError::InvalidUtf8),
                        }
                    }
                }
                Ok(SyscallId::GetCwd) => {
                    let buf_ptr = frame.regs[0] as usize;
                    let buf_len = frame.regs[1] as usize;
                    if !check_user_write(buf_ptr, buf_len) {
                        Err(SysError::InvalidPointer)
                    } else {
                        let cwd = task::current_cwd();
                        let bytes = cwd.as_bytes();
                        if bytes.len() > buf_len {
                            Err(SysError::InvalidArg)
                        } else {
                            unsafe {
                                core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf_ptr as *mut u8, bytes.len());
                            }
                            Ok(bytes.len())
                        }
                    }
                }
                Ok(SyscallId::ChDir) => {
                    let ptr = frame.regs[0] as usize;
                    let len = frame.regs[1] as usize;
                    if !check_user_read(ptr, len) {
                        Err(SysError::InvalidPointer)
                    } else {
                        let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                        match core::str::from_utf8(slice) {
                            Ok(raw) => {
                                let full = vfs::resolve_path(&task::current_cwd(), raw);
                                match vfs::stat(&full) {
                                    Ok((true, _)) => task::set_current_cwd(full).map(|()| 0),
                                    Ok((false, _)) => Err(SysError::NotDir),
                                    Err(e) => Err(e),
                                }
                            }
                            Err(_) => Err(SysError::InvalidUtf8),
                        }
                    }
                }
                Err(err) => Err(err),
            };
            frame.regs[0] = encode_result(res);
        }
        0x20 | 0x24 => {
            let dfsc = esr & 0x3F;
            let is_translation_fault = (0x04..=0x07).contains(&dfsc);
            let is_exec = ec == 0x20;
            let is_write = !is_exec && ((esr >> 6) & 1) != 0;

            if is_translation_fault && task::handle_user_page_fault(far as usize, is_write, is_exec) {
                return;
            }

            kprintln!(
                "[USER FAULT] Killed process '{}'! EC={:#x}, ELR={:#x}, FAR={:#x}",
                task::current_name(),
                ec,
                frame.elr,
                far
            );
            task::exit_current(-1);
        }
        _ => {
            kprintln!(
                "[USER FAULT] Killed process '{}'! EC={:#x}, ELR={:#x}, FAR={:#x}",
                task::current_name(),
                ec,
                frame.elr,
                far
            );
            task::exit_current(-1);
        }
    }
}