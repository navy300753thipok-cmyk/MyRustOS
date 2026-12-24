// interrupts.rs — IDT: ตารางบอก CPU ว่าเกิดเหตุการณ์แต่ละแบบแล้วให้กระโดดไปที่ไหน
//
// แนวคิด OS:
// - interrupt = สัญญาณที่ทำให้ CPU หยุดงานที่ทำอยู่ชั่วคราว ไปทำ "handler" แล้วกลับมาทำต่อตรงจุดเดิม
//   มีสองแบบ: exception (CPU เจอข้อผิดพลาดเอง เช่น คำสั่งที่ไม่รู้จัก, เข้าหน่วยความจำที่ไม่มี)
//   และ IRQ (อุปกรณ์ส่งสัญญาณมา เช่น ตัวจับเวลา, กดแป้น, ขยับเมาส์)
// - หมายเลข 0-31 Intel จองไว้ให้ exception, เราย้าย IRQ ของอุปกรณ์ไปไว้ที่ 32-47 (ดู pic.rs)
// - IDT มี 256 ช่อง ช่องละ 16 ไบต์ เก็บ address ของ handler + ใช้ stack ไหน (IST)
//
// ทำไมมี assembly: ตอน interrupt เกิด CPU บันทึกแค่ RIP, CS, RFLAGS, RSP, SS ให้
// รีจิสเตอร์อื่นทั้งหมดเราต้องบันทึกเองก่อนเรียกโค้ด Rust แล้วคืนค่าก่อนกลับ (iretq)
// ไม่อย่างนั้นโค้ดที่ถูกขัดจะพบว่ารีจิสเตอร์ของตัวเองถูกเปลี่ยนไปเฉย ๆ

use crate::gdt::{IST_DOUBLE_FAULT, IST_INTERRUPTS, TablePointer};
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU64, Ordering};

