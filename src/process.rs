// process.rs — โปรแกรมผู้ใช้: โหลดไฟล์ ELF, ตารางหน้าแยกต่อโปรแกรม, ring 3, system call
//
// แนวคิด OS:
// - "process" = โปรแกรมที่กำลังรัน + หน่วยความจำของมันเอง โปรแกรมแต่ละตัวมีตารางหน้า (P4) ของตัวเอง
//   ที่อยู่ 0x400000000000 ของโปรแกรม A กับ B ชี้ไปที่ RAM คนละก้อน จึงยุ่งกันไม่ได้
// - ทุกตารางหน้าของ process ก๊อปช่องของเคอร์เนลมาด้วย (เคอร์เนลจึงทำงานต่อได้ตอนโปรแกรมเรียก system call)
//   แต่หน้าของเคอร์เนลไม่มีบิต U (user) ถ้าโปรแกรมแตะ = page fault → เคอร์เนลปิดโปรแกรมนั้น ระบบไม่เป็นไร
// - เข้าสู่ ring 3: วางเฟรมปลอมบน stack (rip = ทางเข้าโปรแกรม, cs = segment ของ user ที่ DPL 3, rsp = stack ของโปรแกรม)
//   แล้วสั่ง iretq CPU คิดว่า "กลับ" ไป ring 3 จึงลดสิทธิ์ให้เอง (ไม่มีคำสั่ง "ลดสิทธิ์" ตรง ๆ)
// - system call (int 0x80): CPU กระโดดเข้า stub ของเคอร์เนล (ring 0, interrupt ปิดอยู่)
//   ทำงานยาว ๆ ในนั้นไม่ได้ (ล็อก/heap/หลับ ใช้ไม่ได้ใน interrupt) จึงแค่จดรีจิสเตอร์ของโปรแกรมไว้
//   แล้ว "กลับ" ไปที่ syscall_entry บน stack เคอร์เนลของงานนั้นแทน (เปิด interrupt) ที่นั่นทำอะไรก็ได้แบบงานปกติ
//   เสร็จแล้วค่อยคืนรีจิสเตอร์ทั้งหมดแล้ว iretq กลับ ring 3
// - เหมือน Linux: เคอร์เนลไม่เชื่อ pointer ที่โปรแกรมส่งมา ต้องเช็กว่าอยู่ในช่วงของ user ก่อนแตะ

use crate::ahci::zeroed_box;
use crate::interrupts::InterruptFrame;
use crate::gfx::Rect;
use alloc::format;
use crate::spin::SpinLock;
use crate::tasks::{self, Context, Exit};
use alloc::sync::Arc;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

pub const USER_BASE: u64 = 0x4000_0000_0000; // ช่องที่ 128 ของ P4
pub const USER_SIZE: u64 = 0x4000_0000; // โปรแกรมใช้ได้ 1 GiB (เช็ก pointer ด้วยช่วงนี้)
pub const STACK_PAGES: u64 = 64; // stack ของโปรแกรม 256 KiB อยู่ท้ายช่วง (Lua เรียกฟังก์ชันซ้อนลึก)
pub const KERNEL_RESERVE: usize = 24 << 20;
const MIN_LIMIT: usize = 65536; // โปรแกรมหนึ่งใช้ RAM ได้ 256 MiB (เว็บเบราว์เซอร์กินเยอะ) ถ้าเครื่องมีพอ

// เครื่อง RAM เยอะให้ได้ถึงหนึ่งในสี่ของเครื่อง (RAM 4 GB = โปรแกรมละราว 1 GB เต็มช่วงที่อยู่ของโปรแกรมพอดี)
fn max_pages() -> usize {
    (crate::heap::size() / 4 / 4096).max(MIN_LIMIT)
}
const STACK_GUARD: u64 = 16 * 4096; // heap (brk) ห้ามโตเข้าใกล้ stack เกินนี้

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;
const LINUX_MARK: u64 = 1 << 9; // บิตที่ CPU ไม่สนใจ: ติดที่ช่อง P4 ของโปรแกรม Linux (ดู fill_hole)

#[repr(C, align(4096))]
struct Page([u8; 4096]);

// ---------- ที่อยู่ (address space) ของโปรแกรม ----------

pub struct AddressSpace {
    p4: Box<Page>,
    tables: Vec<Box<Page>>, // P3/P2/P1 ที่สร้างเพิ่ม
    // ที่อยู่ของโปรแกรม → หน้า RAM จริง  BTreeMap = ตารางเรียงตาม key หาเร็ว (log n) โปรแกรมใหญ่มีเป็นหมื่นหน้า
    frames: BTreeMap<u64, Box<Page>>,
}

// หน่วยความจำของโปรแกรมที่ทุก thread ใช้ร่วมกัน (อยู่ใน Arc: thread สุดท้ายถูกล้างเมื่อไร หน่วยความจำคืนเมื่อนั้น)
// cr3 แยกออกมานอกกุญแจ เพราะ scheduler อ่านใน interrupt (ห้ามรอกุญแจ) และค่านี้ไม่เปลี่ยน
pub struct Space {
    pub cr3: u64,
    pub memory: SpinLock<AddressSpace>, // ขอหน้าเพิ่มทีละ thread
    pub pages: core::sync::atomic::AtomicUsize, // จำนวนหน้าที่ใช้ (4 KiB) อ่านได้โดยไม่ต้องถือกุญแจ
}

impl AddressSpace {
    pub fn new() -> AddressSpace {
        let mut p4: Box<Page> = zeroed_box();
        // ก๊อปช่องของเคอร์เนลทั้งหมด (ช่อง 128 ว่างไว้ให้โปรแกรม)
        let kernel = tasks::kernel_cr3() as *const u64;
        let entries = p4.0.as_mut_ptr() as *mut u64;
        for i in 0..512 {
            if i != (USER_BASE >> 39) as usize {
                unsafe { *entries.add(i) = *kernel.add(i) };
            }
        }
        AddressSpace { p4, tables: Vec::new(), frames: BTreeMap::new() }
    }

    pub fn cr3(&self) -> u64 {
        self.p4.0.as_ptr() as u64
    }

    // ตารางชั้นถัดไป (ยังไม่มี = สร้าง) ทุกชั้นต้องมีบิต USER ไม่งั้นโปรแกรมแตะหน้าข้างใต้ไม่ได้
    fn next(&mut self, table: *mut u64, index: usize) -> *mut u64 {
        unsafe {
            let entry = table.add(index);
            if *entry & PRESENT == 0 {
                let new: Box<Page> = zeroed_box();
                *entry = new.0.as_ptr() as u64 | PRESENT | WRITABLE | USER;
                self.tables.push(new);
            }
            (*entry & ADDRESS) as *mut u64
        }
    }

    // หน้า 4 KiB ของโปรแกรมที่ address (ยังไม่มี = จอง RAM ใหม่แล้ว map ให้) คืน pointer ไปที่ RAM นั้น
    pub fn page(&mut self, address: u64) -> Option<*mut u8> {
        let address = address & !0xFFF;
        if let Some(frame) = self.frames.get_mut(&address) {
            return Some(frame.0.as_mut_ptr());
        }
        // เก็บ heap ไว้ให้เคอร์เนลอย่างน้อย 24 MiB เสมอ (desktop, เน็ต, ไฟล์) โปรแกรมขอเกินกว่านั้น = malloc คืน NULL
        if self.frames.len() >= MIN_LIMIT && self.frames.len() >= max_pages() || crate::heap::free_bytes() < KERNEL_RESERVE {
            return None;
        }
        let mut frame: Box<Page> = zeroed_box();
        let physical = frame.0.as_mut_ptr();
        let p4 = self.p4.0.as_mut_ptr() as *mut u64;
        let p3 = self.next(p4, ((address >> 39) & 0x1FF) as usize);
        let p2 = self.next(p3, ((address >> 30) & 0x1FF) as usize);
        let p1 = self.next(p2, ((address >> 21) & 0x1FF) as usize);
        let entry = unsafe { p1.add(((address >> 12) & 0x1FF) as usize) };
        let hole = unsafe { entry.read_volatile() } != 0; // เคยถูก fill_hole อุดไว้
        unsafe { entry.write_volatile(physical as u64 | PRESENT | WRITABLE | USER) };
        self.frames.insert(address, frame);
        if hole {
            tasks::flush_everywhere(self.cr3());
        }
        Some(physical)
    }

    // สำเนาทั้งหมด (fork): หน้าต่อหน้า None = RAM ไม่พอ
    pub fn duplicate(&self) -> Option<AddressSpace> {
        let mut copy = AddressSpace::new();
        for (&address, frame) in &self.frames {
            let page = copy.page(address)?;
            unsafe { core::ptr::copy_nonoverlapping(frame.0.as_ptr(), page, 4096) };
        }
        Some(copy)
    }

    pub fn has(&self, address: u64) -> bool {
        self.frames.contains_key(&(address & !0xFFF))
    }

    pub fn page_count(&self) -> usize {
        self.frames.len()
    }

    // บอกว่าเป็นโปรแกรม Linux: หน้าของมันหายไประหว่างที่เคอร์เนลใช้อยู่ได้ (มี munmap)
    pub fn mark_linux(&mut self) {
        let entry = unsafe { (self.p4.0.as_mut_ptr() as *mut u64).add((USER_BASE >> 39) as usize) };
        unsafe { *entry |= LINUX_MARK };
    }

