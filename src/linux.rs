// linux.rs — รันไฟล์โปรแกรมของ Linux (x86-64) บน OS ของเรา โดยไม่ต้องแก้โปรแกรม
//
// แนวคิด OS:
// - ไฟล์โปรแกรมของ Linux กับของเราเป็น ELF เหมือนกัน และ CPU ก็ตัวเดียวกัน สิ่งที่ต่างคือ "ภาษาที่คุยกับเคอร์เนล"
//   (ABI): Linux ใช้คำสั่ง syscall + ตารางหมายเลขของมันเอง (เช่น 1 = write, 9 = mmap)
//   ไฟล์นี้คือล่าม: รับเลขของ Linux แล้วทำงานด้วยระบบไฟล์/หน่วยความจำ/เวลาของเรา (แนวเดียวกับ WSL รุ่นแรก)
// - โปรแกรมต้องเป็นแบบ PIE (วางที่อยู่ไหนก็ได้) เพราะ 4 GiB แรกเป็นของเคอร์เนลเรา
//   โปรแกรมแบบ dynamic บอกชื่อ "interpreter" (ตัวโหลดไลบรารี เช่น /lib/ld-musl-x86_64.so.1) เราโหลดให้ทั้งคู่
//   แล้วเริ่มที่ interpreter มันไปโหลดไลบรารีที่เหลือเองผ่าน open + mmap
// - ตอนเริ่ม เคอร์เนลวางของบน stack ให้: argc, argv, ตัวแปรแวดล้อม และ "auxv" (ข้อมูลที่ libc ต้องรู้ เช่นขนาดหน้า)
// - เลขที่ยังไม่รู้จัก คืน -ENOSYS (libc ส่วนใหญ่มีทางสำรอง) และจดลง serial ไว้ให้เรามาเติม
//
// - โปรแกรมเปิดโปรแกรมอื่นแบบ Unix: fork = สำเนาตัวเองทั้งตัว, exec = เปลี่ยนตัวเองเป็นโปรแกรมใหม่, wait = รอลูกจบ
//   shell ทำ "ls | grep x" ด้วยการ fork สองครั้ง ต่อท่อให้ แล้วลูกแต่ละตัว exec โปรแกรมของมัน
// - signal = เคอร์เนลสะกิดโปรแกรม (Ctrl+C = SIGINT, ลูกจบ = SIGCHLD) โปรแกรมเลือกได้ว่าจะจบ ไม่สนใจ หรือเรียกฟังก์ชันของมัน
//   เราส่งให้ตอนโปรแกรมกำลังจะกลับจาก system call โดยแก้รีจิสเตอร์ให้ไปโผล่ที่ฟังก์ชันนั้นแทน
//
// - thread = โปรแกรมเดียวทำหลายอย่างพร้อมกันบนหลายคอร์ ใช้หน่วยความจำและ fd ร่วมกัน แต่มีรีจิสเตอร์, stack
//   และชุด signal ที่ขอพักไว้เป็นของตัวเอง (State = ของทั้งโปรแกรม, Thread = ของแต่ละตัว)
// - socket อยู่ใน linux_socket.rs
//
// ยังไม่มี: หน่วยความจำร่วมข้ามโปรแกรม, หยุดงานชั่วคราว (Ctrl+Z)

use crate::fs::{self, FsError, FS};
use crate::pic::{ticks, TIMER_HZ};
use crate::process::{self, errno, in_user, AddressSpace, STACK_PAGES, USER_BASE, USER_SIZE};
use crate::spin::SpinLock;
use crate::tasks::{self, Context, Exit};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

const EPERM: i64 = 1;
const ENOENT: i64 = 2;
const EINTR: i64 = 4;
const EBADF: i64 = 9;
const E2BIG: i64 = 7;
const ENOEXEC: i64 = 8;
const ECHILD: i64 = 10;
const EAGAIN: i64 = 11;
const ESRCH: i64 = 3;
const ENOMEM: i64 = 12;
const EFAULT: i64 = 14;
const EEXIST: i64 = 17;
const ENODEV: i64 = 19;
const ENOTDIR: i64 = 20;
const EISDIR: i64 = 21;
const EINVAL: i64 = 22;
const EMFILE: i64 = 24;
const ENOTTY: i64 = 25;
const EFBIG: i64 = 27;
const ESPIPE: i64 = 29;
const EPIPE: i64 = 32;
const ERANGE: i64 = 34;
const ENOSYS: i64 = 38;
const ETIMEDOUT: i64 = 110;

#[path = "linux_socket.rs"]
mod socket;

const PAGE: u64 = 4096;
const MAP_BASE: u64 = USER_BASE + 0x0800_0000; // mmap เริ่มหาที่ว่างจากตรงนี้ (ต่ำกว่านี้ = ตัวโปรแกรม + brk 128 MiB)
const STACK_BOTTOM: u64 = USER_BASE + USER_SIZE - LINUX_STACK * PAGE;
const LINUX_STACK: u64 = STACK_PAGES * 4; // 1 MiB ที่ให้ตั้งแต่เริ่ม
// stack โตลงมาได้ถึง 8 MiB เท่า Linux: โปรแกรมแตะต่ำกว่าที่มี → page fault → เติมหน้าให้แล้วทำคำสั่งเดิมซ้ำ (grow_stack)
const STACK_LIMIT: u64 = USER_BASE + USER_SIZE - 2048 * PAGE;
const MAX_FDS: usize = 256;

// ช่วงหน่วยความจำของโปรแกรม None = มีหน้าที่ไม่มีจริง (ตอบ EFAULT)
fn user_slice<'a>(address: u64, length: u64) -> Option<&'a mut [u8]> {
    if length == 0 {
        return Some(&mut []);
    }
    if process::mapped(address, length) || grow_stack(address, length) { process::user_slice(address, length) } else { None }
}

// ไม่ขอกุญแจอะไรเลย: เรียกจาก page fault handler ได้
pub fn stack_can_grow(address: u64) -> bool {
    (STACK_LIMIT..STACK_BOTTOM).contains(&address) && process::linux_here()
}

// ช่วงนี้อยู่ในส่วนที่ stack โตได้ไหม ถ้าใช่ขอหน้าให้ (ครั้งละอย่างน้อย 64 KiB จะได้ไม่ fault ทุกหน้า)
pub fn grow_stack(address: u64, length: u64) -> bool {
    let Some(end) = address.checked_add(length) else { return false };
    if !stack_can_grow(address) || end > USER_BASE + USER_SIZE {
        return false;
    }
    back(address & !0xFFFF, page_up(end).min(STACK_BOTTOM)) && process::mapped(address, length)
}

fn page_up(x: u64) -> u64 {
    x.saturating_add(PAGE - 1) & !(PAGE - 1)
}

// ---------- ข้อมูลของโปรแกรม ----------

// อ่านรายชื่อถึงไหนแล้ว ถ่ายรายชื่อไว้ตอนเริ่มอ่าน: โปรแกรมลบไฟล์ระหว่างอ่าน (rm -r) ลำดับจะไม่เลื่อน และไม่ต้องสร้างใหม่ทุกครั้ง
#[derive(Default)]
struct Listing {
    at: usize,
    names: Vec<(String, u8, u64)>, // ชื่อ, ชนิด, inode
}

struct File {
    path: String,
    handle: Arc<fs::Handle>, // เนื้อไฟล์อยู่ใน fs.rs ทุกโปรแกรมที่เปิดไฟล์นี้ใช้ชุดเดียวกัน
    pos: usize,
    readable: bool,
    writable: bool,
    append: bool,
}

struct Pipe {
    data: alloc::collections::VecDeque<u8>,
}

#[derive(Clone)]
enum Object {
    Terminal,
    File(Arc<SpinLock<File>>), // Arc: dup() ได้ fd ใหม่ที่ใช้ตำแหน่งอ่านร่วมกัน
    Folder { path: String, at: Arc<SpinLock<Listing>> },
    Null,
    Zero,
    Random,
    PipeRead(Arc<SpinLock<Pipe>>),
    PipeWrite(Arc<SpinLock<Pipe>>),
    Pair { input: Arc<SpinLock<Pipe>>, output: Arc<SpinLock<Pipe>> }, // socketpair: ท่อสองทาง
    Socket(Arc<socket::Socket>),
    Event(Arc<SpinLock<(u64, bool)>>),
    Epoll(Arc<SpinLock<Vec<socket::Watch>>>),
}

#[derive(Clone, Copy, Default)]
struct Action {
    handler: u64, // 0 = ตามปกติ, 1 = ไม่สนใจ, อื่น ๆ = ฟังก์ชันของโปรแกรม
    flags: u64,
    restorer: u64,
    mask: u64,
}

#[derive(Clone)]
struct Fd {
    object: Object,
    cloexec: bool,
    flags: u64,
}

#[derive(Clone)]
struct Thread {
    id: u32,
    blocked: u64, // signal ที่ขอพักไว้ก่อน (บิตที่ n-1)
    pending: u64, // signal ที่เจาะจงส่งถึง thread นี้
    before_suspend: Option<u64>,
}

// นาฬิกาปลุกที่ใกล้ที่สุดของทุกโปรแกรม (tick) desktop ดูตัวเลขนี้ทุกรอบโดยไม่ต้องถือกุญแจ
static NEXT_ALARM: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(u64::MAX);

#[derive(Clone)]
struct State {
    pid: u32,
    threads: Vec<Thread>, // ที่ยังไม่จบ
    parent: u32,
    group: u32,    // กลุ่มงาน: ทุกโปรแกรมใน "a | b | c" อยู่กลุ่มเดียวกัน Ctrl+C ส่งให้ทั้งกลุ่ม
    terminal: u32, // = pid ของโปรแกรมแรกที่ terminal ของเราเปิด
    cwd: String,
    exe: String,
    brk_start: u64,
    brk: u64,
    maps: BTreeMap<u64, u64>, // ช่วงที่ mmap จองไว้: ต้น → ท้าย
    fds: Vec<Option<Fd>>,
    umask: u16,
    actions: Vec<Action>, // ช่อง 1-64
    pending: u64,         // signal ที่มาถึงโปรแกรมแล้วยังไม่ได้ส่ง (thread ไหนรับก็ได้)
    killed: Option<u32>,  // ถูก signal ไหนสั่งจบจากข้างนอก
    alarm: (u64, u64),    // SIGALRM ครั้งต่อไปเมื่อไร (0 = ไม่ได้ตั้ง), ซ้ำทุกกี่ tick
    ended: Option<u32>,   // จบแล้ว: สถานะแบบที่ wait4 คืน (ตัวเองเป็น "zombie" รอแม่มาอ่าน)
}

// ค่าที่ผูกกับหน้าต่าง terminal ไม่ใช่กับโปรแกรม: vi เปลี่ยนโหมดแล้ว shell ที่เป็นแม่ก็เห็น
struct Terminal {
    id: u32,
    foreground: u32,   // กลุ่มงานที่ได้รับ Ctrl+C
    settings: [u8; 36], // struct termios
}

const LFLAG: usize = 12; // ตำแหน่งของ c_lflag: บิต 0 = Ctrl+C เป็น signal, บิต 1 = รับทีละบรรทัด, บิต 3 = ขึ้นจอให้

static STATES: SpinLock<Vec<State>> = SpinLock::new(Vec::new());
static TERMINALS: SpinLock<Vec<Terminal>> = SpinLock::new(Vec::new());

