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
// ยังไม่มี: fork/exec, signal, thread, socket, หน่วยความจำร่วม

use crate::fs::{self, FsError, FS};
use crate::pic::{ticks, TIMER_HZ};
use crate::process::{self, errno, in_user, user_slice, AddressSpace, STACK_PAGES, USER_BASE, USER_SIZE};
use crate::spin::SpinLock;
use crate::tasks::{self, Exit};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

const EPERM: i64 = 1;
const ENOENT: i64 = 2;
const EINTR: i64 = 4;
const EBADF: i64 = 9;
const EAGAIN: i64 = 11;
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

const PAGE: u64 = 4096;
const MAP_BASE: u64 = USER_BASE + 0x0800_0000; // mmap เริ่มหาที่ว่างจากตรงนี้ (ต่ำกว่านี้ = ตัวโปรแกรม + brk 128 MiB)
const STACK_BOTTOM: u64 = USER_BASE + USER_SIZE - LINUX_STACK * PAGE;
const LINUX_STACK: u64 = STACK_PAGES * 4; // 1 MiB (โปรแกรม Linux ใช้ stack เยอะกว่าของเรา)
const MAX_FDS: usize = 256;

fn page_up(x: u64) -> u64 {
    x.saturating_add(PAGE - 1) & !(PAGE - 1)
}

// ---------- ข้อมูลของโปรแกรม ----------

struct File {
    path: String,
    data: Vec<u8>, // ทั้งไฟล์อยู่ใน RAM เขียนกลับตอนปิด (แบบเดียวกับ process.rs)
    pos: usize,
    dirty: bool,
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
    Folder { path: String, at: Arc<SpinLock<usize>> },
    Null,
    Zero,
    Random,
    PipeRead(Arc<SpinLock<Pipe>>),
    PipeWrite(Arc<SpinLock<Pipe>>),
}

#[derive(Clone)]
struct Fd {
    object: Object,
    cloexec: bool,
    flags: u64,
}

struct State {
    pid: u32,
    cwd: String,
    exe: String,
    brk_start: u64,
    brk: u64,
    maps: BTreeMap<u64, u64>, // ช่วงที่ mmap จองไว้: ต้น → ท้าย
    fds: Vec<Option<Fd>>,
    umask: u16,
    terminal: u32, // ธงของ terminal (termios c_lflag): บิต 1 = รับทีละบรรทัด, บิต 3 = ขึ้นจอให้
}

static STATES: SpinLock<Vec<State>> = SpinLock::new(Vec::new());

fn state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let pid = tasks::current_process();
    let mut all = STATES.lock();
    // มีเสมอ: ลงทะเบียนก่อนเข้า ring 3 และถอนหลังโปรแกรมจบ
    f(all.iter_mut().find(|s| s.pid == pid).expect("linux program without state"))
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
    let (path, data) = {
        let mut f = file.lock();
        if !core::mem::take(&mut f.dirty) {
            return 0;
        }
        (f.path.clone(), f.data.clone()) // ปล่อยกุญแจก่อนเขียนดิสก์
    };
    fs::write_any(&path, &data).map_or_else(errno, |_| 0)
}

// ปิด fd: คนสุดท้ายที่ใช้ไฟล์เป็นคนเขียนกลับ
fn close_object(object: Object) -> i64 {
    match object {
        Object::File(file) if Arc::strong_count(&file) == 1 => flush(&file),
        _ => 0,
    }
}

fn close_all() {
    let fds = state(|s| core::mem::take(&mut s.fds));
    for fd in fds.into_iter().flatten() {
        close_object(fd.object);
    }
}

