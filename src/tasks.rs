// tasks.rs — multitasking: หลายงานผลัดกันใช้ CPU ตัวเดียว
//
// แนวคิด OS:
// - "งาน" (task) = โค้ดที่กำลังทำงาน + สถานะของมัน (ค่าในรีจิสเตอร์ทุกตัว + stack ของตัวเอง)
//   ถ้าเก็บสถานะนี้ไว้ได้ ก็หยุดงานกลางทางแล้วกลับมาทำต่อทีหลังได้ เหมือนคั่นหน้าหนังสือ
// - "context switch" = เก็บสถานะงานที่ทำอยู่ แล้วโหลดสถานะงานอื่นขึ้นมาแทน
// - ทำตอนไหน: ตอนเกิด interrupt! stub ใน interrupts.rs บันทึกรีจิสเตอร์ทุกตัวลง stack ไว้แล้ว (InterruptFrame + fxsave)
//   เราแค่ก๊อปก้อนนั้นเก็บไว้ในตารางงาน แล้วก๊อปก้อนของงานถัดไปวางทับ พอ stub คืนรีจิสเตอร์และ iretq
//   CPU ก็ไปทำงานอีกตัวทันที (รวมถึงเปลี่ยน RSP ไปใช้ stack ของงานนั้น)
// - "preemptive" = timer interrupt (100 ครั้ง/วินาที) บังคับสลับงาน งานที่วนไม่หยุดจึงยึด CPU ไว้คนเดียวไม่ได้
//   งานยังยอมคืน CPU เองได้ด้วย (yield) ผ่าน software interrupt 0x30 เช่นตอนรอ หรือหลับ (sleep)
// - "scheduler" = ตัวเลือกว่างานไหนได้ทำต่อ ของเราเป็น round robin (วนผลัดกัน)
//   + ให้ desktop (งาน 0) ได้ก่อนทันทีที่มีแป้นพิมพ์/เมาส์/เวลาปลุก หน้าจอจึงลื่นแม้มีงานหนักอยู่เบื้องหลัง
// - งาน "idle" (งาน 1) ทำงานเมื่อไม่มีใครพร้อมเลย: สั่ง hlt ให้ CPU พัก เวลาที่ idle ได้ = CPU ว่าง
//
// งานทุกตัวอยู่ใน ring 0 และใช้หน่วยความจำร่วมกัน (เรียกว่า kernel thread) ยังไม่ใช่ process แบบ Linux
// ที่มีหน่วยความจำแยกกัน (ต้องมี page table แยกและ user mode ซึ่งยังไม่ได้ทำ)
//
// กฎสำคัญ: ตารางงานถูกแตะทั้งใน interrupt และในงานปกติ จึงต้องปิด interrupt (cli) ทุกครั้งที่แตะ (ฟังก์ชัน with)
// CPU มีตัวเดียว ปิด interrupt แล้วจึงไม่มีใครแทรกได้ ห้ามขอ/คืน heap ระหว่างนั้น (ถ้า heap ถูกล็อกอยู่จะค้างตลอดกาล)

use crate::interrupts::InterruptFrame;
use crate::strbuf::StrBuf;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::arch::asm;
use core::fmt::Write;

pub const MAX_TASKS: usize = 16;
// 512 KiB ต่องาน: งานเข้ารหัส HTTPS (rustls) ใช้ stack เยอะ และเราไม่มี guard page ถ้าล้นจะทับ heap เงียบ ๆ
const STACK_SIZE: usize = 512 * 1024;
pub const YIELD_VECTOR: u64 = 0x30;
const DESKTOP: usize = 0;
const IDLE: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Finished, // ทำจนจบเอง
    Stopped,  // ถูกสั่งหยุด (kill)
    Crashed,  // เกิด exception หรือ panic: ปิดแค่งานนี้ ระบบยังอยู่
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Free,          // ช่องว่าง
    Ready,         // พร้อมทำงาน (หรือกำลังทำอยู่)
    Sleeping(u64), // หลับถึง tick ที่เท่าไร
    Waiting,       // desktop รอ interrupt ถัดไป (แป้นพิมพ์ เมาส์ หรือ timer)
    Done(Exit),    // จบแล้ว รอคนมารับผล (ถ้ายังไม่มีใครรับ เรียกว่า zombie แบบ Unix)
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Free => "free",
            State::Ready => "running",
            State::Sleeping(_) => "sleeping",
            State::Waiting => "waiting",
            State::Done(Exit::Finished) => "done",
            State::Done(Exit::Stopped) => "stopped",
            State::Done(Exit::Crashed) => "crashed",
        }
    }
}