fn default_settings() -> [u8; 36] {
    let mut t = [0u8; 36];
    for (i, v) in [0x500u32, 0x5, 0xBF, 0x8A3B].into_iter().enumerate() {
        t[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    // แป้นควบคุม: Ctrl+C, Ctrl+\, Backspace, Ctrl+U, Ctrl+D, VTIME, VMIN
    t[17..24].copy_from_slice(&[3, 0x1C, 0x7F, 0x15, 4, 0, 1]);
    t
}

fn state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let pid = tasks::current_process();
    let mut all = STATES.lock();
    match all.iter().position(|s| s.pid == pid) {
        Some(i) => f(&mut all[i]),
        None => {
            // หน้าต่าง terminal ปิดไปแล้วและข้อมูลของเราถูกล้าง: จบตามไป
            drop(all);
            stopped()
        }
    }
}

// ข้อมูลของ thread ที่กำลังทำ
fn thread<R>(f: impl FnOnce(&mut Thread) -> R) -> R {
    let id = tasks::current_id();
    state(|s| {
        let i = s.threads.iter().position(|t| t.id == id).unwrap_or_else(|| {
            s.threads.push(Thread { id, blocked: 0, pending: 0, before_suspend: None });
            s.threads.len() - 1
        });
        f(&mut s.threads[i])
    })
}

// signal ที่ส่งให้ thread นี้ได้ตอนนี้
fn deliverable() -> u64 {
    let (blocked, own) = thread(|t| (t.blocked, t.pending));
    (own | state(|s| s.pending)) & !blocked
}

fn terminal<R>(f: impl FnOnce(&mut Terminal) -> R) -> R {
    let id = state(|s| s.terminal);
    let mut all = TERMINALS.lock();
    match all.iter().position(|t| t.id == id) {
        Some(i) => f(&mut all[i]),
        None => {
            drop(all);
            stopped()
        }
    }
}

fn line_flags() -> u32 {
    terminal(|t| u32_at(&t.settings, LFLAG).unwrap_or(0))
}

// รอจนมีเหตุการณ์ใหม่ (seen = เลขที่จดไว้ก่อนเช็กเงื่อนไข) มี signal มา = เลิกรอ
fn wait(seen: u64, until: u64) -> Result<(), i64> {
    if tasks::should_stop() {
        // คืนไปตามทางปกติให้ทุกอย่างที่ถืออยู่ถูกปล่อย (จบตรงนี้เลย = Arc ค้าง socket ไม่ถูกปิด) แล้ว system_call จบให้
        return Err(-EINTR);
    }
    if deliverable() != 0 {
        return Err(-EINTR);
    }
    tasks::wait_event(seen, until);
    Ok(())
}

fn object(fd: u64) -> Option<Object> {
    state(|s| s.fds.get(fd as usize).and_then(|f| f.as_ref()).map(|f| f.object.clone()))
}

fn add_fd(object: Object, flags: u64, lowest: usize) -> i64 {
    let fd = Fd { object, cloexec: flags & 0x80000 != 0, flags };
    state(|s| {
        for i in lowest..MAX_FDS {
            if i >= s.fds.len() {
                s.fds.resize_with(i + 1, || None);
            }
            if s.fds[i].is_none() {
                s.fds[i] = Some(fd);
                return i as i64;
            }
        }
        -EMFILE
    })
}

fn flush(file: &SpinLock<File>) -> i64 {
    let handle = file.lock().handle.clone(); // ปล่อยกุญแจก่อนเขียนดิสก์
    simple(handle.flush())
}

// ปิด fd: คนสุดท้ายที่ใช้ไฟล์เป็นคนเขียนกลับ
fn close_object(object: Object) -> i64 {
    match object {
        // เขียนกลับทุกครั้งที่มีใครปิด: โปรแกรมอื่นอาจกำลังจะอ่านไฟล์นี้ต่อ (echo a > f; cat f)
        Object::File(file) => flush(&file),
        Object::Socket(s) => {
            // ไม่มี fd ไหนถือแล้ว = วางสาย/เลิกฟังเดี๋ยวนี้ ไม่รอ Arc (thread ที่ถูกหยุดกลางคันอาจยังถือค้างอยู่)
            let used = STATES.lock().iter().flat_map(|p| p.fds.iter().flatten()).any(|f| matches!(&f.object, Object::Socket(o) if Arc::ptr_eq(o, &s)));
            if !used {
                s.close();
            }
            0
        }
        _ => 0,
    }
}

fn close_all(fds: Vec<Option<Fd>>) {
    for fd in fds.into_iter().flatten() {
        close_object(fd.object);
    }
    tasks::notify_event(); // ท่อที่ปิดไป: คนที่รออีกฝั่งต้องรู้
}

// โปรแกรม pid จบแล้วด้วยสถานะนี้: บอกแม่ และจัดการลูกที่เหลือ
fn finish(pid: u32, status: u32) {
    {
        let mut all = STATES.lock();
        let Some(i) = all.iter().position(|s| s.pid == pid) else { return };
        all[i].ended = Some(status);
        let parent = all[i].parent;
        let keep = match all.iter_mut().find(|s| s.pid == parent && s.ended.is_none()) {
            Some(p) => {
                post(p, SIGCHLD);
                p.actions[SIGCHLD as usize].handler != 1 // แม่บอกว่าไม่สนใจลูก: ไม่ต้องเก็บสถานะไว้
            }
            None => false,
        };
        // ลูกของเรา: ที่จบแล้วไม่มีใครมาอ่านสถานะอีก ที่ยังทำอยู่กลายเป็นไม่มีแม่
        all.retain(|s| !(s.parent == pid && s.ended.is_some()) && (keep || s.pid != pid));
        all.iter_mut().filter(|s| s.parent == pid).for_each(|s| s.parent = 0);
    }
    tasks::notify_event();
}

// โปรแกรมที่ตายโดยไม่ได้บอกเรา (page fault, ถูกสั่งหยุด): เก็บกวาดแทน
fn sweep() {
    let mut gone = Vec::new();
    for s in STATES.lock().iter_mut().filter(|s| s.ended.is_none() && !tasks::alive(s.pid)) {
        gone.push((s.pid, s.killed.unwrap_or(SIGSEGV), core::mem::take(&mut s.fds)));
    }
    for (pid, status, fds) in gone {
        close_all(fds);
        finish(pid, status);
    }
}

// จบโปรแกรมนี้ status แบบ wait4: รหัส << 8 หรือเลข signal
fn leave(status: u32) -> ! {
    let fds = state(|s| core::mem::take(&mut s.fds));
    close_all(fds);
    finish(tasks::current_process(), status);
    tasks::end_process(if status & 0x7F != 0 { 128 + (status & 0x7F) as i32 } else { (status >> 8 & 0xFF) as i32 })
}

// terminal เลิกใช้โปรแกรม pid แล้ว (จบ หรือปิดหน้าต่าง): ปิดทุกตัวที่มันเปิดไว้ด้วย
pub fn forget(pid: u32) {
    if !TERMINALS.lock().iter().any(|t| t.id == pid) {
        return;
    }
    let mut gone = Vec::new();
    {
        let mut all = STATES.lock();
        let mut i = 0;
        while i < all.len() {
            if all[i].terminal == pid { gone.push(all.swap_remove(i)) } else { i += 1 }
        }
    }
    TERMINALS.lock().retain(|t| t.id != pid);
    for s in gone {
        let _ = tasks::stop(s.pid);
        close_all(s.fds);
    }
}

// ---------- signal ----------

const SIGINT: u32 = 2;
const SIGKILL: u32 = 9;
const SIGSEGV: u32 = 11;
const SIGCHLD: u32 = 17;

fn bit(signal: u32) -> u64 {
    1 << (signal - 1)
}

// จดว่ามี signal มาถึง (ยังไม่ส่ง) คืน true = ต้องสั่งหยุดจากข้างนอก เพราะมันอาจคำนวณอยู่ ไม่เรียก system call
fn post(s: &mut State, signal: u32) -> bool {
    let handler = s.actions[signal as usize].handler;
    // ไม่ทำอะไรโดยปกติ: ลูกจบ, เปลี่ยนขนาดจอ, ข้อมูลด่วน และกลุ่มหยุด/เดินต่อซึ่งเรายังไม่มี
    let harmless = matches!(signal, 17..=23 | 28);
    if signal != SIGKILL && (handler == 1 || handler == 0 && harmless) {
        return false;
    }
    s.pending |= bit(signal);
    tasks::signal_arrived(s.pid);
    let fatal = signal == SIGKILL || handler == 0 && s.threads.iter().any(|t| t.blocked & bit(signal) == 0);
    if fatal {
        s.killed.get_or_insert(signal);
    }
    fatal
}

// target แบบของ kill(): >0 = โปรแกรมนั้น, 0 = กลุ่มของเรา, -1 = ทุกตัวใน terminal นี้, < -1 = กลุ่ม -target
fn kill(target: i32, signal: u32) -> i64 {
    if signal > 64 {
        return -EINVAL;
    }
    let me = tasks::current_process();
    let (group, terminal) = state(|s| (s.group, s.terminal));
    let uid = tasks::cred().uid;
    let mut found = false;
    let mut stop = Vec::new();
    for s in STATES.lock().iter_mut().filter(|s| s.ended.is_none()) {
        let hit = match target {
            1.. => s.pid == target as u32,
            0 => s.group == group,
            -1 => s.terminal == terminal && s.pid != me,
            _ => s.group == target.unsigned_abs(),
        };
        if hit && (uid == 0 || tasks::owner(s.pid) == Some(uid)) {
            found = true;
            if signal > 0 && post(s, signal) && s.pid != me {
                stop.push(s.pid);
            }
        }
    }
    for pid in stop {
        let _ = tasks::stop(pid);
    }
    tasks::notify_event();
    if found { 0 } else { -ESRCH }
}

// ตั้งปลุก: ครบเวลาแล้วได้ SIGALRM คืนค่าเดิม (เหลืออีกกี่ tick, ซ้ำทุกกี่ tick)
fn set_alarm(new: Option<(u64, u64)>) -> (u64, u64) {
    let now = ticks();
    let old = state(|s| {
        let old = s.alarm;
        if let Some((after, every)) = new {
            s.alarm = (if after == 0 { 0 } else { now + after }, every);
        }
        old
    });
    if let Some((after @ 1.., _)) = new {
        NEXT_ALARM.fetch_min(now + after, core::sync::atomic::Ordering::SeqCst);
    }
    (if old.0 == 0 { 0 } else { old.0.saturating_sub(now).max(1) }, old.1)
}

// desktop เรียกทุกรอบ: มีนาฬิกาของใครดังหรือยัง
pub fn ring_alarms() {
    use core::sync::atomic::Ordering;
    let now = ticks();
    if now < NEXT_ALARM.load(Ordering::Relaxed) {
        return;
    }
    NEXT_ALARM.store(u64::MAX, Ordering::SeqCst); // ตั้งใหม่จากที่เหลือข้างล่าง
    let mut stop = Vec::new();
    for s in STATES.lock().iter_mut().filter(|s| s.ended.is_none() && s.alarm.0 != 0) {
        if s.alarm.0 <= now {
            s.alarm.0 = if s.alarm.1 == 0 { 0 } else { now + s.alarm.1 };
            if post(s, 14) {
                stop.push(s.pid);
            }
        }
        if s.alarm.0 != 0 {
            NEXT_ALARM.fetch_min(s.alarm.0, Ordering::SeqCst);
        }
    }
    for pid in stop {
        let _ = tasks::stop(pid);
    }
    tasks::notify_event();
}

// หน้าต่าง terminal เปลี่ยนขนาด: โปรแกรมเต็มจอ (vi, less) ต้องรู้เพื่อเตรียมที่เก็บภาพใหม่
pub fn window_resized(pid: u32) {
    let Some(foreground) = TERMINALS.lock().iter().find(|t| t.id == pid).map(|t| t.foreground) else { return };
    for s in STATES.lock().iter_mut().filter(|s| s.terminal == pid && s.group == foreground && s.ended.is_none()) {
        post(s, 28); // SIGWINCH
    }
    tasks::notify_event();
}

// tkill: ส่งถึง thread เดียว (pthread_kill, raise)
fn kill_thread(target: u32, signal: u32) -> i64 {
    if signal > 64 {
        return -EINVAL;
    }
    let (me, uid) = (tasks::current_process(), tasks::cred().uid);
    let mut stop = None;
    {
        let mut all = STATES.lock();
        let Some(s) = all.iter_mut().find(|s| s.ended.is_none() && (s.pid == target || s.threads.iter().any(|t| t.id == target))) else { return -ESRCH };
        if uid != 0 && tasks::owner(s.pid) != Some(uid) {
            return -EPERM;
        }
        if signal == 0 {
            return 0;
        }
        let before = s.pending;
        if post(s, signal) && s.pid != me {
            stop = Some(s.pid);
        }
        // post จดไว้ให้ทั้งโปรแกรม: ย้ายมาเป็นของ thread นั้นตัวเดียว
        if s.pending != before {
            if let Some(t) = s.threads.iter_mut().find(|t| t.id == target) {
                s.pending = before;
                t.pending |= bit(signal);
            }
        }
    }
    if let Some(pid) = stop {
        let _ = tasks::stop(pid);
    }
    tasks::notify_event();
    0
}

// กด Ctrl+C ในหน้าต่าง terminal ของโปรแกรม pid คืน false = ไม่ใช่โปรแกรม Linux
pub fn interrupt(pid: u32) -> bool {
    let Some((flags, foreground)) = TERMINALS.lock().iter().find(|t| t.id == pid).map(|t| (u32_at(&t.settings, LFLAG).unwrap_or(1), t.foreground)) else { return false };
    if flags & 1 == 0 {
        process::send_input(pid, "\u{3}"); // โปรแกรมขอรับเป็นแป้นธรรมดา (shell ตอนรอคำสั่ง, vi)
        return true;
    }
    let mut stop = Vec::new();
    let mut found = false;
    for s in STATES.lock().iter_mut().filter(|s| s.terminal == pid && s.group == foreground && s.ended.is_none()) {
        found = true;
        if post(s, SIGINT) {
            stop.push(s.pid);
        }
    }
    for id in stop {
        let _ = tasks::stop(id);
    }
    tasks::notify_event();
    found
}

const EINTR_RAW: u64 = -EINTR as u64;
const FRAME: u64 = 8 + 40 + 256 + 128 + 128 + 512; // ที่อยู่กลับ, หัว ucontext, รีจิสเตอร์, mask, siginfo, FPU

// ก่อนกลับไปหาโปรแกรม: มี signal รออยู่ไหม
fn deliver(context: &mut Context, number: u64) {
    let (signal, action, mask) = {
        thread(|_| ()); // ให้แน่ใจว่ามีชื่ออยู่ในรายการ
        let id = tasks::current_id();
        let next = state(|s| {
            let t = s.threads.iter_mut().find(|t| t.id == id)?;
            let ready = (s.pending | t.pending) & !t.blocked;
            if ready == 0 {
                return None;
            }
            let signal = ready.trailing_zeros() + 1;
            if t.pending & bit(signal) != 0 { t.pending &= !bit(signal) } else { s.pending &= !bit(signal) }
            let action = s.actions[signal as usize];
            let before = t.before_suspend.take();
            let mask = before.unwrap_or(t.blocked);
            if action.handler <= 1 {
                t.blocked = mask;
            } else {
                t.blocked |= action.mask | if action.flags & 0x4000_0000 == 0 { bit(signal) } else { 0 };
                if action.flags & 0x8000_0000 != 0 {
                    s.actions[signal as usize].handler = 0; // ใช้ครั้งเดียว
                }
            }
            Some((signal, action, mask))
        });
        match next {
            Some(n) => n,
            None => return,
        }
    };
    if action.handler <= 1 {
        if action.handler == 0 || signal == SIGKILL {
            leave(signal);
        }
        return;
    }
    let f = &mut context.frame;
    if f.rax == EINTR_RAW && action.flags & 0x1000_0000 != 0 && matches!(number, 0 | 1 | 19 | 20 | 61) {
        // SA_RESTART: ให้โปรแกรมทำ system call เดิมซ้ำเองหลังฟังก์ชันของมันจบ (คำสั่ง syscall ยาว 2 ไบต์)
        f.rax = number;
        f.rip -= 2;
    }
    // วางรีจิสเตอร์เดิมไว้บน stack ของโปรแกรม (ข้าม 128 ไบต์ที่ ABI ให้ใช้ได้โดยไม่บอก) แล้วไปที่ฟังก์ชัน
    let at = (f.rsp - 128 - FRAME) & !15;
    let at = at - 8; // ตอนเข้าฟังก์ชัน rsp ต้อง = 8 (mod 16)
    let mut b = alloc::vec![0u8; FRAME as usize];
    let registers = [f.r8, f.r9, f.r10, f.r11, f.r12, f.r13, f.r14, f.r15, f.rdi, f.rsi, f.rbp, f.rbx, f.rdx, f.rax, f.rcx, f.rsp, f.rip, f.rflags];
    b[..8].copy_from_slice(&action.restorer.to_le_bytes());
    b[48..48 + 144].copy_from_slice(&words(&registers));
    b[304..312].copy_from_slice(&mask.to_le_bytes());
    b[432..436].copy_from_slice(&signal.to_le_bytes()); // siginfo.si_signo
    b[560..].copy_from_slice(&context.fx);
    if put(at, &b) < 0 {
        leave(SIGSEGV);
    }
    f.rsp = at;
    f.rip = action.handler;
    f.rdi = signal as u64;
    f.rsi = at + 432;
    f.rdx = at + 8;
    f.rax = 0;
    f.rflags = 0x202;
}

// ฟังก์ชันรับ signal จบแล้ว (libc เรียก rt_sigreturn): เอารีจิสเตอร์เดิมกลับมา
fn signal_return(context: &mut Context) {
    let Some(b) = user_slice(context.frame.rsp - 8, FRAME) else { leave(SIGSEGV) };
    let b = b.to_vec();
    let v = |i: usize| u64_at(&b, 48 + i * 8).unwrap_or(0);
    let f = &mut context.frame;
    (f.r8, f.r9, f.r10, f.r11, f.r12, f.r13, f.r14, f.r15) = (v(0), v(1), v(2), v(3), v(4), v(5), v(6), v(7));
    (f.rdi, f.rsi, f.rbp, f.rbx, f.rdx, f.rax, f.rcx, f.rsp, f.rip) = (v(8), v(9), v(10), v(11), v(12), v(13), v(14), v(15), v(16));
    // ข้อมูลนี้โปรแกรมแก้ได้: อย่าให้มันได้สิทธิ์เกิน ring 3 หรือทำให้เคอร์เนลเกิด exception ตอนคืนค่า
    f.rflags = v(17) & 0xCD5 | 0x202;
    f.cs = crate::gdt::USER_CODE_SELECTOR as u64;
    f.ss = crate::gdt::USER_DATA_SELECTOR as u64;
    if !in_user(f.rip, 1) {
        leave(SIGSEGV);
    }
    context.fx.copy_from_slice(&b[560..1072]);
    context.fx[26] = 0; // บิตบนของ MXCSR ต้องเป็นศูนย์
    context.fx[27] = 0;
    let mask = u64_at(&b, 304).unwrap_or(0);
    thread(|t| t.blocked = mask & !bit(SIGKILL));
}

fn signal_action(signal: u64, new: u64, old: u64) -> i64 {
    if !(1..=64).contains(&signal) || (new != 0 && matches!(signal, 9 | 19)) {
        return -EINVAL;
    }
    let value = match new {
        0 => None,
        _ => match user_slice(new, 32) {
            Some(b) => {
                let v = |i: usize| u64_at(b, i * 8).unwrap_or(0);
                Some(Action { handler: v(0), flags: v(1), restorer: v(2), mask: v(3) })
            }
            None => return -EFAULT,
        },
    };
    let before = state(|s| {
        let before = s.actions[signal as usize];
        if let Some(value) = value {
            s.actions[signal as usize] = value;
            if value.handler == 1 {
                s.pending &= !bit(signal as u32);
            }
        }
        before
    });
    if old == 0 { 0 } else { put(old, &words(&[before.handler, before.flags, before.restorer, before.mask])) }
}

fn signal_mask(how: u64, new: u64, old: u64) -> i64 {
    let value = match new {
        0 => None,
        _ => match user_slice(new, 8) {
            Some(b) => u64_at(b, 0),
            None => return -EFAULT,
        },
    };
    let before = thread(|t| {
        let before = t.blocked;
        if let Some(v) = value {
            t.blocked = match how {
                0 => before | v,
                1 => before & !v,
                _ => v,
            } & !bit(SIGKILL);
        }
        before
    });
    if old == 0 { 0 } else { put(old, &before.to_le_bytes()) }
}

// ---------- fork, exec, wait ----------

fn fork(context: &Context, stack: u64, tls: Option<u64>) -> i64 {
    tasks::reap(); // คืนหน่วยความจำของลูกที่จบไปแล้วก่อน
    sweep();
    // ไฟล์ที่แก้ค้างไว้: ลูกอาจเปิดอ่าน
    let files: Vec<Object> = state(|s| s.fds.iter().flatten().map(|f| f.object.clone()).collect());
    files.into_iter().for_each(|o| { close_object(o); });
    let Some(space) = tasks::current_space() else { return -ENOMEM };
    let memory = space.memory.lock();
    // ตารางหน้าและส่วนอื่นของเคอร์เนลต้องยังเหลือที่หายใจ
    if crate::heap::free_bytes() < process::KERNEL_RESERVE + memory.page_count() * 4200 {
        return -ENOMEM;
    }
    let copy = memory.duplicate();
    drop(memory);
    let Some(mut copy) = copy else { return -ENOMEM };
    copy.mark_linux();
    let mut child = *context;
    child.frame.rax = 0; // ลูกได้ 0 แม่ได้ pid ของลูก: วิธีที่โค้ดเดียวกันรู้ว่าตัวเองเป็นใคร
    if stack != 0 {
        child.frame.rsp = stack;
    }
    let mask = thread(|t| t.blocked);
    let mut new = state(|s| s.clone());
    // ถือตาราง STATES ไว้จนลงทะเบียนลูกเสร็จ: ลูกอาจเริ่มทำงานบนคอร์อื่นทันที แล้วต้องหาข้อมูลตัวเองเจอ
    let mut all = STATES.lock();
    match tasks::spawn_process(child, process::share(copy), tls.unwrap_or_else(tasks::fs_base)) {
        Ok(pid) => {
            new.parent = new.pid;
            new.pid = pid;
            new.pending = 0;
            // ลูกมี thread เดียว = สำเนาของคนที่เรียก fork
            new.threads = alloc::vec![Thread { id: pid, blocked: mask, pending: 0, before_suspend: None }];
            new.killed = None;
            new.alarm = (0, 0);
            all.push(new);
            pid as i64
        }
        Err(tasks::ThreadError::Full) => -EAGAIN,
        Err(tasks::ThreadError::NoMemory) => -ENOMEM,
    }
}

// clone แบบ CLONE_THREAD: thread ใหม่ในโปรแกรมเดิม เริ่มที่คำสั่งถัดไปเหมือนกัน แต่ใช้ stack ที่ให้มา
fn new_thread(context: &Context, flags: u64, stack: u64, parent_id: u64, child_id: u64, tls: u64) -> i64 {
    let write = |on: u64, at: u64| if flags & on != 0 { at } else { 0 };
    let ids = [write(0x10_0000, parent_id), write(0x100_0000, child_id)]; // SETTID ของแม่ / ของลูก
    let clear = write(0x20_0000, child_id);
    if stack == 0 || ids.into_iter().chain([clear]).any(|a| a != 0 && (a % 4 != 0 || user_slice(a, 4).is_none())) {
        return -EINVAL;
    }
    let mut child = *context;
    child.frame.rax = 0;
    child.frame.rsp = stack;
    let tls = if flags & 0x80000 != 0 { tls } else { tasks::fs_base() };
    let blocked = thread(|t| t.blocked);
    let pid = tasks::current_process();
    let mut all = STATES.lock(); // ถือไว้จนลงทะเบียนเสร็จ (เหตุผลเดียวกับ fork)
    match tasks::clone_thread(child, tls, clear, ids) {
        Ok(id) => {
            if let Some(s) = all.iter_mut().find(|s| s.pid == pid) {
                s.threads.push(Thread { id, blocked, pending: 0, before_suspend: None });
            }
            id as i64
        }
        Err(tasks::ThreadError::Full) => -EAGAIN,
        Err(tasks::ThreadError::NoMemory) => -ENOMEM,
    }
}

// exit (60) = จบแค่ thread นี้ ตัวสุดท้ายจบ = โปรแกรมจบ
fn leave_thread(status: u32) -> ! {
    let id = tasks::current_id();
    if tasks::thread_count() > 1 {
        state(|s| s.threads.retain(|t| t.id != id));
        if id != tasks::current_process() {
            tasks::end_thread();
        }
        // thread แรกถือ pid และผลของทั้งโปรแกรมอยู่: บอกคนที่รอว่าจบแล้ว แต่ตัวงานรอจนตัวอื่นจบหมด
        let clear = tasks::set_clear_tid(0);
        if clear != 0 {
            put(clear, &0u32.to_le_bytes());
            tasks::futex_wake(clear, usize::MAX);
        }
        while tasks::thread_count() > 1 {
            if tasks::should_stop() {
                stopped();
            }
            tasks::sleep(1);
        }
    }
    leave(status)
}

fn wait4(target: i32, status: u64, options: u64, usage: u64) -> i64 {
    let me = tasks::current_process();
    let group = state(|s| s.group);
    loop {
        let seen = tasks::event_count();
        sweep();
        let mut any = false;
        let mut done = None;
        {
            let mut all = STATES.lock();
            for (i, s) in all.iter().enumerate().filter(|(_, s)| s.parent == me) {
                let hit = match target {
                    1.. => s.pid == target as u32,
                    -1 => true,
                    0 => s.group == group,
                    _ => s.group == target.unsigned_abs(),
                };
                any |= hit;
                if hit && s.ended.is_some() {
                    done = Some(i);
                    break;
                }
            }
            if let Some(i) = done {
                let s = all.swap_remove(i);
                drop(all);
                if status != 0 && put(status, &s.ended.unwrap_or(0).to_le_bytes()) < 0 || usage != 0 && put(usage, &[0; 144]) < 0 {
                    return -EFAULT;
                }
                return s.pid as i64;
            }
        }
        if !any {
            return -ECHILD;
        }
        if options & 1 != 0 {
            return 0; // WNOHANG
        }
        if let Err(e) = wait(seen, u64::MAX) {
            return e;
        }
    }
}

// รายการ pointer ไปข้อความ จบด้วย 0 (argv, envp)
fn text_list(mut address: u64) -> Result<Vec<String>, i64> {
    let mut out: Vec<String> = Vec::new();
    let mut total = 0;
    while address != 0 {
        let pointer = u64_at(user_slice(address, 8).ok_or(-EFAULT)?, 0).unwrap_or(0);
        if pointer == 0 {
            break;
        }
        let text = text_at(pointer)?;
        total += text.len() + 9;
        if total > 400_000 {
            return Err(-E2BIG);
        }
        out.push(text);
        address += 8;
    }
    Ok(out)
}

// คำสั่งจาก Linux Tools ไม่มีไฟล์อยู่ใน /bin จริง: ถ้าโปรแกรมถามหา /bin/grep ให้ชี้ไปที่ตัวที่ติดตั้งไว้
fn command_file(path: &str) -> Option<String> {
    let folder = fs::parent(path);
    if !matches!(folder, "bin" | "usr/bin" | "sbin" | "usr/sbin") || FS.lock().exists(path) {
        return None;
    }
    let name = fs::base_name(path);
    crate::apps::commands().into_iter().find(|(n, _)| n == name).map(|(_, p)| p)
}

// คืน (cr3, จุดเริ่ม, rsp) ของโปรแกรมใหม่ เมื่อเปลี่ยนตัวเรียบร้อยแล้ว
fn exec(path: u64, argv: u64, envp: u64) -> Result<(u64, u64, u64), i64> {
    if tasks::thread_count() > 1 {
        serial_println!("linux: exec while other threads are running is not supported yet");
        return Err(-EAGAIN);
    }
    let mut path = path_at(HERE, path)?;
    let mut argv = text_list(argv)?;
    let envp = text_list(envp)?;
    if path == "proc/self/exe" {
        path = state(|s| s.exe.clone());
    }
    // pip เรียกตัวโหลดของ musl ตรง ๆ เพื่อถามรุ่น: ใช้ตัวที่อยู่ข้างโปรแกรมที่รันอยู่ ถ้า /lib ไม่มี
    if path.starts_with("lib/ld-musl-") && !FS.lock().exists(&path) {
        path = fs::join(fs::parent(&state(|s| s.exe.clone())), fs::base_name(&path));
    }
    let mut data;
    let mut hops = 0;
    loop {
        if let Some(real) = command_file(&path) {
            path = real;
        }
        FS.lock().check(&path, fs::X).map_err(errno)?;
        data = fs::read_any(&path).map_err(errno)?;
        if !data.starts_with(b"#!") {
            break;
        }
        // สคริปต์: บรรทัดแรกบอกว่าให้โปรแกรมไหนอ่าน "#!/bin/sh -e" → /bin/sh -e ไฟล์นี้ ตัวเลือกเดิม...
        hops += 1;
        if hops > 4 {
            return Err(-ENOEXEC);
        }
        let line = data[2..].split(|&b| b == b'\n').next().unwrap_or(&[]);
        let line = String::from_utf8_lossy(line);
        let mut parts = line.trim().splitn(2, char::is_whitespace);
        let reader = String::from(parts.next().unwrap_or(""));
        let mut args = alloc::vec![reader.clone()];
        args.extend(parts.next().map(|p| String::from(p.trim())));
        args.push(format!("/{}", path));
        args.extend(argv.into_iter().skip(1));
        argv = args;
        path = fs::resolve("", &reader);
    }
    if argv.is_empty() {
        argv.push(String::from(fs::base_name(&path)));
    }
    let image = build(&data, &path, &argv, &envp).map_err(|why| {
        serial_println!("linux: exec {}: {}", path, why);
        -ENOEXEC
    })?;
    drop(data);
    // ผ่านจุดนี้แล้วล้มเหลวไม่ได้อีก
    let space = process::share(image.space);
    let closed = state(|s| {
        s.exe = path.clone();
        (s.brk_start, s.brk, s.maps) = (image.brk, image.brk, image.maps);
        // ฟังก์ชันรับ signal อยู่ในโปรแกรมเก่า ใช้ไม่ได้แล้ว (ที่สั่งไม่สนใจไว้ยังไม่สนใจต่อ)
        s.actions.iter_mut().filter(|a| a.handler > 1).for_each(|a| *a = Action::default());
        s.fds.iter_mut().filter(|f| f.as_ref().is_some_and(|f| f.cloexec)).map(|f| f.take()).collect::<Vec<_>>()
    });
    close_all(closed);
    tasks::rename(fs::base_name(&argv[0]));
    let cr3 = space.cr3;
    drop(tasks::swap_space(space));
    Ok((cr3, image.start, image.stack))
}

// ทางเข้าของทุก system call จากโปรแกรม Linux
pub fn system_call(context: &mut Context) {
    let f = &context.frame;
    let (number, a, b, c, d, e) = (f.rax, f.rdi, f.rsi, f.rdx, f.r10, f.r8);
    let result = match number {
        15 => {
            signal_return(context);
            deliver(context, u64::MAX);
            return;
        }
        57 | 58 => fork(context, 0, None),
        // clone: CLONE_THREAD = ขอ thread ที่เหลือทำเป็น fork (ลูกที่ขอใช้หน่วยความจำร่วมชั่วคราวได้สำเนาแทน)
        56 if a & 0x10000 != 0 => new_thread(context, a, b, c, d, e),
        56 => fork(context, b, (a & 0x80000 != 0).then_some(e)),
        59 => match exec(a, b, c) {
            Ok((cr3, start, stack)) => process::jump(cr3, start, stack),
            Err(e) => e,
        },
        _ => handle(number, a, b, c, d, e, f.r9),
    };
    context.frame.rax = result as u64;
    deliver(context, number);
}

// ---------- โหลดโปรแกรม ----------

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

// ไฟล์นี้เป็นโปรแกรม Linux ไหม: ELF แบบ "วางที่ไหนก็ได้" (ชนิด 3) หรือลิงก์ไว้นอกพื้นที่ของโปรแกรมเรา
pub fn is_linux(elf: &[u8]) -> bool {
    elf.starts_with(b"\x7fELF\x02") && u16_at(elf, 0x12) == Some(0x3E) && (u16_at(elf, 0x10) == Some(3) || u64_at(elf, 0x18).is_some_and(|e| e < USER_BASE))
}

struct Image {
    entry: u64,
    base: u64,
    headers: u64, // ที่อยู่ของ program header ในหน่วยความจำ (libc อ่านเอง)
    count: u64,
    end: u64,
    interpreter: Option<String>,
}

// วาง ELF หนึ่งไฟล์ไว้ที่ base
fn place(space: &mut AddressSpace, elf: &[u8], base: u64) -> Result<Image, &'static str> {
    const BAD: &str = "damaged ELF file";
    if u16_at(elf, 0x10) != Some(3) {
        return Err("this Linux program must load at a fixed address (it is not a PIE), which is not supported yet");
    }
    let (entry, phoff) = (u64_at(elf, 0x18).ok_or(BAD)?, u64_at(elf, 0x20).ok_or(BAD)? as usize);
    let (size, count) = (u16_at(elf, 0x36).ok_or(BAD)? as usize, u16_at(elf, 0x38).ok_or(BAD)? as usize);
    if size != 56 || count > 64 {
        return Err(BAD);
    }
    let mut image = Image { entry: base.checked_add(entry).ok_or(BAD)?, base, headers: 0, count: count as u64, end: base, interpreter: None };
    for i in 0..count {
        let ph = phoff.checked_add(i * 56).ok_or(BAD)?;
        let (kind, offset, address) = (u32_at(elf, ph).ok_or(BAD)?, u64_at(elf, ph + 8).ok_or(BAD)?, u64_at(elf, ph + 16).ok_or(BAD)?);
        let (in_file, in_memory) = (u64_at(elf, ph + 32).ok_or(BAD)?, u64_at(elf, ph + 40).ok_or(BAD)?);
        let bytes = elf.get(offset as usize..(offset as usize).checked_add(in_file as usize).ok_or(BAD)?);
        match kind {
            1 if in_memory > 0 => {
                let bytes = bytes.ok_or(BAD)?;
                let at = base.checked_add(address).ok_or(BAD)?;
                if in_file > in_memory || !in_user(at, in_memory) || at + in_memory > STACK_LIMIT {
                    return Err("program wants memory outside the user area");
                }
                space.copy_in(at, bytes, (in_memory - in_file) as usize).ok_or("not enough memory for this program")?;
                if offset <= phoff as u64 && phoff as u64 + (count * 56) as u64 <= offset + in_file {
                    image.headers = at + (phoff as u64 - offset);
                }
                image.end = image.end.max(at + in_memory);
            }
            3 => {
                let name = bytes.ok_or(BAD)?;
                image.interpreter = Some(String::from_utf8_lossy(name).trim_end_matches('\0').into());
            }
            _ => {}
        }
    }
    if !in_user(image.entry, 1) {
        return Err("bad entry point");
    }
    Ok(image)
}

