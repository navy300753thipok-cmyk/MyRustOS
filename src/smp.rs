// smp.rs — ปลุกคอร์อื่นของ CPU ให้มาช่วยทำงาน (SMP = symmetric multiprocessing)
//
// แนวคิด OS:
// - ตอนเปิดเครื่องมีคอร์เดียวที่ทำงาน (BSP) คอร์อื่น (AP) หลับอยู่จนกว่า OS จะส่งสัญญาณปลุก
// - ลำดับตามสเปก Intel: ส่ง INIT → รอ 10 ms → ส่ง STARTUP บอกหน้าที่จะเริ่ม → ถ้ายังเงียบส่ง STARTUP ซ้ำ
// - แต่ละคอร์ต้องมีของตัวเอง: stack, GDT/TSS (gdt.rs), timer (apic.rs) และงาน idle (tasks.rs)
//   ส่วนหน่วยความจำ ตาราง interrupt และตารางงานใช้ร่วมกันทุกคอร์
// - ปลุกทีละคอร์ ในงานเบื้องหลัง: desktop ขึ้นก่อนโดยไม่ต้องรอ และถ้าคอร์ไหนไม่ตื่นก็ทำงานต่อเท่าที่มี

use crate::{apic, gdt, interrupts, tasks};
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU32, Ordering};

global_asm!(include_str!("ap.s"), options(att_syntax));

// ป้ายใน ap.s: เอาแค่ที่อยู่ของมันมาใช้
extern "C" {
    static ap_start: u8;
    static ap_end: u8;
    static ap_long: u8;
    static ap_gdt: u8;
    static ap_gdt_pointer: u8;
    static ap_jump: u8;
    static ap_cr3: u8;
    static ap_cr4: u8;
    static ap_cr0: u8;
    static ap_efer: u8;
    static ap_stack: u8;
    static ap_cpu: u8;
    static ap_entry_address: u8;
}

const AP_STACK: usize = 32 * 1024; // คอร์ใช้ stack นี้แค่ตอนเริ่มกับตอนว่าง งานจริงมี stack ของตัวเอง
static ALIVE: AtomicU32 = AtomicU32::new(0); // หมายเลขคอร์ล่าสุดที่ตื่นแล้ว

// ปลุกทุกคอร์ใน ids (จาก acpi.rs) เรียกจากงานเบื้องหลัง หลังเปิด interrupt แล้ว
pub fn start(ids: Vec<u32>) -> String {
    if ids.len() < 2 || !apic::detect() {
        return String::from("one core");
    }
    let me = apic::id();
    if !ids.contains(&me) {
        return String::from("this core is not in the ACPI list, using one core");
    }
    let Some(page) = low_page() else { return String::from("no free page below 1 MiB, using one core") };
    apic::enable(true);
    let speed = apic::measure_timer();
    if speed == 0 {
        return String::from("APIC timer does not run, using one core");
    }
    tasks::set_apic_id(0, me);

    // ยืมหน้าต่ำ: จำของเดิมไว้ คืนให้ตอนจบ
    let length = &raw const ap_end as usize - &raw const ap_start as usize;
    let target = page as *mut u8;
    let saved: Vec<u8> = unsafe { core::slice::from_raw_parts(target, length) }.to_vec();
    unsafe { core::ptr::copy_nonoverlapping(&raw const ap_start, target, length) };

    let mut started = 1;
    for id in ids.into_iter().filter(|&id| id != me).take(gdt::MAX_CPUS - 1) {
        if !start_one(started, id, page) {
            serial_println!("smp: core with APIC id {} does not answer, going on with {} cores", id, started);
            break; // มันอาจตื่นช้าแล้วมาอ่านหน้าต่ำของเรา: ไม่ใช้หน้านี้ปลุกตัวอื่นต่อ
        }
        started += 1;
    }
    if started == ALIVE.load(Ordering::Acquire) as usize + 1 {
        unsafe { core::ptr::copy_nonoverlapping(saved.as_ptr(), target, length) };
    }
    crate::framebuffer::start_helpers(started - 1);
    serial_println!("smp: {} cores running (APIC timer {} per tick)", started, speed);
    alloc::format!("{} cores", started)
}