// สถานะ CPU ทั้งหมดของงานหนึ่ง: รีจิสเตอร์ FPU/SSE (512 ไบต์ ต้องอยู่ address หาร 16 ลงตัว) + รีจิสเตอร์ทั่วไป
// align(16) = บอก Rust ให้วาง struct นี้ที่ address หาร 16 ลงตัวเสมอ
#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct Context {
    pub fx: [u8; 512],
    pub frame: InterruptFrame,
}

struct Slot {
    id: u32,
    name: StrBuf<24>,
    state: State,
    context: Context,
    stack: *mut u8, // stack ของงาน (ขอจาก heap) null = ไม่มี/คืนแล้ว
    killable: bool, // งานของผู้ใช้ สั่งหยุดได้ (งานระบบสั่งไม่ได้)
    stop: bool,     // มีคนขอให้หยุด งานต้องเช็กเองแล้วจบ (หยุดกะทันหันอาจทิ้งล็อกค้าง)
    detached: bool, // ไม่มีใครรอผล จบแล้วล้างช่องทิ้งได้เลย
    cpu_ticks: u64, // ได้ CPU ไปกี่ tick รวม
    window_ticks: u32,
    cpu_percent: u32, // % CPU ในวินาทีที่แล้ว
    progress: u8,     // งานรายงานความคืบหน้าเองได้ 0-100
    started: u64,
    result: Option<String>, // ข้อความผลลัพธ์ตอนจบ
    note: StrBuf<72>,       // เหตุที่ crash (เขียนโดยไม่ใช้ heap เพราะเกิดใน interrupt ได้)
    // ---- โปรแกรมผู้ใช้ (process.rs) ----
    user: bool,                     // งานนี้เป็นโปรแกรม ring 3
    cr3: u64,                       // ตารางหน้าของงานนี้ (0 = ของเคอร์เนล)
    space: Option<crate::process::AddressSpace>, // หน่วยความจำของโปรแกรม (คืนตอน reap)
    user_context: Context,          // รีจิสเตอร์ของโปรแกรมตอนเรียก system call
}

impl Slot {
    const EMPTY: Slot = Slot {
        id: 0,
        name: StrBuf::new(),
        state: State::Free,
        // zeroed = เติม 0 ทุกไบต์ (unsafe เพราะไม่ใช่ทุก type ที่เป็น 0 ได้ แต่ตัวเลขล้วนเป็นได้)
        context: unsafe { core::mem::zeroed() },
        stack: core::ptr::null_mut(),
        killable: false,
        stop: false,
        detached: false,
        cpu_ticks: 0,
        window_ticks: 0,
        cpu_percent: 0,
        progress: 0,
        started: 0,
        result: None,
        note: StrBuf::new(),
        user: false,
        cr3: 0,
        space: None,
        user_context: unsafe { core::mem::zeroed() },
    };
}

struct Scheduler {
    slots: [Slot; MAX_TASKS],
    current: usize,
    next_id: u32,
    running: bool,
    window_start: u64,
    switches: u64, // สลับงานไปแล้วกี่ครั้ง
}

static mut SCHEDULER: Scheduler = Scheduler {
    slots: [Slot::EMPTY; MAX_TASKS],
    current: 0,
    next_id: 0,
    running: false,
    window_start: 0,
    switches: 0,
};

