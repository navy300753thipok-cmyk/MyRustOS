// heap.rs — ตัวจัดการหน่วยความจำแบบ heap (ให้ Vec, String, Box ของ Rust ใช้ได้)
//
// แนวคิด OS:
// - ก่อนหน้านี้ทุกอย่างต้องจองขนาดตายตัวตอน build (8 หน้าต่าง, 32 ไฟล์, ไฟล์ละ 2 KB)
//   heap = ก้อน RAM ใหญ่ที่แบ่งให้ใครขอก็ได้ตอนโปรแกรมทำงาน ขอเท่าไรให้เท่านั้น ใช้เสร็จก็คืน
// - ต้องรู้ก่อนว่า RAM ช่วงไหนว่างจริง: ถาม GRUB (แผนที่หน่วยความจำ) แล้วเลี่ยงตัวเคอร์เนลกับข้อมูลบูต
// - วิธีจัดการแบบ "free list": ช่องว่างทุกช่องเก็บหัวข้อมูลเล็ก ๆ ไว้ในตัวมันเอง (ขนาด + ชี้ไปช่องว่างถัดไป)
//   ต่อกันเป็นสายเรียงตาม address
//   - ขอ (alloc): ไล่หาช่องแรกที่ใหญ่พอ (first fit) ตัดส่วนที่ต้องใช้ออก ส่วนที่เหลือคืนเข้าสาย
//   - คืน (dealloc): ใส่กลับเข้าสายตามลำดับ address ถ้าติดกับช่องข้าง ๆ ให้รวมเป็นช่องเดียว
//     (ไม่รวม = RAM จะแตกเป็นชิ้นเล็ก ๆ จนขอก้อนใหญ่ไม่ได้ ทั้งที่รวมกันแล้วว่างพอ)
// - ทุกขนาดและทุก address ปัดเป็นพหุคูณของ 16 จึงไม่มีเศษเล็กกว่า 16 ไบต์ ซึ่งเล็กเกินจะเก็บหัวข้อมูลได้
//
// กฎ: interrupt handler ห้ามขอหน่วยความจำ (heap ใช้ SpinLock ซึ่งถ้าโดนขัดตอนถือล็อกจะ deadlock)

use crate::multiboot::{self, MemoryRegion};
use crate::spin::SpinLock;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;

const UNIT: usize = 16; // หน่วยเล็กสุด = ขนาดหัวข้อมูลช่องว่าง (usize 8 + pointer 8)
const MAX_REGIONS: usize = 32;
const IDENTITY_MAPPED: u64 = 4 << 30; // boot.s map ไว้แค่ 4 GiB แรก เกินนี้ add_high_memory map ให้ทีหลัง

// หัวข้อมูลที่เขียนไว้ "ในตัว" ช่องว่างแต่ละช่อง
// *mut FreeBlock = pointer ดิบ (ไม่มีการตรวจของ Rust) null = ไม่มีช่องถัดไปแล้ว
#[repr(C)]
struct FreeBlock {
    size: usize,
    next: *mut FreeBlock,
}

pub struct Heap {
    head: *mut FreeBlock, // ช่องว่างแรก (address ต่ำสุด)
    start: usize,
    size: usize,
    used: usize,
    peak: usize,         // ใช้มากสุดเท่าที่เคย
    allocations: usize,  // จำนวนก้อนที่ยังไม่ได้คืน
}

// SpinLock ต้องการให้ของข้างในส่งข้ามเธรดได้ (Send) แต่ pointer ดิบ Rust ถือว่าไม่ปลอดภัยไว้ก่อน
// unsafe impl = เรารับรองเองว่าใช้ผ่าน SpinLock เสมอ จึงปลอดภัย
unsafe impl Send for Heap {}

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

static HEAP: SpinLock<Heap> = SpinLock::new(Heap {
    head: null_mut(),
    start: 0,
    size: 0,
    used: 0,
    peak: 0,
    allocations: 0,
});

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
}

// ปัด x ขึ้นให้หาร align ลงตัว (align ต้องเป็นกำลังของ 2 เช่น 16 → ใช้ & กับ !(align-1) ได้)
const fn align_up(x: usize, align: usize) -> usize {
    (x + align - 1) & !(align - 1)
}

impl Heap {
    // ขนาดจริงที่จะตัดให้: อย่างน้อย 16 และปัดเป็นพหุคูณของ 16 (ต้องคำนวณเหมือนกันทั้งตอนขอและตอนคืน)
    fn block_size(layout: &Layout) -> (usize, usize) {
        let size = align_up(layout.size().max(UNIT), UNIT);
        let align = layout.align().max(UNIT);
        (size, align)
    }