// แยกบรรทัดคำสั่งเป็นคำ ("..." และ '...' = คำเดียว)
fn split_words(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quote, mut any) = (Vec::new(), String::new(), None, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match quote {
            // \ = เอาตัวถัดไปตามตัวอักษร (ใน '...' ไม่มีความหมายพิเศษ, ใน "..." เฉพาะหน้า " และ \)
            None if c == '\\' => {
                word.extend(chars.next());
                any = true;
            }
            Some('"') if c == '\\' => match chars.next() {
                Some(next @ ('"' | '\\')) => word.push(next),
                next => {
                    word.push(c);
                    word.extend(next);
                }
            },
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => (quote, any) = (Some(c), true),
            None if c.is_whitespace() => {
                if any || !word.is_empty() {
                    words.push(core::mem::take(&mut word));
                }
                any = false;
            }
            None => word.push(c),
        }
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    words
}

struct Program {
    space: AddressSpace,
    start: u64,
    stack: u64,
    brk: u64,
    maps: BTreeMap<u64, u64>,
}

// สร้างหน่วยความจำของโปรแกรมพร้อม stack ที่มี argv, ตัวแปรแวดล้อม และ auxv
fn build(elf: &[u8], exe: &str, argv: &[String], envp: &[String]) -> Result<Program, String> {
    let mut space = AddressSpace::new();
    if !is_linux(elf) {
        return Err(String::from("not a Linux program"));
    }
    let program = place(&mut space, elf, USER_BASE)?;
    let mut maps = BTreeMap::new();
    let (mut start, mut interpreter_base) = (program.entry, 0);
    if let Some(name) = &program.interpreter {
        // ที่มาตรฐานก่อน (/lib/...) ไม่มีก็ดูข้าง ๆ ตัวโปรแกรม: ชุดจาก App Store พกตัวโหลดมาเอง จึงติดตั้งได้โดยไม่ใช้ sudo
        let beside = fs::join(fs::parent(exe), fs::base_name(name));
        let data = fs::read_any(&fs::resolve("", name)).or_else(|_| fs::read_any(&beside)).map_err(|_| format!("this program needs {} (the Linux library loader), which is not installed", name))?;
        let loader = place(&mut space, &data, MAP_BASE)?;
        maps.insert(MAP_BASE, page_up(loader.end));
        (start, interpreter_base) = (loader.entry, loader.base);
    }

    // stack: ข้อความอยู่บนสุด แล้วตามด้วยตาราง pointer ที่ชี้ไปหามัน
    space.copy_in(STACK_BOTTOM, &[], (LINUX_STACK * PAGE) as usize).ok_or("not enough memory")?;
    let mut top = USER_BASE + USER_SIZE - 16;
    let mut put = |space: &mut AddressSpace, bytes: &[u8]| -> Option<u64> {
        top -= bytes.len() as u64;
        if top < STACK_BOTTOM + 64 * PAGE {
            return None;
        }
        space.copy_in(top, bytes, 0)?;
        Some(top)
    };
    const LONG: &str = "command line is too long";
    let mut text = |space: &mut AddressSpace, s: &str| put(space, &[s.as_bytes(), b"\0"].concat()).ok_or(LONG);
    let argv = argv.iter().map(|w| text(&mut space, w)).collect::<Result<Vec<_>, _>>()?;
    let envp = envp.iter().map(|w| text(&mut space, w)).collect::<Result<Vec<_>, _>>()?;
    let exe_text = text(&mut space, &format!("/{}", exe))?;
    let platform = text(&mut space, "x86_64")?;
    let mut random = [0u8; 16];
    crate::random::fill(&mut random);
    let random = put(&mut space, &random).ok_or(LONG)?;
    let cred = tasks::cred();
    let auxv: [(u64, u64); 16] = [
        (3, program.headers),
        (4, 56),
        (5, program.count),
        (6, PAGE),
        (7, interpreter_base),
        (8, 0),
        (9, program.entry),
        (11, cred.uid as u64),
        (12, cred.uid as u64),
        (13, cred.gid as u64),
        (14, cred.gid as u64),
        (15, platform),
        (17, TIMER_HZ),
        (25, random),
        (31, exe_text),
        (0, 0),
    ];
    let mut table: Vec<u64> = alloc::vec![argv.len() as u64];
    table.extend(&argv);
    table.push(0);
    table.extend(&envp);
    table.push(0);
    table.extend(auxv.iter().flat_map(|&(k, v)| [k, v]));
    let stack = (random - table.len() as u64 * 8) & !15; // ABI: ตอนเริ่ม rsp ต้องหาร 16 ลงตัว
    let bytes: Vec<u8> = table.iter().flat_map(|v| v.to_le_bytes()).collect();
    if stack < STACK_BOTTOM + 32 * PAGE {
        return Err(LONG.into());
    }
    space.copy_in(stack, &bytes, 0).ok_or("not enough memory")?;
    space.mark_linux();
    Ok(Program { space, start, stack, brk: page_up(program.end), maps })
}

