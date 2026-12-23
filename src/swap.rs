// swap.rs — ที่พักบนดิสก์ของหน้า RAM ที่ไม่ค่อยถูกใช้
//
// แนวคิด OS:
// - RAM เต็ม แต่บางหน้าไม่ถูกแตะมานาน: เขียนลงดิสก์แล้วเอา RAM ไปให้คนที่ต้องใช้ แตะอีกเมื่อไรค่อยอ่านกลับ (vm.rs)
//   ดิสก์ช้ากว่า RAM มาก swap จึงช่วยให้ "ไม่ล่ม" ไม่ได้ช่วยให้เร็ว
// - ที่พักคือไฟล์ /swapfile บน ext4 ของเรา ขนาดคงที่ ใช้ block ของมันตรง ๆ ไม่ผ่าน page cache
//   (ถ้าผ่าน จะต้องใช้ RAM เพื่อคืน RAM) หน้าแรกเป็นหัวแบบเดียวกับ swap ของ Linux
// - แบ่งเป็นช่องละหน้า ช่องหนึ่งมีได้หลายเจ้าของ (หลัง fork) จึงนับผู้ใช้

use crate::spin::SpinLock;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

struct Swap {
    blocks: Vec<(u64, u64)>, // ช่วงของ block บนดิสก์ (เริ่ม, จำนวน) ต่อกันเป็นช่องเรียงกัน
    users: Vec<u16>,         // ช่องนี้มีกี่คนใช้ (ช่อง 0 = หัว ใช้ตลอด)
    used: usize,
    next: usize, // หาช่องว่างต่อจากตรงนี้
}

static SWAP: SpinLock<Option<Swap>> = SpinLock::new(None);

impl Swap {
    // block บนดิสก์ของช่องนี้ และติดกันไปอีกกี่ช่อง
    fn place(&self, mut slot: u64) -> Option<(u64, u64)> {
        for &(start, count) in &self.blocks {
            if slot < count {
                return Some((start + slot, count - slot));
            }
            slot -= count;
        }
        None
    }
}

// เริ่มใช้ไฟล์ที่อยู่ที่ block เหล่านี้ (block ละ 4 KB)
pub fn start(blocks: Vec<(u64, u64)>) -> bool {
    let count: u64 = blocks.iter().map(|b| b.1).sum();
    if count < 16 {
        return false;
    }
    let mut head = vec![0u8; 4096];
    head[1024..1028].copy_from_slice(&1u32.to_le_bytes()); // รุ่น
    head[1028..1032].copy_from_slice(&(count as u32 - 1).to_le_bytes()); // หน้าสุดท้าย
    head[4086..].copy_from_slice(b"SWAPSPACE2");
    if !crate::storage::raw_blocks(blocks[0].0, &mut head, true) {
        return false;
    }
    let mut users = vec![0u16; count as usize];
    users[0] = 1;
    *SWAP.lock() = Some(Swap { blocks, users, used: 1, next: 1 });
    serial_println!("swap: {} MB ready", count >> 8);
    true
}

// (ใช้ไป, ทั้งหมด) เป็นหน้า
pub fn usage() -> (usize, usize) {
    SWAP.lock().as_ref().map_or((0, 0), |s| (s.used - 1, s.users.len() - 1))
}

static MOVED: (AtomicU64, AtomicU64) = (AtomicU64::new(0), AtomicU64::new(0)); // หน้าที่เคยอ่านกลับ / เขียนออก ตั้งแต่เปิดเครื่อง

pub fn moved() -> (u64, u64) {
    (MOVED.0.load(Ordering::Relaxed), MOVED.1.load(Ordering::Relaxed))
}

pub fn free() -> usize {
    if CLOSING.load(Ordering::Relaxed) {
        return 0;
    }
    let (used, total) = usage();
    total - used
}

static CLOSING: AtomicBool = AtomicBool::new(false); // กำลังเลิกใช้: ไม่รับของเพิ่ม

