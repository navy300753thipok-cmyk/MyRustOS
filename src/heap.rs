// heap.rs — ตัวจัดการหน่วยความจำแบบ heap (ให้ Vec, String, Box ของ Rust ใช้ได้)
//
// แนวคิด OS:
// - ก่อนหน้านี้ทุกอย่างต้องจองขนาดตายตัวตอน build (8 หน้าต่าง, 32 ไฟล์, ไฟล์ละ 2 KB)
//   heap = ก้อน RAM ใหญ่ที่แบ่งให้ใครขอก็ได้ตอนโปรแกรมทำงาน ขอเท่าไรให้เท่านั้น ใช้เสร็จก็คืน
// - ต้องรู้ก่อนว่า RAM ช่วงไหนว่างจริง: ถาม GRUB (แผนที่หน่วยความจำ) แล้วเลี่ยงตัวเคอร์เนลกับข้อมูลบูต
// - วิธีแบ่ง RAM (buddy + slab) อยู่ใน buddy.rs ไฟล์นี้หา RAM มาให้มัน และเสียบมันเข้ากับ Rust
//
// กฎ: interrupt handler ห้ามขอหน่วยความจำ (heap ใช้ SpinLock ซึ่งถ้าโดนขัดตอนถือล็อกจะ deadlock)

use crate::buddy::{Heap, PAGE};
use crate::multiboot::{self, MemoryRegion};
use crate::spin::SpinLock;
use core::alloc::{GlobalAlloc, Layout};

const MAX_REGIONS: usize = 32;
const IDENTITY_MAPPED: u64 = 4 << 30; // boot.s map ไว้แค่ 4 GiB แรก เกินนี้ add_high_memory map ให้ทีหลัง

// ข้อมูลสรุปสำหรับคำสั่ง free
#[derive(Clone, Copy)]
pub struct Stats {
    pub start: usize,
    pub size: usize,
    pub used: usize,
    pub peak: usize,
    pub allocations: usize,
    pub free_blocks: usize,
    pub largest_free: usize,
}

static HEAP: SpinLock<Heap> = SpinLock::new(Heap::new());
static START: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

// สำเนาแผนที่หน่วยความจำจาก GRUB (เก็บไว้ให้คำสั่ง mem แสดง)
static REGIONS: SpinLock<([MemoryRegion; MAX_REGIONS], usize)> =
    SpinLock::new(([MemoryRegion { base: 0, length: 0, kind: 0 }; MAX_REGIONS], 0));

// บอก Rust ว่า "ถ้าโค้ดไหนขอหน่วยความจำ (Vec, String, Box) ให้มาขอที่ตัวนี้"
#[global_allocator]
static ALLOCATOR: KernelAllocator = KernelAllocator;

struct KernelAllocator;

// GlobalAlloc = trait ที่ Rust กำหนด: ต้องมี alloc กับ dealloc
// Layout = ขนาดและการจัดตำแหน่ง (align) ที่ผู้ขอต้องการ
unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HEAP.lock().alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HEAP.lock().dealloc(ptr, layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if HEAP.lock().resize(ptr, layout, new_size) {
            return ptr;
        }
        // ขยายที่เดิมไม่ได้: ขอที่ใหม่ ก๊อป แล้วคืนที่เก่า (ก๊อปโดยไม่ถือกุญแจ)
        let new = self.alloc(Layout::from_size_align_unchecked(new_size, layout.align()));
        if !new.is_null() {
            core::ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size));
            self.dealloc(ptr, layout);
        }
        new
    }
}

// ปัด x ขึ้นให้หาร align ลงตัว (align ต้องเป็นกำลังของ 2 เช่น 16 → ใช้ & กับ !(align-1) ได้)
const fn align_up(x: usize, align: usize) -> usize {
    (x + align - 1) & !(align - 1)
}

// ป้ายท้ายเคอร์เนลจาก linker.ld (ใช้แค่ address ของมัน ไม่ได้อ่านค่า)
extern "C" {
    static __kernel_end: u8;
}