// โปรแกรมแรกที่ terminal เปิด: เตรียมทุกอย่างแล้วคืน (address space, จุดเริ่ม, rsp) ให้ process.rs พาเข้า ring 3
pub fn prepare(elf: &[u8], path: &str, cwd: &str, line: &str) -> Result<(AddressSpace, u64, u64), String> {
    let mut words = split_words(line);
    if words.is_empty() {
        words.push(String::from("program"));
    }
    let exe = fs::resolve(cwd, path);
    let user = crate::users::by_uid(tasks::cred().uid);
    let (user_name, home) = user.map_or((String::from("root"), String::from("root")), |u| (u.name, u.home));
    let (vars, folders) = crate::apps::environment();
    let mut environment = alloc::vec![
        format!("PATH=/bin:/usr/bin:/sbin:/usr/sbin{}", folders.iter().map(|f| format!(":{}", f)).collect::<String>()),
        format!("HOME=/{}", home),
        format!("USER={}", user_name),
        format!("LOGNAME={}", user_name),
        format!("PWD=/{}", cwd),
        String::from("TERM=linux"),
        String::from("LANG=C.UTF-8"),
        String::from("SHELL=/bin/sh"),
    ];
    environment.extend(vars);
    let program = build(elf, &exe, &words, &environment)?;
    let terminal = || Some(Fd { object: Object::Terminal, cloexec: false, flags: 2 });
    let pid = tasks::current_id();
    process::set_vt(pid);
    TERMINALS.lock().push(Terminal { id: pid, foreground: pid, settings: default_settings() });
    STATES.lock().push(State {
        pid,
        parent: 0,
        group: pid,
        terminal: pid,
        cwd: String::from(cwd),
        exe,
        brk_start: program.brk,
        brk: program.brk,
        maps: program.maps,
        fds: alloc::vec![terminal(), terminal(), terminal()],
        umask: 0o022,
        actions: alloc::vec![Action::default(); 65],
        threads: alloc::vec![Thread { id: pid, blocked: 0, pending: 0, before_suspend: None }],
        pending: 0,
        killed: None,
        alarm: (0, 0),
        ended: None,
    });
    Ok((program.space, program.start, program.stack))
}

// ---------- ช่วยอ่าน/เขียนหน่วยความจำของโปรแกรม ----------

// ข้อความแบบ C (จบด้วย \0) อ่านทีละหน้า ไม่แตะหน้าที่เกินจำเป็น
fn text_at(address: u64) -> Result<String, i64> {
    let mut out = Vec::new();
    let mut at = address;
    while out.len() < 4096 {
        let n = PAGE - at % PAGE;
        let part = user_slice(at, n).ok_or(-EFAULT)?;
        match part.iter().position(|&b| b == 0) {
            Some(end) => {
                out.extend_from_slice(&part[..end]);
                return String::from_utf8(out).map_err(|_| -EINVAL);
            }
            None => out.extend_from_slice(part),
        }
        at += n;
    }
    Err(-36) // ENAMETOOLONG
}

fn put(address: u64, bytes: &[u8]) -> i64 {
    match user_slice(address, bytes.len() as u64) {
        Some(out) => {
            out.copy_from_slice(bytes);
            0
        }
        None => -EFAULT,
    }
}

fn words(values: &[u64]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

const AT_FDCWD: i32 = -100;

// path ตามกติกา ...at(): เริ่มที่ / = จากราก ไม่งั้นนับจากโฟลเดอร์ของ fd หรือโฟลเดอร์ปัจจุบัน
fn path_at(folder: u64, address: u64) -> Result<String, i64> {
    let name = text_at(address)?;
    if name.is_empty() {
        return Err(-ENOENT);
    }
    if !name.starts_with('/') && folder as i32 != AT_FDCWD {
        return match object(folder as u32 as u64) {
            Some(Object::Folder { path, .. }) => Ok(fs::resolve(&path, &name)),
            Some(_) => Err(-ENOTDIR),
            None => Err(-EBADF),
        };
    }
    Ok(fs::resolve(&state(|s| s.cwd.clone()), &name))
}

const HERE: u64 = AT_FDCWD as u32 as u64;

fn simple(result: Result<(), FsError>) -> i64 {
    result.map_or_else(errno, |_| 0)
}

// ---------- ไฟล์ ----------

// ไฟล์พิเศษที่ไม่มีอยู่จริงบนดิสก์
fn special(path: &str) -> Option<Object> {
    Some(match path {
        "dev/null" => Object::Null,
        "dev/zero" => Object::Zero,
        "dev/random" | "dev/urandom" => Object::Random,
        "dev/tty" | "dev/stdin" | "dev/stdout" | "dev/stderr" => Object::Terminal,
        _ => return None,
    })
}

// โฟลเดอร์ที่ไม่มีอยู่จริงบนดิสก์: ชื่อของข้างใน
fn special_folder(path: &str) -> Option<&'static [&'static str]> {
    match path {
        "dev" => Some(&["null", "random", "tty", "urandom", "zero"]),
        "proc" => Some(&["cpuinfo", "loadavg", "meminfo", "mounts", "uptime", "version"]),
        _ => None,
    }
}