    // ถอดทุกหน้าในช่วงออก (munmap) แล้วคืน RAM
    // แต่ละคอร์จำตารางหน้าที่เคยอ่านไว้เอง (TLB): ต้องให้ทุกคอร์ที่รัน thread ของโปรแกรมนี้ลืมก่อน
    // ไม่งั้น thread อื่นยังเขียนลง RAM ที่เราเอาไปให้คนอื่นแล้วได้
    pub fn unmap(&mut self, start: u64, end: u64) {
        let pages: Vec<u64> = self.frames.range(start & !0xFFF..end).map(|(&a, _)| a).collect();
        if pages.is_empty() {
            return;
        }
        let mut gone = Vec::with_capacity(pages.len());
        for address in pages {
            let mut table = self.p4.0.as_mut_ptr() as *mut u64;
            unsafe {
                for shift in [39, 30, 21] {
                    table = (*table.add((address >> shift & 0x1FF) as usize) & ADDRESS) as *mut u64;
                }
                table.add((address >> 12 & 0x1FF) as usize).write_volatile(0);
            }
            gone.extend(self.frames.remove(&address));
        }
        tasks::flush_everywhere(self.cr3());
        drop(gone); // คืน RAM หลังไม่มีใครเห็นหน้าเหล่านี้แล้วเท่านั้น
    }

    // ก๊อปข้อมูลลงหน่วยความจำของโปรแกรม (ข้ามหน้าได้)
    pub fn copy_in(&mut self, mut address: u64, mut data: &[u8], mut zeros: usize) -> Option<()> {
        while !data.is_empty() || zeros > 0 {
            let page = self.page(address)?;
            let offset = (address & 0xFFF) as usize;
            let room = 4096 - offset;
            if !data.is_empty() {
                let n = data.len().min(room);
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), page.add(offset), n) };
                data = &data[n..];
                address += n as u64;
            } else {
                let n = zeros.min(room); // หน้าใหม่เป็นศูนย์อยู่แล้ว แค่ต้องมีหน้า
                zeros -= n;
                address += n as u64;
            }
        }
        Some(())
    }
}

// ช่องในตารางหน้าชั้นล่างสุดของ address ตามที่ CPU เห็นตอนนี้ (อ่านจาก cr3 ตรง ๆ ไม่ใช้กุญแจ: เรียกใน exception ได้)
// คืน (ช่อง P4, pointer ไปช่องชั้นล่าง) None = ยังไม่มีตาราง
fn live_entry(address: u64) -> Option<(u64, *mut u64)> {
    let cr3: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags)) };
    let mut table = (cr3 & ADDRESS) as *mut u64;
    let mut top = 0;
    for shift in [39, 30, 21] {
        let entry = unsafe { table.add((address >> shift & 0x1FF) as usize).read_volatile() };
        if entry & (PRESENT | USER) != PRESENT | USER {
            return None;
        }
        if shift == 39 {
            top = entry;
        }
        table = (entry & ADDRESS) as *mut u64;
    }
    Some((top, unsafe { table.add((address >> 12 & 0x1FF) as usize) }))
}

// ทุกหน้าในช่วงนี้มีจริงไหม (โปรแกรม Linux ส่ง pointer ผิดต้องได้ EFAULT ไม่ใช่ตาย)
pub fn mapped(address: u64, length: u64) -> bool {
    in_user(address, length)
        && (address & !0xFFF..address + length).step_by(4096).all(|page| {
            live_entry(page).is_some_and(|(_, entry)| unsafe { entry.read_volatile() } & (PRESENT | USER) == PRESENT | USER)
        })
}

// ตารางหน้าที่ใช้อยู่ตอนนี้เป็นของโปรแกรม Linux ไหม (หน้าบนสุดของ stack มีเสมอ)
pub fn linux_here() -> bool {
    live_entry(USER_BASE + USER_SIZE - 4096).is_some_and(|(top, _)| top & LINUX_MARK != 0)
}

// หน้าสำรองที่ไม่มีใครสนใจเนื้อหา
static mut SINK: Page = Page([0; 4096]);

// เคอร์เนลแตะหน้าของโปรแกรม Linux ที่เพิ่งถูก thread อื่นคืนไป: เอาหน้าสำรองมาอุดให้ทำต่อจนจบ
// (ตายตรงนี้ไม่ได้ เคอร์เนลอาจถือกุญแจอยู่) ไม่ใส่บิต USER: โปรแกรมเองแตะแล้วยังผิดเหมือนเดิม
pub fn fill_hole(address: u64) -> bool {
    if !in_user(address, 1) {
        return false;
    }
    let Some((top, entry)) = live_entry(address) else { return false };
    if top & LINUX_MARK == 0 {
        return false;
    }
    let sink = &raw const SINK as u64 | PRESENT | WRITABLE;
    let entry = unsafe { core::sync::atomic::AtomicU64::from_ptr(entry) };
    // มีค่าอยู่แล้ว = คอร์อื่นเพิ่งใส่ให้ ลองคำสั่งเดิมใหม่ได้เลย
    !matches!(entry.compare_exchange(0, sink, core::sync::atomic::Ordering::SeqCst, core::sync::atomic::Ordering::SeqCst), Err(v) if v & PRESENT == 0)
}

// ---------- โหลด ELF ----------

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

// คืน (ที่อยู่ทางเข้า, address space, ต้น heap = ท้ายส่วนสุดท้ายของโปรแกรม) หรือข้อความบอกว่าทำไมโหลดไม่ได้
fn load(elf: &[u8]) -> Result<(u64, AddressSpace, u64), &'static str> {
    if elf.len() < 64 || &elf[0..4] != b"\x7fELF" || elf[4] != 2 || u16_at(elf, 0x12) != 0x3E {
        return Err("not a 64-bit x86 ELF program");
    }
    let entry = u64_at(elf, 0x18);
    let phoff = u64_at(elf, 0x20) as usize;
    let phentsize = u16_at(elf, 0x36) as usize;
    let phnum = u16_at(elf, 0x38) as usize;
    let mut space = AddressSpace::new();
    let mut end = USER_BASE;
    let in_user = |a: u64, n: u64| a >= USER_BASE && a.checked_add(n).map_or(false, |end| end <= USER_BASE + USER_SIZE - STACK_PAGES * 4096);
    for i in 0..phnum {
        let ph = phoff + i * phentsize;
        if ph + 56 > elf.len() || u32_at(elf, ph) != 1 {
            continue; // PT_LOAD เท่านั้น
        }
        let (offset, vaddr, file_size, mem_size) = (u64_at(elf, ph + 8) as usize, u64_at(elf, ph + 16), u64_at(elf, ph + 32) as usize, u64_at(elf, ph + 40) as usize);
        if mem_size == 0 {
            continue;
        }
        if !in_user(vaddr, mem_size as u64) || file_size > mem_size || offset + file_size > elf.len() {
            return Err("program wants memory outside the user area");
        }
        space.copy_in(vaddr, &elf[offset..offset + file_size], mem_size - file_size).ok_or("program is too big")?;
        end = end.max(vaddr + mem_size as u64);
    }
    if !in_user(entry, 1) {
        return Err("bad entry point");
    }
    // stack ท้ายช่วง
    let stack_bottom = USER_BASE + USER_SIZE - STACK_PAGES * 4096;
    space.copy_in(stack_bottom, &[], (STACK_PAGES * 4096) as usize).ok_or("out of memory")?;
    Ok((entry, space, (end + 0xFFF) & !0xFFF))
}

// ---------- ช่องรับ/ส่งข้อความระหว่างโปรแกรมกับ terminal ----------

struct Pipe {
    pid: u32,
    output: String,
    input: VecDeque<u8>,
    ready: VecDeque<u8>, // บรรทัดที่กด Enter แล้วแต่โปรแกรมยังอ่านไม่หมด (อ่านทีละไม่กี่ไบต์ก็ได้)
    size: (u16, u16),    // แถว, ช่อง ของหน้าต่าง terminal
    typing: Vec<u8>,     // บรรทัดที่กำลังพิมพ์ ยังไม่กด Enter
    vt: bool,            // โปรแกรม Linux: เข้าใจรหัสควบคุมแบบ VT100 (ย้ายเคอร์เซอร์ สี)
    partial: Vec<u8>,    // ไบต์ท้ายของตัวอักษร UTF-8 ที่ยังมาไม่ครบ
}

pub fn set_vt(pid: u32) {
    if let Some(p) = PIPES.lock().iter_mut().find(|p| p.pid == pid) {
        p.vt = true;
    }
}

pub fn is_vt(pid: u32) -> bool {
    PIPES.lock().iter().any(|p| p.pid == pid && p.vt)
}

// terminal บอกขนาดตัวเอง (โปรแกรมถามได้ จะได้ตัดบรรทัดถูก)
pub fn set_size(pid: u32, rows: u16, columns: u16) {
    let changed = match PIPES.lock().iter_mut().find(|p| p.pid == pid) {
        Some(p) => core::mem::replace(&mut p.size, (rows, columns)) != (rows, columns),
        None => false,
    };
    if changed {
        crate::linux::window_resized(pid);
    }
}

pub fn size(pid: u32) -> (u16, u16) {
    PIPES.lock().iter().find(|p| p.pid == pid).map_or((22, 72), |p| p.size)
}

static PIPES: SpinLock<Vec<Pipe>> = SpinLock::new(Vec::new());