// อ่านแผนที่หน่วยความจำ เลือกช่วง RAM ว่างที่ใหญ่ที่สุด แล้วยกให้ heap ทั้งก้อน
// คืน false ถ้าไม่เจอ RAM ที่ใช้ได้
pub fn init(info_addr: usize) -> bool {
    // ห้ามใช้ต่ำกว่าจุดนี้: ตัวเคอร์เนล (เริ่มที่ 16 MiB) และข้อมูลบูตของ GRUB
    let kernel_end = &raw const __kernel_end as usize;
    let info_end = info_addr + multiboot::info_size(info_addr);
    let floor = align_up(kernel_end.max(info_end), 4096) as u64;

    let mut best: (u64, u64) = (0, 0); // (เริ่ม, จบ)
    let mut regions = REGIONS.lock();
    multiboot::memory_map(info_addr, |region| {
        if regions.1 < MAX_REGIONS {
            let index = regions.1;
            regions.0[index] = region;
            regions.1 += 1;
        }
        if region.kind != 1 {
            return;
        }
        // ตัดส่วนที่อยู่ต่ำกว่า floor และสูงกว่า 4 GiB ทิ้ง
        let start = region.base.max(floor);
        let end = (region.base + region.length).min(IDENTITY_MAPPED);
        if end > start && end - start > best.1 - best.0 {
            best = (start, end);
        }
    });
    drop(regions); // drop = ปลดล็อกตอนนี้เลย ไม่ต้องรอจบฟังก์ชัน

    // module ของ GRUB (ชุดโปรแกรม) อยู่ใน RAM ช่วงนี้ด้วย ห้ามยกให้ heap: ถ้าทับก็เลือกส่วนที่เหลือที่ใหญ่กว่า
    multiboot::modules(info_addr, |m_start, m_end| {
        let (m_start, m_end) = (m_start as u64, align_up(m_end, 4096) as u64);
        if m_start < best.1 && m_end > best.0 {
            let below = (best.0, m_start.max(best.0));
            let above = (m_end.min(best.1), best.1);
            best = if below.1 - below.0 >= above.1 - above.0 { below } else { above };
        }
    });

    let start = align_up(best.0 as usize, PAGE);
    START.store(start, core::sync::atomic::Ordering::Relaxed);
    unsafe { HEAP.lock().add(0, start, best.1 as usize) }
}

// RAM ส่วนที่อยู่เหนือ 4 GiB (PC มีช่องว่างของอุปกรณ์อยู่ใต้ 4 GiB RAM 4 GB จึงล้นขึ้นไปราว 1 GB)
// ต้องเรียกหลัง init: ตารางหน้าที่ใช้ map จองจาก heap ส่วนล่าง
// buffer ของอุปกรณ์แบบ 32 บิตต้องอยู่ใต้ 4 GiB: ของเล็กได้ RAM ช่วงล่างก่อนเสมอ ก้อนใหญ่ (เนื้อไฟล์) ไปช่วงบนก่อน
pub fn add_high_memory() {
    let (regions, count) = *REGIONS.lock();
    // เอาช่วงที่ใหญ่ที่สุดช่วงเดียว (เครื่องจริงมีช่วงเดียวอยู่แล้ว)
    let above = regions[..count].iter().filter(|r| r.kind == 1 && r.base + r.length > IDENTITY_MAPPED).max_by_key(|r| r.length);
    if let Some(region) = above {
        // ไม่เกิน 64 GiB: ตารางหน้ากินไม่มากและพอสำหรับทุกเครื่องที่น่าจะเจอ
        let (start, end) = crate::paging::map_memory(region.base.max(IDENTITY_MAPPED), (region.base + region.length).min(64 << 30));
        if start < end {
            unsafe { HEAP.lock().add(1, start as usize, end as usize) };
        }
    }
}

// RAM ทั้งหมดที่ heap ดูแล
pub fn size() -> usize {
    HEAP.lock().size
}

pub fn stats() -> Stats {
    let h = HEAP.lock();
    Stats { start: START.load(core::sync::atomic::Ordering::Relaxed), size: h.size, used: h.used, peak: h.peak, allocations: h.allocations, free_blocks: h.free_blocks, largest_free: h.largest() }
}

// ---------- หน้า RAM ของโปรแกรม (vm.rs) ----------

const FRAME: Layout = unsafe { Layout::from_size_align_unchecked(PAGE, PAGE) };