// โปรแกรมจบ/พัง/ถูกหยุด: terminal เรียกผ่าน process::forget
pub fn forget(pid: u32) {
    let gone = {
        let mut all = STATES.lock();
        all.iter().position(|s| s.pid == pid).map(|i| all.swap_remove(i))
    };
    drop(gone);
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
                if in_file > in_memory || !in_user(at, in_memory) || at + in_memory > STACK_BOTTOM {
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

// เตรียมโปรแกรม แล้วคืน (address space, จุดเริ่ม, rsp) ให้ process.rs พาเข้า ring 3
pub fn prepare(elf: &[u8], path: &str, cwd: &str, line: &str) -> Result<(AddressSpace, u64, u64), String> {
    let mut space = AddressSpace::new();
    let program = place(&mut space, elf, USER_BASE)?;
    let mut words = split_words(line);
    if words.is_empty() {
        words.push(String::from("program"));
    }
    let exe = fs::resolve(cwd, path);
    let mut maps = BTreeMap::new();
    let (mut start, mut interpreter_base) = (program.entry, 0);
    if let Some(name) = &program.interpreter {
        // ที่มาตรฐานก่อน (/lib/...) ไม่มีก็ดูข้าง ๆ ตัวโปรแกรม: ชุดจาก App Store พกตัวโหลดมาเอง จึงติดตั้งได้โดยไม่ใช้ sudo
        let beside = fs::join(fs::parent(&exe), fs::base_name(name));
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
    let user = crate::users::by_uid(tasks::cred().uid);
    let (user_name, home) = user.map_or((String::from("root"), String::from("root")), |u| (u.name, u.home));
    let environment = [
        String::from("PATH=/bin:/usr/bin:/sbin:/usr/sbin"),
        format!("HOME=/{}", home),
        format!("USER={}", user_name),
        format!("PWD=/{}", cwd),
        String::from("TERM=dumb"),
        String::from("LANG=C.UTF-8"),
        String::from("SHELL=/bin/sh"),
    ];
    let mut text = |space: &mut AddressSpace, s: &str| put(space, &[s.as_bytes(), b"\0"].concat()).ok_or(LONG);
    let argv = words.iter().map(|w| text(&mut space, w)).collect::<Result<Vec<_>, _>>()?;
    let envp = environment.iter().map(|w| text(&mut space, w)).collect::<Result<Vec<_>, _>>()?;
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
    let rsp = (random - table.len() as u64 * 8) & !15; // ABI: ตอนเริ่ม rsp ต้องหาร 16 ลงตัว
    let bytes: Vec<u8> = table.iter().flat_map(|v| v.to_le_bytes()).collect();
    if rsp < STACK_BOTTOM + 32 * PAGE {
        return Err(LONG.into());
    }
    space.copy_in(rsp, &bytes, 0).ok_or("not enough memory")?;

    let brk = page_up(program.end);
    let terminal = || Some(Fd { object: Object::Terminal, cloexec: false, flags: 2 });
    let pid = tasks::current_id();
    STATES.lock().push(State { pid, cwd: String::from(cwd), exe, brk_start: brk, brk, maps, fds: alloc::vec![terminal(), terminal(), terminal()], umask: 0o022, terminal: 0x8A3B });
    Ok((space, start, rsp))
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
    let memory = crate::heap::stats();
    Some(match path {
        "proc/meminfo" => format!("MemTotal: {:>10} kB\nMemFree:  {:>10} kB\nMemAvailable: {:>6} kB\nBuffers: 0 kB\nCached: 0 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n", memory.size / 1024, crate::heap::free_bytes() / 1024, crate::heap::free_bytes() / 1024),
        "proc/uptime" => format!("{}.{:02} 0.00\n", ticks() / TIMER_HZ, ticks() % TIMER_HZ),
        "proc/version" => String::from("Linux version 5.15.0 (My Rust OS, Linux programs layer)\n"),
        "proc/cpuinfo" => (0..tasks::cores()).map(|i| format!("processor\t: {}\nmodel name\t: x86_64\n\n", i)).collect(),
        "proc/loadavg" => String::from("0.00 0.00 0.00 1/1 1\n"),
        "proc/mounts" | "proc/self/mounts" => String::from("rootfs / rootfs rw 0 0\n"),
        "proc/self/cmdline" => state(|s| format!("{}\0", s.exe)),
        _ => return None,
    })
}

fn open(folder: u64, name: u64, flags: u64, mode: u64) -> i64 {
    let path = match path_at(folder, name) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if let Some(object) = special(&path) {
        return add_fd(object, flags, 0);
    }
    let access = flags & 3;
    let (readable, writable) = (access != 1, access == 1 || access == 2);
    let (create, only_new, truncate) = (flags & 0x40 != 0, flags & 0x80 != 0, flags & 0x200 != 0);
    let (is_dir, exists) = {
        let fs = FS.lock();
        (path.is_empty() || special_folder(&path).is_some() || fs.is_dir(&path), fs.exists(&path))
    };
    if is_dir {
        if writable || create {
            return -EISDIR;
        }
        let allowed = if special_folder(&path).is_some() { Ok(()) } else { FS.lock().check(&path, fs::R) };
        if let Err(e) = allowed {
            return errno(e);
        }
        return add_fd(Object::Folder { path, at: Arc::new(SpinLock::new(0)) }, flags, 0);
    }
    if flags & 0x10000 != 0 {
        return if exists { -ENOTDIR } else { -ENOENT }; // O_DIRECTORY
    }
    if exists && create && only_new {
        return -EEXIST;
    }
    let mut data = Vec::new();
    if let Some(text) = proc_file(&path) {
        data = text.into_bytes();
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
        } else {
            match fs::read_any(&path) {
                Ok(d) => data = d,
                Err(FsError::Denied) if !readable => return errno(FsError::Denied),
                Err(e) => return errno(e),
            }
        }
    }
    let file = File { path, data, pos: 0, dirty: false, readable, writable, append: flags & 0x400 != 0 };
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
    match object {
        Object::Terminal => {
            let flags = state(|s| s.terminal);
            let pid = tasks::current_process();
            if flags & 2 != 0 { process::read_line(pid, out, flags & 8 != 0) } else { process::read_keys(pid, out) }
        }
        Object::File(file) => {
            let mut f = file.lock();
            if !f.readable {
                return -EBADF;
            }
            let from = at.map_or(f.pos, |a| a as usize).min(f.data.len());
            let n = (f.data.len() - from).min(out.len());
            out[..n].copy_from_slice(&f.data[from..from + n]);
            if at.is_none() {
                f.pos = from + n;
            }
            n as i64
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
        Object::PipeRead(pipe) => loop {
            {
                let mut p = pipe.lock();
                if !p.data.is_empty() {
                    let n = p.data.len().min(out.len());
                    for (o, b) in out.iter_mut().zip(p.data.drain(..n)) {
                        *o = b;
                    }
                    return n as i64;
                }
            }
            if !writer_open(&pipe) {
                return 0; // ไม่มีใครเขียนแล้ว = จบ
            }
            if tasks::should_stop() {
                stopped();
            }
            tasks::sleep(1);
        },
        Object::PipeWrite(..) => -EBADF,
    }
}

// ยังมี fd ฝั่งเขียน/อ่านของท่อนี้เปิดอยู่ไหม (ทุกโปรแกรม)
fn writer_open(pipe: &Arc<SpinLock<Pipe>>) -> bool {
    STATES.lock().iter().flat_map(|s| s.fds.iter().flatten()).any(|f| matches!(&f.object, Object::PipeWrite(p) if Arc::ptr_eq(p, pipe)))
}

fn reader_open(pipe: &Arc<SpinLock<Pipe>>) -> bool {
    STATES.lock().iter().flat_map(|s| s.fds.iter().flatten()).any(|f| matches!(&f.object, Object::PipeRead(p) if Arc::ptr_eq(p, pipe)))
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
            let from = if f.append { f.data.len() } else { at.map_or(f.pos, |a| a as usize) };
            let end = from.saturating_add(bytes.len());
            if end > fs::MAX_FILE {
                return -EFBIG;
            }
            if end > f.data.len() {
                f.data.resize(end, 0);
            }
            f.data[from..end].copy_from_slice(bytes);
            f.dirty = true;
            if at.is_none() {
                f.pos = end;
            }
            bytes.len() as i64
        }
        Object::Null | Object::Zero | Object::Random => bytes.len() as i64,
        Object::PipeWrite(pipe) => {
            if !reader_open(&pipe) {
                return -EPIPE;
            }
            loop {
                {
                    let mut p = pipe.lock();
                    let room = 65536usize.saturating_sub(p.data.len());
                    if room > 0 {
                        let n = room.min(bytes.len());
                        p.data.extend(&bytes[..n]);
                        return n as i64;
                    }
                }
                if tasks::should_stop() {
                    stopped();
                }
                tasks::sleep(1);
            }
        }
        Object::Folder { .. } | Object::PipeRead(..) => -EBADF,
    }
}

// ส่งข้อความขึ้น terminal โดยตัดรหัสสี/ย้ายเคอร์เซอร์ของ terminal แบบ Linux (ESC [ ... ตัวอักษร) ที่เรายังไม่รองรับ
fn print(bytes: &[u8]) {
    let mut clean = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B && bytes.get(i + 1) == Some(&b'[') {
            i += 2;
            while i < bytes.len() && !(0x40..=0x7E).contains(&bytes[i]) {
                i += 1;
            }
        } else if bytes[i] != b'\r' {
            clean.push(bytes[i]);
        }
        i += 1;
    }
    process::print(tasks::current_process(), &clean);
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
                2 => f.data.len() as i64,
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
            *at.lock() = offset.max(0) as usize;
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
}