// terminal อ่านข้อความที่โปรแกรมพิมพ์ออกมา
pub fn take_output(pid: u32) -> String {
    PIPES.lock().iter_mut().find(|p| p.pid == pid).map(|p| core::mem::take(&mut p.output)).unwrap_or_default()
}

// terminal ส่งแป้นที่ผู้ใช้กดให้โปรแกรม
pub fn send_input(pid: u32, text: &str) {
    if let Some(p) = PIPES.lock().iter_mut().find(|p| p.pid == pid) {
        p.input.extend(text.bytes());
    }
    tasks::notify_event();
}

// ข้อความจากโปรแกรม Linux (linux.rs) ขึ้น terminal ของมัน ช้าไปเมื่อ terminal ยังไม่ทันอ่าน ไม่ทิ้งข้อความ
pub fn print(pid: u32, bytes: &[u8]) {
    loop {
        if let Some(p) = PIPES.lock().iter_mut().find(|p| p.pid == pid) {
            if p.output.len() < 64 * 1024 {
                p.partial.extend_from_slice(bytes);
                let data = core::mem::take(&mut p.partial);
                match core::str::from_utf8(&data) {
                    Ok(text) => p.output.push_str(text),
                    // ตัวสุดท้ายมาไม่ครบ: เก็บไว้ต่อกับการเขียนครั้งหน้า
                    Err(e) if e.error_len().is_none() => {
                        let (whole, rest) = data.split_at(e.valid_up_to());
                        p.output.push_str(&String::from_utf8_lossy(whole));
                        p.partial = rest.to_vec();
                    }
                    Err(_) => p.output.push_str(&String::from_utf8_lossy(&data)),
                }
                return;
            }
        } else {
            return;
        }
        if tasks::should_stop() {
            return;
        }
        tasks::sleep(1);
    }
}

// มีคนพิมพ์ครบบรรทัดรอให้อ่านไหม
pub fn has_line(pid: u32) -> bool {
    PIPES.lock().iter().any(|p| p.pid == pid && (!p.ready.is_empty() || p.input.iter().any(|&b| matches!(b, b'\n' | b'\r' | 4))))
}

pub fn has_key(pid: u32) -> bool {
    PIPES.lock().iter().any(|p| p.pid == pid && !(p.input.is_empty() && p.ready.is_empty()))
}

// แบบ "raw": ได้แป้นทันทีที่กด ไม่รอ Enter ไม่ขึ้นจอให้ (shell และ editor วาดเอง) None = ยังไม่มี
pub fn try_keys(pid: u32, buffer: &mut [u8]) -> Option<i64> {
    let mut pipes = PIPES.lock();
    let p = pipes.iter_mut().find(|p| p.pid == pid)?;
    let from = if p.ready.is_empty() { &mut p.input } else { &mut p.ready };
    let n = from.len().min(buffer.len());
    buffer.iter_mut().zip(from.drain(..n)).for_each(|(o, b)| *o = b);
    (n > 0).then_some(n as i64)
}

pub fn forget(pid: u32) {
    crate::linux::forget(pid);
    crate::audio::forget(pid);
    crate::usergfx::forget(pid);
    // โปรแกรมจบ = เลิกทุกงานโหลดของมัน (หยุดงานเบื้องหลังด้วย ไม่ให้โหลดต่อเปล่า ๆ)
    let running: Vec<u32> = {
        let mut fetches = FETCHES.lock();
        let tasks = fetches.iter().filter(|f| f.pid == pid && f.result.is_none()).filter_map(|f| f.task).collect();
        fetches.retain(|f| f.pid != pid);
        tasks
    };
    for task in running {
        let _ = tasks::stop(task);
    }
    PIPES.lock().retain(|p| p.pid != pid);
    PROCS.lock().retain(|p| p.pid != pid);
}

// ---------- ข้อมูลของแต่ละโปรแกรม (แบบ "process control block" ของ Unix แต่เล็กมาก) ----------

// ไฟล์ที่โปรแกรมเปิดอยู่: อ่านทั้งไฟล์มาไว้ใน RAM ตอน open เขียนกลับตอน close (ง่ายและปลอดภัยกับ FAT/USB:
// ไฟล์บนดิสก์เปลี่ยนครั้งเดียวตอนปิด ไม่ค้างครึ่ง ๆ) ไฟล์ใหญ่สุด = fs::MAX_FILE
struct OpenFile {
    path: String,
    data: crate::fs::Data,
    pos: usize,
    readable: bool,
    writable: bool,
    append: bool,
    dirty: bool,
}

struct Proc {
    pid: u32,
    cwd: String,
    args: String, // บรรทัดคำสั่งทั้งบรรทัด เช่น "lua hello.lua" (libc แยกเป็น argv เอง)
    heap_start: u64,
    brk: u64,                     // ท้าย heap ปัจจุบัน (malloc ของ libc ขยายด้วย system call brk)
    files: Vec<Option<OpenFile>>, // เลข fd = ตำแหน่งในนี้ (0 1 2 = แป้นพิมพ์/จอ จองไว้)
}

static PROCS: SpinLock<Vec<Proc>> = SpinLock::new(Vec::new());

// เลข error แบบ Linux (คืนเป็นค่าลบ เช่น -2 = ไม่มีไฟล์) libc แปลงเป็น errno
const EIO: i64 = 5;
const ENOENT: i64 = 2;
const EBADF: i64 = 9;
const ENOMEM: i64 = 12;
const EACCES: i64 = 13;
const ENODEV: i64 = 19;
const EEXIST: i64 = 17;
const EISDIR: i64 = 21;
const EINVAL: i64 = 22;
const EMFILE: i64 = 24;
const EFBIG: i64 = 27;
const EXDEV: i64 = 18; // โปรแกรมเจอเลขนี้จะก๊อปแล้วลบแทน
const ELOOP: i64 = 40;
const ENOSPC: i64 = 28;
const EROFS: i64 = 30;
const ENOTEMPTY: i64 = 39;
const ERANGE: i64 = 34;
const EAGAIN: i64 = 11;
const EINTR: i64 = 4;
const ETIMEDOUT: i64 = 110;

pub fn errno(e: crate::fs::FsError) -> i64 {
    use crate::fs::FsError::*;
    -match e {
        NotFound | NoFolder => ENOENT,
        InvalidName => EINVAL,
        Exists => EEXIST,
        IsFolder => EISDIR,
        NotEmpty => ENOTEMPTY,
        ReadOnly => EROFS,
        DiskFull => ENOSPC,
        TooBig => EFBIG,
        Denied => EACCES,
        CrossDisk => EXDEV,
        Loop => ELOOP,
        Special => EINVAL,
        DiskIo | Damaged | Stopped => EIO,
    }
}

// flags ของ open (ค่าเดียวกับ Linux)
const O_ACCMODE: u64 = 3;
const O_WRONLY: u64 = 1;
const O_RDWR: u64 = 2;
const O_CREAT: u64 = 0x40;
const O_TRUNC: u64 = 0x200;
const O_APPEND: u64 = 0x400;
const MAX_FDS: usize = 32;

// ทำงานกับข้อมูลของโปรแกรมที่กำลังรัน
fn with_proc<R>(pid: u32, f: impl FnOnce(&mut Proc) -> R) -> Option<R> {
    PROCS.lock().iter_mut().find(|p| p.pid == pid).map(f)
}

// เขียนไฟล์ที่แก้แล้วกลับลงระบบไฟล์ (ตอน close หรือโปรแกรมจบ)
fn flush(file: &OpenFile) -> i64 {
    if !file.dirty {
        return 0;
    }
    match crate::fs::store_any(&file.path, file.data.clone()) {
        Ok(()) => 0,
        Err(e) => errno(e),
    }
}

fn flush_all(pid: u32) {
    let files: Vec<OpenFile> = with_proc(pid, |p| p.files.iter_mut().filter_map(|f| f.take()).collect()).unwrap_or_default();
    for file in &files {
        flush(file);
    }
}

// ---------- เริ่มโปรแกรม ----------

// งาน (task) ของโปรแกรมเรียกฟังก์ชันนี้: โหลด ELF แล้วกระโดดเข้า ring 3 (ไม่กลับมาอีก ยกเว้นโหลดไม่สำเร็จ)
// size = ขนาดหน้าต่าง terminal (แถว, ช่อง) ต้องถูกตั้งแต่คำสั่งแรก: vi จองที่เก็บภาพจากค่านี้
// path = ไฟล์ที่โหลดมา (โปรแกรม Linux ถามได้ว่าตัวเองอยู่ไหน) args = บรรทัดคำสั่งที่พิมพ์ ซึ่งอาจเรียกคนละชื่อกับไฟล์
pub fn run(elf: Vec<u8>, path: String, cwd: String, args: String, size: (u16, u16)) -> String {
    let pid = tasks::current_id();
    PIPES.lock().push(Pipe { pid, output: String::new(), input: VecDeque::new(), ready: VecDeque::new(), size, typing: Vec::new(), vt: false, partial: Vec::new() });
    if crate::linux::is_linux(&elf) {
        return match crate::linux::prepare(&elf, &path, &cwd, &args) {
            Ok((space, entry, rsp)) => {
                drop((elf, path, cwd, args));
                enter(space, entry, rsp)
            }
            Err(message) => message,
        };
    }
    let (entry, space, heap_start) = match load(&elf) {
        Ok(x) => x,
        Err(message) => return String::from(message),
    };
    drop(elf);
    let mut files = Vec::new();
    files.resize_with(3, || None); // fd 0 1 2 ไม่ใช่ไฟล์
    PROCS.lock().push(Proc { pid, cwd, args, heap_start, brk: heap_start, files });
    // ABI ของ x86-64: ตอนเข้าฟังก์ชัน rsp ต้อง = 8 (mod 16) (เหมือนเพิ่งถูก call) ไม่งั้นคำสั่ง SSE แบบ movaps โดน fault
    enter(space, entry, USER_BASE + USER_SIZE - 16 - 8)
}