// ---------- assembly: ทางเข้าของ interrupt ทุกตัว ----------
// ISR = Interrupt Service Routine
// แต่ละหมายเลขมี "stub" สั้น ๆ ดันหมายเลขของตัวเองลง stack แล้วไปรวมที่ isr_common
// exception บางตัว CPU ดัน "error code" มาให้ด้วย ตัวที่ไม่มีเราดัน 0 แทน stack จะได้หน้าตาเหมือนกันทุกตัว
global_asm!(
    r#"
.section .text

.macro ISR num, has_error
isr_stub_\num:
.if \has_error == 0
    push 0
.endif
    push \num
    jmp isr_common
.endm

ISR 0, 0
ISR 1, 0
ISR 2, 0
ISR 3, 0
ISR 4, 0
ISR 5, 0
ISR 6, 0
ISR 7, 0
ISR 8, 1
ISR 9, 0
ISR 10, 1
ISR 11, 1
ISR 12, 1
ISR 13, 1
ISR 14, 1
ISR 15, 0
ISR 16, 0
ISR 17, 1
ISR 18, 0
ISR 19, 0
ISR 20, 0
ISR 21, 1
ISR 22, 0
ISR 23, 0
ISR 24, 0
ISR 25, 0
ISR 26, 0
ISR 27, 0
ISR 28, 0
ISR 29, 1
ISR 30, 1
ISR 31, 0
ISR 32, 0
ISR 33, 0
ISR 34, 0
ISR 35, 0
ISR 36, 0
ISR 37, 0
ISR 38, 0
ISR 39, 0
ISR 40, 0
ISR 41, 0
ISR 42, 0
ISR 43, 0
ISR 44, 0
ISR 45, 0
ISR 46, 0
ISR 47, 0
ISR 48, 0   // 0x30 = yield: งานขอคืน CPU ให้ scheduler (ดู tasks.rs)
ISR 49, 0
ISR 50, 0
ISR 51, 0
ISR 52, 0
ISR 53, 0
ISR 54, 0
ISR 55, 0
ISR 56, 0
ISR 57, 0
ISR 58, 0
ISR 59, 0
ISR 60, 0
ISR 61, 0
ISR 62, 0
ISR 63, 0
.global isr_stub_128
ISR 128, 0  // 0x80 = system call จากโปรแกรมผู้ใช้ (ดู process.rs)

isr_common:
    // บันทึกรีจิสเตอร์ทั่วไปทั้ง 15 ตัว
    push rax
    push rcx
    push rdx
    push rbx
    push rbp
    push rsi
    push rdi
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    // เราอยู่ฝั่ง MIRROR: โปรแกรมแบบที่อยู่ตายตัวใช้ช่วงล่างของที่อยู่เอง ตารางหน้าตอนมันทำงานจึงไม่มีเคอร์เนลที่ที่อยู่ปกติ
    // มาจาก ring 3 (หรือพลาดระหว่างกำลังกลับไป: rip อยู่ฝั่ง MIRROR = ติดลบ) ให้ใช้ตารางของเคอร์เนลก่อน แล้วย้ายมาที่อยู่ปกติ
    cmp dword ptr [rip + low_programs], 0
    je .Lkernel_tables      // ไม่มีโปรแกรมแบบนั้นเปิดอยู่เลย (ปกติ): ไม่ต้องดูอะไรต่อ
    test byte ptr [rsp + 144], 3
    jnz .Lfrom_program
    cmp dword ptr [rsp + 140], 0
    jns .Lkernel_tables
.Lfrom_program:
    swapgs
    mov rax, gs:[24]
    swapgs
    test rax, rax
    jz .Lkernel_tables
    mov cr3, rax
.Lkernel_tables:
    movabs rcx, 0xFFFF800000000000
    lea rax, [rip + .Lusual_place]
    sub rax, rcx
    sub rsp, rcx
    jmp rax
.Lusual_place:
    cmp byte ptr [rip + use_smap], 0
    je .Lno_smap
    clac                    // โปรแกรมหรือโค้ดที่ถูกขัดอาจเปิดประตูไปแรมของโปรแกรมไว้ handler ไม่ได้ขอ (vm.rs, SMAP)
.Lno_smap:
    mov rbp, rsp            // rbp = ชี้ไปที่ข้อมูลที่บันทึกไว้ (InterruptFrame)
    // บันทึกรีจิสเตอร์ FPU/SSE/AVX (avx.rs) เพราะโค้ด Rust ใน handler อาจใช้รีจิสเตอร์ xmm
    sub rsp, 832
    and rsp, -64            // xsave ต้องการ address หาร 64 ลงตัว
    cmp byte ptr [rip + use_xsave], 0
    je .Lsave_old
    xor eax, eax            // หัว 64 ไบต์ต้องสะอาดก่อน: xsave ไม่ได้เขียนทุกช่อง
    mov [rsp + 512], rax
    mov [rsp + 520], rax
    mov [rsp + 528], rax
    mov [rsp + 536], rax
    mov [rsp + 544], rax
    mov [rsp + 552], rax
    mov [rsp + 560], rax
    mov [rsp + 568], rax
    xor edx, edx
    mov eax, 7
    xsave [rsp]
    vzeroupper              // โค้ด SSE ของ handler จะได้ไม่ช้าเพราะครึ่งบนค้างอยู่
    jmp .Lsaved
.Lsave_old:
    fxsave [rsp]
.Lsaved:
    mov rdi, rbp            // พารามิเตอร์ตัวแรกของฟังก์ชัน Rust = pointer ไปที่ InterruptFrame
    mov rsi, rsp            // พารามิเตอร์ตัวที่สอง = pointer ไปที่รีจิสเตอร์ FPU ที่เก็บไว้ (scheduler ก๊อปตอนสลับงาน)
    cld                     // ABI ของ C/Rust ต้องการ direction flag = 0
    call interrupt_dispatch
    cmp byte ptr [rip + use_xsave], 0
    je .Lrestore_old
    xor edx, edx
    mov eax, 7
    xrstor [rsp]
    jmp .Lrestored
.Lrestore_old:
    fxrstor [rsp]
.Lrestored:
    // กลับไปโปรแกรมที่ใช้ช่วงล่างเอง: ย้ายไปฝั่ง MIRROR ก่อน แล้วค่อยเปลี่ยนเป็นตารางหน้าของมัน
    cmp dword ptr [rip + low_programs], 0
    je .Lleave
    test byte ptr [rbp + 144], 3
    jz .Lleave
    swapgs
    mov rax, gs:[16]
    swapgs
    test rax, rax
    jz .Lleave
    movabs rcx, 0xFFFF800000000000
    add rbp, rcx
    lea rdx, [rip + .Lmirrored]
    add rdx, rcx
    jmp rdx
.Lmirrored:
    mov cr3, rax
.Lleave:
    mov rsp, rbp
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rdi
    pop rsi
    pop rbp
    pop rbx
    pop rdx
    pop rcx
    pop rax
    add rsp, 16             // ทิ้งหมายเลข interrupt และ error code
    iretq                   // กลับไปทำงานต่อจุดเดิม (CPU คืน RIP, CS, RFLAGS, RSP, SS ให้)

// คำสั่ง syscall (โปรแกรม Linux): เร็วกว่า interrupt แต่ CPU ช่วยน้อยกว่ามาก มันแค่กระโดดมาที่นี่
// โดยเก็บ rip เดิมไว้ใน rcx และ rflags ใน r11 ยังไม่เปลี่ยน stack ให้ (rsp ยังเป็นของโปรแกรม ห้ามใช้)
// swapgs = สลับ gs ไปชี้ข้อมูลประจำคอร์ของเคอร์เนล ซึ่งเก็บ stack ไว้ให้ แล้วเราสร้างเฟรมให้หน้าตา
// เหมือน interrupt ทุกอย่าง เพื่อใช้เส้นทางเดียวกับ int 0x80 ต่อ (interrupt ปิดอยู่ตั้งแต่เข้ามา)
.global linux_syscall_entry
linux_syscall_entry:
    swapgs
    mov gs:[8], rsp
    mov rsp, gs:[0]
    push 0x23               // ss ของโปรแกรม
    push gs:[8]             // rsp ของโปรแกรม
    push r11                // rflags
    push 0x2B               // cs ของโปรแกรม
    push rcx                // rip
    swapgs
    push 0
    push 0x81
    jmp isr_common

// ตาราง address ของ stub ทั้ง 64 ตัว ให้โค้ด Rust ใช้ใส่ IDT
.section .rodata
.global isr_table
.balign 8
isr_table:
.irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63
    .quad isr_stub_\n
.endr
.section .text
"#
);