fn start_one(cpu: usize, id: u32, page: usize) -> bool {
    let stack = alloc::vec![0u8; AP_STACK].leak(); // อยู่ตลอดไป
    let stack_top = (stack.as_ptr() as usize + AP_STACK) & !15;
    gdt::prepare_cpu(cpu);
    tasks::set_apic_id(cpu, id);
    let (cr0, cr3, cr4): (u64, u64, u64);
    unsafe {
        asm!("mov {}, cr0", "mov {}, cr4", out(reg) cr0, out(reg) cr4, options(nomem, nostack, preserves_flags));
        cr3 = tasks::kernel_cr3();
        // ที่อยู่ในหน้าต่ำของป้ายใน ap.s = ต้นหน้า + ระยะจาก ap_start
        let at = |label: *const u8| page + (label as usize - &raw const ap_start as usize);
        let put32 = |label: *const u8, value: u32| (at(label) as *mut u32).write_unaligned(value);
        let put64 = |label: *const u8, value: u64| (at(label) as *mut u64).write_unaligned(value);
        ((at(&raw const ap_gdt_pointer) + 2) as *mut u32).write_unaligned(at(&raw const ap_gdt) as u32);
        put32(&raw const ap_jump, at(&raw const ap_long) as u32);
        put32(&raw const ap_cr3, cr3 as u32);
        put32(&raw const ap_cr4, (cr4 as u32 & !(1 << 17)) | 1 << 5); // ห้ามเปิด PCID ก่อนเข้า long mode, ต้องเปิด PAE
        put32(&raw const ap_cr0, cr0 as u32);
        put32(&raw const ap_efer, apic::read_msr(0xC000_0080) as u32 & !(1 << 10)); // บิต 10 (LMA) CPU ตั้งเอง
        put64(&raw const ap_stack, stack_top as u64);
        put64(&raw const ap_cpu, cpu as u64);
        put64(&raw const ap_entry_address, ap_entry as *const () as u64);
    }
    core::sync::atomic::fence(Ordering::SeqCst);
    let alive = || ALIVE.load(Ordering::Acquire) == cpu as u32;
    apic::send_init(id);
    tasks::sleep(2); // อย่างน้อย 10 ms
    for wait in [2, 50] {
        apic::send_startup(id, (page >> 12) as u8);
        let until = crate::pic::ticks() + wait;
        while crate::pic::ticks() < until {
            if alive() {
                return true;
            }
            tasks::sleep(1);
        }
    }
    alive()
}

// หน้า RAM ว่างต่ำกว่า 1 MiB (ข้ามช่วงล่างสุดที่ BIOS ใช้)
fn low_page() -> Option<usize> {
    (0x8000..0x9_0000).step_by(4096).find(|&p| crate::heap::is_ram(p as u64, 4096))
}

// คอร์ใหม่มาถึง Rust ที่นี่ (interrupt ปิดอยู่ ใช้ stack ของตัวเองแล้ว)
extern "C" fn ap_entry(cpu: usize) -> ! {
    unsafe {
        // FPU/SSE เริ่มสะอาด (ค่าหลังเปิดเครื่องไม่ใช่ค่ามาตรฐาน)
        asm!("fninit", "push 0x1F80", "ldmxcsr [rsp]", "add rsp, 8");
    }
    gdt::load_cpu(cpu);
    interrupts::load();
    crate::paging::setup_pat(); // ต้องเหมือนคอร์แรก
    crate::avx::init_cpu(false);
    crate::vm::init_cpu();
    apic::enable(false);
    tasks::join(cpu); // กลายเป็นงาน idle ของคอร์นี้
    ALIVE.store(cpu as u32, Ordering::Release);
    apic::start_timer();
    tasks::idle_forever()
}