// แตะตารางงานโดยปิด interrupt ไว้ระหว่างนั้น แล้วคืนสถานะ interrupt เดิม (ถ้าเดิมปิดอยู่ก็ยังปิด)
// FnOnce(&mut Scheduler) -> R = รับ closure ที่ได้ยืมตารางงานไปแก้ แล้วคืนค่าอะไรก็ได้ (R)
fn with<R>(f: impl FnOnce(&mut Scheduler) -> R) -> R {
    let flags: u64;
    // pushfq; pop = อ่าน RFLAGS (บิต 9 = interrupt เปิดอยู่ไหม) แล้ว cli ปิด
    unsafe { asm!("pushfq", "pop {}", "cli", out(reg) flags) };
    let result = f(unsafe { &mut *(&raw mut SCHEDULER) });
    if flags & (1 << 9) != 0 {
        unsafe { asm!("sti", options(nomem, nostack)) };
    }
    result
}

fn set_name(name: &mut StrBuf<24>, text: &str) {
    *name = StrBuf::new();
    name.push_str(text);
}

// เริ่มระบบหลายงาน: โค้ดที่กำลังรันอยู่ (kernel_main → desktop) กลายเป็นงาน 0
// สถานะของมันยังไม่ต้องเก็บ จะถูกเก็บเองตอนสลับครั้งแรก
// ตารางหน้าของเคอร์เนล (จาก boot.s) งานธรรมดาทุกงานใช้ตารางนี้
static KERNEL_CR3: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn read_cr3() -> u64 {
    let value: u64;
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

pub fn kernel_cr3() -> u64 {
    KERNEL_CR3.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn init() {
    KERNEL_CR3.store(read_cr3(), core::sync::atomic::Ordering::Relaxed);
    let idle_stack = alloc_stack();
    let now = crate::pic::ticks();
    with(|s| {
        let desktop = &mut s.slots[DESKTOP];
        desktop.id = 0;
        set_name(&mut desktop.name, "desktop");
        desktop.state = State::Ready;
        desktop.started = now;
        let idle = &mut s.slots[IDLE];
        idle.id = 1;
        set_name(&mut idle.name, "idle");
        idle.state = State::Ready;
        idle.stack = idle_stack;
        idle.started = now;
        idle.context = new_context(idle_entry as *const () as u64, idle_stack, 0);
        s.next_id = 2;
        s.current = DESKTOP;
        s.window_start = now;
        s.running = true;
    });
}

fn alloc_stack() -> *mut u8 {
    let stack = unsafe { alloc::alloc::alloc(Layout::from_size_align(STACK_SIZE, 16).unwrap()) };
    assert!(!stack.is_null(), "out of memory for a task stack");
    stack
}

fn free_stack(stack: *mut u8) {
    unsafe { alloc::alloc::dealloc(stack, Layout::from_size_align(STACK_SIZE, 16).unwrap()) };
}

// สร้างสถานะเริ่มต้นให้งานใหม่ เหมือนงานนั้นเพิ่งถูก interrupt ตรงบรรทัดแรกของ entry
// พอ scheduler "กลับ" เข้างานนี้ด้วย iretq ก็จะเริ่มรันที่ entry ด้วย stack ของมันเอง
fn new_context(entry: u64, stack: *mut u8, argument: u64) -> Context {
    let mut context: Context = unsafe { core::mem::zeroed() };
    // FPU/SSE เริ่มต้น: ก๊อปของงานปัจจุบันมาใช้ (ค่าตั้งค่าเหมือนกัน)
    unsafe { asm!("fxsave [{}]", in(reg) context.fx.as_mut_ptr(), options(nostack)) };
    let frame = &mut context.frame;
    frame.rip = entry;
    frame.cs = crate::gdt::CODE_SELECTOR as u64;
    frame.rflags = 0x202; // บิต 9 = เปิด interrupt (บิต 1 ต้องเป็น 1 เสมอ)
    // ตอนเข้าฟังก์ชัน ABI ต้องการ rsp + 8 หาร 16 ลงตัว (เหมือนเพิ่งถูก call ซึ่งดัน return address 8 ไบต์)
    frame.rsp = stack as u64 + STACK_SIZE as u64 - 8;
    frame.ss = 0;
    frame.rdi = argument; // พารามิเตอร์ตัวแรกของฟังก์ชันไปทาง rdi
    context
}

// งานที่ทำเมื่อไม่มีใครพร้อม: หลับรอ interrupt ไปเรื่อย ๆ
extern "C" fn idle_entry() -> ! {
    loop {
        unsafe { asm!("sti", "hlt", options(nomem, nostack)) };
    }
}

// type alias: งานคือ closure ที่ทำครั้งเดียวแล้วคืนข้อความผลลัพธ์
// dyn = "type อะไรก็ได้ที่ทำแบบนี้ได้" (ขนาดไม่รู้ล่วงหน้า จึงต้องอยู่ใน Box บน heap)
// Send = ส่งข้ามไปทำในงานอื่นได้อย่างปลอดภัย
type Job = Box<dyn FnOnce() -> String + Send>;

// สร้างงานใหม่ คืนหมายเลขงาน (pid) หรือ None ถ้าตารางเต็ม
pub fn spawn(name: &str, killable: bool, job: impl FnOnce() -> String + Send + 'static) -> Option<u32> {
    // ขอ heap ให้หมดก่อน (ห้ามขอระหว่างปิด interrupt)
    let stack = alloc_stack();
    let boxed: Box<Job> = Box::new(Box::new(job));
    // into_raw = เปลี่ยน Box เป็น pointer ธรรมดา (Rust เลิกดูแล) ส่งผ่านรีจิสเตอร์ rdi ให้งานใหม่
    let argument = Box::into_raw(boxed);
    let context = new_context(task_entry as *const () as u64, stack, argument as u64);
    let now = crate::pic::ticks();
    let id = with(|s| {
        let free = s.slots.iter().position(|slot| slot.state == State::Free)?; // ? = ไม่มีช่องว่างก็คืน None
        let id = s.next_id;
        s.next_id += 1;
        let slot = &mut s.slots[free];
        slot.id = id;
        set_name(&mut slot.name, name);
        slot.state = State::Ready;
        slot.context = context;
        slot.stack = stack;
        slot.killable = killable;
        slot.stop = false;
        slot.detached = false;
        slot.cpu_ticks = 0;
        slot.window_ticks = 0;
        slot.cpu_percent = 0;
        slot.progress = 0;
        slot.started = now;
        slot.note = StrBuf::new();
        slot.user = false;
        slot.cr3 = 0;
        Some(id)
    });
    if id.is_none() {
        // ตารางเต็ม: คืนของที่ขอมา (from_raw = เอา pointer กลับมาเป็น Box ให้ Rust คืนหน่วยความจำ)
        drop(unsafe { Box::from_raw(argument) });
        free_stack(stack);
    }
    id
}

// งานใหม่ทุกตัวเริ่มที่นี่ (stack ของมันเอง, interrupt เปิดอยู่)
extern "C" fn task_entry(argument: *mut Job) -> ! {
    let job = unsafe { Box::from_raw(argument) };
    let result = job(); // ทำงานจริง
    finish(Exit::Finished, Some(result));
}

// จบงานปัจจุบัน แล้วยก CPU ให้คนอื่น (จะไม่กลับมาอีก)
// จบงานปัจจุบันทันที (โปรแกรมผู้ใช้เรียกผ่าน system call exit)
pub fn end(exit: Exit, result: Option<String>) -> ! {
    finish(exit, result)
}

pub fn current_id() -> u32 {
    with(|s| s.slots[s.current].id)
}

// งานที่ CPU กำลังทำเป็นโปรแกรม user ไหม (ใช้ใน interrupt ได้: ไม่แตะ heap)
pub fn current_is_user() -> bool {
    with(|s| s.slots[s.current].user)
}

// งานนี้กลายเป็นโปรแกรมผู้ใช้: จำ address space ไว้ ตั้งแต่นี้ scheduler สลับ CR3 ให้ทุกครั้งที่สลับมางานนี้
pub fn become_user(space: crate::process::AddressSpace) {
    with(|s| {
        let slot = &mut s.slots[s.current];
        slot.cr3 = space.cr3();
        slot.space = Some(space); // ย้าย (move) เข้าช่อง ไม่ได้ขอ heap ใหม่
        slot.user = true;
    });
}

// ยืม address space ของงานนี้ออกมาแก้ (เช่น system call brk ขอหน่วยความจำเพิ่ม) แล้วคืนด้วย put_space
// ทำนอก with เพราะการจองหน้าใหม่ต้องใช้ heap (ห้ามใน with) ย้าย struct ไม่ได้ย้ายตารางหน้าจริง (อยู่ใน Box) CR3 จึงยังถูก
pub fn take_space() -> Option<crate::process::AddressSpace> {
    with(|s| s.slots[s.current].space.take())
}

pub fn put_space(space: crate::process::AddressSpace) {
    with(|s| s.slots[s.current].space = Some(space));
}

// เรียกใน interrupt (int 0x80): จดรีจิสเตอร์ของโปรแกรมไว้ คืนยอด stack เคอร์เนลของงานนี้
pub fn begin_syscall(frame: &InterruptFrame, fx: *mut u8) -> Option<u64> {
    let s = unsafe { &mut *(&raw mut SCHEDULER) };
    let slot = &mut s.slots[s.current];
    if !slot.user || slot.stack.is_null() {
        return None;
    }
    slot.user_context.frame = *frame;
    unsafe { core::ptr::copy_nonoverlapping(fx, slot.user_context.fx.as_mut_ptr(), 512) };
    Some(slot.stack as u64 + STACK_SIZE as u64)
}

pub fn user_context() -> Context {
    with(|s| s.slots[s.current].user_context)
}

fn finish(exit: Exit, result: Option<String>) -> ! {
    with(|s| {
        let slot = &mut s.slots[s.current];
        let exit = if exit == Exit::Finished && slot.stop { Exit::Stopped } else { exit };
        slot.result = result; // ย้าย String เข้าช่อง (ไม่ได้ขอ heap ใหม่)
        slot.state = State::Done(exit);
        yield_inside();
    });
    unreachable!("a finished task was scheduled again");
}

// software interrupt 0x30 → scheduler เลือกงานถัดไป (ใช้ได้แม้ interrupt ปิดอยู่)
fn yield_inside() {
    unsafe { asm!("int 0x30") };
}

// หลับไป ticks ครั้งของ timer (100 = 1 วินาที)
pub fn sleep(ticks: u64) {
    let wake = crate::pic::ticks() + ticks;
    with(|s| {
        if s.slots[s.current].stop {
            return; // ถูกสั่งหยุดแล้ว ไม่ต้องหลับ
        }
        s.slots[s.current].state = State::Sleeping(wake);
        yield_inside(); // กลับมาตรงนี้ตอนตื่น
    });
}

// desktop: ถ้าไม่มีงานรอ ให้หลับจนกว่าจะเกิด interrupt (ระหว่างนั้นงานอื่นได้ CPU)
// เช็กตอนปิด interrupt: กันกรณี interrupt มาหลังเช็กแต่ก่อนหลับ (จะหลับทั้งที่มีงานค้าง)
pub fn wait_for_work(has_work: impl Fn() -> bool) {
    with(|s| {
        if has_work() {
            return;
        }
        s.slots[s.current].state = State::Waiting;
        yield_inside();
    });
}

// งานเช็กเป็นระยะว่ามีคนสั่งหยุดไหม
pub fn should_stop() -> bool {
    with(|s| s.slots[s.current].stop)
}

pub fn set_progress(percent: u8) {
    with(|s| s.slots[s.current].progress = percent.min(100));
}

// สั่งหยุดงาน (งานจะเห็นแล้วจบเอง)
pub fn stop(id: u32) -> Result<(), &'static str> {
    with(|s| {
        let slot = s.slots.iter_mut().find(|slot| slot.state != State::Free && slot.id == id).ok_or("no such task")?;
        if !slot.killable {
            return Err("system task, cannot be stopped");
        }
        if let State::Done(_) = slot.state {
            return Err("task has already ended");
        }
        slot.stop = true;
        if let State::Sleeping(_) = slot.state {
            slot.state = State::Ready; // ปลุกให้มาเห็นคำสั่งหยุด
        }
        Ok(())
    })
}

// ผลของงาน (ใช้แบบ waitpid ของ Unix: รับผลแล้วช่องถูกล้าง)
pub enum Outcome {
    Running,
    Ended { exit: Exit, result: Option<String>, note: StrBuf<72> },
    NotFound,
}

pub fn collect(id: u32) -> Outcome {
    with(|s| {
        let Some(slot) = s.slots.iter_mut().find(|slot| slot.state != State::Free && slot.id == id) else {
            return Outcome::NotFound;
        };
        let State::Done(exit) = slot.state else {
            return Outcome::Running;
        };
        // take = เอาค่าออกมา ทิ้ง None ไว้ (ย้าย ไม่ได้ขอ heap)
        let outcome = Outcome::Ended { exit, result: slot.result.take(), note: slot.note };
        slot.detached = true; // reap() คืน stack แล้วล้างช่องให้
        outcome
    })
}

// ไม่มีใครรอผลของงานนี้ (ผลส่งทางอื่น) แต่ให้ทำต่อจนเสร็จ: จบเมื่อไร reap() ล้างช่องทิ้งเลย
pub fn release(id: u32) {
    with(|s| {
        if let Some(slot) = s.slots.iter_mut().find(|slot| slot.state != State::Free && slot.id == id) {
            slot.detached = true;
        }
    });
}

// ไม่มีใครรอผลงานนี้แล้ว (เช่นปิด terminal ที่สั่งงาน): ขอให้หยุด แล้วจบเมื่อไรล้างทิ้งเลย
// เหมือน Linux ที่ส่ง SIGHUP ให้งานเบื้องหลังตอนปิด terminal
pub fn detach(id: u32) {
    with(|s| {
        if let Some(slot) = s.slots.iter_mut().find(|slot| slot.state != State::Free && slot.id == id) {
            slot.detached = true;
            slot.stop = true;
            if let State::Sleeping(_) = slot.state {
                slot.state = State::Ready;
            }
        }
    });
}

// คืน stack ของงานที่จบแล้ว (desktop เรียกเป็นระยะ: งานคืน stack ของตัวเองไม่ได้เพราะยังยืนอยู่บนมัน
// และ interrupt handler ห้ามแตะ heap)
pub fn reap() {
    let mut stacks = [core::ptr::null_mut::<u8>(); MAX_TASKS];
    // [const { None }; N] = สร้าง array ของ Option<String> ที่ก๊อปไม่ได้ ด้วยค่าคงที่
    let mut results: [Option<String>; MAX_TASKS] = [const { None }; MAX_TASKS];
    let mut spaces: [Option<crate::process::AddressSpace>; MAX_TASKS] = [const { None }; MAX_TASKS];
    with(|s| {
        for (i, slot) in s.slots.iter_mut().enumerate() {
            if let State::Done(_) = slot.state {
                stacks[i] = core::mem::replace(&mut slot.stack, core::ptr::null_mut());
                spaces[i] = slot.space.take(); // หน่วยความจำของโปรแกรม: คืนนอก with (ห้ามแตะ heap ตอนปิด interrupt)
                slot.cr3 = 0;
                if slot.detached {
                    results[i] = slot.result.take();
                    slot.state = State::Free;
                }
            }
        }
    });
    // ออกจาก with แล้ว (interrupt เปิด) ค่อยคืน heap
    for stack in stacks {
        if !stack.is_null() {
            free_stack(stack);
        }
    }
    drop(results);
    drop(spaces);
}

#[derive(Clone, Copy)]
pub struct TaskInfo {
    pub id: u32,
    pub name: StrBuf<24>,
    pub state: State,
    pub cpu_percent: u32,
    pub cpu_seconds: u64,
    pub progress: u8,
    pub killable: bool,
    pub age_seconds: u64,
}

// รายชื่องานทั้งหมด (สำหรับ ps และ System Monitor)
pub fn list() -> Vec<TaskInfo> {
    let now = crate::pic::ticks();
    let mut copies: [Option<TaskInfo>; MAX_TASKS] = [None; MAX_TASKS];
    with(|s| {
        for (i, slot) in s.slots.iter().enumerate() {
            if slot.state != State::Free {
                copies[i] = Some(TaskInfo {
                    id: slot.id,
                    name: slot.name,
                    state: slot.state,
                    cpu_percent: slot.cpu_percent,
                    cpu_seconds: slot.cpu_ticks / crate::pic::TIMER_HZ,
                    progress: slot.progress,
                    killable: slot.killable,
                    age_seconds: (now - slot.started) / crate::pic::TIMER_HZ,
                });
            }
        }
    });
    // flatten = ข้าม None เอาแต่ค่าใน Some
    let mut list: Vec<TaskInfo> = copies.into_iter().flatten().collect();
    list.sort_by_key(|t| t.id);
    list
}

pub fn switches() -> u64 {
    with(|s| s.switches)
}

// ---------- ส่วนที่ทำงานใน interrupt ----------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Timer, // timer tick: นับเวลา CPU, ปลุกงาน, สลับแบบ round robin
    Input, // แป้นพิมพ์/เมาส์: ปลุก desktop
    Yield, // งานยอมคืน CPU เอง
}