// งานนี้กลายเป็นโปรแกรม ring 3 ตั้งแต่บรรทัดนี้ (ไม่กลับมาอีก)
fn enter(space: AddressSpace, entry: u64, stack_top: u64) -> ! {
    let space = share(space);
    let cr3 = space.cr3;
    tasks::become_user(space); // จำ address space ไว้ที่งานนี้ (scheduler สลับ CR3 ให้ทุกครั้งที่สลับงาน)
    jump(cr3, entry, stack_top)
}

pub fn share(space: AddressSpace) -> Arc<Space> {
    let (cr3, pages) = (space.cr3(), space.frames.len().into());
    Arc::new(Space { cr3, memory: SpinLock::new(space), pages })
}

// เข้า ring 3 ที่ entry ด้วยรีจิสเตอร์สะอาด (คนเรียกต้องไม่ถือของที่ต้องคืนไว้ เพราะไม่กลับมาอีก)
pub fn jump(cr3: u64, entry: u64, stack_top: u64) -> ! {
    unsafe {
        core::arch::asm!(
            "cli",
            "mov cr3, {cr3}",
            // FPU ของโปรแกรมเริ่มสะอาดแบบที่ C คาดไว้: fninit = x87 ความละเอียด 64 บิต ปิด exception ทุกตัว
            // (ค่าตอนเปิดเครื่องเปิด exception ไว้ คำสั่ง x87 แรกที่ปัดเศษจะค้าง), MXCSR 0x1F80 = ค่ามาตรฐานของ SSE
            "fninit",
            "push 0x1F80",
            "ldmxcsr [rsp]",
            "add rsp, 8",
            "push {ss}",      // เฟรมของ iretq: ss, rsp, rflags, cs, rip
            "push {rsp}",
            "push 0x202",     // rflags: เปิด interrupt
            "push {cs}",
            "push {rip}",
            "xor eax, eax",   // ไม่ให้ค่าในรีจิสเตอร์ของเคอร์เนลรั่วไปถึงโปรแกรม
            "xor ebx, ebx",
            "xor ecx, ecx",
            "xor edx, edx",
            "xor esi, esi",
            "xor edi, edi",
            "xor ebp, ebp",
            "xor r8d, r8d",
            "xor r9d, r9d",
            "xor r10d, r10d",
            "xor r11d, r11d",
            "xor r12d, r12d",
            "xor r13d, r13d",
            "xor r14d, r14d",
            "xor r15d, r15d",
            "iretq",
            cr3 = in(reg) cr3,
            ss = in(reg) crate::gdt::USER_DATA_SELECTOR as u64,
            rsp = in(reg) stack_top,
            cs = in(reg) crate::gdt::USER_CODE_SELECTOR as u64,
            rip = in(reg) entry,
            options(noreturn)
        );
    }
}


// ---------- system call ----------

// เรียกจาก interrupt_dispatch (vector 0x80) interrupt ยังปิดอยู่: จดรีจิสเตอร์ไว้แล้วเปลี่ยนเฟรมให้ไป syscall_entry
pub fn trap(frame: &mut InterruptFrame, fx: *mut u8) {
    if frame.cs & 3 != 3 {
        return; // int 0x80 จากเคอร์เนลเอง: ไม่ใช่ system call
    }
    enter_kernel(frame, fx, syscall_entry);
}

// page fault เพราะ stack ต้องโต: จดรีจิสเตอร์ไว้ แล้วไปขอหน้าเพิ่มใน grow_entry (false = ไม่ใช่งานของโปรแกรม)
pub fn trap_stack_growth(frame: &mut InterruptFrame, fx: *mut u8, address: u64) -> bool {
    frame.error_code = address; // ช่องนี้ไม่มีใครใช้แล้ว ฝากที่อยู่ไปกับรีจิสเตอร์ที่จดไว้
    enter_kernel(frame, fx, grow_entry)
}

extern "C" fn grow_entry() -> ! {
    let context = tasks::user_context();
    let address = context.frame.error_code;
    if !crate::linux::grow_stack(address, 1) {
        tasks::end(Exit::Crashed, Some(alloc::format!("Not enough memory for the stack at {:#x} (rip {:#x})", address, context.frame.rip)));
    }
    if tasks::should_stop() {
        tasks::end(Exit::Stopped, Some(String::from("stopped")));
    }
    return_to_user(&context); // ทำคำสั่งเดิมซ้ำ คราวนี้มีหน้าแล้ว
}

// เปลี่ยนเฟรมให้ interrupt "กลับ" ไปที่ entry บน stack ของงานนี้เอง แทนที่จะกลับไปที่โปรแกรม
fn enter_kernel(frame: &mut InterruptFrame, fx: *mut u8, entry: extern "C" fn() -> !) -> bool {
    let Some(stack_top) = tasks::begin_syscall(frame, fx) else { return false };
    frame.rip = entry as *const () as u64;
    frame.cs = crate::gdt::CODE_SELECTOR as u64;
    frame.ss = 0;
    frame.rsp = stack_top - 8; // ตอนเข้าฟังก์ชัน rsp ต้อง = 8 (mod 16) ตาม ABI
    frame.rflags = 0x202;
    true
}

extern "C" fn syscall_entry() -> ! {
    let mut context = tasks::user_context();
    // เข้ามาทางไหน = พูดภาษาไหน: int 0x80 = โปรแกรมของเรา, คำสั่ง syscall = โปรแกรม Linux
    if context.frame.vector == crate::interrupts::LINUX_VECTOR {
        crate::linux::system_call(&mut context); // แก้รีจิสเตอร์เองทั้งชุดได้ (fork, signal)
    } else {
        let f = &context.frame;
        context.frame.rax = handle(f.rax, f.rdi, f.rsi, f.rdx, f.r10) as u64;
    }
    if tasks::should_stop() {
        tasks::end(Exit::Stopped, Some(String::from("stopped")));
    }
    return_to_user(&context);
}

// ช่วงที่โปรแกรมส่งมาต้องอยู่ในพื้นที่ของ user ทั้งหมด (ไม่งั้นโปรแกรมหลอกให้เคอร์เนลอ่าน/เขียนหน่วยความจำของเคอร์เนลได้)
pub fn user_slice<'a>(address: u64, length: u64) -> Option<&'a mut [u8]> {
    if length > 64 << 20 || address < USER_BASE || address.checked_add(length)? > USER_BASE + USER_SIZE {
        return None;
    }
    // แตะทุกหน้าก่อนหนึ่งครั้ง: หน้าที่ยังไม่ map จะ page fault ตรงนี้ → ปิดโปรแกรมนี้ ระบบไม่เป็นไร
    // ต้องทำก่อนถือกุญแจใด ๆ ไม่งั้นงานตายทั้งที่ถือกุญแจ (เช่น PROCS) แล้วโปรแกรมอื่นค้างหมด
    let mut page = address & !0xFFF;
    while page < address + length {
        unsafe { (page.max(address) as *const u8).read_volatile() };
        page += 4096;
    }
    Some(unsafe { core::slice::from_raw_parts_mut(address as *mut u8, length as usize) })
}

// ช่วงที่อยู่นี้อยู่ในพื้นที่ของโปรแกรมไหม (ไม่ได้เช็กว่ามีหน้าจริง)
pub fn in_user(address: u64, length: u64) -> bool {
    address >= USER_BASE && address.checked_add(length).map_or(false, |end| end <= USER_BASE + USER_SIZE)
}

fn path_of(pid: u32, raw: &[u8]) -> Option<String> {
    // ก๊อปออกมาก่อนตรวจ: thread อื่นของโปรแกรมอาจแก้ข้อความระหว่างที่เราใช้อยู่
    let name = String::from_utf8(raw.to_vec()).ok()?;
    let cwd = with_proc(pid, |p| p.cwd.clone()).unwrap_or_default();
    Some(crate::fs::resolve(&cwd, &name))
}