// ไฟล์ใน /proc ที่สร้างขึ้นตอนถูกอ่าน
fn proc_file(path: &str) -> Option<String> {
    if !path.starts_with("proc/") && !path.starts_with("etc/") {
        return None; // ไฟล์ทั่วไปมาทางนี้ทุกครั้งที่ถูก stat/open: ต้องออกให้เร็วที่สุด
    }
    let memory = crate::heap::stats();
    Some(match path {
        "proc/meminfo" => format!("MemTotal: {:>10} kB\nMemFree:  {:>10} kB\nMemAvailable: {:>6} kB\nBuffers: 0 kB\nCached: 0 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n", memory.size / 1024, crate::heap::free_bytes() / 1024, crate::heap::free_bytes() / 1024),
        "proc/uptime" => format!("{}.{:02} 0.00\n", ticks() / TIMER_HZ, ticks() % TIMER_HZ),
        "proc/version" => String::from("Linux version 5.15.0 (My Rust OS, Linux programs layer)\n"),
        "proc/cpuinfo" => (0..tasks::cores()).map(|i| format!("processor\t: {}\nmodel name\t: x86_64\n\n", i)).collect(),
        "proc/loadavg" => String::from("0.00 0.00 0.00 1/1 1\n"),
        "proc/mounts" | "proc/self/mounts" => String::from("/dev/root / ext4 rw,relatime 0 0\n"),
        // การตั้งค่าเน็ตที่ไลบรารี C อ่านเอง (มีไฟล์จริงบนดิสก์ = ใช้ไฟล์นั้น)
        "etc/resolv.conf" if !FS.lock().exists(path) => format!("nameserver {}\n", crate::net::dns_server()?),
        "etc/hosts" if !FS.lock().exists(path) => String::from("127.0.0.1\tlocalhost myos\n"),
        "proc/self/cmdline" => state(|s| format!("{}\0", s.exe)),
        _ => return None,
    })
}

fn open(folder: u64, name: u64, flags: u64, mode: u64) -> i64 {
    let path = match path_at(folder, name) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let path = if flags & 0x43 == 0 { command_file(&path).unwrap_or(path) } else { path };
    if let Some(object) = special(&path) {
        return add_fd(object, flags, 0);
    }
    let access = flags & 3;
    let (readable, writable) = (access != 1, access == 1 || access == 2);
    let (create, only_new, truncate) = (flags & 0x40 != 0, flags & 0x80 != 0, flags & 0x200 != 0);
    let (is_dir, exists) = {
        let fs = FS.lock();
        if flags & 0x20000 != 0 && fs.lstat(&path).is_ok_and(|e| e.link.is_some()) {
            return errno(FsError::Loop); // O_NOFOLLOW
        }
        if create && only_new && fs.exists(&path) {
            return -EEXIST;
        }
        (path.is_empty() || special_folder(&path).is_some() || fs.is_dir(&path), fs.exists(&fs.real(&path, true)))
    };
    if is_dir {
        if writable || create {
            return -EISDIR;
        }
        let allowed = if special_folder(&path).is_some() { Ok(()) } else { FS.lock().check(&path, fs::R) };
        if let Err(e) = allowed {
            return errno(e);
        }
        return add_fd(Object::Folder { path, at: Arc::default() }, flags, 0);
    }
    if flags & 0x10000 != 0 {
        return if exists { -ENOTDIR } else { -ENOENT }; // O_DIRECTORY
    }
    let mut text = None;
    if let Some(t) = proc_file(&path) {
        text = Some(t);
    } else if !exists {
        if !create {
            return -ENOENT;
        }
        if let Err(e) = fs::write_any(&path, &[]) {
            return errno(e);
        }
        let mode = mode as u16 & 0o777 & !state(|s| s.umask);
        let _ = FS.lock().chmod(&path, mode); // บน FAT ไม่มีสิทธิ์ไฟล์: ไม่เป็นไร
    } else {
        if writable {
            if let Err(e) = FS.lock().check(&path, fs::W) {
                return errno(e);
            }
        }
        if truncate && writable {
            if let Err(e) = fs::write_any(&path, &[]) {
                return errno(e);
            }
        }
        if readable {
            if let Err(e) = FS.lock().check(&path, fs::R) {
                return errno(e);
            }
        }
    }
    let handle = match text {
        Some(text) => fs::Handle::text(text.into_bytes()),
        None => match fs::open_handle(&path) {
            Ok(h) => h,
            Err(e) => return errno(e),
        },
    };
    let file = File { path, handle: Arc::new(handle), pos: 0, readable, writable, append: flags & 0x400 != 0 };
    add_fd(Object::File(Arc::new(SpinLock::new(file))), flags, 0)
}

fn stopped() -> ! {
    tasks::end(Exit::Stopped, Some(String::from("stopped")))
}

// at = None: อ่านต่อจากตำแหน่งปัจจุบัน, Some = อ่านที่ตำแหน่งนั้นโดยไม่ขยับ (pread)
fn read(fd: u64, address: u64, length: u64, at: Option<u64>) -> i64 {
    let Some(object) = object(fd) else { return -EBADF };
    let length = length.min(16 << 20); // อ่านได้น้อยกว่าที่ขอเป็นเรื่องปกติของ Unix
    let Some(out) = user_slice(address, length) else { return -EFAULT };
    if out.is_empty() {
        return 0;
    }
    let nonblocking = state(|s| s.fds.get(fd as usize).and_then(|f| f.as_ref()).is_some_and(|f| f.flags & 0x800 != 0));
    match object {
        Object::Socket(s) => match socket::receive_bytes(fd, &s, out.len(), 0) {
            Ok((data, n, _)) => {
                out[..data.len()].copy_from_slice(&data);
                n
            }
            Err(e) => e,
        },
        Object::Event(e) => match socket::event_read(fd, &e) {
            _ if out.len() < 8 => -EINVAL,
            Ok(v) => {
                out[..8].copy_from_slice(&v.to_le_bytes());
                8
            }
            Err(e) => e,
        },
        Object::Epoll(_) => -EINVAL,
        Object::Terminal => {
            let id = state(|s| s.terminal);
            loop {
                let seen = tasks::event_count();
                let flags = line_flags();
                let got = if flags & 2 != 0 { process::try_line(id, out, flags & 8 != 0) } else { process::try_keys(id, out) };
                if let Some(n) = got {
                    return n;
                }
                if nonblocking {
                    return -EAGAIN;
                }
                if let Err(e) = wait(seen, u64::MAX) {
                    return e;
                }
            }
        }
        Object::File(file) => {
            let mut f = file.lock();
            if !f.readable {
                return -EBADF;
            }
            if let Some(at) = at {
                // pread: ไม่ใช้ตำแหน่งร่วม หลาย thread อ่านพร้อมกันได้
                let handle = f.handle.clone();
                drop(f);
                return handle.read(at as usize, out).map_or_else(errno, |n| n as i64);
            }
            match f.handle.read(f.pos, out) {
                Ok(n) => {
                    f.pos += n;
                    n as i64
                }
                Err(e) => errno(e),
            }
        }
        Object::Folder { .. } => -EISDIR,
        Object::Null => 0,
        Object::Zero => {
            out.fill(0);
            out.len() as i64
        }
        Object::Random => {
            crate::random::fill(out);
            out.len() as i64
        }
        Object::PipeRead(pipe) | Object::Pair { input: pipe, .. } => loop {
            let seen = tasks::event_count();
            {
                let mut p = pipe.lock();
                if !p.data.is_empty() {
                    let n = p.data.len().min(out.len());
                    for (o, b) in out.iter_mut().zip(p.data.drain(..n)) {
                        *o = b;
                    }
                    drop(p);
                    tasks::notify_event(); // มีที่ว่างให้คนเขียนแล้ว
                    return n as i64;
                }
            }
            sweep();
            if !writer_open(&pipe) {
                return 0; // ไม่มีใครเขียนแล้ว = จบ
            }
            if nonblocking {
                return -EAGAIN; // O_NONBLOCK
            }
            if let Err(e) = wait(seen, u64::MAX) {
                return e;
            }
        },
        Object::PipeWrite(..) => -EBADF,
    }
}

// ยังมี fd ฝั่งเขียน/อ่านของท่อนี้เปิดอยู่ไหม (ทุกโปรแกรม)
fn writer_open(pipe: &Arc<SpinLock<Pipe>>) -> bool {
    STATES.lock().iter().flat_map(|s| s.fds.iter().flatten()).any(|f| matches!(&f.object, Object::PipeWrite(p) | Object::Pair { output: p, .. } if Arc::ptr_eq(p, pipe)))
}

fn reader_open(pipe: &Arc<SpinLock<Pipe>>) -> bool {
    STATES.lock().iter().flat_map(|s| s.fds.iter().flatten()).any(|f| matches!(&f.object, Object::PipeRead(p) | Object::Pair { input: p, .. } if Arc::ptr_eq(p, pipe)))
}

fn write(fd: u64, address: u64, length: u64, at: Option<u64>) -> i64 {
    let Some(object) = object(fd) else { return -EBADF };
    let Some(bytes) = user_slice(address, length.min(16 << 20)) else { return -EFAULT };
    match object {
        Object::Terminal => {
            print(bytes);
            bytes.len() as i64
        }
        Object::File(file) => {
            let mut f = file.lock();
            if !f.writable {
                return -EBADF;
            }
            let from = if f.append { None } else { Some(at.map_or(f.pos, |a| a as usize)) };
            if at.is_some() {
                let handle = f.handle.clone();
                drop(f);
                return handle.write(from, bytes).map_or_else(errno, |(n, _)| n as i64);
            }
            match f.handle.write(from, bytes) {
                Ok((n, end)) => {
                    f.pos = end;
                    n as i64
                }
                Err(e) => errno(e),
            }
        }
        Object::Null | Object::Zero | Object::Random => bytes.len() as i64,
        Object::Socket(s) => {
            let data = bytes[..bytes.len().min(1 << 20)].to_vec();
            socket::send_bytes(fd, &s, &data, 0, None)
        }
        Object::Event(e) => {
            let Some(v) = u64_at(bytes, 0) else { return -EINVAL };
            {
                let mut e = e.lock();
                e.0 = e.0.saturating_add(v).min(u64::MAX - 1);
            }
            tasks::notify_event();
            8
        }
        Object::Epoll(_) => -EINVAL,
        Object::PipeWrite(pipe) | Object::Pair { output: pipe, .. } => {
            let nonblocking = state(|s| s.fds.get(fd as usize).and_then(|f| f.as_ref()).is_some_and(|f| f.flags & 0x800 != 0));
            let mut sent = 0;
            loop {
                let seen = tasks::event_count();
                sweep();
                if !reader_open(&pipe) {
                    kill(tasks::current_process() as i32, 13); // SIGPIPE: ไม่มีใครฟังแล้ว ("yes | head" จบได้เพราะตัวนี้)
                    return -EPIPE;
                }
                {
                    let mut p = pipe.lock();
                    let n = 65536usize.saturating_sub(p.data.len()).min(bytes.len() - sent);
                    p.data.extend(&bytes[sent..sent + n]);
                    sent += n;
                }
                tasks::notify_event();
                if sent == bytes.len() || nonblocking && sent > 0 {
                    return sent as i64;
                }
                if nonblocking {
                    return -EAGAIN;
                }
                if let Err(e) = wait(seen, u64::MAX) {
                    return if sent > 0 { sent as i64 } else { e };
                }
            }
        }
        Object::Folder { .. } | Object::PipeRead(..) => -EBADF,
    }
}

fn print(bytes: &[u8]) {
    process::print(state(|s| s.terminal), bytes);
}

// readv/writev: ตารางของ (ที่อยู่, ความยาว) หลายก้อนในคำสั่งเดียว
fn vector(fd: u64, table: u64, count: u64, one: fn(u64, u64, u64, Option<u64>) -> i64) -> i64 {
    if count > 1024 {
        return -EINVAL;
    }
    let Some(raw) = user_slice(table, count * 16) else { return -EFAULT };
    let raw = raw.to_vec();
    let mut total = 0;
    for part in raw.chunks_exact(16) {
        let (address, length) = (u64_at(part, 0).unwrap_or(0), u64_at(part, 8).unwrap_or(0));
        if length == 0 {
            continue;
        }
        let n = one(fd, address, length, None);
        if n < 0 {
            return if total > 0 { total } else { n };
        }
        total += n;
        if (n as u64) < length {
            break;
        }
    }
    total
}

fn seek(fd: u64, offset: i64, whence: u64) -> i64 {
    match object(fd) {
        Some(Object::File(file)) => {
            let mut f = file.lock();
            let base = match whence {
                0 => 0,
                1 => f.pos as i64,
                2 => f.handle.len() as i64,
                _ => return -EINVAL,
            };
            match base.checked_add(offset).filter(|&n| n >= 0) {
                Some(new) => {
                    f.pos = new as usize;
                    new
                }
                None => -EINVAL,
            }
        }
        Some(Object::Folder { at, .. }) if whence == 0 => {
            at.lock().at = offset.max(0) as usize;
            offset.max(0)
        }
        Some(Object::Null | Object::Zero) => 0,
        Some(_) => -ESPIPE,
        None => -EBADF,
    }
}

// ---------- ข้อมูลไฟล์ (stat) ----------

struct Stat {
    mode: u32,
    size: u64,
    uid: u32,
    gid: u32,
    inode: u64,
    links: u32,
    room: u64,
    times: [u32; 3], // atime, mtime, ctime
}

// เลขประจำไฟล์ของสิ่งที่ไม่ได้อยู่ในระบบไฟล์ (/dev, /proc, ดิสก์ FAT): คำนวณจากชื่อ (ชื่อเดียวกันได้เลขเดิมเสมอ)
fn inode(path: &str) -> u64 {
    path.bytes().fold(0xcbf2_9ce4_8422_2325, |h: u64, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)) >> 16 | 1
}

// follow = เจอทางลัด (symlink) ให้ดูของที่ปลายทาง ไม่ใช่ตัวทางลัด
fn stat_path(path: &str, follow: bool) -> Result<Stat, i64> {
    if let Some(real) = command_file(path) {
        return stat_path(&real, follow);
    }
    let now = crate::tls::unix_now() as u32;
    let other = |mode, size| Ok(Stat { mode, size, uid: 0, gid: 0, inode: inode(path), links: 1, room: size, times: [now; 3] });
    if special(path).is_some() {
        return other(0o020666, 0);
    }
    if let Some(text) = proc_file(path) {
        return other(0o100444, text.len() as u64);
    }
    if special_folder(path).is_some() {
        return other(0o040755, 4096);
    }
    let e = if follow { FS.lock().stat(path) } else { FS.lock().lstat(path) }.map_err(errno)?;
    Ok(stat_of(path, &e))
}

