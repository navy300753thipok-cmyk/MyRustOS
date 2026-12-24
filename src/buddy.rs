// buddy.rs — แกนของ heap: แบ่ง RAM ให้คนขอ เร็วเท่ากันเสมอไม่ว่าจะมีกี่ก้อน
//
// แนวคิด OS (แบบเดียวกับ Linux: buddy + slab):
// - RAM แบ่งเป็นหน้าละ 4096 ไบต์ ทุกหน้ามี "ป้าย" (Tag) อยู่ในตารางแยก บอกว่าหน้านี้ว่างหรือใช้อยู่
// - buddy: หน้าว่างรวมเป็นก้อนขนาด 1, 2, 4, 8, ... หน้า แต่ละขนาดมีรายการของตัวเอง ขอกี่หน้าก็หยิบจากขนาดที่พอดีได้เลย
//   ก้อนขนาด 2^k เริ่มที่เลขหน้าที่หาร 2^k ลงตัวเสมอ มันจึงมี "คู่" (buddy) อยู่ข้าง ๆ ที่เดียว = เลขหน้า XOR 2^k
//   คืนก้อนเมื่อไร ดูแค่คู่ว่าว่างไหม ว่างก็รวมเป็นก้อนใหญ่ขึ้น ทำซ้ำได้ไม่เกิน ~20 ครั้ง ไม่ต้องไล่หาทั้ง RAM
// - slab: ของเล็ก (ไม่เกิน 2 KB ซึ่งคือเกือบทั้งหมดที่ Rust ขอ) เอาหนึ่งหน้ามาซอยเป็นช่องเท่า ๆ กัน
//   ช่องว่างในหน้าต่อกันเป็นสายด้วยเลข 2 ไบต์ที่เขียนไว้ในตัวช่องเอง ขอ = หยิบช่องแรก คืน = ใส่กลับหัวสาย
//
// ไฟล์นี้ไม่รู้จักเคอร์เนล จึงทดสอบบน Windows ได้ (tools/heaptest) heap.rs เป็นคนเอาไปใช้

use core::alloc::Layout;

pub const PAGE: usize = 4096;
const ORDERS: usize = 25; // ก้อนใหญ่สุด 2^24 หน้า = 64 GiB
const NONE: u32 = u32::MAX;
const USED: u8 = 0xFF; // หน้านี้มีคนใช้ หรือเป็นหน้ากลางก้อนว่าง
const END: u16 = u16::MAX;
// ขนาดช่องของ slab: ทุกตัวหาร 16 ลงตัว และเลือกให้เหลือเศษท้ายหน้าน้อย
const CLASSES: [usize; 14] = [16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1360, 2048];
const LARGE: usize = 256; // ตั้งแต่กี่หน้าถือว่าก้อนใหญ่ (1 MB): ไปอยู่ RAM ช่วงบนก่อน

#[derive(Clone, Copy)]
struct Tag {
    order: u8,  // หน้าแรกของก้อนว่าง: ขนาดก้อน = 2^order หน้า
    class: u8,  // หน้าที่เป็น slab: ขนาดช่อง
    used: u16,  // slab: ใช้ไปกี่ช่อง
    free: u16,  // slab: ช่องว่างแรก (นับเป็นหน่วย 16 ไบต์จากต้นหน้า)
    next: u32,  // รายการสองทาง: ก้อนว่างขนาดเดียวกัน หรือ slab ที่ยังไม่เต็มของขนาดเดียวกัน
    prev: u32,  // ระหว่างที่หน้านี้มีคนใช้: ตัวนับผู้ใช้ร่วม (refs)
}

// ช่วงของ RAM ที่มีตารางป้ายของตัวเอง
#[derive(Clone, Copy)]
struct Zone {
    first: usize, // เลขหน้าแรกที่ตารางครอบคลุม
    pages: usize,
    tags: *mut Tag,
    heads: [u32; ORDERS],
}

const NO_ZONE: Zone = Zone { first: 0, pages: 0, tags: core::ptr::null_mut(), heads: [NONE; ORDERS] };

pub struct Heap {
    zones: [Zone; 2], // RAM ต่ำกว่า 4 GiB และที่เหลือ (อุปกรณ์บางตัวเขียนได้แค่ช่วงแรก)
    slabs: [u32; CLASSES.len()], // slab ที่ยังมีช่องว่าง
    pub size: usize,
    pub used: usize,
    pub peak: usize,
    pub allocations: usize,
    pub free_blocks: usize,
}

// SpinLock ต้องการให้ของข้างในส่งข้ามเธรดได้ (Send) แต่ pointer ดิบ Rust ถือว่าไม่ปลอดภัยไว้ก่อน
// unsafe impl = เรารับรองเองว่าใช้ผ่าน SpinLock เสมอ จึงปลอดภัย
unsafe impl Send for Heap {}