use crate::vm::MIRROR; // ตรงกับตัวเลข 0xFFFF800000000000 ใน assembly ข้างบน

const STUB_COUNT: usize = 64; // 0-31 exception, 32-47 อุปกรณ์ผ่าน PIC, 48 = ยก CPU, 49-63 = Local APIC (apic.rs)

// extern = "มีของชิ้นนี้อยู่ที่อื่น (ใน assembly) ตัวลิงก์จะหาให้"
extern "C" {
    static isr_table: [u64; STUB_COUNT];
    fn isr_stub_128();
    fn linux_syscall_entry();
}

pub const SYSCALL_VECTOR: u64 = 0x80;
pub const LINUX_VECTOR: u64 = 0x81; // ไม่ใช่ interrupt จริง: เลขที่ linux_syscall_entry ใส่ให้

// ข้อมูลประจำคอร์ที่ gs ชี้: [stack ของ interrupt, ที่พัก rsp ของโปรแกรม, ตารางหน้าตอนโปรแกรมทำงาน, ตารางหน้าของเคอร์เนล]
// สองช่องหลังเป็น 0 เมื่องานที่คอร์นี้ทำอยู่ใช้ตารางเดียวกันทั้งสองฝั่ง (โปรแกรมทั่วไป)
static mut PER_CPU: [[u64; 4]; crate::gdt::MAX_CPUS] = [[0; 4]; crate::gdt::MAX_CPUS];

// คอร์นี้เปลี่ยนไปทำงานที่ใช้ตารางหน้าคู่นี้ (เรียกตอนปิด interrupt)
pub fn set_tables(low: u64, kernel: u64) {
    let cpu = crate::gdt::cpu_id();
    unsafe {
        PER_CPU[cpu][2] = low;
        PER_CPU[cpu][3] = if low != 0 { kernel } else { 0 };
    }
}