fn stat_of(path: &str, e: &fs::Entry) -> Stat {
    let (kind, size) = match &e.link {
        Some(target) => (0o120000, target.len() as u64),
        None if e.is_dir => (0o040000, 4096),
        None => (0o100000, e.size as u64),
    };
    let inode = if e.id == 0 { inode(path) } else { e.id };
    Stat { mode: kind | e.meta.mode as u32, size, uid: e.meta.uid, gid: e.meta.gid, inode, links: e.links, room: e.room, times: [e.atime, e.mtime, e.ctime] }
}

fn stat_fd(fd: u64) -> Result<Stat, i64> {
    let own = |mode, size, path: &str| Stat { mode, size, uid: tasks::cred().uid, gid: tasks::cred().gid, inode: inode(path), links: 1, room: size, times: [crate::tls::unix_now() as u32; 3] };
    Ok(match object(fd).ok_or(-EBADF)? {
        Object::File(file) => {
            let (path, handle) = {
                let f = file.lock();
                (f.path.clone(), f.handle.clone())
            };
            let size = handle.len() as u64;
            if let Some(e) = handle.stat() {
                return Ok(stat_of(&path, &e)); // แม้ชื่อเปลี่ยนหรือถูกลบไปแล้ว
            }
            let mut s = Some(&path).filter(|p| !p.is_empty()).and_then(|p| stat_path(p, true).ok()).unwrap_or(Stat { links: 0, ..own(0o100600, size, "deleted") });
            s.size = size;
            s
        }
        Object::Folder { path, .. } => stat_path(&path, true)?,
        Object::Terminal => own(0o020620, 0, "dev/tty"),
        Object::Null | Object::Zero | Object::Random => own(0o020666, 0, "dev/null"),
        Object::PipeRead(..) | Object::PipeWrite(..) => own(0o010600, 0, "pipe"),
        Object::Socket(_) | Object::Pair { .. } => own(0o140777, 0, "socket"),
        Object::Event(_) | Object::Epoll(_) => own(0o600, 0, "anon"),
    })
}

fn put_stat(address: u64, s: Result<Stat, i64>) -> i64 {
    let s = match s {
        Ok(s) => s,
        Err(e) => return e,
    };
    let mut b = [0u8; 144];
    let mut set = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    set(0, &1u64.to_le_bytes());
    set(8, &s.inode.to_le_bytes());
    set(16, &(s.links as u64).to_le_bytes());
    set(24, &s.mode.to_le_bytes());
    set(28, &s.uid.to_le_bytes());
    set(32, &s.gid.to_le_bytes());
    set(48, &s.size.to_le_bytes());
    set(56, &4096u64.to_le_bytes());
    set(64, &s.room.div_ceil(512).to_le_bytes());
    for (i, t) in s.times.iter().enumerate() {
        set(72 + i * 16, &(*t as u64).to_le_bytes());
    }
    put(address, &b)
}

fn put_statx(address: u64, s: Result<Stat, i64>) -> i64 {
    let s = match s {
        Ok(s) => s,
        Err(e) => return e,
    };
    let mut b = [0u8; 256];
    let mut set = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    set(0, &0x7FFu32.to_le_bytes()); // มีข้อมูลพื้นฐานครบ
    set(4, &4096u32.to_le_bytes());
    set(16, &s.links.to_le_bytes());
    set(20, &s.uid.to_le_bytes());
    set(24, &s.gid.to_le_bytes());
    set(28, &(s.mode as u16).to_le_bytes());
    set(32, &s.inode.to_le_bytes());
    set(40, &s.size.to_le_bytes());
    set(48, &s.room.div_ceil(512).to_le_bytes());
    let [a, m, c] = s.times;
    for (at, t) in [(64, a), (80, c), (96, c), (112, m)] {
        set(at, &(t as u64).to_le_bytes());
    }
    put(address, &b)
}

// newfstatat/statx: ชื่อว่าง + AT_EMPTY_PATH = ถามที่ fd เลย
fn stat_at(folder: u64, name: u64, flags: u64) -> Result<Stat, i64> {
    if flags & 0x1000 != 0 && text_at(name).is_ok_and(|t| t.is_empty()) {
        return if folder as i32 == AT_FDCWD { stat_path(&state(|s| s.cwd.clone()), true) } else { stat_fd(folder as u32 as u64) };
    }
    stat_path(&path_at(folder, name)?, flags & 0x100 == 0) // AT_SYMLINK_NOFOLLOW
}

fn list_folder(fd: u64, address: u64, room: u64) -> i64 {
    let Some(Object::Folder { path, at }) = object(fd) else { return -ENOTDIR };
    let mut list = at.lock();
    if list.at == 0 {
        let mut names = alloc::vec![(String::from("."), 4, 0), (String::from(".."), 4, 0)];
        names.extend(special_folder(&path).unwrap_or(&[]).iter().map(|n| (String::from(*n), if path == "dev" { 2 } else { 8 }, 0)));
        names.extend(FS.lock().list_dir(&path).into_iter().map(|e| (e.name, if e.link.is_some() { 10 } else if e.is_dir { 4 } else { 8 }, e.id)));
        list.names = names;
    }
    let mut out = Vec::new();
    let mut i = list.at;
    while let Some((name, kind, id)) = list.names.get(i) {
        let size = (19 + name.len() + 1).div_ceil(8) * 8;
        if out.len() + size > room as usize {
            if out.is_empty() {
                return -EINVAL; // buffer เล็กกว่าหนึ่งรายการ
            }
            break;
        }
        let start = out.len();
        out.extend(if *id == 0 { inode(&fs::join(&path, name)) } else { *id }.to_le_bytes());
        out.extend((i as u64 + 1).to_le_bytes());
        out.extend((size as u16).to_le_bytes());
        out.push(*kind);
        out.extend(name.as_bytes());
        out.resize(start + size, 0);
        i += 1;
    }
    match put(address, &out) {
        0 => {
            list.at = i;
            out.len() as i64
        }
        e => e,
    }
}

fn access(folder: u64, name: u64, mode: u64) -> i64 {
    let path = match path_at(folder, name) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if path.is_empty() || special_folder(&path).is_some() || special(&path).is_some() || proc_file(&path).is_some() {
        return 0;
    }
    let path = command_file(&path).unwrap_or(path);
    let fs = FS.lock();
    if let Err(e) = fs.stat(&path) {
        return errno(e);
    }
    if mode & 7 == 0 { 0 } else { simple(fs.check(&path, mode as u16 & 7)) }
}

fn control(fd: u64, request: u64, argument: u64) -> i64 {
    match (object(fd), request) {
        (None, _) => -EBADF,
        // FIONBIO: ไม่ต้องรอเวลาอ่าน/เขียน
        (Some(_), 0x5421) => match user_slice(argument, 4).and_then(|b| u32_at(b, 0)) {
            Some(on) => {
                state(|s| s.fds[fd as usize].as_mut().map(|f| f.flags = f.flags & !0x800 | if on != 0 { 0x800 } else { 0 }));
                0
            }
            None => -EFAULT,
        },
        // FIONREAD: มีรออ่านกี่ไบต์
        (Some(Object::Socket(s)), 0x541B) => put(argument, &(s.waiting_bytes() as u32).to_le_bytes()),
        (Some(Object::PipeRead(p) | Object::Pair { input: p, .. }), 0x541B) => {
            let n = p.lock().data.len() as u32;
            put(argument, &n.to_le_bytes())
        }
        // TCGETS: ถามว่าเป็น terminal ไหม (isatty) และตั้งค่าไว้อย่างไร
        (Some(Object::Terminal), 0x5401) => {
            let t = terminal(|t| t.settings);
            put(argument, &t)
        }
        // TCSETS: shell และ editor ปิด "รับทีละบรรทัด" เพื่อรับทุกแป้นเอง
        (Some(Object::Terminal), 0x5402..=0x5404) => match user_slice(argument, 36) {
            Some(b) => {
                let b: [u8; 36] = (&*b).try_into().unwrap_or([0; 36]);
                terminal(|t| t.settings = b);
                0
            }
            None => -EFAULT,
        },
        (Some(Object::Terminal), 0x540E) => 0, // ขอเป็นเจ้าของ terminal
        (Some(Object::Terminal), 0x540F) => {
            let group = terminal(|t| t.foreground);
            put(argument, &group.to_le_bytes())
        }
        (Some(Object::Terminal), 0x5410) => match user_slice(argument, 4).and_then(|b| u32_at(b, 0)) {
            Some(group) => {
                terminal(|t| t.foreground = group);
                0
            }
            None => -EFAULT,
        },
        (Some(Object::Terminal), 0x5429) => put(argument, &state(|s| s.terminal).to_le_bytes()),
        (Some(Object::Terminal), 0x5413) => {
            let (rows, columns) = process::size(state(|s| s.terminal));
            put(argument, &(rows as u64 | (columns as u64) << 16).to_le_bytes())
        }
        _ => -ENOTTY,
    }
}

fn file_control(fd: u64, command: u64, argument: u64) -> i64 {
    let Some(entry) = state(|s| s.fds.get(fd as usize).cloned().flatten()) else { return -EBADF };
    match command {
        0 | 1030 => {
            // F_DUPFD / F_DUPFD_CLOEXEC
            if argument as usize >= MAX_FDS {
                return -EINVAL;
            }
            add_fd(entry.object, entry.flags & !0x80000 | if command == 1030 { 0x80000 } else { 0 }, argument as usize)
        }
        1 => entry.cloexec as i64,
        2 => {
            state(|s| s.fds[fd as usize].as_mut().map(|f| f.cloexec = argument & 1 != 0));
            0
        }
        3 => (entry.flags & 0o4003 | entry.flags & 0x400) as i64,
        4 => {
            state(|s| s.fds[fd as usize].as_mut().map(|f| f.flags = f.flags & 3 | argument & !3));
            0
        }
        5 | 6 | 7 => 0, // ล็อกไฟล์: ไม่มีใครแย่ง
        _ => -EINVAL,
    }
}

fn duplicate(old: u64, new: u64, flags: u64) -> i64 {
    if new as usize >= MAX_FDS {
        return -EBADF;
    }
    let Some(object) = object(old) else { return -EBADF };
    if old == new {
        return new as i64;
    }
    let entry = Fd { object, cloexec: flags & 0x80000 != 0, flags: 2 };
    let before = state(|s| {
        if s.fds.len() <= new as usize {
            s.fds.resize_with(new as usize + 1, || None);
        }
        s.fds[new as usize].replace(entry)
    });
    if let Some(f) = before {
        close_object(f.object);
    }
    new as i64
}

fn make_pipe(address: u64, flags: u64) -> i64 {
    let pipe = Arc::new(SpinLock::new(Pipe { data: Default::default() }));
    let r = add_fd(Object::PipeRead(pipe.clone()), flags & 0x80800, 0);
    let w = add_fd(Object::PipeWrite(pipe), flags & 0x80800 | 1, 0);
    if r < 0 || w < 0 {
        return -EMFILE;
    }
    put(address, &[(r as u32).to_le_bytes(), (w as u32).to_le_bytes()].concat())
}

fn terminal_ready() -> bool {
    let id = state(|s| s.terminal);
    if line_flags() & 2 != 0 { process::has_line(id) } else { process::has_key(id) }
}

// ---------- หน่วยความจำ ----------

fn with_memory<R>(f: impl FnOnce(&mut AddressSpace) -> R) -> Option<R> {
    let space = tasks::current_space()?;
    let mut memory = space.memory.lock();
    let result = f(&mut memory);
    space.pages.store(memory.page_count(), core::sync::atomic::Ordering::Relaxed);
    Some(result)
}

// ขอหน้าให้ครบช่วง ได้ไม่ครบ = คืนที่เพิ่งขอไปทั้งหมด
fn back(start: u64, end: u64) -> bool {
    with_memory(|m| {
        let mut added: Vec<u64> = Vec::new();
        for page in (start..end).step_by(PAGE as usize) {
            let had = m.has(page);
            if m.page(page).is_none() {
                added.into_iter().for_each(|p| m.unmap(p, p + PAGE));
                return false;
            }
            if !had {
                added.push(page);
            }
        }
        true
    })
    .unwrap_or(false)
}

fn release(start: u64, end: u64) {
    with_memory(|m| m.unmap(start, end));
}

// ตัดช่วง [start, end) ออกจากรายการ (ช่วงเดิมอาจเหลือหัว/ท้าย)
fn cut(maps: &mut BTreeMap<u64, u64>, start: u64, end: u64) {
    let hit: Vec<(u64, u64)> = maps.range(..end).filter(|(_, &e)| e > start).map(|(&s, &e)| (s, e)).collect();
    for (s, e) in hit {
        maps.remove(&s);
        if s < start {
            maps.insert(s, start);
        }
        if e > end {
            maps.insert(end, e);
        }
    }
}

fn find_gap(maps: &BTreeMap<u64, u64>, length: u64) -> Option<u64> {
    let mut at = MAP_BASE;
    for (&s, &e) in maps.range(MAP_BASE..) {
        if s - at >= length {
            return Some(at);
        }
        at = at.max(e);
    }
    (at + length <= STACK_LIMIT - 16 * PAGE).then_some(at)
}