// ก้อนนี้เป็นช่องของ slab ขนาดไหน (None = ให้เป็นหน้าเต็ม ๆ) ต้องได้คำตอบเดิมทั้งตอนขอและตอนคืน
fn class_of(layout: &Layout) -> Option<usize> {
    let size = if layout.align() > 16 { layout.size().max(layout.align()).next_power_of_two() } else { layout.size() };
    CLASSES.iter().position(|&c| c >= size)
}

fn pages_of(size: usize) -> usize {
    size.div_ceil(PAGE)
}

impl Heap {
    pub const fn new() -> Heap {
        Heap { zones: [NO_ZONE; 2], slabs: [NONE; CLASSES.len()], size: 0, used: 0, peak: 0, allocations: 0, free_blocks: 0 }
    }

    // ยก RAM ช่วง [start, end) ให้ดูแล ตารางป้ายวางไว้ต้นช่วงนั้นเอง
    // ผู้เรียกรับรองว่าช่วงนี้ว่างจริงและเขียนได้
    pub unsafe fn add(&mut self, zone: usize, start: usize, end: usize) -> bool {
        let (from, to) = (start.div_ceil(PAGE), end / PAGE);
        // เลขหน้าตรงกับที่อยู่จริง (ไม่นับจากต้นช่วง) ก้อน 2^k หน้าจึงจัดตำแหน่ง 2^k หน้าให้เองโดยอัตโนมัติ
        let table = pages_of((to.saturating_sub(from)) * size_of::<Tag>());
        if to <= from + table || self.zones[zone].pages != 0 || to >= NONE as usize {
            return false;
        }
        let tags = (from * PAGE) as *mut Tag;
        for i in 0..to - from {
            tags.add(i).write(Tag { order: USED, class: 0, used: 0, free: END, next: NONE, prev: NONE });
        }
        self.zones[zone] = Zone { first: from, pages: to - from, tags, heads: [NONE; ORDERS] };
        self.size += (to - from) * PAGE;
        self.used += table * PAGE;
        self.free_pages(zone, from + table, to - from - table);
        true
    }

    fn zone_of(&self, page: usize) -> usize {
        (page.wrapping_sub(self.zones[1].first) < self.zones[1].pages) as usize
    }

    unsafe fn tag(&mut self, page: u32) -> &mut Tag {
        let z = &self.zones[self.zone_of(page as usize)];
        &mut *z.tags.add(page as usize - z.first)
    }

    // ขนาดก้อนว่างที่เริ่มตรงหน้านี้พอดี (USED = ไม่มี)
    unsafe fn order_at(&self, zone: usize, page: usize) -> u8 {
        let z = &self.zones[zone];
        if page.wrapping_sub(z.first) < z.pages { (*z.tags.add(page - z.first)).order } else { USED }
    }

    // ---------- buddy ----------

    unsafe fn push(&mut self, zone: usize, page: usize, order: usize) {
        let next = self.zones[zone].heads[order];
        let tag = self.tag(page as u32);
        (tag.order, tag.next, tag.prev) = (order as u8, next, NONE);
        if next != NONE {
            self.tag(next).prev = page as u32;
        }
        self.zones[zone].heads[order] = page as u32;
        self.free_blocks += 1;
    }

    unsafe fn pull(&mut self, zone: usize, page: usize) {
        let tag = self.tag(page as u32);
        let (order, next, prev) = (tag.order as usize, tag.next, tag.prev);
        tag.order = USED;
        if prev == NONE { self.zones[zone].heads[order] = next } else { self.tag(prev).next = next }
        if next != NONE {
            self.tag(next).prev = prev;
        }
        self.free_blocks -= 1;
    }

    // คืนหน้า [page, page + count): แบ่งเป็นก้อน 2^k ที่ใหญ่ที่สุดเท่าที่ลงตัว แล้วรวมกับคู่ของมัน
    unsafe fn free_pages(&mut self, zone: usize, mut page: usize, mut count: usize) {
        while count > 0 {
            let mut order = (page.trailing_zeros() as usize).min(count.ilog2() as usize).min(ORDERS - 1);
            let mut at = page;
            page += 1 << order;
            count -= 1 << order;
            while order < ORDERS - 1 && self.order_at(zone, at ^ 1 << order) == order as u8 {
                self.pull(zone, at ^ 1 << order);
                at &= !(1 << order);
                order += 1;
            }
            self.push(zone, at, order);
        }
    }

