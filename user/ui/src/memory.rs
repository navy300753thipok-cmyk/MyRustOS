// memory.rs — heap ของแอป ให้ Vec / String / format! ใช้ได้
//
// ขอหน่วยความจำก้อนใหญ่จากเคอร์เนลด้วย system call brk แล้วแบ่งเอง
// ปัดขนาดเป็นกำลังของสอง (16, 32, 64, ...) แต่ละขนาดมีรายการช่องว่างของตัวเอง: คืนแล้วหยิบใช้ซ้ำได้ทันที
// แอปแบบนี้มี thread เดียว จึงไม่ต้องมีกุญแจ

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;

const BRK: u64 = 8;
const PIECE: usize = 256 * 1024; // ขอทีละก้อน จะได้ไม่เรียกเคอร์เนลบ่อย

struct State {
    free: [usize; 48], // ช่องว่างแรกของแต่ละขนาด (0 = ไม่มี) ช่องว่างเก็บที่อยู่ของช่องถัดไปไว้ในตัวมันเอง
    next: usize,
    end: usize,
}

struct Heap(UnsafeCell<State>);
// SAFETY: โปรแกรมที่ใช้ crate นี้มี thread เดียว
unsafe impl Sync for Heap {}

#[global_allocator]
static HEAP: Heap = Heap(UnsafeCell::new(State { free: [0; 48], next: 0, end: 0 }));

fn class(layout: &Layout) -> usize {
    layout.size().max(layout.align()).max(16).next_power_of_two().trailing_zeros() as usize
}

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let s = &mut *self.0.get();
        let class = class(&layout);
        if class >= 48 {
            return core::ptr::null_mut();
        }
        if s.free[class] != 0 {
            let block = s.free[class];
            s.free[class] = *(block as *const usize);
            return block as *mut u8;
        }
        let size = 1usize << class;
        // ก้อนใหญ่กว่าหนึ่งหน้าเรียงแนวแค่ 4096 ก็พอสำหรับทุกชนิดข้อมูลที่แอปใช้
        let align = size.min(4096).max(layout.align());
        if s.end == 0 {
            s.next = rt::syscall(BRK, 0, 0, 0, 0) as usize;
            s.end = s.next;
        }
        let start = (s.next + align - 1) & !(align - 1);
        if start + size > s.end {
            let want = start + size.max(PIECE);
            if rt::syscall(BRK, want as u64, 0, 0, 0) as usize != want {
                return core::ptr::null_mut(); // เคอร์เนลไม่ให้แล้ว (เกินโควตา)
            }
            s.end = want;
        }
        s.next = start + size;
        start as *mut u8
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        let s = &mut *self.0.get();
        let class = class(&layout);
        *(block as *mut usize) = s.free[class];
        s.free[class] = block as usize;
    }
}