    unsafe fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let (size, align) = Self::block_size(&layout);
        let mut prev: *mut FreeBlock = null_mut();
        let mut current = self.head;
        while !current.is_null() {
            let block = current as usize;
            let block_end = block + (*current).size;
            let start = align_up(block, align);
            let end = start + size;
            if end <= block_end {
                // ช่องนี้พอ: เอาออกจากสายก่อน
                let next = (*current).next;
                if prev.is_null() {
                    self.head = next;
                } else {
                    (*prev).next = next;
                }
                // เศษหน้า (จากการจัดตำแหน่ง) และเศษหลัง คืนเข้าสาย
                if start > block {
                    self.add_free(block, start - block);
                }
                if end < block_end {
                    self.add_free(end, block_end - end);
                }
                self.used += size;
                self.peak = self.peak.max(self.used);
                self.allocations += 1;
                return start as *mut u8;
            }
            prev = current;
            current = (*current).next;
        }
        null_mut() // ไม่มีช่องไหนพอ: Rust จะเรียก handle_alloc_error → panic "memory allocation failed"
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8, layout: Layout) {
        let (size, _) = Self::block_size(&layout);
        self.add_free(ptr as usize, size);
        self.used -= size;
        self.allocations -= 1;
    }

    // ใส่ช่องว่างกลับเข้าสาย ตามลำดับ address แล้วรวมกับช่องข้าง ๆ ถ้าติดกัน
    unsafe fn add_free(&mut self, addr: usize, size: usize) {
        let mut prev: *mut FreeBlock = null_mut();
        let mut next = self.head;
        while !next.is_null() && (next as usize) < addr {
            prev = next;
            next = (*next).next;
        }

        let block = addr as *mut FreeBlock;
        (*block).size = size;
        (*block).next = next;
        if prev.is_null() {
            self.head = block;
        } else {
            (*prev).next = block;
        }

        // รวมกับช่องถัดไป ถ้าช่องเราจบตรงที่มันเริ่มพอดี
        if !next.is_null() && addr + size == next as usize {
            (*block).size += (*next).size;
            (*block).next = (*next).next;
        }
        // รวมกับช่องก่อนหน้า ถ้ามันจบตรงที่เราเริ่มพอดี
        if !prev.is_null() && prev as usize + (*prev).size == addr {
            (*prev).size += (*block).size;
            (*prev).next = (*block).next;
        }
    }

    fn stats(&self) -> Stats {
        let mut free_blocks = 0;
        let mut largest_free = 0;
        let mut current = self.head;
        // unsafe: เดินตามสาย pointer ดิบที่เราดูแลเอง
        unsafe {
            while !current.is_null() {
                free_blocks += 1;
                largest_free = largest_free.max((*current).size);
                current = (*current).next;
            }
        }
        Stats {
            start: self.start,
            size: self.size,
            used: self.used,
            peak: self.peak,
            allocations: self.allocations,
            free_blocks,
            largest_free,
        }
    }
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

    let start = align_up(best.0 as usize, UNIT);
    let end = best.1 as usize & !(UNIT - 1);
    if end <= start + UNIT {
        return false;
    }
    let mut heap = HEAP.lock();
    heap.start = start;
    heap.size = end - start;
    unsafe { heap.add_free(start, end - start) };
    true
}

// RAM ส่วนที่อยู่เหนือ 4 GiB (PC มีช่องว่างของอุปกรณ์อยู่ใต้ 4 GiB RAM 4 GB จึงล้นขึ้นไปราว 1 GB)
// ต้องเรียกหลัง init: ตารางหน้าที่ใช้ map จองจาก heap ส่วนล่าง
// first fit หาจากที่อยู่ต่ำก่อนเสมอ ของที่จองตอนบูต (buffer ของอุปกรณ์แบบ 32 บิต) จึงได้ที่ใต้ 4 GiB
pub fn add_high_memory() {
    let (regions, count) = *REGIONS.lock();
    for region in regions[..count].iter().filter(|r| r.kind == 1 && r.base + r.length > IDENTITY_MAPPED) {
        // ไม่เกิน 64 GiB: ตารางหน้ากินไม่มากและพอสำหรับทุกเครื่องที่น่าจะเจอ
        let (start, end) = crate::paging::map_memory(region.base.max(IDENTITY_MAPPED), (region.base + region.length).min(64 << 30));
        if start < end {
            let mut heap = HEAP.lock();
            heap.size += (end - start) as usize;
            unsafe { heap.add_free(start as usize, (end - start) as usize) };
        }
    }
}

// RAM ทั้งหมดที่ heap ดูแล
pub fn size() -> usize {
    HEAP.lock().size
}

pub fn stats() -> Stats {
    HEAP.lock().stats()
}

// ไบต์ที่ยังว่าง (เร็ว ไม่ต้องเดินรายการช่องว่าง) ใช้กันโปรแกรม user กิน heap จนเคอร์เนลไม่เหลือ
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
    after.used == before.used && after.free_blocks == before.free_blocks && after.allocations == before.allocations
}

// ช่วงนี้เป็น RAM ที่ใช้ได้ทั้งช่วงไหม (ตามแผนที่ของตัวบูต)
pub fn is_ram(base: u64, length: u64) -> bool {
    let regions = REGIONS.lock();
    regions.0[..regions.1].iter().any(|r| r.kind == 1 && base >= r.base && base + length <= r.base + r.length)
}