// เลขประจำไฟล์: เราไม่มีจริง จึงคำนวณจากชื่อ (ไฟล์เดียวกันได้เลขเดิมเสมอ)
fn inode(path: &str) -> u64 {
    path.bytes().fold(0xcbf2_9ce4_8422_2325, |h: u64, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)) >> 16 | 1
}

fn stat_path(path: &str) -> Result<Stat, i64> {
    if special(path).is_some() {
        return Ok(Stat { mode: 0o020666, size: 0, uid: 0, gid: 0, inode: inode(path) });
    }
    if let Some(text) = proc_file(path) {
        return Ok(Stat { mode: 0o100444, size: text.len() as u64, uid: 0, gid: 0, inode: inode(path) });
    }
    if path.is_empty() || special_folder(path).is_some() {
        return Ok(Stat { mode: 0o040755, size: 4096, uid: 0, gid: 0, inode: inode(path) });
    }
    let e = FS.lock().stat(path).map_err(errno)?;
    let kind = if e.is_dir { 0o040000 } else { 0o100000 };
    Ok(Stat { mode: kind | e.meta.mode as u32, size: if e.is_dir { 4096 } else { e.size as u64 }, uid: e.meta.uid, gid: e.meta.gid, inode: inode(path) })
}

fn stat_fd(fd: u64) -> Result<Stat, i64> {
    let own = |mode, size, path: &str| Stat { mode, size, uid: tasks::cred().uid, gid: tasks::cred().gid, inode: inode(path) };
    Ok(match object(fd).ok_or(-EBADF)? {
        Object::File(file) => {
            let (path, size) = {
                let f = file.lock();
                (f.path.clone(), f.data.len() as u64) // ขนาดล่าสุด แม้ยังไม่เขียนลงดิสก์
            };
            let mut s = stat_path(&path).unwrap_or(own(0o100600, size, &path));
            s.size = size;
            s
        }
        Object::Folder { path, .. } => stat_path(&path)?,
        Object::Terminal => own(0o020620, 0, "dev/tty"),
        Object::Null | Object::Zero | Object::Random => own(0o020666, 0, "dev/null"),
        Object::PipeRead(..) | Object::PipeWrite(..) => own(0o010600, 0, "pipe"),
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
    set(16, &1u64.to_le_bytes());
    set(24, &s.mode.to_le_bytes());
    set(28, &s.uid.to_le_bytes());
    set(32, &s.gid.to_le_bytes());
    set(48, &s.size.to_le_bytes());
    set(56, &4096u64.to_le_bytes());
    set(64, &s.size.div_ceil(512).to_le_bytes());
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
    set(16, &1u32.to_le_bytes());
    set(20, &s.uid.to_le_bytes());
    set(24, &s.gid.to_le_bytes());
    set(28, &(s.mode as u16).to_le_bytes());
    set(32, &s.inode.to_le_bytes());
    set(40, &s.size.to_le_bytes());
    set(48, &s.size.div_ceil(512).to_le_bytes());
    put(address, &b)
}

// newfstatat/statx: ชื่อว่าง + AT_EMPTY_PATH = ถามที่ fd เลย
fn stat_at(folder: u64, name: u64, flags: u64) -> Result<Stat, i64> {
    if flags & 0x1000 != 0 && text_at(name).is_ok_and(|t| t.is_empty()) {
        return if folder as i32 == AT_FDCWD { stat_path(&state(|s| s.cwd.clone())) } else { stat_fd(folder as u32 as u64) };
    }
    stat_path(&path_at(folder, name)?)
}

fn list_folder(fd: u64, address: u64, room: u64) -> i64 {
    let Some(Object::Folder { path, at }) = object(fd) else { return -ENOTDIR };
    let mut names: Vec<(String, u8)> = alloc::vec![(String::from("."), 4), (String::from(".."), 4)];
    names.extend(special_folder(&path).unwrap_or(&[]).iter().map(|n| (String::from(*n), if path == "dev" { 2 } else { 8 })));
    names.extend(FS.lock().list_dir(&path).into_iter().map(|e| (e.name, if e.is_dir { 4 } else { 8 })));
    let mut out = Vec::new();
    let mut i = *at.lock();
    while let Some((name, kind)) = names.get(i) {
        let size = (19 + name.len() + 1).div_ceil(8) * 8;
        if out.len() + size > room as usize {
            if out.is_empty() {
                return -EINVAL; // buffer เล็กกว่าหนึ่งรายการ
            }
            break;
        }
        let start = out.len();
        out.extend(inode(&fs::join(&path, name)).to_le_bytes());
        out.extend((i as u64 + 1).to_le_bytes());
        out.extend((size as u16).to_le_bytes());
        out.push(*kind);
        out.extend(name.as_bytes());
        out.resize(start + size, 0);
        i += 1;
    }
    match put(address, &out) {
        0 => {
            *at.lock() = i;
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
    let fs = FS.lock();
    if let Err(e) = fs.stat(&path) {
        return errno(e);
    }
    if mode & 7 == 0 { 0 } else { simple(fs.check(&path, mode as u16 & 7)) }
}

fn control(fd: u64, request: u64, argument: u64) -> i64 {
    match (object(fd), request) {
        (None, _) => -EBADF,
        // TCGETS: ถามว่าเป็น terminal ไหม (isatty) ตอบค่ามาตรฐาน: รับทีละบรรทัด มี echo
        (Some(Object::Terminal), 0x5401) => {
            let mut t = [0u8; 36];
            for (i, v) in [0x500u32, 0x5, 0xBF, state(|s| s.terminal)].into_iter().enumerate() {
                t[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            t[17 + 6] = 1; // VMIN: อ่านได้ตั้งแต่หนึ่งแป้น
            put(argument, &t)
        }
        // TCSETS: shell และ editor ปิด "รับทีละบรรทัด" เพื่อรับทุกแป้นเอง
        (Some(Object::Terminal), 0x5402..=0x5404) => match user_slice(argument, 36) {
            Some(t) => {
                let flags = u32_at(t, 12).unwrap_or(0x8A3B);
                state(|s| s.terminal = flags);
                0
            }
            None => -EFAULT,
        },
        (Some(Object::Terminal), 0x5410) => 0, // กลุ่มงานหน้าจอ: มีกลุ่มเดียว
        (Some(Object::Terminal), 0x540F) => put(argument, &tasks::current_process().to_le_bytes()),
        (Some(Object::Terminal), 0x5413) => {
            let (rows, columns) = process::size(tasks::current_process());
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
    let r = add_fd(Object::PipeRead(pipe.clone()), flags & 0x80000, 0);
    let w = add_fd(Object::PipeWrite(pipe), flags & 0x80000 | 1, 0);
    if r < 0 || w < 0 {
        return -EMFILE;
    }
    put(address, &[(r as u32).to_le_bytes(), (w as u32).to_le_bytes()].concat())
}

fn terminal_ready() -> bool {
    let pid = tasks::current_process();
    if state(|s| s.terminal) & 2 != 0 { process::has_line(pid) } else { process::has_key(pid) }
}

// poll: fd ไหนพร้อมบ้าง (อ่านจาก terminal ต้องรอจนมีคนกด Enter)
fn poll(address: u64, count: u64, milliseconds: i64) -> i64 {
    if count > MAX_FDS as u64 {
        return -EINVAL;
    }
    let Some(table) = user_slice(address, count * 8) else { return -EFAULT };
    let end = if milliseconds < 0 { u64::MAX } else { ticks() + (milliseconds as u64 * TIMER_HZ).div_ceil(1000) };
    loop {
        let mut ready = 0;
        for entry in table.chunks_exact_mut(8) {
            let fd = i32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]);
            let wanted = u16::from_le_bytes([entry[4], entry[5]]);
            let answer: u16 = if fd < 0 {
                0
            } else {
                match object(fd as u64) {
                    None => 0x20,
                    Some(Object::Terminal) => wanted & 4 | if terminal_ready() { wanted & 1 } else { 0 },
                    Some(Object::PipeRead(p)) => {
                        if !p.lock().data.is_empty() { wanted & 1 } else if writer_open(&p) { 0 } else { 0x10 }
                    }
                    Some(_) => wanted & 5,
                }
            };
            entry[6..8].copy_from_slice(&answer.to_le_bytes());
            ready += (answer != 0) as i64;
        }
        if ready > 0 || ticks() >= end {
            return ready;
        }
        if tasks::should_stop() {
            stopped();
        }
        tasks::sleep(1);
    }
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
        let mut added = Vec::new();
        for page in (start..end).step_by(PAGE as usize) {
            let had = m.has(page);
            if m.page(page).is_none() {
                added.into_iter().for_each(|p| m.unmap(p));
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
    with_memory(|m| (start..end).step_by(PAGE as usize).for_each(|p| m.unmap(p)));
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
    (at + length <= STACK_BOTTOM - 16 * PAGE).then_some(at)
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
        if hint % PAGE != 0 || !in_user(hint, length) || hint + length > STACK_BOTTOM {
            return -EINVAL;
        }
        release(hint, hint + length); // ทับของเดิม
        state(|s| cut(&mut s.maps, hint, hint + length));
        hint
    } else {
        match state(|s| find_gap(&s.maps, length)) {
            Some(at) => at,
            None => return -ENOMEM,
        }
    };
    // PROT_NONE = จองที่อยู่ไว้เฉย ๆ ยังไม่ใช้ RAM (mprotect ทีหลังค่อยให้)
    if (protection != 0 || contents.is_some()) && !back(start, start + length) {
        return -ENOMEM;
    }
    state(|s| s.maps.insert(start, start + length));
    if let Some(file) = contents {
        let f = file.lock();
        let from = (offset as usize).min(f.data.len());
        let n = (f.data.len() - from).min(length as usize);
        let part = f.data[from..from + n].to_vec();
        drop(f);
        with_memory(|m| m.copy_in(start, &part, 0));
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
        Ok(t) => {
            // หลับทีเดียวไม่เกินหนึ่งวัน กันตัวเลขล้น คำสั่งหยุดปลุกได้เสมอ
            tasks::sleep(t.min(TIMER_HZ * 86_400) + 1);
            if tasks::should_stop() { -EINTR } else { 0 }
        }
        Err(e) => e,
    }
}

fn futex(address: u64, operation: u64, value: u64, timeout: u64) -> i64 {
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
            match tasks::futex_wait(address, value as u32, until) {
                tasks::FutexWait::Woken => 0,
                tasks::FutexWait::Changed => -EAGAIN,
                tasks::FutexWait::TimedOut => -ETIMEDOUT,
                tasks::FutexWait::Stopped => -EINTR,
            }
        }
        1 | 10 => tasks::futex_wake(address, value as usize) as i64,
        _ => -ENOSYS,
    }
}

// ---------- ตารางเลขของ Linux ----------

pub fn handle(number: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let path = |folder, name, work: &dyn Fn(&str) -> i64| path_at(folder, name).map_or_else(|e| e, |p| work(&p));
    match number {
        0 => read(a, b, c, None),
        1 => write(a, b, c, None),
        2 => open(HERE, a, b, c),
        257 => open(a, b, c, d),
        85 => open(HERE, a, 0x241, b), // creat
        3 => match state(|s| s.fds.get_mut(a as usize).and_then(|f| f.take())) {
            Some(fd) => close_object(fd.object),
            None => -EBADF,
        },
        4 | 6 => put_stat(b, path_at(HERE, a).and_then(|p| stat_path(&p))),
        5 => put_stat(b, stat_fd(a)),
        262 => put_stat(c, stat_at(a, b, d)),
        332 => put_statx(e, stat_at(a, b, c)),
        7 => poll(a, b, c as i32 as i64),
        271 => match if c == 0 { Ok(u64::MAX) } else { read_time(c) } {
            Ok(t) => poll(a, b, if t == u64::MAX { -1 } else { (t.saturating_mul(1000 / TIMER_HZ)).min(i64::MAX as u64) as i64 }),
            Err(e) => e,
        },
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
        13 | 14 | 131 => 0, // signal: รับการตั้งค่าไว้ แต่ยังไม่มีใครส่ง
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
        28 | 74 | 75 | 162 | 221 | 273 | 280 => {
            // madvise fsync fdatasync sync fadvise set_robust_list utimensat
            if matches!(number, 74 | 75) {
                if let Some(Object::File(file)) = object(a) {
                    return flush(&file);
                }
            }
            0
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
                    Ok(t) => {
                        tasks::sleep(t.saturating_sub(now).min(TIMER_HZ * 86_400));
                        0
                    }
                    Err(e) => e,
                };
            }
            sleep(c)
        }
        39 | 186 => tasks::current_process() as i64, // getpid, gettid
        110 => 1,
        60 | 231 => {
            close_all(); // ไฟล์ที่ยังไม่ปิด: เขียนกลับก่อนจบ
            tasks::end_process((a & 0xFF) as i32)
        }
        62 | 200 | 234 => {
            // kill/tkill/tgkill ใส่ตัวเอง (abort ของ libc): จบแบบถูก signal
            let (target, signal) = if number == 234 { (b, c) } else { (a, b) };
            if signal == 0 {
                0
            } else if target == tasks::current_process() as u64 {
                close_all();
                tasks::end_process(128 + (signal & 0x7F) as i32)
            } else {
                -EPERM
            }
        }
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
                return path(HERE, a, &|p| match fs::read_any(p) {
                    Ok(mut data) => {
                        data.resize(b as usize, 0);
                        simple(fs::write_any(p, &data))
                    }
                    Err(e) => errno(e),
                });
            }
            match object(a) {
                Some(Object::File(file)) => {
                    let mut f = file.lock();
                    if !f.writable {
                        return -EINVAL;
                    }
                    f.data.resize(b as usize, 0);
                    f.dirty = true;
                    0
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
        82 => rename(HERE, a, HERE, b),
        264 | 316 => rename(a, b, c, d),
        83 => path(HERE, a, &|p| make_folder(p, b)),
        258 => path(a, b, &|p| make_folder(p, c)),
        84 => path(HERE, a, &|p| remove(p, true)),
        87 => path(HERE, a, &|p| remove(p, false)),
        263 => path(a, b, &|p| remove(p, c & 0x200 != 0)),
        86 | 88 | 265 | 266 => -EPERM, // link/symlink: ระบบไฟล์ของเราไม่มี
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
        92 | 94 => path(HERE, a, &|p| change_owner(p, b, c)),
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
        109 => 0,
        111 | 112 | 121 | 124 => tasks::current_process() as i64,
        137 | 138 => {
            // statfs: ขนาดดิสก์ (หน่วย 4096)
            let (used, capacity) = crate::storage::info().map_or((0, 64 << 20), |d| (d.used as u64, d.capacity as u64));
            let free = capacity.saturating_sub(used) / PAGE;
            put(b, &words(&[0x0102_1994, PAGE, capacity / PAGE, free, free, 65536, 60000, 0, 255, PAGE, 0, 0, 0, 0, 0]))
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
        202 => futex(a, b, c, d),
        204 => {
            // sched_getaffinity: คอร์ที่ใช้ได้ หนึ่งบิตต่อคอร์
            let mask = (1u64 << tasks::cores().min(63)) - 1;
            if b < 8 { -EINVAL } else if put(c, &mask.to_le_bytes()) < 0 { -EFAULT } else { 8 }
        }
        217 => list_folder(a, b, c),
        218 => tasks::current_process() as i64,
        318 => match user_slice(a, b.min(1 << 20)) {
            Some(out) => {
                crate::random::fill(out);
                out.len() as i64
            }
            None => -EFAULT,
        },
        334 | 40 | 326 => -ENOSYS, // rseq, sendfile, copy_file_range: โปรแกรมรู้ว่าอาจไม่มี และทำเองแทน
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
    drop(fs);
    state(|s| s.cwd = String::from(path));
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
    let is_folder = FS.lock().is_dir(path);
    match (is_folder, folder) {
        (true, false) => -EISDIR,
        (false, true) => -ENOTDIR,
        _ => simple(fs::remove_any(path)),
    }
}

// rename ของ Unix ทับไฟล์ปลายทางที่มีอยู่ได้ (ของเราไม่ทับ จึงเขียนทับเนื้อหาแล้วลบต้นทาง)
fn rename(from_folder: u64, from: u64, to_folder: u64, to: u64) -> i64 {
    let (from, to) = match (path_at(from_folder, from), path_at(to_folder, to)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    if from == to {
        return if FS.lock().exists(&from) { 0 } else { -ENOENT };
    }
    let replace = {
        let fs = FS.lock();
        fs.exists(&to) && !fs.is_dir(&to) && fs.exists(&from) && !fs.is_dir(&from)
    };
    if replace {
        return match fs::read_any(&from).and_then(|data| fs::write_any(&to, &data)) {
            Ok(()) => simple(fs::remove_any(&from)),
            Err(e) => errno(e),
        };
    }
    simple(fs::rename_any(&from, &to))
}

fn read_link(folder: u64, name: u64, out: u64, room: u64) -> i64 {
    match path_at(folder, name) {
        Ok(p) if p == "proc/self/exe" => {
            let text = state(|s| format!("/{}", s.exe));
            let n = text.len().min(room as usize);
            if put(out, &text.as_bytes()[..n]) < 0 { -EFAULT } else { n as i64 }
        }
        Ok(p) if p.is_empty() || FS.lock().exists(&p) => -EINVAL, // มีอยู่ แต่ไม่ใช่ลิงก์
        Ok(_) => -ENOENT,
        Err(e) => e,
    }
}

fn change_owner(path: &str, uid: u64, gid: u64) -> i64 {
    let mut fs = FS.lock();
    let keep = |new: u64, old: u32| if new as u32 == u32::MAX { old } else { new as u32 };
    simple(fs.stat(path).and_then(|e| fs.chown(path, keep(uid, e.meta.uid), keep(gid, e.meta.gid))))
}

fn limit(what: u64) -> Vec<u8> {
    let value = match what {
        3 => LINUX_STACK * PAGE,
        7 => MAX_FDS as u64,
        _ => u64::MAX,
    };
    words(&[value, value])
}