    // หน้าว่าง count หน้าติดกัน เริ่มที่เลขหน้าที่หาร align ลงตัว
    unsafe fn take_pages(&mut self, zone: usize, count: usize, align: usize) -> Option<usize> {
        let order = count.max(align).next_power_of_two().ilog2() as usize;
        for o in order..ORDERS {
            let page = self.zones[zone].heads[o];
            if page != NONE {
                let page = page as usize;
                self.pull(zone, page);
                self.free_pages(zone, page + count, (1 << o) - count); // ใช้ไม่หมดก้อน: ที่เหลือคืนทันที
                return Some(page);
            }
        }
        // ไม่มีก้อนเดียวที่ใหญ่พอ แต่ก้อนที่อยู่ติดกันรวมแล้วอาจพอ (ขอก้อนใหญ่ตอน RAM ใกล้เต็ม): ไล่ดูทั้งช่วง
        if count > 1 {
            let (first, end) = (self.zones[zone].first, self.zones[zone].first + self.zones[zone].pages);
            let (mut run, mut at) = (first, first);
            while at < end {
                match self.order_at(zone, at) {
                    USED => {
                        at += 1;
                        run = at;
                    }
                    o => at += 1 << o,
                }
                let start = run.next_multiple_of(align);
                if start + count <= at {
                    self.claim(zone, run, at);
                    self.free_pages(zone, run, start - run);
                    self.free_pages(zone, start + count, at - start - count);
                    return Some(start);
                }
            }
        }
        None
    }