// เรียกจาก interrupt_dispatch: frame/fx คือสถานะของงานที่ถูกขัด (อยู่บน stack ของ interrupt)
pub fn on_interrupt(frame: &mut InterruptFrame, fx: *mut u8, event: Event) {
    let s = unsafe { &mut *(&raw mut SCHEDULER) };
    if !s.running {
        return;
    }
    let now = crate::pic::ticks();

    // โปรแกรมผู้ใช้ที่ถูกสั่งหยุดและกำลังรันใน ring 3: หยุดได้ทันที (ไม่ได้ถือกุญแจของเคอร์เนลอยู่)
    {
        let current = &mut s.slots[s.current];
        if current.user && current.stop && frame.cs & 3 == 3 {
            current.state = State::Done(Exit::Stopped);
        }
    }

    if event == Event::Timer {
        // คิดเวลา CPU ให้งานที่โดนขัด (วิธีสุ่มดูแบบนี้ Linux รุ่นแรก ๆ ก็ใช้)
        let current = &mut s.slots[s.current];
        current.cpu_ticks += 1;
        current.window_ticks += 1;
        if now - s.window_start >= crate::pic::TIMER_HZ {
            for slot in s.slots.iter_mut() {
                slot.cpu_percent = slot.window_ticks * 100 / (now - s.window_start) as u32;
                slot.window_ticks = 0;
            }
            s.window_start = now;
        }
    }

    // ปลุกงานที่ถึงเวลา
    let mut desktop_woke = false;
    for (i, slot) in s.slots.iter_mut().enumerate() {
        match slot.state {
            State::Sleeping(wake) if wake <= now => slot.state = State::Ready,
            State::Waiting if event != Event::Yield => {
                slot.state = State::Ready;
                desktop_woke |= i == DESKTOP;
            }
            _ => {}
        }
    }

    let next = if desktop_woke {
        DESKTOP // มีแป้นพิมพ์/เมาส์/เวลาเดิน: ให้หน้าจอได้ทำก่อน
    } else if event == Event::Input && s.slots[s.current].state == State::Ready {
        s.current // interrupt ของอุปกรณ์ที่ไม่มีใครรอ ทำงานเดิมต่อ
    } else {
        pick_round_robin(s)
    };
    switch_to(s, next, frame, fx);
}

