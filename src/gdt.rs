// gdt.rs — GDT ใหม่ที่มี TSS เพื่อให้ interrupt ใช้ stack แยก (IST)
//
// แนวคิด OS:
// - GDT (Global Descriptor Table) = ตารางบอก CPU ว่ามี "segment" อะไรบ้าง ในโหมด 64 บิตแทบไม่ได้ใช้แล้ว
//   เหลือหน้าที่หลักคือบอกว่าโค้ดเป็น 64 บิต และชี้ไปหา TSS
// - TSS (Task State Segment) ในโหมด 64 บิตเก็บ "address ของ stack สำรอง" ไว้ 7 ช่อง เรียกว่า IST
//   (Interrupt Stack Table) ใน IDT เราบอกได้ว่า interrupt ไหนให้สลับไปใช้ stack ช่องไหน
// - ทำไมต้องสลับ stack: ไลบรารี core ของ Rust ที่มาแบบคอมไพล์สำเร็จรูปใช้ "red zone"
//   คือพื้นที่ 128 ไบต์ใต้ stack pointer ที่ฟังก์ชันใช้เก็บของได้โดยไม่ขยับ stack pointer
//   ถ้า interrupt เกิดขณะรันโค้ดพวกนั้น CPU จะเขียนข้อมูลลง stack เดิมทับ red zone พอดี (ข้อมูลพัง)
//   ถ้าสลับไป stack แยกทุกครั้ง red zone ของโค้ดที่ถูกขัดจะไม่ถูกแตะเลย
// - double fault (ข้อผิดพลาดซ้อน) ได้ stack ของตัวเองอีกอัน เผื่อ stack แรกพัง จะได้ยังแสดง error ได้

use core::arch::asm;

// แต่ละคอร์มี TSS + stack ของ interrupt ของตัวเอง (สองคอร์เกิด interrupt พร้อมกันได้ ใช้ stack เดียวกัน = พัง)
// GDT ใช้ร่วมกัน: คอร์แรกใช้ช่อง TSS เดิม (0x10) คอร์ที่เหลือต่อท้ายตั้งแต่ 0x30
// แถมได้วิธีรู้ว่า "ตอนนี้อยู่คอร์ไหน": คำสั่ง str อ่านว่าคอร์นี้โหลด TSS ช่องไหนไว้ โปรแกรม ring 3 แก้ค่านี้ไม่ได้
pub const MAX_CPUS: usize = 32;
const EXTRA_TSS: u16 = 0x30;
use crate::vm::MIRROR;

// หมายเลขคอร์ 0..MAX_CPUS เชื่อได้เฉพาะตอนปิด interrupt (เปิดอยู่ = อาจถูกย้ายไปคอร์อื่นหลังถามเสร็จ)
pub fn cpu_id() -> usize {
    let selector: u16;
    unsafe { asm!("str {0:x}", out(reg) selector, options(nomem, nostack, preserves_flags)) };
    if selector < EXTRA_TSS { 0 } else { ((selector - EXTRA_TSS) / 16) as usize + 1 }
}

// ตำแหน่งใน IST (CPU นับเริ่มที่ 1, 0 = ไม่สลับ stack)
pub const IST_INTERRUPTS: u8 = 1;
pub const IST_DOUBLE_FAULT: u8 = 2;

pub const CODE_SELECTOR: u16 = 0x08; // ช่องที่ 1 ของ GDT (ช่องละ 8 ไบต์)
const TSS_SELECTOR: u16 = 0x10; // ช่องที่ 2-3 (TSS ใช้สองช่อง ช่องละ 8 ไบต์ → 2 x 8 = 0x10)
// segment ของโปรแกรมผู้ใช้ (ring 3): ช่องที่ 4 และ 5, | 3 = RPL "ขอใช้ในสิทธิ์ระดับ 3" (ต้องตรงกับ ring ที่จะไป)
pub const USER_DATA_SELECTOR: u16 = 0x20 | 3;
pub const USER_CODE_SELECTOR: u16 = 0x28 | 3;