// ขอหนึ่งหน้า (เนื้อยังไม่ล้าง) โดยต้องเหลือให้เคอร์เนลอย่างน้อย reserve ไบต์ ตัวนับผู้ใช้เริ่มที่ 1
pub fn take_frame(reserve: usize) -> Option<u64> {
    let mut heap = HEAP.lock();
    if heap.size - heap.used < reserve {
        return None;
    }
    let frame = unsafe { heap.alloc(FRAME) };
    if frame.is_null() {
        return None;
    }
    if let Some(refs) = heap.refs(frame as usize) {
        refs.store(1, core::sync::atomic::Ordering::Relaxed);
    }
    Some(frame as u64)
}

pub fn share_frame(frame: u64) {
    if let Some(refs) = HEAP.lock().refs(frame as usize) {
        refs.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
}

pub fn frame_users(frame: u64) -> u32 {
    HEAP.lock().refs(frame as usize).map_or(1, |r| r.load(core::sync::atomic::Ordering::Relaxed))
}

// เลิกใช้หน้านี้ คนสุดท้ายเลิก = คืน RAM
pub fn drop_frame(frame: u64) {
    let mut heap = HEAP.lock();
    if heap.refs(frame as usize).is_none_or(|r| r.fetch_sub(1, core::sync::atomic::Ordering::Relaxed) == 1) {
        unsafe { heap.dealloc(frame as *mut u8, FRAME) };
    }
}

// ไบต์ที่ยังว่าง ใช้กันโปรแกรม user กิน heap จนเคอร์เนลไม่เหลือ
pub fn free_bytes() -> usize {
    let heap = HEAP.lock();
    heap.size - heap.used
}

// เรียก visit กับทุกช่วงในแผนที่หน่วยความจำ
pub fn for_each_region(mut visit: impl FnMut(&MemoryRegion)) {
    let regions = REGIONS.lock();
    for region in &regions.0[..regions.1] {
        visit(region);
    }
}

// ทดสอบตัวเองตอนบูต: ขอแล้วคืนหลายขนาดสลับลำดับ แล้วเช็กว่ากลับมาเหมือนเดิม (ไม่มีรั่ว ไม่แตกเป็นชิ้น)
pub fn self_test() -> bool {
    use alloc::boxed::Box;
    use alloc::vec::Vec;

    let before = stats();
    {
        let mut blocks: Vec<Vec<u8>> = Vec::new();
        for i in 0..200usize {
            // ขนาดต่าง ๆ กัน 1 ถึง ~6 KB เขียนข้อมูลลงไปด้วย
            let size = 1 + (i * 37) % 6000;
            let mut v = Vec::with_capacity(size);
            v.resize(size, i as u8);
            blocks.push(v);
        }
        // คืนเลขคี่ก่อน (ทำให้ heap มีรู) แล้วขอใหม่ให้ลงรูพวกนั้น
        let mut i = 1;
        while i < blocks.len() {
            blocks[i] = Vec::new();
            i += 2;
        }
        // ขอแบบ align 4096 (ทดสอบการจัดตำแหน่ง)
        #[repr(align(4096))]
        struct Page([u8; 4096]);
        let page = Box::new(Page([7; 4096]));
        if (&*page as *const Page as usize) % 4096 != 0 || page.0[4095] != 7 {
            return false;
        }
        // ข้อมูลที่เขียนไว้ต้องยังถูกต้อง (ไม่มีก้อนไหนทับกัน)
        for (i, v) in blocks.iter().enumerate() {
            if v.iter().any(|&b| b != i as u8) {
                return false;
            }
        }
    } // ออกจากบล็อก: blocks และ page ถูก drop = คืนหน่วยความจำทั้งหมด
    let after = stats();
    // buddy เก็บหน้าว่างไว้หนึ่งหน้าต่อขนาด จึงยอมให้ "ใช้อยู่" ต่างได้ไม่กี่หน้า
    after.allocations == before.allocations && after.used <= before.used + 16 * PAGE
}

// ช่วงนี้เป็น RAM ที่ใช้ได้ทั้งช่วงไหม (ตามแผนที่ของตัวบูต)
pub fn is_ram(base: u64, length: u64) -> bool {
    let regions = REGIONS.lock();
    regions.0[..regions.1].iter().any(|r| r.kind == 1 && base >= r.base && base + length <= r.base + r.length)
}