// วนหางานพร้อมตัวถัดไปจากงานปัจจุบัน (ไม่นับ idle) ไม่มีเลยก็ให้ idle
fn pick_round_robin(s: &Scheduler) -> usize {
    for step in 1..=MAX_TASKS {
        let i = (s.current + step) % MAX_TASKS;
        if i != IDLE && s.slots[i].state == State::Ready {
            return i;
        }
    }
    IDLE
}

fn switch_to(s: &mut Scheduler, next: usize, frame: &mut InterruptFrame, fx: *mut u8) {
    if next == s.current {
        return;
    }
    // เก็บสถานะงานเดิม แล้ววางสถานะงานใหม่ทับลงไปบน stack ของ interrupt
    let old = &mut s.slots[s.current].context;
    old.frame = *frame;
    unsafe {
        core::ptr::copy_nonoverlapping(fx, old.fx.as_mut_ptr(), 512);
        let new = &s.slots[next].context;
        *frame = new.frame;
        core::ptr::copy_nonoverlapping(new.fx.as_ptr(), fx, 512);
    }
    s.current = next;
    s.switches += 1;
    // งานใหม่ใช้ตารางหน้าคนละชุด: เปลี่ยน CR3 (โค้ดเคอร์เนลตรงนี้ map เหมือนกันทุกชุด จึงทำต่อได้)
    let cr3 = if s.slots[next].cr3 != 0 { s.slots[next].cr3 } else { kernel_cr3() };
    if cr3 != 0 && cr3 != read_cr3() {
        unsafe { asm!("mov cr3, {}", in(reg) cr3, options(nostack, preserves_flags)) };
    }
}

