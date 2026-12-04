use alloc::sync::Arc;
use core::arch::{asm, global_asm};

use hal_aarch64::mmu::{FLAGS_USER_CODE, FLAGS_USER_DATA, PAGE_SIZE, VirtAddr};
use hal_aarch64::timer;
use hal_aarch64::trap::TrapFrame;
use lajios_abi::{IPC_HANDLE, Rights, SysError, SyscallId, encode_result};

use crate::cap::{HandleTable, KernelObject, OpenFile};
use crate::elf;
use crate::ipc::{self, ChannelEndpoint};
use crate::kprintln;
use crate::mm::address_space::AddressSpace;
use crate::task;
use crate::vfs;

const USER_STACK_BASE: usize = 0x8010_0000;
const USER_STACK_PAGES: usize = 4;
const USER_STACK_TOP: usize = USER_STACK_BASE + USER_STACK_PAGES * PAGE_SIZE;
const FAULT_CODE_VA: usize = 0x8008_0000;

static USER_HELLO_ELF: &[u8] = include_bytes!(env!("USER_HELLO_ELF"));
static USER_IPC_SERVER_ELF: &[u8] = include_bytes!(env!("USER_IPC_SERVER_ELF"));
static USER_IPC_CLIENT_ELF: &[u8] = include_bytes!(env!("USER_IPC_CLIENT_ELF"));

global_asm!(
    r#"
    .section .text
    .global enter_user_mode
enter_user_mode:
    // 写系统寄存器前先关本地 IRQ，防止中途中断破坏 elr_el1/spsr_el1
    // eret 会根据 spsr_el1=0 原子地切回 EL0 并重新开启 IRQ
    msr daifset, #2
    msr sp_el0, x1
    msr elr_el1, x0
    msr spsr_el1, xzr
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
    fn enter_user_mode(entry: usize, user_sp: usize) -> !;
    static __user_fault_start: u8;
    static __user_fault_end: u8;
}

/// 由 task::spawn_user 启动后的内核态跳板：直接降权进入 EL0
pub fn user_task_entry(entry_va: usize) {
    unsafe {
        enter_user_mode(entry_va, USER_STACK_TOP);
    }
}

fn map_user_stack(space: &mut AddressSpace) {
    for i in 0..USER_STACK_PAGES {
        let pa = space.alloc_frame();
        space.map_page(VirtAddr::new(USER_STACK_BASE + i * PAGE_SIZE), pa, FLAGS_USER_DATA);
    }
    space.add_user_range(USER_STACK_BASE, USER_STACK_TOP);
}

fn spawn_elf(name: &'static str, elf_bytes: &[u8], channel: Option<Arc<ChannelEndpoint>>) {
    let mut space = AddressSpace::new_user();
    let entry = match elf::load(&mut space, elf_bytes) {
        Ok(e) => e,
        Err(err) => {
            kprintln!("[ELF] Failed to load {}: {}", name, err);
            return;
        }
    };
    map_user_stack(&mut space);

    let mut handles = HandleTable::new_with_console();
    if let Some(ep) = channel {
        handles.insert_fixed(IPC_HANDLE, KernelObject::Channel(ep), Rights::READ | Rights::WRITE);
    }

    task::spawn_user(name, space, handles, entry);
}

pub fn spawn_hello_demo() {
    spawn_elf("lajios-hello", USER_HELLO_ELF, None);
}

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
    map_user_stack(&mut space);

    task::spawn_user("fault-demo", space, HandleTable::new_with_console(), FAULT_CODE_VA);
}

/// 创建一对 IPC Channel，并同时拉起独立的 EL0 Server 与 Client 进程
pub fn spawn_ipc_demo() {
    let (ep_server, ep_client) = ipc::create_pair();
    spawn_elf("ipc-server", USER_IPC_SERVER_ELF, Some(ep_server));
    spawn_elf("ipc-client", USER_IPC_CLIENT_ELF, Some(ep_client));
}

fn is_valid_user_range(ptr: usize, len: usize) -> bool {
    let Some(end) = ptr.checked_add(len) else {
        return false;
    };
    let Some(ranges) = task::current_user_ranges() else {
        return false;
    };
    ranges.iter().any(|&(start, stop)| ptr >= start && end <= stop)
}

pub fn handle_el0_sync(frame: &mut TrapFrame, esr: u64, far: u64) {
    let ec = (esr >> 26) & 0x3F;

    match ec {
        0x15 => {
            let res = match SyscallId::try_from(frame.regs[8]) {
                Ok(SyscallId::Write) => {
                    let handle = frame.regs[0] as u32;
                    let ptr = frame.regs[1] as usize;
                    let len = frame.regs[2] as usize;
                    if !is_valid_user_range(ptr, len) {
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
                Ok(SyscallId::Read) => {
                    let handle = frame.regs[0] as u32;
                    let ptr = frame.regs[1] as usize;
                    let len = frame.regs[2] as usize;
                    if !is_valid_user_range(ptr, len) {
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

                    if !is_valid_user_range(ptr, len) {
                        Err(SysError::InvalidPointer)
                    } else if create && !rights.contains(Rights::WRITE) {
                        Err(SysError::PermissionDenied)
                    } else {
                        let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                        match core::str::from_utf8(slice) {
                            Ok(path) => vfs::open(path, create).and_then(|node| {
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
                Ok(SyscallId::GetTicks) => Ok(timer::ticks() as usize),
                Ok(SyscallId::Exit) => {
                    let code = frame.regs[0] as i64;
                    kprintln!(
                        "[KERNEL] Process '{}' exited cleanly with code {}",
                        task::current_name(),
                        code
                    );
                    task::exit_current();
                }
                Err(err) => Err(err),
            };
            frame.regs[0] = encode_result(res);
        }
        _ => {
            kprintln!(
                "[USER FAULT] Killed process '{}'! EC={:#x}, ELR={:#x}, FAR={:#x}",
                task::current_name(),
                ec,
                frame.elr,
                far
            );
            task::exit_current();
        }
    }
}