fn handle(number: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    let pid = tasks::current_process(); // ทุก thread ใช้ไฟล์/หน้าต่าง/ช่องข้อความของโปรแกรมร่วมกัน
    match number {
        0 => {
            flush_all(pid); // ไฟล์ที่ลืมปิด: บันทึกให้ (แบบ Unix ที่ปิดทุก fd ตอนโปรแกรมจบ)
            tasks::end_process(a as i32) // หยุดทุก thread ด้วย
        }
        1 => {
            let Some(bytes) = user_slice(a, b) else { return -1 };
            let copy = bytes.to_vec();
            let text = String::from_utf8_lossy(&copy);
            if let Some(p) = PIPES.lock().iter_mut().find(|p| p.pid == pid) {
                if p.output.len() < 64 * 1024 {
                    p.output.push_str(&text);
                }
            }
            b as i64
        }
        2 => {
            let Some(buffer) = user_slice(a, b) else { return -1 };
            let mut pipes = PIPES.lock();
            let Some(p) = pipes.iter_mut().find(|p| p.pid == pid) else { return 0 };
            let mut n = 0;
            while n < buffer.len() {
                let Some(byte) = p.input.pop_front() else { break };
                buffer[n] = byte;
                n += 1;
            }
            n as i64
        }
        3 => {
            tasks::sleep((a * crate::pic::TIMER_HZ / 1000).max(1));
            0
        }
        4 => pid as i64,
        5 => (crate::pic::ticks() * 1000 / crate::pic::TIMER_HZ) as i64,
        6 => {
            let (Some(name), Some(buffer)) = (user_slice(a, b).and_then(|p| path_of(pid, p)), user_slice(c, d)) else { return -1 };
            match crate::fs::read_any(&name) {
                Ok(data) => {
                    let n = data.len().min(buffer.len());
                    buffer[..n].copy_from_slice(&data[..n]);
                    n as i64
                }
                Err(_) => -1,
            }
        }
        7 => {
            let (Some(name), Some(data)) = (user_slice(a, b).and_then(|p| path_of(pid, p)), user_slice(c, d)) else { return -1 };
            let data = data.to_vec();
            if crate::fs::write_any(&name, &data).is_ok() { 0 } else { -1 }
        }
        8 => brk(pid, a),
        9 => {
            let Some(path) = user_slice(a, b).and_then(|p| path_of(pid, p)) else { return -EINVAL };
            open(pid, path, c)
        }
        10 => {
            let file = with_proc(pid, |p| p.files.get_mut(a as usize).and_then(|f| f.take())).flatten();
            match file {
                Some(f) => flush(&f),
                None if a <= 2 => 0,
                None => -EBADF,
            }
        }
        11 => {
            let Some(buffer) = user_slice(b, c) else { return -EINVAL };
            if a == 0 {
                return read_line(pid, buffer);
            }
            with_proc(pid, |p| match p.files.get_mut(a as usize) {
                Some(Some(f)) if f.readable => {
                    let n = f.data.len().saturating_sub(f.pos).min(buffer.len());
                    buffer[..n].copy_from_slice(&f.data[f.pos..f.pos + n]);
                    f.pos += n;
                    n as i64
                }
                _ => -EBADF,
            })
            .unwrap_or(-EBADF)
        }
        12 => {
            let Some(bytes) = user_slice(b, c) else { return -EINVAL };
            if a == 1 || a == 2 {
                return handle(1, b, c, 0, 0); // จอ = system call write เดิม
            }
            with_proc(pid, |p| match p.files.get_mut(a as usize) {
                Some(Some(f)) if f.writable => {
                    if f.append {
                        f.pos = f.data.len();
                    }
                    let end = f.pos + bytes.len();
                    if end > crate::fs::MAX_FILE {
                        return -EFBIG;
                    }
                    let Ok(data) = crate::fs::own(&mut f.data) else { return -ENOSPC };
                    if end > data.len() {
                        data.resize(end, 0);
                    }
                    data[f.pos..end].copy_from_slice(bytes);
                    f.pos = end;
                    f.dirty = true;
                    bytes.len() as i64
                }
                _ => -EBADF,
            })
            .unwrap_or(-EBADF)
        }
        // lseek(fd, offset, whence): 0 = จากต้นไฟล์, 1 = จากตำแหน่งปัจจุบัน, 2 = จากท้ายไฟล์
        13 => with_proc(pid, |p| match p.files.get_mut(a as usize) {
            Some(Some(f)) => {
                let base = match c {
                    0 => 0,
                    1 => f.pos as i64,
                    2 => f.data.len() as i64,
                    _ => return -EINVAL,
                };
                let new = base + b as i64;
                if new < 0 {
                    return -EINVAL;
                }
                f.pos = new as usize;
                new
            }
            _ => -EBADF,
        })
        .unwrap_or(-EBADF),
        14 => crate::tls::unix_now() as i64, // แบบเร็ว (ไม่อ่าน RTC ทุกครั้ง)
        15 => {
            let Some(path) = user_slice(a, b).and_then(|p| path_of(pid, p)) else { return -EINVAL };
            match crate::fs::remove_any(&path) {
                Ok(()) => 0,
                Err(e) => errno(e),
            }
        }
        16 => {
            let (Some(old), Some(new)) = (user_slice(a, b).and_then(|p| path_of(pid, p)), user_slice(c, d).and_then(|p| path_of(pid, p))) else {
                return -EINVAL;
            };
            match crate::fs::rename_any(&old, &new) {
                Ok(()) => 0,
                Err(e) => errno(e),
            }
        }
        17 => {
            // บรรทัดคำสั่ง: ก๊อปลง buffer คืนความยาวเต็ม (buffer เล็กไป = libc ขอใหม่)
            let Some(buffer) = user_slice(a, b) else { return -EINVAL };
            let args = with_proc(pid, |p| p.args.clone()).unwrap_or_default();
            let n = args.len().min(buffer.len());
            buffer[..n].copy_from_slice(&args.as_bytes()[..n]);
            args.len() as i64
        }
        // ---------- หน้าต่าง (usergfx.rs) ----------
        18 => {
            // d = ความยาวชื่อ (32 บิตล่าง) + บิต 32 = ขนาดตายตัว
            let title = user_slice(c, (d & 0xFFFF_FFFF).min(200)).map(|t| String::from_utf8_lossy(t).into_owned()).unwrap_or_default();
            crate::usergfx::create(pid, a as i32, b as i32, &title, d >> 32 & 1 != 0)
        }
        19 => {
            // pixels = ภาพทั้งหน้าต่างของโปรแกรม (u32 ต่อจุด) ขนาดดูจาก surface ในเคอร์เนลเอง
            let area = Rect::new(c as u32 as i32, (c >> 32) as u32 as i32, d as u32 as i32, (d >> 32) as u32 as i32);
            let Some((w, h)) = crate::usergfx::size(pid, a as u32) else { return -EBADF };
            let Some(bytes) = user_slice(b, w as u64 * h as u64 * 4) else { return -EINVAL };
            if b % 4 != 0 {
                return -EINVAL;
            }
            // &[u8] → &[u32]: align_to แบ่งเป็น (ส่วนหัวที่ไม่ตรงแนว, ส่วนกลาง u32, ส่วนท้าย) ตรวจแล้วว่า b หาร 4 ลงตัว
            let (_, pixels, _) = unsafe { bytes.align_to::<u32>() };
            crate::usergfx::present(pid, a as u32, pixels, area)
        }
        20 => {
            // รอเหตุการณ์ได้ไม่เกิน d ms (0 = ไม่รอ) ระหว่างรอหลับทีละ tick ไม่กิน CPU
            let Some(out) = user_slice(b, core::mem::size_of::<crate::usergfx::Event>() as u64) else { return -EINVAL };
            // ปัดขึ้นเป็น tick ถัดไป: ขอรอ 1-9 ms ต้องได้หลับจริง 1 tick (ปัดลงเป็น 0 = โปรแกรมวนถามรัว ๆ กิน CPU เต็ม)
            let wake = crate::pic::ticks() + (c * crate::pic::TIMER_HZ).div_ceil(1000);
            loop {
                match crate::usergfx::next_event(pid, a as u32) {
                    Err(()) => return -EBADF,
                    Ok(Some(event)) => {
                        // ก๊อปไบต์ของ struct ลงหน่วยความจำของโปรแกรม (ขนาดเท่ากันพอดีเพราะ repr(C))
                        let raw = unsafe { core::slice::from_raw_parts(&event as *const _ as *const u8, out.len()) };
                        out.copy_from_slice(raw);
                        return 1;
                    }
                    Ok(None) if crate::pic::ticks() >= wake => return 0,
                    Ok(None) => {
                        if tasks::should_stop() {
                            tasks::end(Exit::Stopped, Some(String::from("stopped")));
                        }
                        tasks::sleep(1);
                    }
                }
            }
        }
        21 => crate::usergfx::close(pid, a as u32),
        22 => crate::usergfx::resize(pid, a as u32, b as i32, c as i32),
        23 => {
            let title = user_slice(b, c.min(200)).map(|t| String::from_utf8_lossy(t).into_owned()).unwrap_or_default();
            crate::usergfx::set_title(pid, a as u32, &title)
        }
        24 => http_request(a, b),
        // 29 image_size(data, len) = ความกว้าง | ความสูง << 32 (อ่านแค่ส่วนหัว)
        29 => {
            let Some(data) = user_slice(a, b) else { return -EINVAL };
            match crate::image::dimensions(data) {
                Some((w, h)) if w > 0 && h > 0 => (w as i64) | ((h as i64) << 32),
                _ => -EINVAL,
            }
        }
        // 30 image_decode(data, len, out, out_len): ถอด PNG/JPEG/BMP ด้วยตัวถอดของเคอร์เนล ลงบัฟเฟอร์ของโปรแกรม
        // พิกเซลละ 4 ไบต์แบบ 0x00RRGGBB คืน ความกว้าง | ความสูง << 32 (ทำใน task ของโปรแกรมเอง desktop ไม่สะดุด)
        30 => {
            let Some(data) = user_slice(a, b) else { return -EINVAL };
            let image = match crate::image::decode(data) {
                Ok(image) => image,
                Err(_) => return -EINVAL,
            };
            let bytes = image.pixels.len() as u64 * 4;
            if bytes > d || c % 4 != 0 {
                return -ERANGE;
            }
            let Some(out) = user_slice(c, bytes) else { return -EINVAL };
            for (chunk, pixel) in out.chunks_exact_mut(4).zip(image.pixels.iter()) {
                chunk.copy_from_slice(&pixel.to_le_bytes());
            }
            (image.width as i64) | ((image.height as i64) << 32)
        }
        28 => http_poll(pid, a as u32),
        31 => http_cancel(pid, a as u32),
        // ---------- ข้อมูลไฟล์/โฟลเดอร์ (stat, mkdir, opendir ของ libc) ----------
        25 => {
            // stat: เขียน (ขนาด u64, เป็นโฟลเดอร์ u64) ลง c
            let Some(path) = user_slice(a, b).and_then(|p| path_of(pid, p)) else { return -EINVAL };
            let Some(out) = user_slice(c, 16) else { return -EINVAL };
            let (size, dir) = if path.is_empty() {
                (0usize, true)
            } else {
                let fs = crate::fs::FS.lock();
                let name = crate::fs::base_name(&path);
                match fs.list_dir(crate::fs::parent(&path)).into_iter().find(|e| e.name == name) {
                    Some(e) => (if e.is_dir { 0 } else { e.size }, e.is_dir),
                    None => return -ENOENT,
                }
            };
            out[..8].copy_from_slice(&(size as u64).to_le_bytes());
            out[8..].copy_from_slice(&(dir as u64).to_le_bytes());
            0
        }
        26 => {
            let Some(path) = user_slice(a, b).and_then(|p| path_of(pid, p)) else { return -EINVAL };
            match crate::fs::mkdir_any(&path) {
                Ok(()) => 0,
                Err(e) => errno(e),
            }
        }
        27 => {
            // รายชื่อในโฟลเดอร์: "d" หรือ "f" + ชื่อ + \0 ต่อกันไป คืนจำนวนไบต์ (ที่ไม่พอ = -ERANGE)
            let Some(path) = user_slice(a, b).and_then(|p| path_of(pid, p)) else { return -EINVAL };
            {
                let fs = crate::fs::FS.lock();
                if !path.is_empty() && !fs.is_dir(&path) {
                    return -ENOENT;
                }
                if let Err(e) = fs.check(&path, crate::fs::R | crate::fs::X) {
                    return errno(e);
                }
            }
            let list = crate::fs::FS.lock().list_dir(&path);
            let mut data = Vec::new();
            for e in list {
                data.push(if e.is_dir { b'd' } else { b'f' });
                data.extend_from_slice(e.name.as_bytes());
                data.push(0);
            }
            let Some(out) = user_slice(c, d) else { return -EINVAL };
            if data.len() > out.len() {
                return -ERANGE;
            }
            out[..data.len()].copy_from_slice(&data);
            data.len() as i64
        }
        // ---------- thread (ใช้ผ่าน pthread ใน libc) ----------
        // 32 thread_create(ตาราง u64 5 ช่อง: entry, stack, argument, tls, tid) คืนหมายเลข thread
        // tid = ที่อยู่ u32 ที่เคอร์เนลเขียนหมายเลขลงไปตอนสร้าง และเขียน 0 + ปลุกคนรอตอน thread จบ
        32 => {
            let Some(raw) = user_slice(a, 40) else { return -EINVAL };
            let raw = raw.to_vec();
            let v = |i: usize| u64_at(&raw, i * 8);
            if !in_user(v(0), 1) || !in_user(v(1), 0) || !in_user(v(3), 8) || v(4) % 4 != 0 || user_slice(v(4), 4).is_none() {
                return -EINVAL;
            }
            let new = tasks::NewThread { entry: v(0), stack: v(1), argument: v(2), fs_base: v(3), clear_tid: v(4) };
            // ใส่ค่าที่ไม่ใช่ 0 ก่อนสร้าง: thread อาจจบ (เขียน 0) ก่อนที่เราจะได้หมายเลขกลับมา
            unsafe { (v(4) as *mut u32).write_volatile(1) };
            match tasks::spawn_thread(new) {
                Ok(id) => id as i64,
                Err(tasks::ThreadError::Full) => -EAGAIN,
                Err(tasks::ThreadError::NoMemory) => -ENOMEM,
            }
        }
        33 => {
            if tasks::current_id() == pid {
                return -EINVAL; // thread แรกต้องใช้ exit
            }
            tasks::end_thread()
        }
        // 34 futex_wait(address, expected, ms) ms = u64::MAX คือรอไม่จำกัด
        34 => {
            if a % 4 != 0 || user_slice(a, 4).is_none() {
                return -EINVAL;
            }
            let ticks = c.checked_mul(crate::pic::TIMER_HZ).map(|t| t.div_ceil(1000));
            let until = ticks.map_or(u64::MAX, |t| (crate::pic::ticks() + 1).saturating_add(t));
            match tasks::futex_wait(a, b as u32, until) {
                tasks::FutexWait::Woken => 0,
                tasks::FutexWait::Changed => -EAGAIN,
                tasks::FutexWait::TimedOut => -ETIMEDOUT,
                tasks::FutexWait::Signal | tasks::FutexWait::Stopped => -EINTR,
            }
        }
        35 => tasks::futex_wake(a, b as usize) as i64,
        36 => {
            if !in_user(a, 8) {
                return -EINVAL; // ค่าที่ CPU ไม่ยอมรับจะทำให้ wrmsr เกิด exception ในเคอร์เนล
            }
            tasks::set_fs_base(a);
            0
        }
        37 => tasks::current_id() as i64,
        38 => tasks::thread_count() as i64,
        39 => {
            tasks::yield_now();
            0
        }
        40 => tasks::cores() as i64,
        // ---------- ผู้ใช้และสิทธิ์ ----------
        41 => {
            let cred = tasks::cred();
            (cred.uid as i64) | ((cred.gid as i64) << 32)
        }
        42 | 43 => {
            // 42 chmod(path, len, mode), 43 chown(path, len, uid | gid << 32) ค่า u32::MAX = ไม่เปลี่ยน
            let Some(path) = user_slice(a, b).and_then(|p| path_of(pid, p)) else { return -EINVAL };
            let mut fs = crate::fs::FS.lock();
            let result = if number == 42 {
                fs.chmod(&path, c as u16)
            } else {
                fs.stat(&path).and_then(|e| {
                    let keep = |new: u32, old: u32| if new == u32::MAX { old } else { new };
                    fs.chown(&path, keep(c as u32, e.meta.uid), keep((c >> 32) as u32, e.meta.gid))
                })
            };
            result.map_or_else(errno, |_| 0)
        }
        44 => {
            // stat แบบเต็ม: เขียน u64 5 ช่องลง c = ขนาด, เป็นโฟลเดอร์, mode, uid, gid
            let Some(path) = user_slice(a, b).and_then(|p| path_of(pid, p)) else { return -EINVAL };
            let Some(out) = user_slice(c, 40) else { return -EINVAL };
            let found = crate::fs::FS.lock().stat(&path);
            match found {
                Ok(e) => {
                    let values = [e.size as u64, e.is_dir as u64, e.meta.mode as u64, e.meta.uid as u64, e.meta.gid as u64];
                    for (chunk, v) in out.chunks_exact_mut(8).zip(values) {
                        chunk.copy_from_slice(&v.to_le_bytes());
                    }
                    0
                }
                Err(e) => errno(e),
            }
        }
        45 => {
            // ชื่อผู้ใช้ + \0 + บ้าน (/home/ชื่อ) ให้ getenv("USER") / getenv("HOME") ของ libc
            let Some(out) = user_slice(a, b) else { return -EINVAL };
            let Some(user) = crate::users::by_uid(tasks::cred().uid) else { return -ENOENT };
            let text = format!("{}\0/{}", user.name, user.home);
            if text.len() > out.len() {
                return -ERANGE;
            }
            out[..text.len()].copy_from_slice(text.as_bytes());
            text.len() as i64
        }
        // ---------- เสียง (audio.rs) ----------
        // 46 audio_open(rate, channels) คืนหมายเลขสาย
        46 => {
            let name = with_proc(pid, |p| String::from(p.args.split_whitespace().next().map_or("program", crate::fs::base_name))).unwrap_or_default();
            match crate::audio::open(&name, a.min(u32::MAX as u64) as u32, b.min(9) as usize, pid) {
                Some(id) => id as i64,
                None if !crate::audio::ready() => -ENODEV,
                None => -EINVAL,
            }
        }
        // 47 audio_write(สาย, ตัวเลข i16, กี่ไบต์) รอจนใส่ได้หมด
        47 => {
            if !crate::audio::owned(a as u32, pid) {
                return -EBADF;
            }
            let Some(bytes) = user_slice(b, c) else { return -EINVAL };
            let mut block = [0i16; 2048]; // ก๊อปออกมาก่อน: ห้ามแตะหน่วยความจำโปรแกรมขณะถือกุญแจของตัวผสมเสียง
            for part in bytes[..bytes.len() & !1].chunks(4096) {
                for (s, b) in block.iter_mut().zip(part.chunks_exact(2)) {
                    *s = i16::from_le_bytes([b[0], b[1]]);
                }
                if !crate::audio::write_all(a as u32, &block[..part.len() / 2]) {
                    return -EINTR;
                }
            }
            c as i64
        }
        // 48 audio_control(สาย, คำสั่ง, ค่า): 0 ปิดทันที, 1 เล่นที่ค้างให้หมดแล้วปิด, 2 หยุด/เล่นต่อ, 3 ความดัง 0-100,
        //    4 เหลือกี่เฟรมที่ยังไม่ได้เล่น, 5 ทิ้งที่ค้าง
        48 => {
            let id = a as u32;
            if !crate::audio::owned(id, pid) {
                return -EBADF;
            }
            match b {
                0 => crate::audio::close(id),
                1 => {
                    crate::audio::finish(id);
                    while crate::audio::exists(id) && !tasks::should_stop() {
                        tasks::sleep(2);
                    }
                }
                2 => crate::audio::set_paused(id, c != 0),
                3 => crate::audio::set_stream_volume(id, c.min(100) as u8),
                4 => return crate::audio::queued(id) as i64,
                5 => crate::audio::flush(id),
                _ => return -EINVAL,
            }
            0
        }
        // 49 font(ที่เก็บ, กี่ไบต์) ข้อมูลฟอนต์เรียบของระบบ (smooth.rs) คืนขนาดทั้งหมด หรือ 0 = ผู้ใช้เลือกฟอนต์พิกเซล
        // ที่เก็บเล็กเกินไป (เช่น 0) = ไม่ก๊อป แค่บอกขนาด: แอปถามซ้ำเป็นระยะได้ถูก ๆ ว่าผู้ใช้เปลี่ยนใจไหม
        49 => {
            if !crate::smooth::on() {
                return 0;
            }
            let font = crate::letters::data();
            if b as usize >= font.len() {
                let Some(out) = user_slice(a, font.len() as u64) else { return -EINVAL };
                out.copy_from_slice(font);
            }
            font.len() as i64
        }
        // theme() -> 0 = มืด, 1 = สว่าง (แอปวาดตัวเองให้เข้ากับระบบ)
        50 => crate::theme::light() as i64,
        51 => {
            let Some(text) = user_slice(b, c.min(4096)) else { return -EINVAL };
            crate::usergfx::set_menus(pid, a as u32, &String::from_utf8_lossy(text))
        }
        // clipboard(buffer, bytes, 0 = อ่าน / 1 = เขียน): อ่านคืนความยาวทั้งหมด ก๊อปให้เมื่อ buffer พอ
        52 if c == 1 => {
            let Some(text) = user_slice(a, b.min(1 << 20)) else { return -EINVAL };
            crate::clipboard::set(&String::from_utf8_lossy(text));
            0
        }
        52 => {
            let text = crate::clipboard::get();
            if b as usize >= text.len() && !text.is_empty() {
                let Some(out) = user_slice(a, text.len() as u64) else { return -EINVAL };
                out.copy_from_slice(text.as_bytes());
            }
            text.len() as i64
        }
        _ => -1, // ไม่รู้จักบริการนี้
    }
}