fn map(hint: u64, length: u64, protection: u64, flags: u64, fd: u64, offset: u64) -> i64 {
    if length == 0 || length > USER_SIZE || offset % PAGE != 0 {
        return -EINVAL;
    }
    let length = page_up(length);
    let (fixed, anonymous, shared) = (flags & 0x10 != 0, flags & 0x20 != 0, flags & 0x0F == 1);
    let contents = if anonymous {
        None
    } else {
        match object(fd) {
            Some(Object::File(_)) if shared && protection & 2 != 0 => return -ENODEV, // เขียนไฟล์ผ่านหน่วยความจำ: ยังไม่มี
            Some(Object::File(f)) => Some(f),
            Some(Object::Zero) => None,
            Some(_) => return -ENODEV,
            None => return -EBADF,
        }
    };
    let start = if fixed {
        if hint % PAGE != 0 || !in_user(hint, length) || hint + length > STACK_LIMIT {
            return -EINVAL;
        }
        release(hint, hint + length); // ทับของเดิม
        state(|s| cut(&mut s.maps, hint, hint + length));
        hint
    } else {
        // หาแล้วจองในจังหวะเดียว: thread อื่นอาจกำลังหาที่ว่างอยู่เหมือนกัน
        match state(|s| find_gap(&s.maps, length).inspect(|&at| { s.maps.insert(at, at + length); })) {
            Some(at) => at,
            None => return -ENOMEM,
        }
    };
    // PROT_NONE = จองที่อยู่ไว้เฉย ๆ ยังไม่ใช้ RAM (mprotect ทีหลังค่อยให้)
    if (protection != 0 || contents.is_some()) && !back(start, start + length) {
        state(|s| cut(&mut s.maps, start, start + length));
        return -ENOMEM;
    }
    state(|s| s.maps.insert(start, start + length));
    if let Some(file) = contents {
        let f = file.lock();
        let handle = f.handle.clone();
        drop(f);
        // ทีละ 1 MB: ไม่ต้องมีสำเนาของทั้งไฟล์
        let mut part = alloc::vec![0u8; (length as usize).min(1 << 20)];
        let mut done = 0;
        while done < length as usize {
            let want = part.len().min(length as usize - done);
            let n = match handle.read(offset as usize + done, &mut part[..want]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => return errno(e),
            };
            with_memory(|m| m.copy_in(start + done as u64, &part[..n], 0));
            done += n;
        }
    }
    start as i64
}

fn unmap(start: u64, length: u64) -> i64 {
    let length = page_up(length);
    if start % PAGE != 0 || length == 0 || !in_user(start, length) {
        return -EINVAL;
    }
    release(start, start + length);
    state(|s| cut(&mut s.maps, start, start + length));
    0
}

fn brk(address: u64) -> i64 {
    let (start, old) = state(|s| (s.brk_start, s.brk));
    if address < start || address > MAP_BASE {
        return old as i64;
    }
    if page_up(address) > page_up(old) {
        if !back(page_up(old), page_up(address)) {
            return old as i64;
        }
    } else {
        release(page_up(address), page_up(old));
    }
    state(|s| s.brk = address);
    address as i64
}

// ---------- เวลา ----------

fn clock(id: u64) -> Option<(u64, u64)> {
    let t = ticks();
    let part = t % TIMER_HZ * (1_000_000_000 / TIMER_HZ);
    match id {
        0 | 5 | 11 => {
            // เวลาจริง = เวลาตอนเปิดเครื่อง + uptime (คำนวณครั้งเดียว ไม่งั้นเวลากระโดดตอนนาฬิกาสองตัวไม่ตรงจังหวะ)
            static BOOT: SpinLock<u64> = SpinLock::new(0);
            let mut boot = BOOT.lock();
            if *boot == 0 {
                *boot = (crate::tls::unix_now() as u64).saturating_sub(t / TIMER_HZ);
            }
            Some((*boot + t / TIMER_HZ, part))
        }
        1..=4 | 6 | 7 => Some((t / TIMER_HZ, part)),
        _ => None,
    }
}

fn read_time(address: u64) -> Result<u64, i64> {
    let raw = user_slice(address, 16).ok_or(-EFAULT)?;
    let (s, n) = (u64_at(raw, 0).unwrap_or(0), u64_at(raw, 8).unwrap_or(0));
    if n >= 1_000_000_000 {
        return Err(-EINVAL);
    }
    Ok(s.saturating_mul(TIMER_HZ).saturating_add((n * TIMER_HZ).div_ceil(1_000_000_000)))
}

fn sleep(duration: u64) -> i64 {
    match read_time(duration) {
        Ok(t) => sleep_until(ticks().saturating_add(t).saturating_add(1)),
        Err(e) => e,
    }
}

fn sleep_until(until: u64) -> i64 {
    while ticks() < until {
        if let Err(e) = wait(tasks::event_count(), until) {
            return e;
        }
    }
    0
}

fn futex(address: u64, operation: u64, value: u64, timeout: u64, third: u64) -> i64 {
    if address % 4 != 0 || user_slice(address, 4).is_none() {
        return -EFAULT;
    }
    match operation & 0x7F {
        0 | 9 => {
            let until = match timeout {
                0 => u64::MAX,
                t => match read_time(t) {
                    Ok(d) if operation & 0x7F == 0 => ticks().saturating_add(d + 1),
                    Ok(d) => {
                        // แบบ bitset: เวลาเป็นจุดบนนาฬิกา ไม่ใช่ระยะ (บิต 256 = นาฬิกาเวลาจริง)
                        let now = clock(if operation & 256 != 0 { 0 } else { 1 }).map_or(0, |(s, n)| s * TIMER_HZ + n * TIMER_HZ / 1_000_000_000);
                        ticks().saturating_add(d.saturating_sub(now))
                    }
                    Err(e) => return e,
                },
            };
            loop {
                return match tasks::futex_wait(address, value as u32, until) {
                    tasks::FutexWait::Woken => 0,
                    tasks::FutexWait::Changed => -EAGAIN,
                    tasks::FutexWait::TimedOut => -ETIMEDOUT,
                    tasks::FutexWait::Signal if deliverable() == 0 => continue, // เป็นของ thread อื่น
                    tasks::FutexWait::Signal | tasks::FutexWait::Stopped => -EINTR,
                };
            }
        }
        1 | 10 => tasks::futex_wake(address, value as usize) as i64,
        3 | 4 => {
            // requeue: ปลุก value ตัว ที่เหลือย้ายไปรอที่อื่น เราปลุกไปเลยทั้งสองกลุ่ม (ตื่นเกินได้ ทุกคนเช็กเงื่อนไขซ้ำเอง)
            if operation & 0x7F == 4 && user_slice(address, 4).and_then(|b| u32_at(b, 0)) != Some(third as u32) {
                return -EAGAIN;
            }
            tasks::futex_wake(address, (value as usize).saturating_add(timeout as u32 as usize)) as i64
        }
        _ => -ENOSYS,
    }
}

// ---------- ตารางเลขของ Linux ----------

pub fn handle(number: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let path = |folder, name, work: &dyn Fn(&str) -> i64| path_at(folder, name).map_or_else(|e| e, |p| work(&p));
    if let Some(result) = socket::handle(number, a, b, c, d, e, f) {
        return result;
    }
    match number {
        0 => read(a, b, c, None),
        1 => write(a, b, c, None),
        2 => open(HERE, a, b, c),
        257 => open(a, b, c, d),
        85 => open(HERE, a, 0x241, b), // creat
        3 => match state(|s| s.fds.get_mut(a as usize).and_then(|f| f.take())) {
            Some(fd) => {
                socket::forget_fd(a);
                let result = close_object(fd.object); // socket: คนสุดท้ายที่ถืออยู่ = วางสาย
                crate::net::poll();
                tasks::notify_event();
                result
            }
            None => -EBADF,
        },
        4 | 6 => put_stat(b, path_at(HERE, a).and_then(|p| stat_path(&p, number == 4))), // stat, lstat
        5 => put_stat(b, stat_fd(a)),
        262 => put_stat(c, stat_at(a, b, d)),
        332 => put_statx(e, stat_at(a, b, c)),
        8 => seek(a, b as i64, c),
        9 => map(a, b, c, d, e, f),
        10 => {
            // mprotect: เรายังไม่แยกสิทธิ์อ่าน/เขียนต่อหน้า แต่หน้าที่จองไว้แบบ PROT_NONE ต้องได้ RAM ตอนนี้
            let length = page_up(b);
            if a % PAGE != 0 || !in_user(a, length) {
                -EINVAL
            } else if c == 0 || back(a, a + length) {
                0
            } else {
                -ENOMEM
            }
        }
        11 => unmap(a, b),
        12 => brk(a),
        13 => signal_action(a, b, c),
        14 => signal_mask(a, b, c),
        127 => put(a, &(state(|s| s.pending) | thread(|t| t.pending)).to_le_bytes()),
        // sigaltstack: เราใช้ stack ปกติเสมอ (ของเดิม = ไม่ได้ตั้งไว้)
        131 => if b == 0 { 0 } else { put(b, &words(&[0, 2, 0])) },
        34 | 130 => {
            // pause / rt_sigsuspend: หลับจนมี signal (130 เปลี่ยน mask ชั่วคราวให้ด้วย)
            if number == 130 {
                let Some(mask) = user_slice(a, 8).and_then(|b| u64_at(b, 0)) else { return -EFAULT };
                thread(|t| t.before_suspend = Some(core::mem::replace(&mut t.blocked, mask & !bit(SIGKILL))));
            }
            loop {
                if let Err(e) = wait(tasks::event_count(), u64::MAX) {
                    return e;
                }
            }
        }
        61 => wait4(a as i32, b, c, d),
        16 => control(a, b as u32 as u64, c),
        17 => read(a, b, c, Some(d)),
        18 => write(a, b, c, Some(d)),
        19 => vector(a, b, c, read),
        20 => vector(a, b, c, write),
        21 => access(HERE, a, b),
        269 | 439 => access(a, b, c),
        22 => make_pipe(a, 0),
        293 => make_pipe(a, b),
        24 => {
            tasks::yield_now();
            0
        }
        25 => -ENOMEM, // mremap: libc จองใหม่แล้วก๊อปเอง
        28 | 221 | 273 => 0, // madvise fadvise set_robust_list
        // xattr (ข้อมูลเสริมติดไฟล์): เรายังไม่เก็บ ตอบแบบระบบไฟล์ที่ไม่มี โปรแกรมจะข้ามไปเอง
        194..=196 => 0,
        188..=193 | 197..=199 => -95, // EOPNOTSUPP
        74 | 75 | 162 | 306 => {
            // fsync fdatasync sync syncfs: กลับมาเมื่อลงดิสก์แล้วจริง
            if let (74 | 75, Some(Object::File(file))) = (number, object(a)) {
                let e = flush(&file);
                if e < 0 {
                    return e;
                }
            }
            fs::sync();
            0
        }
        280 => set_times(a, b, c, d, 1_000_000_000),
        261 => set_times(a, b, c, 0, 1_000_000),
        235 => set_times(HERE, a, b, 0, 1_000_000),
        132 => {
            // utime(path, {atime, mtime}) เป็นวินาทีล้วน
            let times = if b == 0 { None } else { user_slice(b, 16).map(|t| (u64_at(t, 0).unwrap_or(0) as u32, u64_at(t, 8).unwrap_or(0) as u32)) };
            let now = crate::tls::unix_now() as u32;
            let (atime, mtime) = times.unwrap_or((now, now));
            path(HERE, a, &|p| simple(FS.lock().set_times(p, Some(atime), Some(mtime), true)))
        }
        32 => match state(|s| s.fds.get(a as usize).cloned().flatten()) {
            Some(fd) => add_fd(fd.object, fd.flags & !0x80000, 0),
            None => -EBADF,
        },
        33 => duplicate(a, b, 0),
        292 => if a == b { -EINVAL } else { duplicate(a, b, c) },
        35 => sleep(a),
        230 => {
            if b & 1 != 0 {
                // TIMER_ABSTIME: รอถึงจุดเวลานั้น
                let now = clock(a).map_or(0, |(s, n)| s * TIMER_HZ + n * TIMER_HZ / 1_000_000_000);
                return match read_time(c) {
                    Ok(t) => sleep_until(ticks().saturating_add(t.saturating_sub(now))),
                    Err(e) => e,
                };
            }
            sleep(c)
        }
        39 => tasks::current_process() as i64,
        186 => tasks::current_id() as i64, // gettid
        110 => state(|s| s.parent).max(1) as i64,
        60 => leave_thread((a as u32 & 0xFF) << 8),
        231 => leave((a as u32 & 0xFF) << 8),
        37 => (set_alarm(Some(((a as u32 as u64).saturating_mul(TIMER_HZ), 0))).0.div_ceil(TIMER_HZ)) as i64, // alarm (วินาที)
        36 | 38 => {
            // getitimer / setitimer แบบเวลาจริง: struct itimerval = ซ้ำทุก (วินาที, ไมโครวินาที), ครั้งแรกในอีก (วินาที, ไมโครวินาที)
            if a != 0 {
                return -EINVAL; // แบบนับเวลา CPU: ยังไม่มี
            }
            let new = if number == 36 || b == 0 {
                None
            } else {
                let Some(raw) = user_slice(b, 32) else { return -EFAULT };
                let v = |i: usize| u64_at(raw, i * 8).unwrap_or(0);
                let time = |s: u64, us: u64| s.saturating_mul(TIMER_HZ).saturating_add(us.saturating_mul(TIMER_HZ).div_ceil(1_000_000)).min(1 << 40);
                Some((time(v(2), v(3)), time(v(0), v(1))))
            };
            let (left, every) = set_alarm(new);
            let out = if number == 36 { b } else { c };
            let us = 1_000_000 / TIMER_HZ;
            if out == 0 { 0 } else { put(out, &words(&[every / TIMER_HZ, every % TIMER_HZ * us, left / TIMER_HZ, left % TIMER_HZ * us])) }
        }
        62 => kill(a as i32, b as u32),
        200 => kill_thread(a as u32, b as u32),
        234 => kill_thread(b as u32, c as u32),
        63 => {
            let mut out = [0u8; 390];
            for (i, text) in ["Linux", "myos", "5.15.0-myrustos", "#1 My Rust OS", "x86_64", "(none)"].iter().enumerate() {
                out[i * 65..i * 65 + text.len()].copy_from_slice(text.as_bytes());
            }
            put(a, &out)
        }
        72 => file_control(a, b, c),
        76 | 77 => {
            // truncate / ftruncate
            if b as usize > fs::MAX_FILE {
                return -EFBIG;
            }
            if number == 76 {
                return path(HERE, a, &|p| match FS.lock().check(p, fs::W).and_then(|_| fs::open_handle(p)) {
                    Ok(h) => simple(h.set_len(b as usize).and_then(|_| h.flush())),
                    Err(e) => errno(e),
                });
            }
            match object(a) {
                Some(Object::File(file)) => {
                    let f = file.lock();
                    if !f.writable {
                        return -EINVAL;
                    }
                    let handle = f.handle.clone();
                    drop(f);
                    simple(handle.set_len(b as usize))
                }
                Some(_) => -EINVAL,
                None => -EBADF,
            }
        }
        79 => {
            let text = state(|s| format!("/{}\0", s.cwd));
            if text.len() as u64 > b {
                return -ERANGE;
            }
            match put(a, text.as_bytes()) {
                0 => text.len() as i64,
                e => e,
            }
        }
        80 => path(HERE, a, &change_folder),
        81 => match object(a) {
            Some(Object::Folder { path, .. }) => change_folder(&path),
            Some(_) => -ENOTDIR,
            None => -EBADF,
        },
        82 => rename(HERE, a, HERE, b, 0),
        264 => rename(a, b, c, d, 0),
        316 => rename(a, b, c, d, e),
        83 => path(HERE, a, &|p| make_folder(p, b)),
        258 => path(a, b, &|p| make_folder(p, c)),
        84 => path(HERE, a, &|p| remove(p, true)),
        87 => path(HERE, a, &|p| remove(p, false)),
        263 => path(a, b, &|p| remove(p, c & 0x200 != 0)),
        86 => link(HERE, a, HERE, b),
        265 => link(a, b, c, d),
        88 => symlink(a, HERE, b),
        266 => symlink(a, b, c),
        89 => read_link(HERE, a, b, c),
        267 => read_link(a, b, c, d),
        90 => path(HERE, a, &|p| simple(FS.lock().chmod(p, b as u16 & 0o7777))),
        268 => path(a, b, &|p| simple(FS.lock().chmod(p, c as u16 & 0o7777))),
        91 => match object(a) {
            Some(Object::File(file)) => {
                let p = file.lock().path.clone();
                simple(FS.lock().chmod(&p, b as u16 & 0o7777))
            }
            Some(_) => 0,
            None => -EBADF,
        },
        92 => path(HERE, a, &|p| change_owner(p, b, c)),
        // lchown / AT_SYMLINK_NOFOLLOW: เจ้าของของตัวทางลัดไม่มีผลอะไร ข้ามไป
        94 | 260 if path_at(if number == 94 { HERE } else { a }, if number == 94 { a } else { b }).is_ok_and(|p| (number == 94 || e & 0x100 != 0) && FS.lock().read_link(&p).is_ok()) => 0,
        94 => path(HERE, a, &|p| change_owner(p, b, c)),
        260 => path(a, b, &|p| change_owner(p, c, d)),
        95 => state(|s| core::mem::replace(&mut s.umask, a as u16 & 0o777)) as i64,
        96 => {
            let (s, n) = clock(0).unwrap_or((0, 0));
            if a == 0 { 0 } else { put(a, &words(&[s, n / 1000])) }
        }
        201 => {
            let s = clock(0).map_or(0, |t| t.0);
            if a != 0 && put(a, &s.to_le_bytes()) < 0 { -EFAULT } else { s as i64 }
        }
        228 => clock(a).map_or(-EINVAL, |(s, n)| put(b, &words(&[s, n]))),
        229 => if b == 0 { 0 } else { put(b, &words(&[0, 1_000_000_000 / TIMER_HZ])) },
        97 => put(b, &limit(a)),
        302 => {
            // prlimit64(pid, อะไร, ค่าใหม่, ค่าเก่า): บอกค่าได้ แต่ไม่ให้เปลี่ยนจริง
            if d == 0 { 0 } else { put(d, &limit(b)) }
        }
        160 => 0,
        98 => put(b, &[0; 144]),
        99 => {
            let mut out = [0u8; 112];
            let memory = crate::heap::stats();
            for (at, v) in [(0, ticks() / TIMER_HZ), (32, memory.size as u64), (40, crate::heap::free_bytes() as u64)] {
                out[at..at + 8].copy_from_slice(&v.to_le_bytes());
            }
            out[80..82].copy_from_slice(&1u16.to_le_bytes());
            out[104..108].copy_from_slice(&1u32.to_le_bytes()); // หน่วยของตัวเลขข้างบน = 1 ไบต์
            put(a, &out)
        }
        100 => {
            if a != 0 && put(a, &[0; 32]) < 0 { -EFAULT } else { ticks() as i64 }
        }
        102 | 107 => tasks::cred().uid as i64,
        104 | 108 => tasks::cred().gid as i64,
        118 | 120 => {
            let id = if number == 118 { tasks::cred().uid } else { tasks::cred().gid };
            if [a, b, c].into_iter().any(|p| put(p, &id.to_le_bytes()) < 0) { -EFAULT } else { 0 }
        }
        105 | 106 | 113 | 114 | 117 | 119 => -EPERM, // เปลี่ยนตัวตน: ใช้ su/sudo ของ OS แทน
        115 => 0,
        109 => {
            // setpgid(pid, กลุ่ม) 0 = ตัวเอง
            let me = tasks::current_process();
            let target = if a == 0 { me } else { a as u32 };
            let group = if b == 0 { target } else { b as u32 };
            match STATES.lock().iter_mut().find(|s| s.pid == target && (s.pid == me || s.parent == me)) {
                Some(s) => {
                    s.group = group;
                    0
                }
                None => -ESRCH,
            }
        }
        111 => state(|s| s.group) as i64,
        121 => STATES.lock().iter().find(|s| if a == 0 { s.pid == tasks::current_process() } else { s.pid == a as u32 }).map_or(-ESRCH, |s| s.group as i64),
        112 => state(|s| {
            s.group = s.pid;
            s.pid as i64
        }),
        124 => state(|s| s.terminal) as i64,
        137 | 138 => {
            // statfs: ขนาดดิสก์ (หน่วย 4096)
            let (used, capacity) = crate::storage::info().map_or((0, 64 << 20), |d| (d.used as u64, d.capacity as u64));
            let free = capacity.saturating_sub(used) / PAGE;
            put(b, &words(&[0xEF53, PAGE, capacity / PAGE, free, free, 65536, 60000, 0, 255, PAGE, 0, 0, 0, 0, 0]))
        }
        157 => 0,
        158 => match a {
            // arch_prctl: 0x1002 = ตั้ง fs (TLS ของ libc), 0x1003 = อ่าน
            0x1002 if in_user(b, 8) => {
                tasks::set_fs_base(b);
                0
            }
            _ => -EINVAL,
        },
        202 => futex(a, b, c, d, f),
        204 => {
            // sched_getaffinity: คอร์ที่ใช้ได้ หนึ่งบิตต่อคอร์
            let mask = (1u64 << tasks::cores().min(63)) - 1;
            if b < 8 { -EINVAL } else if put(c, &mask.to_le_bytes()) < 0 { -EFAULT } else { 8 }
        }
        217 => list_folder(a, b, c),
        218 => {
            // set_tid_address: thread นี้จบเมื่อไร เขียน 0 ที่นี่แล้วปลุกคนรอ
            tasks::set_clear_tid(if a % 4 == 0 && user_slice(a, 4).is_some() { a } else { 0 });
            tasks::current_id() as i64
        }
        318 => match user_slice(a, b.min(1 << 20)) {
            Some(out) => {
                crate::random::fill(out);
                out.len() as i64
            }
            None => -EFAULT,
        },
        334 | 40 | 326 | 435 => -ENOSYS, // rseq, sendfile, copy_file_range: โปรแกรมรู้ว่าอาจไม่มี และทำเองแทน
        _ => {
            serial_println!("linux: system call {} is not supported yet", number);
            -ENOSYS
        }
    }
}