// exception ในงานเบื้องหลัง: ปิดแค่งานนั้นแล้วไปทำงานอื่น (คืน true) ระบบไม่ล่มทั้งเครื่อง
// ถ้าเป็น desktop หรือ idle คืน false ให้ panic ตามเดิม
pub fn crash_current(frame: &mut InterruptFrame, fx: *mut u8, reason: core::fmt::Arguments) -> bool {
    let s = unsafe { &mut *(&raw mut SCHEDULER) };
    if !s.running || !s.slots[s.current].killable {
        return false;
    }
    let slot = &mut s.slots[s.current];
    slot.note = StrBuf::new();
    let _ = slot.note.write_fmt(reason);
    slot.state = State::Done(Exit::Crashed);
    let next = pick_round_robin(s);
    switch_to(s, next, frame, fx);
    true
}

// SpinLock เรียกระหว่างรอกุญแจ: ถ้าอยู่ในงานปกติ (interrupt เปิด) ให้งานอื่นทำก่อน
// เจ้าของกุญแจจะได้ทำต่อจนปล่อย แทนที่เราจะวนเปล่า ๆ จนหมดเวลา
pub fn relax() {
    let flags: u64;
    unsafe { asm!("pushfq", "pop {}", out(reg) flags) };
    let running = unsafe { (*(&raw const SCHEDULER)).running };
    if running && flags & (1 << 9) != 0 {
        yield_inside();
    } else {
        core::hint::spin_loop();
    }
}

// panic ในงานเบื้องหลัง (เช่น ตัวเลขล้น): จบงานนั้นแบบ crash แทนการหยุดทั้งระบบ
// ใช้ได้ถ้าเรียกจากงานที่ killable เท่านั้น คืนมาแปลว่าไม่ใช่งานแบบนั้น
pub fn crash_from_panic(reason: core::fmt::Arguments) {
    let is_job = with(|s| s.running && s.slots[s.current].killable);
    if !is_job {
        return;
    }
    with(|s| {
        let slot = &mut s.slots[s.current];
        slot.note = StrBuf::new();
        let _ = slot.note.write_fmt(reason);
        slot.state = State::Done(Exit::Crashed);
        yield_inside();
    });
}