// system call 24: ขอเว็บผ่าน HTTP/HTTPS ของเคอร์เนล (http.rs + tls.rs) แทนการให้โปรแกรมทำ TCP/TLS เอง
// โปรแกรมส่ง pointer ไปที่ตาราง u64 8 ช่อง: method, ยาว, url, ยาว, หัวเพิ่ม, ยาว, ข้อมูล (POST), ยาว
// (ช่องข้อมูล pointer 0 = ไม่มี) บิต 0 ของ flags (ตัวที่ 2 ของ syscall) = ตาม redirect ให้
// ผลลัพธ์ = fd ที่อ่านได้เหมือนไฟล์: หน้าตาเหมือนคำตอบ HTTP จริง (บรรทัดสถานะ, หัว, บรรทัดว่าง, เนื้อหา)
// มีหัว X-Final-Url = ที่อยู่สุดท้าย และถ้าเชื่อมต่อไม่ได้ สถานะ = 0 ตามด้วยข้อความบอกสาเหตุ
// โปรแกรมรอในงานของตัวเอง desktop ไม่ค้าง (Ctrl+C ยังหยุดได้เพราะ net.rs เช็ก should_stop)
// บิต 1 ของ flags = แบบไม่รอ (async): เคอร์เนลทำในงานเบื้องหลัง "fetch" แล้วคืนเลขงานทันที
// โปรแกรมถามผลด้วย syscall 28 (http_poll) เป็นระยะ ระหว่างนั้นวาดจอ/รับเมาส์ต่อได้ และโหลดหลายอย่างพร้อมกันได้
// (รูปในหน้าเว็บ CSS ฯลฯ) จำกัด MAX_FETCHES งานพร้อมกันทั้งระบบ เกินคืน -EAGAIN ให้ลองใหม่ทีหลัง
fn http_request(table: u64, flags: u64) -> i64 {
    let follow = flags & 1 != 0;
    let pid = tasks::current_process();
    let Some(raw) = user_slice(table, 64) else { return -EINVAL };
    let mut v = [0u64; 8];
    for (i, x) in v.iter_mut().enumerate() {
        *x = u64::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap());
    }
    let text = |ptr: u64, len: u64| -> Option<String> {
        if len == 0 {
            return Some(String::new());
        }
        user_slice(ptr, len).and_then(|b| String::from_utf8(b.to_vec()).ok())
    };
    let (Some(method), Some(url), Some(headers)) = (text(v[0], v[1].min(16)), text(v[2], v[3].min(8192)), text(v[4], v[5].min(65536)))
    else {
        return -EINVAL;
    };
    let body: Option<Vec<u8>> = if v[6] == 0 {
        None
    } else {
        match user_slice(v[6], v[7]) {
            Some(b) => Some(b.to_vec()), // ก๊อปออกมาก่อน: ระหว่างรอเน็ตไม่ถือ pointer ของโปรแกรมไว้
            None => return -EINVAL,
        }
    };
    let method = if method.is_empty() { String::from("GET") } else { method.to_ascii_uppercase() };
    if flags & 2 != 0 {
        let mut fetches = FETCHES.lock();
        if fetches.iter().filter(|f| f.result.is_none()).count() >= MAX_FETCHES {
            return -EAGAIN;
        }
        let id = NEXT_FETCH.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        fetches.push(Fetch { id, pid, task: None, result: None });
        drop(fetches);
        let spawned = tasks::spawn("fetch", true, move || {
            let started = crate::pic::ticks();
            let data = http_answer(&method, &url, &headers, body.as_deref(), follow);
            // บันทึกลง serial ไว้ดูว่าแต่ละไฟล์ใช้เวลาเท่าไร (ช่วยหาจุดช้าของเว็บเบราว์เซอร์)
            serial_println!("fetch {} {} bytes {} ms", url, data.len(), (crate::pic::ticks() - started) * 10);
            // โปรแกรมจบไปแล้ว = ไม่มีช่องรอ ทิ้งผลไปเฉย ๆ
            if let Some(f) = FETCHES.lock().iter_mut().find(|f| f.id == id) {
                f.result = Some(data);
            }
            String::new()
        });
        let Some(task) = spawned else {
            FETCHES.lock().retain(|f| f.id != id);
            return -EAGAIN; // งานเต็มทั้งระบบ
        };
        // ผลส่งกลับทาง FETCHES ไม่มีใครเรียก collect: บอก scheduler ว่าจบแล้วล้างช่องงานทิ้งได้เลย
        // (ไม่งั้นงาน "done" ค้างเต็มตาราง แล้วโหลดอะไรต่อไม่ได้อีก)
        tasks::release(task);
        if let Some(f) = FETCHES.lock().iter_mut().find(|f| f.id == id) {
            f.task = Some(task);
        }
        return id as i64;
    }
    let data = http_answer(&method, &url, &headers, body.as_deref(), follow);
    if tasks::should_stop() {
        tasks::end(Exit::Stopped, Some(String::from("stopped")));
    }
    let file = OpenFile { path: String::new(), data: Arc::new(data), pos: 0, readable: true, writable: false, append: false, dirty: false };
    add_file(pid, file)
}