// stack สำหรับ interrupt: array ไบต์ธรรมดา เริ่มที่ขอบหน้า เพราะหน้าล่างสุดเป็นหน้ากันชน (paging.rs)
#[repr(C, align(4096))]
struct Stack<const N: usize>([u8; N]);

static mut INTERRUPT_STACK: Stack<{ 68 * 1024 }> = Stack([0; 68 * 1024]);
static mut DOUBLE_FAULT_STACK: Stack<{ 20 * 1024 }> = Stack([0; 20 * 1024]);

// รูปแบบ TSS ตามสเปก Intel (104 ไบต์ เรียงชิดกันไม่มีช่องว่าง จึงใช้ packed)
#[repr(C, packed(4))]
struct TaskStateSegment {
    reserved0: u32,
    rsp: [u64; 3],  // stack สำหรับตอนสลับจาก ring 3 (โปรแกรมผู้ใช้) ยังไม่ได้ใช้
    reserved1: u64,
    ist: [u64; 7],  // IST1-IST7
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

// static mut = ตัวแปร global ที่แก้ได้ การเข้าถึงต้องอยู่ใน unsafe เพราะ Rust เช็กไม่ได้ว่าใครใช้พร้อมกัน
// ที่นี่ปลอดภัยเพราะเขียนแค่ครั้งเดียวตอนบูต ก่อนเปิด interrupt
// เข้าถึงผ่าน &raw const / &raw mut (ได้ pointer ดิบ) แทนการยืม & ซึ่ง Rust เตือนว่าเสี่ยงกับ static mut
static mut TSS: [TaskStateSegment; MAX_CPUS] = [const { TaskStateSegment {
    reserved0: 0,
    rsp: [0; 3],
    reserved1: 0,
    ist: [0; 7],
    reserved2: 0,
    reserved3: 0,
    iomap_base: 0, // เติมใน describe_tss
} }; MAX_CPUS];

// GDT: ว่าง, โค้ด 64 บิต, TSS คอร์แรก (16 ไบต์ กินสองช่อง), ข้อมูลของ user, โค้ดของ user, แล้ว TSS ของคอร์ที่เหลือ
const GDT_SIZE: usize = 6 + 2 * (MAX_CPUS - 1);
static mut GDT: [u64; GDT_SIZE] = [0; GDT_SIZE];

// เติม TSS ของคอร์ cpu แล้วคืน descriptor สองช่องที่ชี้ไปหามัน
fn describe_tss(cpu: usize, interrupt_top: u64, double_fault_top: u64) -> (u64, u64) {
    unsafe {
        let tss = &raw mut TSS[cpu]; // &raw mut = pointer ดิบไปที่ static (ไม่ใช่การยืม)
        // ที่อยู่ทุกตัวที่ CPU ใช้เองตอนเข้าเคอร์เนลเป็นฝั่ง MIRROR (ดู interrupts.rs)
        (*tss).ist[IST_INTERRUPTS as usize - 1] = interrupt_top + MIRROR;
        (*tss).ist[IST_DOUBLE_FAULT as usize - 1] = double_fault_top + MIRROR;
        (*tss).iomap_base = 104; // = ขนาด TSS แปลว่าไม่มีตารางสิทธิ์ I/O port
        // descriptor ของ TSS: กระจาย address และขนาดลงบิตต่าง ๆ ตามสเปก (รูปแบบเก่าตั้งแต่ยุค 286)
        let base = tss as u64 + MIRROR;
        let limit = (core::mem::size_of::<TaskStateSegment>() - 1) as u64;
        let low = (limit & 0xFFFF)
            | ((base & 0xFF_FFFF) << 16)
            | (0x89 << 40) // present + ชนิด "64-bit TSS ที่ว่างอยู่"
            | (((limit >> 16) & 0xF) << 48)
            | (((base >> 24) & 0xFF) << 56);
        (low, base >> 32)
    }
}

// หน้ากันชนของ stack ที่มีมาตั้งแต่บูต (heap ต้องพร้อมแล้ว: ต้องจองตารางหน้าเพิ่ม)
pub fn guard_boot_stacks() {
    extern "C" {
        static boot_stack_guard: u8;
    }
    for page in [&raw const boot_stack_guard as u64, &raw const INTERRUPT_STACK as u64, &raw const DOUBLE_FAULT_STACK as u64] {
        crate::paging::set_guard(page, true);
    }
}

// คอร์แรกเตรียม TSS + stack ให้คอร์ใหม่ก่อนปลุก (คอร์ใหม่ยังขอ heap เองไม่ได้)
pub fn prepare_cpu(cpu: usize) {
    let top = crate::paging::permanent_stack;
    let (low, high) = describe_tss(cpu, top(64 * 1024), top(16 * 1024));
    let slot = (EXTRA_TSS / 8) as usize + 2 * (cpu - 1);
    unsafe {
        let gdt = &raw mut GDT;
        (*gdt)[slot] = low;
        (*gdt)[slot + 1] = high;
    }
}

// คอร์ใหม่โหลด GDT ร่วม + TSS ของตัวเอง
pub fn load_cpu(cpu: usize) {
    load_table(EXTRA_TSS + 16 * (cpu as u16 - 1));
    enable_syscall(cpu);
}

// รูปแบบที่คำสั่ง lgdt/lidt ต้องการ: ขนาดตาราง - 1 แล้วตามด้วย address
#[repr(C, packed)]
pub struct TablePointer {
    pub limit: u16,
    pub base: u64,
}

pub fn init() {
    unsafe {
        // address ของปลายบนสุด stack (stack โตลงล่าง จึงเริ่มจากปลายบน)
        let interrupt_top = &raw const INTERRUPT_STACK as u64 + 68 * 1024;
        let double_fault_top = &raw const DOUBLE_FAULT_STACK as u64 + 20 * 1024;
        let (tss_low, tss_high) = describe_tss(0, interrupt_top, double_fault_top);

        // descriptor ของโค้ด 64 บิต: present, ring 0, executable, readable, long mode
        let code = (1u64 << 41) | (1 << 43) | (1 << 44) | (1 << 47) | (1 << 53);

        let gdt = &raw mut GDT;
        // ของ user: DPL (บิต 45-46) = 3 โปรแกรม ring 3 จึงใช้ได้ (data: present + writable + ไม่ใช่ระบบ)
        let user_data = (1u64 << 41) | (1 << 44) | (3 << 45) | (1 << 47);
        let user_code = code | (3 << 45);
        for (i, value) in [0, code, tss_low, tss_high, user_data, user_code].into_iter().enumerate() {
            (*gdt)[i] = value;
        }
    }
    load_table(TSS_SELECTOR);
    enable_syscall(0);
}

// คำสั่ง syscall ใช้ stack เดียวกับ interrupt (ปิด interrupt อยู่ จึงไม่มีใครซ้อน)
fn enable_syscall(cpu: usize) {
    let top = unsafe { (*(&raw const TSS[cpu])).ist[IST_INTERRUPTS as usize - 1] };
    crate::interrupts::enable_syscall(cpu, top);
}

// ให้คอร์ที่เรียกใช้ GDT ของเรา และ TSS ช่อง tss_selector
fn load_table(tss_selector: u16) {
    unsafe {
        let gdt = &raw const GDT;
        let pointer = TablePointer { limit: (GDT_SIZE * 8 - 1) as u16, base: gdt as u64 + MIRROR };
        asm!("lgdt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags));

        // โหลด CS ใหม่ให้ชี้ GDT ใหม่: เปลี่ยน CS ตรง ๆ ไม่ได้ ต้องใช้ "far return"
        // ดัน selector กับ address ปลายทางลง stack แล้ว retfq จะ pop ทั้งสองค่าไปใส่ CS และ RIP
        asm!(
            "push {sel}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            sel = in(reg) CODE_SELECTOR as u64,
            tmp = lateout(reg) _,
            options(preserves_flags)
        );

        // บอก CPU ว่า TSS อยู่ช่องไหนของ GDT
        asm!("ltr {0:x}", in(reg) tss_selector, options(nostack, preserves_flags));
    }
}