// เลิกใช้ swap: เอาทุกหน้ากลับเข้า RAM ก่อน คืน false = RAM ไม่พอ ยังใช้ต่อ
pub fn stop() -> bool {
    CLOSING.store(true, Ordering::Relaxed);
    let done = crate::vm::bring_back() && usage().0 == 0;
    if done {
        *SWAP.lock() = None;
        crate::fs::release_swap();
        serial_println!("swap: off");
    }
    CLOSING.store(false, Ordering::Relaxed);
    done
}

// ขอ count ช่อง พยายามให้ติดกัน (เขียนรวดเดียวได้)
pub fn take(count: usize) -> Option<Vec<u64>> {
    let mut guard = SWAP.lock();
    let s = guard.as_mut()?;
    if CLOSING.load(Ordering::Relaxed) {
        return None;
    }
    let total = s.users.len();
    if total - s.used < count {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    let mut at = s.next;
    while out.len() < count {
        if at >= total {
            at = 1;
        }
        if s.users[at] == 0 {
            s.users[at] = 1;
            out.push(at as u64);
        }
        at += 1;
    }
    s.used += count;
    s.next = at;
    Some(out)
}

pub fn share(slot: u64) {
    if let Some(users) = SWAP.lock().as_mut().and_then(|s| s.users.get_mut(slot as usize)) {
        *users += 1;
    }
}

// ช่องนี้มีเจ้าของคนเดียวไหม
pub fn is_ours(slot: u64) -> bool {
    SWAP.lock().as_ref().and_then(|s| s.users.get(slot as usize)) == Some(&1)
}

pub fn release(slot: u64) {
    if let Some(s) = SWAP.lock().as_mut() {
        if let Some(users) = s.users.get_mut(slot as usize).filter(|u| **u > 0) {
            *users -= 1;
            s.used -= (*users == 0) as usize;
        }
    }
}

// เขียนหลายหน้า (ช่อง, ที่อยู่จริงของหน้า) ช่องที่ติดกันรวมเป็นการเขียนครั้งเดียว
pub fn write(pages: &[(u64, u64)]) -> bool {
    let mut i = 0;
    while i < pages.len() {
        let Some((block, room)) = SWAP.lock().as_ref().and_then(|s| s.place(pages[i].0)) else { return false };
        let mut n = 1;
        while i + n < pages.len() && (n as u64) < room && pages[i + n].0 == pages[i].0 + n as u64 {
            n += 1;
        }
        let mut data = Vec::with_capacity(n * 4096);
        for (_, frame) in &pages[i..i + n] {
            // SAFETY: vm.rs ถอดหน้านี้ออกจากทุกตารางแล้ว ไม่มีใครแก้ และยังไม่คืน RAM
            data.extend_from_slice(unsafe { core::slice::from_raw_parts(*frame as *const u8, 4096) });
        }
        if !crate::storage::raw_blocks(block, &mut data, true) {
            return false;
        }
        MOVED.1.fetch_add(n as u64, Ordering::Relaxed);
        i += n;
    }
    true
}

// อ่านช่องที่ติดกันตั้งแต่ slot ลงหน้าเหล่านี้ คืนจำนวนที่อ่านได้จริง (0 = ดิสก์มีปัญหา)
// ดิสก์ใช้เวลากับ "หนึ่งคำสั่ง" มากกว่ากับจำนวนไบต์ อ่าน 32 หน้าในคำสั่งเดียวจึงแทบเท่ากับอ่านหน้าเดียว
pub fn read(slot: u64, frames: &[u64]) -> usize {
    let Some((block, room)) = SWAP.lock().as_ref().and_then(|s| s.place(slot)) else { return 0 };
    let n = frames.len().min(room as usize);
    let mut data = vec![0u8; n * 4096];
    if !crate::storage::raw_blocks(block, &mut data, false) {
        return 0;
    }
    for (page, frame) in data.chunks_exact(4096).zip(frames) {
        // SAFETY: หน้าที่เพิ่งขอมา ยังไม่มีใครเห็น
        unsafe { core::ptr::copy_nonoverlapping(page.as_ptr(), *frame as *mut u8, 4096) };
    }
    MOVED.0.fetch_add(n as u64, Ordering::Relaxed);
    n
}