struct Fetch {
    id: u32,
    pid: u32,
    task: Option<u32>, // งานเบื้องหลังที่กำลังโหลด (ใช้สั่งหยุดตอนยกเลิก)
    result: Option<Vec<u8>>,
}
static FETCHES: SpinLock<Vec<Fetch>> = SpinLock::new(Vec::new());
static NEXT_FETCH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);
const MAX_FETCHES: usize = 6; // โหลดพร้อมกันมากกว่านี้เว็บไม่เร็วขึ้น แต่กิน stack 512 KiB ต่องาน

// syscall 28: งานโหลดเสร็จหรือยัง เสร็จ = คืน fd ของผล (แบบเดียวกับแบบรอ), ยัง = -EAGAIN
// 31 http_cancel(id): เลิกโหลด (เช่นผู้ใช้เปลี่ยนหน้า) หยุดงานเบื้องหลังทันที ช่องโหลดว่างให้คำขอใหม่
fn http_cancel(pid: u32, id: u32) -> i64 {
    let mut fetches = FETCHES.lock();
    let Some(i) = fetches.iter().position(|f| f.id == id && f.pid == pid) else { return -EBADF };
    let fetch = fetches.remove(i);
    drop(fetches);
    if fetch.result.is_none() {
        if let Some(task) = fetch.task {
            let _ = tasks::stop(task); // งานเช็ก should_stop ระหว่างรอเน็ต แล้วจบเอง
        }
    }
    0
}