fn change_folder(path: &str) -> i64 {
    let fs = FS.lock();
    if !path.is_empty() && special_folder(path).is_none() {
        match fs.stat(path) {
            Ok(e) if !e.is_dir => return -ENOTDIR,
            Ok(_) => {}
            Err(e) => return errno(e),
        }
        if let Err(e) = fs.check(path, fs::X) {
            return errno(e);
        }
    }
    let real = fs.real(path, true).into_owned();
    drop(fs);
    state(|s| s.cwd = real);
    0
}

fn make_folder(path: &str, mode: u64) -> i64 {
    match fs::mkdir_any(path) {
        Ok(()) => {
            let _ = FS.lock().chmod(path, mode as u16 & 0o777 & !state(|s| s.umask));
            0
        }
        Err(e) => errno(e),
    }
}

fn remove(path: &str, folder: bool) -> i64 {
    if !FS.lock().exists(path) {
        return -ENOENT;
    }
    // แยกบรรทัดไว้ก่อน match: กุญแจที่ขอในวงเล็บของ match จะถูกถือจนจบทั้ง match แล้ว remove_any รอกุญแจเดิมตลอดไป
    let is_folder = FS.lock().is_real_dir(path);
    match (is_folder, folder) {
        (true, false) => -EISDIR,
        (false, true) => -ENOTDIR,
        _ => match fs::remove_any(path) {
            Ok(()) => {
                renamed(path, "");
                0
            }
            Err(e) => errno(e),
        },
    }
}

// ไฟล์ที่โปรแกรมไหนเปิดค้างอยู่ต้องตามชื่อใหม่ไปด้วย (to ว่าง = ถูกลบ) ไม่งั้นตอนปิดจะเขียนกลับไปที่ชื่อเก่า
fn renamed(from: &str, to: &str) {
    let open: Vec<Arc<SpinLock<File>>> = STATES.lock().iter().flat_map(|s| s.fds.iter().flatten()).filter_map(|f| if let Object::File(file) = &f.object { Some(file.clone()) } else { None }).collect();
    for file in open {
        let mut f = file.lock();
        if f.path == from {
            f.path = String::from(to);
            f.handle.moved(to);
        }
    }
}

// rename ของ Unix ทับไฟล์ปลายทางที่มีอยู่ได้ในจังหวะเดียว flags 1 = ห้ามทับ (renameat2)
fn rename(from_folder: u64, from: u64, to_folder: u64, to: u64, flags: u64) -> i64 {
    let (from, to) = match (path_at(from_folder, from), path_at(to_folder, to)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    if flags & !1 != 0 {
        return -EINVAL; // สลับสองชื่อ: ยังไม่มี
    }
    if flags & 1 != 0 && FS.lock().exists(&to) {
        return -EEXIST;
    }
    let result = if fs::is_mounted(&from) || fs::is_mounted(&to) {
        // FAT เปลี่ยนชื่อทับไม่ได้: ลบของเดิมก่อน
        if !fs::cross_disk(&from, &to) && from != to && FS.lock().exists(&to) && !FS.lock().is_dir(&to) {
            let _ = fs::remove_any(&to);
        }
        fs::rename_any(&from, &to)
    } else {
        FS.lock().replace(&from, &to)
    };
    if result.is_ok() && from != to {
        renamed(&to, "");
        renamed(&from, &to);
    }
    simple(result)
}

fn read_link(folder: u64, name: u64, out: u64, room: u64) -> i64 {
    let text = match path_at(folder, name) {
        Ok(p) if p == "proc/self/exe" => state(|s| format!("/{}", s.exe)),
        Ok(p) => match FS.lock().read_link(&p) {
            Ok(target) => target,
            Err(FsError::InvalidName) => return -EINVAL, // มีอยู่ แต่ไม่ใช่ลิงก์
            Err(e) => return errno(e),
        },
        Err(e) => return e,
    };
    let n = text.len().min(room as usize);
    if put(out, &text.as_bytes()[..n]) < 0 { -EFAULT } else { n as i64 }
}

fn link(from_folder: u64, from: u64, to_folder: u64, to: u64) -> i64 {
    match (path_at(from_folder, from), path_at(to_folder, to)) {
        (Ok(from), Ok(to)) => match FS.lock().link(&from, &to) {
            Err(FsError::IsFolder) => -EPERM,
            result => simple(result),
        },
        (Err(e), _) | (_, Err(e)) => e,
    }
}

fn symlink(target: u64, folder: u64, name: u64) -> i64 {
    match (text_at(target), path_at(folder, name)) {
        (Ok(target), Ok(name)) => simple(FS.lock().symlink(&target, &name)),
        (Err(e), _) | (_, Err(e)) => e,
    }
}

// utimensat/utimes: times = {atime (วินาที, เศษ), mtime} หรือ 0 = ตอนนี้ทั้งคู่ เศษพิเศษ: NOW, OMIT (ไม่เปลี่ยน)
fn set_times(folder: u64, name: u64, times: u64, flags: u64, unit: u64) -> i64 {
    let now = crate::tls::unix_now() as u32;
    let mut set = [Some(now); 2];
    if times != 0 {
        let Some(raw) = user_slice(times, 32) else { return -EFAULT };
        for (i, slot) in set.iter_mut().enumerate() {
            let (seconds, part) = (u64_at(raw, i * 16).unwrap_or(0), u64_at(raw, i * 16 + 8).unwrap_or(0));
            *slot = match part {
                0x3FFF_FFFF if unit == 1_000_000_000 => Some(now),
                0x3FFF_FFFE if unit == 1_000_000_000 => None,
                _ => Some(seconds as u32),
            };
        }
    }
    let path = if name == 0 {
        // futimens: ที่ fd
        match object(folder) {
            Some(Object::File(file)) => {
                flush(&file); // เขียนเนื้อที่ค้างก่อน ไม่งั้นตอนปิดไฟล์เวลาจะกลายเป็นตอนนั้น
                let path = file.lock().path.clone();
                path
            }
            Some(Object::Folder { path, .. }) => path,
            Some(_) => return 0,
            None => return -EBADF,
        }
    } else {
        match path_at(folder, name) {
            Ok(p) => p,
            Err(e) => return e,
        }
    };
    if path.is_empty() && name == 0 || special(&path).is_some() || fs::is_mounted(&path) {
        return 0;
    }
    simple(FS.lock().set_times(&path, set[0], set[1], flags & 0x100 == 0))
}

fn change_owner(path: &str, uid: u64, gid: u64) -> i64 {
    let mut fs = FS.lock();
    let keep = |new: u64, old: u32| if new as u32 == u32::MAX { old } else { new as u32 };
    simple(fs.stat(path).and_then(|e| fs.chown(path, keep(uid, e.meta.uid), keep(gid, e.meta.gid))))
}

fn limit(what: u64) -> Vec<u8> {
    let value = match what {
        3 => USER_BASE + USER_SIZE - STACK_LIMIT,
        7 => MAX_FDS as u64,
        _ => u64::MAX,
    };
    words(&[value, value])
}