// เปิดคำสั่ง syscall บนคอร์นี้ (ทุกคอร์ต้องทำเอง: MSR เป็นของใครของมัน)
pub fn enable_syscall(cpu: usize, stack_top: u64) {
    use crate::apic::{read_msr, write_msr};
    unsafe {
        PER_CPU[cpu][0] = stack_top;
        write_msr(0xC000_0102, &raw const PER_CPU[cpu] as u64 + MIRROR); // KERNEL_GS_BASE
        write_msr(0xC000_0101, 0);
    }
    write_msr(0xC000_0081, (crate::gdt::CODE_SELECTOR as u64) << 32); // STAR: segment ตอนเข้าเคอร์เนล
    write_msr(0xC000_0082, linux_syscall_entry as *const () as u64 + MIRROR); // LSTAR: กระโดดไปไหน
    write_msr(0xC000_0084, 0x4_7700); // SFMASK: ล้าง interrupt, trap, direction, nested, alignment check
    write_msr(0xC000_0080, read_msr(0xC000_0080) | 1); // EFER.SCE
}

// ข้อมูลบน stack ตอนเข้า handler เรียงตามที่ isr_common ดันไว้ (ตัวที่ดันทีหลังอยู่ address ต่ำกว่า)
#[repr(C)]
#[derive(Clone, Copy)] // ก๊อปได้: ตอนสลับงานเราก๊อปทั้งก้อนเก็บไว้ในตารางงาน
pub struct InterruptFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rbp: u64,
    pub rbx: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rax: u64,
    pub vector: u64,     // หมายเลข interrupt ที่ stub ดันไว้
    pub error_code: u64, // จาก CPU หรือ 0
    // ห้าตัวล่างนี้ CPU ดันให้เอง
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

// หนึ่งช่องของ IDT (16 ไบต์) address ของ handler ถูกแบ่งเป็นสามท่อน (รูปแบบสืบทอดจากยุค 32 บิต)
#[derive(Clone, Copy)]
#[repr(C)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,        // ใช้ stack ช่องไหนใน IST
    type_attr: u8,  // 0x8E = present, ring 0, "interrupt gate" (CPU ปิด interrupt ให้ระหว่างอยู่ใน handler)
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    const EMPTY: IdtEntry =
        IdtEntry { offset_low: 0, selector: 0, ist: 0, type_attr: 0, offset_mid: 0, offset_high: 0, reserved: 0 };

    fn new(handler: u64, ist: u8) -> IdtEntry {
        IdtEntry {
            offset_low: handler as u16,
            selector: 0x08, // segment โค้ดใน GDT ของเรา
            ist,
            type_attr: 0x8E,
            offset_mid: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        }
    }
}

static mut IDT: [IdtEntry; 256] = [IdtEntry::EMPTY; 256];

// นับว่าเกิด breakpoint (int3) ไปกี่ครั้งแล้ว ใช้กับคำสั่ง int3 ใน terminal
pub static BREAKPOINTS: AtomicU64 = AtomicU64::new(0);

pub fn init() {
    unsafe {
        let idt = &raw mut IDT;
        let table = &raw const isr_table;
        for i in 0..STUB_COUNT {
            // double fault (8) ใช้ stack ของตัวเอง ที่เหลือใช้ stack interrupt ร่วมกัน
            let ist = if i == 8 { IST_DOUBLE_FAULT } else { IST_INTERRUPTS };
            (*idt)[i] = IdtEntry::new((*table)[i] + MIRROR, ist);
        }
        // system call: 0xEE = เหมือน 0x8E แต่ DPL 3 (โปรแกรม ring 3 สั่ง int 0x80 ได้ ช่องอื่นสั่งแล้วโดน exception)
        let mut syscall = IdtEntry::new(isr_stub_128 as *const () as u64 + MIRROR, IST_INTERRUPTS);
        syscall.type_attr = 0xEE;
        (*idt)[SYSCALL_VECTOR as usize] = syscall;
    }
    load();
}