    // เอาก้อนว่างทุกก้อนใน [from, to) ออกจากรายการ
    unsafe fn claim(&mut self, zone: usize, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            let order = self.order_at(zone, at);
            self.pull(zone, at);
            at += 1 << order;
        }
    }

    unsafe fn pages(&mut self, count: usize, align: usize) -> Option<usize> {
        // ก้อนใหญ่เริ่มจาก RAM ช่วงบน เก็บช่วงล่างไว้ให้อุปกรณ์ที่ใช้ได้แค่ 4 GiB แรก
        let order = if count >= LARGE { [1, 0] } else { [0, 1] };
        let page = order.into_iter().find_map(|z| self.take_pages(z, count, align))?;
        self.used += count * PAGE;
        self.peak = self.peak.max(self.used);
        Some(page)
    }

    // ---------- slab ----------

    unsafe fn link_slab(&mut self, page: u32, class: usize) {
        let next = self.slabs[class];
        let tag = self.tag(page);
        (tag.next, tag.prev) = (next, NONE);
        if next != NONE {
            self.tag(next).prev = page;
        }
        self.slabs[class] = page;
    }

    unsafe fn unlink_slab(&mut self, page: u32, class: usize) {
        let (next, prev) = { let t = self.tag(page); (t.next, t.prev) };
        if prev == NONE { self.slabs[class] = next } else { self.tag(prev).next = next }
        if next != NONE {
            self.tag(next).prev = prev;
        }
    }

    unsafe fn take_slot(&mut self, class: usize) -> *mut u8 {
        let size = CLASSES[class];
        if self.slabs[class] == NONE {
            let Some(page) = self.pages(1, 1) else { return core::ptr::null_mut() };
            // ซอยหน้าใหม่: ทุกช่องชี้ไปช่องถัดไป
            let count = PAGE / size;
            for i in 0..count {
                let next = if i + 1 < count { ((i + 1) * size / 16) as u16 } else { END };
                ((page * PAGE + i * size) as *mut u16).write(next);
            }
            let tag = self.tag(page as u32);
            (tag.class, tag.used, tag.free) = (class as u8, 0, 0);
            self.link_slab(page as u32, class);
        }
        let page = self.slabs[class];
        let tag = self.tag(page);
        let slot = (page as usize * PAGE + tag.free as usize * 16) as *mut u8;
        tag.free = (slot as *mut u16).read();
        tag.used += 1;
        if tag.free == END {
            self.unlink_slab(page, class); // เต็มแล้ว: ไม่ต้องอยู่ในรายการ
        }
        slot
    }

    unsafe fn give_slot(&mut self, address: usize, class: usize) {
        let page = (address / PAGE) as u32;
        let tag = self.tag(page);
        debug_assert_eq!(tag.class as usize, class);
        let was_full = tag.free == END;
        (address as *mut u16).write(tag.free);
        tag.free = (address % PAGE / 16) as u16;
        tag.used -= 1;
        let empty = tag.used == 0;
        if was_full {
            self.link_slab(page, class);
        }
        // ว่างทั้งหน้า: คืนให้ buddy แต่เหลือไว้หนึ่งหน้าต่อขนาด (ขอ ๆ คืน ๆ จะได้ไม่ต้องซอยใหม่ทุกครั้ง)
        if empty && !(self.slabs[class] == page && self.tag(page).next == NONE) {
            self.unlink_slab(page, class);
            self.used -= PAGE;
            let zone = self.zone_of(page as usize);
            self.free_pages(zone, page as usize, 1);
        }
    }

    // ---------- ทางเข้า (ความหมายเดียวกับ GlobalAlloc) ----------

    pub unsafe fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let out = match class_of(&layout) {
            Some(class) => self.take_slot(class),
            None => self.pages(pages_of(layout.size()), layout.align().div_ceil(PAGE)).map_or(core::ptr::null_mut(), |p| (p * PAGE) as *mut u8),
        };
        self.allocations += !out.is_null() as usize; // null = ไม่พอ: Rust จะ panic "memory allocation failed"
        out
    }

    // หน้าติดกันจากโซนใต้ 4 GiB เท่านั้น
    pub unsafe fn alloc_low(&mut self, layout: Layout) -> *mut u8 {
        let out = self.take_pages(0, pages_of(layout.size()), 1).map_or(core::ptr::null_mut(), |p| (p * PAGE) as *mut u8);
        self.allocations += !out.is_null() as usize;
        out
    }

    pub unsafe fn dealloc(&mut self, ptr: *mut u8, layout: Layout) {
        self.allocations -= 1;
        match class_of(&layout) {
            Some(class) => self.give_slot(ptr as usize, class),
            None => {
                let (page, count) = (ptr as usize / PAGE, pages_of(layout.size()));
                self.used -= count * PAGE;
                let zone = self.zone_of(page);
                self.free_pages(zone, page, count);
            }
        }
    }

    // คืนส่วนต้นของก้อนที่ขอไป (ptr หาร PAGE ลงตัว ก้อนต้องเป็นแบบหน้าเต็ม) ส่วนที่เหลือยังเป็นของคนขอ
    pub unsafe fn give_front(&mut self, ptr: *mut u8, pages: usize) {
        let page = ptr as usize / PAGE;
        self.used -= pages * PAGE;
        let zone = self.zone_of(page);
        self.free_pages(zone, page, pages);
    }

    // เปลี่ยนขนาดโดยไม่ย้ายที่ (Vec ที่โตขึ้นเรื่อย ๆ ไม่ต้องก๊อปของเดิม) คืน false = ต้องย้าย
    pub unsafe fn resize(&mut self, ptr: *mut u8, layout: Layout, new_size: usize) -> bool {
        let new = Layout::from_size_align_unchecked(new_size, layout.align());
        match (class_of(&layout), class_of(&new)) {
            (Some(a), Some(b)) => return a == b,
            (None, None) => {}
            _ => return false,
        }
        let (page, old, new) = (ptr as usize / PAGE, pages_of(layout.size()), pages_of(new_size));
        let zone = self.zone_of(page);
        if new < old {
            self.used -= (old - new) * PAGE;
            self.free_pages(zone, page + new, old - new);
        } else if new > old {
            // หน้าที่อยู่ถัดไปว่างพอไหม
            let (from, need) = (page + old, page + new);
            let mut at = from;
            while at < need {
                match self.order_at(zone, at) {
                    USED => return false,
                    o => at += 1 << o,
                }
            }
            self.claim(zone, from, at);
            self.free_pages(zone, need, at - need);
            self.used += (new - old) * PAGE;
            self.peak = self.peak.max(self.used);
        }
        true
    }

    // ตัวนับว่าหน้านี้มีกี่ตารางหน้าชี้มา (vm.rs ใช้: หน้าเดียวอยู่ในหลายโปรแกรมได้หลัง fork)
    // หน้าต้องถูกขอไปแบบเต็มหน้าและยังไม่คืน ช่อง prev จึงว่างให้ใช้
    pub fn refs(&self, address: usize) -> Option<&'static core::sync::atomic::AtomicU32> {
        let page = address / PAGE;
        let z = &self.zones[self.zone_of(page)];
        if page.wrapping_sub(z.first) >= z.pages {
            return None;
        }
        // ก้อนว่าง: ช่องนี้เป็นของรายการ ห้ามแตะ (มีคนใช้หน้าที่คืนไปแล้ว = บั๊ก แต่อย่าให้ลามถึงรายการ)
        if unsafe { (*z.tags.add(page - z.first)).order } != USED {
            return None;
        }
        // SAFETY: ตารางป้ายอยู่ตลอดไป และหน้าที่มีคนใช้ไม่มีใครแตะช่องนี้นอกจากผ่านตัวนับนี้
        Some(unsafe { core::sync::atomic::AtomicU32::from_ptr(&raw mut (*z.tags.add(page - z.first)).prev) })
    }

    // ก้อนว่างใหญ่สุด (ไบต์)
    pub fn largest(&self) -> usize {
        (0..ORDERS).rev().find(|&o| self.zones.iter().any(|z| z.heads[o] != NONE)).map_or(0, |o| PAGE << o)
    }
}