fn http_poll(pid: u32, id: u32) -> i64 {
    let mut fetches = FETCHES.lock();
    let Some(i) = fetches.iter().position(|f| f.id == id && f.pid == pid) else { return -EBADF };
    if fetches[i].result.is_none() {
        return -EAGAIN;
    }
    let data = fetches.remove(i).result.unwrap_or_default();
    drop(fetches);
    let file = OpenFile { path: String::new(), data: Arc::new(data), pos: 0, readable: true, writable: false, append: false, dirty: false };
    add_file(pid, file)
}

// ขอเว็บ แล้วจัดผลเป็นข้อความแบบคำตอบ HTTP (บรรทัดสถานะ, หัว, บรรทัดว่าง, เนื้อหา)
fn http_answer(method: &str, url: &str, headers: &str, body: Option<&[u8]>, follow: bool) -> Vec<u8> {
    let mut data = Vec::new();
    match crate::http::request(method, url, headers, body, follow) {
        Ok(r) => {
            data.extend_from_slice(format!("HTTP/1.1 {} {}\r\nX-Final-Url: {}\r\n", r.status, r.reason, r.url).as_bytes());
            for (name, value) in &r.headers {
                data.extend_from_slice(format!("{}: {}\r\n", name, value).as_bytes());
            }
            data.extend_from_slice(b"\r\n");
            data.extend_from_slice(&r.body);
        }
        Err(e) => {
            let e = e.replace(['\r', '\n'], " ");
            data.extend_from_slice(format!("HTTP/1.1 0 {}\r\nX-Final-Url: {}\r\n\r\n", e, url).as_bytes());
        }
    }
    data
}

// brk: ย้ายท้าย heap ไปที่ address (0 = แค่ถาม) คืนท้าย heap ใหม่ ทำไม่ได้ = คืนค่าเดิม (แบบ Linux)
// หน้าใหม่ map ให้ทันที (ยังไม่มี "จองตอนแตะ" แบบ demand paging)
fn brk(pid: u32, address: u64) -> i64 {
    let Some((start, old)) = with_proc(pid, |p| (p.heap_start, p.brk)) else { return -ENOMEM };
    let stack_bottom = USER_BASE + USER_SIZE - STACK_PAGES * 4096;
    if address < start || address > stack_bottom - STACK_GUARD {
        return old as i64;
    }
    if address > old {
        let Some(space) = tasks::current_space() else { return old as i64 };
        let mut memory = space.memory.lock();
        let mut page = (old + 0xFFF) & !0xFFF;
        let mut ok = true;
        while page < address {
            if memory.page(page).is_none() {
                ok = false; // เกินโควตา RAM ของโปรแกรม
                break;
            }
            page += 4096;
        }
        space.pages.store(memory.frames.len(), core::sync::atomic::Ordering::Relaxed);
        drop(memory);
        if !ok {
            return old as i64;
        }
    }
    with_proc(pid, |p| p.brk = address);
    address as i64
}

fn open(pid: u32, path: String, flags: u64) -> i64 {
    let mode = flags & O_ACCMODE;
    let (readable, writable) = (mode != O_WRONLY, mode == O_WRONLY || mode == O_RDWR);
    if crate::fs::FS.lock().is_dir(&path) {
        return -EISDIR;
    }
    let data = if flags & O_TRUNC != 0 && writable {
        Arc::default()
    } else {
        match crate::fs::open_any(&path) {
            Ok(d) => d,
            Err(crate::fs::FsError::NotFound) if flags & O_CREAT != 0 && writable => Arc::default(),
            Err(e) => return errno(e),
        }
    };
    // ไฟล์ที่มีอยู่แล้ว: ตรวจสิทธิ์เขียนตั้งแต่เปิด (ไม่งั้นโปรแกรมจะรู้ว่าเขียนไม่ได้ตอนปิดไฟล์ ซึ่งสายไป)
    if writable {
        match crate::fs::FS.lock().check(&path, crate::fs::W) {
            Ok(()) | Err(crate::fs::FsError::NotFound) => {}
            Err(e) => return errno(e),
        }
    }
    let mut file = OpenFile { path, data, pos: 0, readable, writable, append: flags & O_APPEND != 0, dirty: false };
    // สร้างไฟล์ใหม่/ตัดไฟล์ทิ้ง = เขียนลงระบบไฟล์ทันที (โปรแกรมอื่นเห็นว่ามีไฟล์แล้ว และรู้เร็วถ้าเขียนไม่ได้)
    if writable && flags & (O_TRUNC | O_CREAT) != 0 {
        file.dirty = true;
        let e = flush(&file);
        if e < 0 {
            return e;
        }
        file.dirty = false;
    }
    add_file(pid, file)
}

// ใส่ไฟล์ที่เปิดแล้วลงช่อง fd ว่างช่องแรก (0-2 จองไว้ให้ stdin/stdout/stderr)
fn add_file(pid: u32, file: OpenFile) -> i64 {
    with_proc(pid, |p| {
        let fd = match p.files.iter().skip(3).position(|f| f.is_none()) {
            Some(i) => i + 3,
            None if p.files.len() < MAX_FDS => {
                p.files.push(None);
                p.files.len() - 1
            }
            None => return -EMFILE,
        };
        p.files[fd] = Some(file);
        fd as i64
    })
    .unwrap_or(-EBADF)
}

// อ่านแป้นพิมพ์ทีละบรรทัดแบบ terminal ของ Unix ("cooked mode"): พิมพ์อะไรขึ้นจอ (echo), Backspace ลบ,
// ได้บรรทัดครบ (Enter) ค่อยส่งให้โปรแกรม ระหว่างรอหลับไปก่อน ไม่กิน CPU
// (terminal ส่งแต่ละตัวอักษรมาทั้งตัว ไทย 3 ไบต์มาพร้อมกัน จึงแปลงเป็นข้อความได้ทันที)
fn read_line(pid: u32, buffer: &mut [u8]) -> i64 {
    loop {
        let seen = tasks::event_count();
        if let Some(n) = try_line(pid, buffer, true) {
            return n;
        }
        if tasks::should_stop() {
            tasks::end(Exit::Stopped, Some(String::from("stopped")));
        }
        tasks::wait_event(seen, u64::MAX);
    }
}

// เอาแป้นที่กดแล้วมาประกอบเป็นบรรทัด None = ยังไม่ครบ, Some(0) = กด Ctrl+D (จบการพิมพ์)
pub fn try_line(pid: u32, buffer: &mut [u8], show: bool) -> Option<i64> {
    let mut pipes = PIPES.lock();
    let p = pipes.iter_mut().find(|p| p.pid == pid)?;
    let mut echo: Vec<u8> = Vec::new();
    let mut end = false;
    while p.ready.is_empty() && !end {
        let Some(byte) = p.input.pop_front() else { break };
        match byte {
            8 | 127 => {
                // ลบทั้งตัวอักษร: ไบต์ต่อท้ายของ UTF-8 ขึ้นต้นด้วยบิต 10 ลบจนถึงไบต์แรกของตัว
                let mut removed = false;
                while let Some(b) = p.typing.pop() {
                    removed = true;
                    if b & 0xC0 != 0x80 {
                        break;
                    }
                }
                if removed {
                    // ของเรา: \u{8} = ถอยลบหนึ่งช่อง, แบบ VT100: ถอยอย่างเดียว ต้องพิมพ์ช่องว่างทับเอง
                    echo.extend_from_slice(if p.vt { b"\x08 \x08" } else { b"\x08" });
                }
            }
            b'\r' | b'\n' => {
                p.typing.push(b'\n');
                echo.push(b'\n');
                p.ready.extend(p.typing.drain(..));
            }
            4 => {
                end = p.typing.is_empty();
                p.ready.extend(p.typing.drain(..));
            }
            _ if p.typing.len() < 4096 && (byte >= 32 || byte == b'\t') => {
                p.typing.push(byte);
                echo.push(byte);
            }
            _ => {}
        }
    }
    if show && !echo.is_empty() && p.output.len() < 64 * 1024 {
        p.output.push_str(&String::from_utf8_lossy(&echo));
    }
    if end {
        return Some(0);
    }
    let n = p.ready.len().min(buffer.len());
    buffer.iter_mut().zip(p.ready.drain(..n)).for_each(|(o, b)| *o = b);
    (n > 0).then_some(n as i64)
}

// คืนรีจิสเตอร์ทั้งหมดของโปรแกรมแล้วกลับ ring 3 (ลำดับใน InterruptFrame = ลำดับที่ stub ของ interrupt push ไว้)
fn return_to_user(context: &Context) -> ! {
    unsafe {
        core::arch::asm!(
            "cli",
            "fxrstor [{fx}]",
            "mov rsp, {frame}",
            "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
            "pop rdi", "pop rsi", "pop rbp", "pop rbx", "pop rdx", "pop rcx", "pop rax",
            "add rsp, 16",
            "iretq",
            fx = in(reg) context.fx.as_ptr(),
            frame = in(reg) &context.frame as *const InterruptFrame,
            options(noreturn)
        );
    }
}

// โปรแกรมที่มากับ OS (build.ps1 คอมไพล์จาก user/ แล้วฝังไว้ในเคอร์เนล)
pub const BUILT_IN: &[(&str, &[u8])] = &[
    ("hello", include_bytes!("../user/out/hello.elf")),
    ("count", include_bytes!("../user/out/count.elf")),
    ("segv", include_bytes!("../user/out/crash.elf")),
    ("loop", include_bytes!("../user/out/spinner.elf")),
    // โปรแกรมภาษา C (คอมไพล์ด้วย clang + ไลบรารี C ของเราเอง user/libc ผ่าน tools/build_c.py)
];
