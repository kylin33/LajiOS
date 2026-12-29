use hal_aarch64::{gic, timer, trap::{TrapFrame, read_esr_el1, read_far_el1}};
use lajios_drivers::pl011;

use crate::kprintln;

pub fn init() {
    let addr = hal_aarch64::trap::init();
    crate::early_println!("Exception vectors installed at {:#x}", addr);
}

#[unsafe(no_mangle)]
extern "C" fn handle_sync_exception(frame: &mut TrapFrame) {
    let esr = read_esr_el1();
    let far = read_far_el1();
    let ec = (esr >> 26) & 0x3F;
    let iss = esr & 0x01FF_FFFF;

    match ec {
        0x3C => {
            kprintln!("[TRAP] Caught BRK #{} at ELR={:#x}", iss & 0xFFFF, frame.elr);
            frame.elr += 4;
        }
        0x25 => panic!("Data Abort at ELR={:#x}, FAR={:#x}, ESR={:#x}", frame.elr, far, esr),
        _ => panic!("Unhandled Sync Exception: EC={:#x}, ELR={:#x}, FAR={:#x}", ec, frame.elr, far),
    }
}

#[unsafe(no_mangle)]
extern "C" fn handle_irq_exception(_frame: &mut TrapFrame) {
    let mut need_resched = false;
    let cpu_id = hal_aarch64::cpu::cpu_id();
    let per_cpu = crate::smp::current_cpu();

    if let Some(intid) = gic::ack_irq() {
        match intid {
            gic::SGI_IPI_ID => {
                per_cpu.sgi_irqs.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                need_resched = true;
            }
            gic::TIMER_IRQ_ID => {
                per_cpu.timer_irqs.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                if cpu_id == 0 {
                    timer::handle_irq();
                } else {
                    timer::reload_secondary();
                }
                need_resched = true;
            }
            id if id == gic::uart_irq_id() => {
                pl011::handle_irq();
                crate::vfs::notify_console_rx();
                if cpu_id == 0 {
                    need_resched = true;
                }
            }
            _ => {}
        }
        gic::end_of_irq(intid);
    }
    if need_resched { 
        crate::task::schedule(); 
    }
}

#[unsafe(no_mangle)]
extern "C" fn handle_el0_sync_exception(frame: &mut TrapFrame) {
    crate::user::handle_el0_sync(frame, read_esr_el1(), read_far_el1());
}

#[unsafe(no_mangle)]
extern "C" fn handle_unexpected_exception(frame: &TrapFrame) -> ! {
    panic!(
        "Unexpected exception at ELR={:#x}, SPSR={:#x}, ESR={:#x}",
        frame.elr, frame.spsr, read_esr_el1()
    );
}