// ให้คอร์ที่เรียกใช้ตาราง interrupt นี้ (ตารางเดียวใช้ร่วมทุกคอร์)
pub fn load() {
    unsafe {
        let pointer = TablePointer { limit: (core::mem::size_of::<[IdtEntry; 256]>() - 1) as u16, base: &raw const IDT as u64 + MIRROR };
        asm!("lidt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags));
    }
}

// เปิดรับ interrupt (sti = set interrupt flag)
pub fn enable() {
    unsafe { asm!("sti", options(nomem, nostack)) }
}

// (การหลับรอ interrupt ย้ายไปอยู่ที่ tasks::wait_for_work แล้ว เพราะต้องให้งานอื่นทำระหว่างรอ)

const EXCEPTION_NAMES: [&str; 32] = [
    "Divide error",
    "Debug",
    "Non-maskable interrupt",
    "Breakpoint",
    "Overflow",
    "Bound range exceeded",
    "Invalid opcode",
    "Device not available",
    "Double fault",
    "Coprocessor segment overrun",
    "Invalid TSS",
    "Segment not present",
    "Stack-segment fault",
    "General protection fault",
    "Page fault",
    "Reserved",
    "x87 floating-point error",
    "Alignment check",
    "Machine check",
    "SIMD floating-point error",
    "Virtualization error",
    "Control protection error",
    "Reserved",
    "Reserved",
    "Reserved",
    "Reserved",
    "Reserved",
    "Reserved",
    "Hypervisor injection",
    "VMM communication",
    "Security exception",
    "Reserved",
];

// โค้ด Rust ที่ isr_common เรียก: แยกงานตามหมายเลข interrupt
#[no_mangle]
extern "C" fn interrupt_dispatch(frame: &mut InterruptFrame, fx: *mut u8) {
    use crate::tasks::{self, Event};
    match frame.vector {
        3 => {
            // breakpoint: ไม่ร้ายแรง บันทึกแล้วกลับไปทำงานต่อได้เลย (rip ชี้คำสั่งถัดจาก int3 อยู่แล้ว)
            BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
        }
        0..=31 => exception(frame, fx),
        32..=47 => {
            let irq = (frame.vector - 32) as u8;
            crate::pic::handle_irq(irq); // ส่ง EOI ให้ PIC แล้ว จึงสลับงานต่อได้
            match irq {
                0 => {
                    // งานของโปรแกรม user กำลังทำงานอยู่ตรงไหน (คำสั่ง prof): ใน ring 3 เอง หรือในเคอร์เนลระหว่าง system call
                    if frame.cs & 3 == 3 || crate::tasks::current_is_user() {
                        crate::profile::sample(frame.rip);
                    }
                    tasks::on_interrupt(frame, fx, Event::Timer)
                }
                1 | 12 => tasks::on_interrupt(frame, fx, Event::Input),
                _ => {}
            }
        }
        // ---------- จาก Local APIC (มีเมื่อใช้หลายคอร์) ----------
        crate::apic::TIMER_VECTOR => {
            crate::apic::end_of_interrupt();
            if frame.cs & 3 == 3 || tasks::current_is_user() {
                crate::profile::sample(frame.rip);
            }
            tasks::on_interrupt(frame, fx, Event::Timer);
        }
        crate::apic::KICK_VECTOR => {
            crate::apic::end_of_interrupt();
            tasks::on_interrupt(frame, fx, Event::Kick);
        }
        crate::apic::FLUSH_VECTOR => {
            crate::apic::end_of_interrupt();
            tasks::flush_here();
        }
        crate::apic::HALT_VECTOR => loop {
            unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
        },
        tasks::YIELD_VECTOR => tasks::on_interrupt(frame, fx, Event::Yield),
        SYSCALL_VECTOR | LINUX_VECTOR => crate::process::trap(frame, fx),
        _ => {}
    }
}

// เคอร์เนลเองพัง: พิมพ์ทางที่เรียกมา (ทุกค่าบน stack ที่ดูเป็นที่อยู่ของโค้ดเคอร์เนล) ทาง serial
// แปลเป็นชื่อฟังก์ชันด้วย llvm-symbolizer กับ target/kernel-symbols.elf
fn trace(frame: &InterruptFrame) {
    if frame.cs & 3 != 0 {
        return;
    }
    serial_println!("kernel fault {} at {:#x} (rdi {:#x} rsi {:#x} rcx {:#x} rdx {:#x} rax {:#x} rsp {:#x}), called from:", frame.vector, frame.rip, frame.rdi, frame.rsi, frame.rcx, frame.rdx, frame.rax, frame.rsp);
    trace_stack(frame.rsp);
}

// โปรแกรมของเราเองล่ม: พิมพ์ค่าบน stack ที่หน้าตาเหมือนที่อยู่ในโค้ดของมัน (แปลด้วย llvm-symbolizer)
// อ่านผ่านตารางหน้าเอง: อยู่ใน interrupt ห้ามเกิด page fault ซ้อน
fn trace_program(frame: &InterruptFrame) {
    const CODE: core::ops::Range<u64> = 0x4000_0000_0000..0x4000_0100_0000;
    if frame.cs & 3 != 3 || !(0x4000_0000_0000..0x8000_0000_0000).contains(&frame.rsp) {
        return;
    }
    let root: u64;
    unsafe { asm!("mov {}, cr3", out(reg) root, options(nomem, nostack, preserves_flags)) };
    let word = |at: u64| -> Option<u64> {
        let mut table = root & 0x000F_FFFF_FFFF_F000;
        for shift in [39, 30, 21, 12] {
            let entry = unsafe { ((table + (at >> shift & 511) * 8) as *const u64).read_volatile() };
            if entry & 1 == 0 || (shift != 12 && entry & 0x80 != 0) {
                return None;
            }
            table = entry & 0x000F_FFFF_FFFF_F000;
        }
        Some(unsafe { ((table + (at & 0xFF8)) as *const u64).read_volatile() })
    };
    let mut shown = 0;
    for i in 0..1500 {
        let Some(value) = word((frame.rsp & !7) + i * 8) else { break };
        if CODE.contains(&value) {
            serial_println!("  user {:#x}", value);
            shown += 1;
            if shown == 40 {
                break;
            }
        }
    }
}

pub fn trace_stack(rsp: u64) {
    extern "C" {
        static __kernel_end: u8;
    }
    let end = &raw const __kernel_end as u64;
    let mut shown = 0;
    // stack ล้น: rsp อยู่ในหน้ากันชนซึ่งอ่านไม่ได้ เริ่มดูจากหน้าถัดไป
    let rsp = if crate::paging::is_guard(rsp) { (rsp | 0xFFF) + 1 } else { rsp & !7 };
    for i in 0..512u64 {
        let at = rsp + i * 8;
        if at % 4096 == 0 && crate::paging::is_guard(at) {
            break; // เลยยอดไปถึง stack ของคนอื่นแล้ว
        }
        if at % 4096 == 0 && i > 0 && shown == 0 || shown >= 24 {
            break;
        }
        let value = unsafe { (at as *const u64).read_volatile() };
        if (0x100_0000..end).contains(&value) {
            serial_println!("  {:#x}", value);
            shown += 1;
        }
    }
}

// exception อื่น ๆ ยังกู้คืนไม่ได้ จึงหยุดระบบพร้อมแสดงรายละเอียด (panic handler วาดกล่องแดงให้)
fn exception(frame: &mut InterruptFrame, fx: *mut u8) {
    let name = EXCEPTION_NAMES[frame.vector as usize];
    if frame.vector == 14 {
        // page fault: CR2 เก็บ address ที่พยายามเข้าถึงแล้วพลาด
        let address: u64;
        unsafe { asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags)) };
        if crate::process::trap_fault(frame, fx, address) {
            return; // หน่วยความจำของโปรแกรม: หา RAM มาใส่ หรือบอกโปรแกรมว่าผิด
        }
        trace(frame);
        trace_program(frame);
        // ถ้าเกิดในงานเบื้องหลัง: ปิดแค่งานนั้น ระบบทำต่อได้ (format_args! = จัดข้อความโดยไม่ใช้ heap)
        let rip = frame.rip;
        let name = if crate::paging::is_guard(address) { "Stack overflow" } else { name };
        if crate::tasks::crash_current(frame, fx, format_args!("{} at {:#x} (rip {:#x})", name, address, rip)) {
            return;
        }
        panic!(
            "CPU exception {} ({}) accessing {:#x}, error code {:#x}, at rip {:#x}",
            frame.vector, name, address, frame.error_code, frame.rip
        );
    }
    trace(frame);
    let rip = frame.rip;
    // double fault (8) อยู่บน stack คนละอัน และ machine check (18) คือฮาร์ดแวร์เสีย: หยุดทั้งระบบเสมอ
    let recoverable = frame.vector != 8 && frame.vector != 18;
    trace_program(frame);
    if recoverable && crate::tasks::crash_current(frame, fx, format_args!("{} (rip {:#x})", name, rip)) {
        return;
    }
    panic!("CPU exception {} ({}), error code {:#x}, at rip {:#x}", frame.vector, name, frame.error_code, frame.rip);
}
