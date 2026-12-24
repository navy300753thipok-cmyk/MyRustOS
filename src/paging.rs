// paging.rs — map หน่วยความจำเพิ่มนอก 4 GiB แรก (สำหรับรีจิสเตอร์ของอุปกรณ์ที่ firmware วางไว้สูง)
//
// แนวคิด OS:
// - boot.s ตั้งตารางหน้าแบบ "ที่อยู่เสมือน = ที่อยู่จริง" (identity map) ไว้แค่ 4 GiB แรก
//   แต่ firmware UEFI ชอบวางรีจิสเตอร์ของอุปกรณ์ PCI แบบ 64 บิตไว้เหนือ 4 GiB (เช่น 0x8000000000)
//   ถ้าแตะที่อยู่ที่ยังไม่ได้ map = page fault ทันที
// - ตารางหน้า x86-64 มี 4 ชั้น: P4 (512 ช่อง ช่องละ 512 GiB) → P3 (ช่องละ 1 GiB) → P2 (ช่องละ 2 MiB) → P1 (4 KiB)
//   เราเติมแค่ถึงชั้น P2 แล้วใช้ "หน้าใหญ่" 2 MiB (บิต 7) แบบเดียวกับ boot.s
// - หน่วยความจำของอุปกรณ์ต้องปิด cache (บิต PCD + PWT) ไม่งั้น CPU อาจจำค่าเก่าไว้ ไม่อ่านจากอุปกรณ์จริง
// - ตารางใหม่จองจาก heap (อยู่ใต้ 4 GiB ที่ map ไว้แล้ว จึงเขียนผ่านที่อยู่จริงได้ตรง ๆ)

use crate::ahci::zeroed_box;
use crate::spin::SpinLock;

#[repr(C, align(4096))]
struct Table([u64; 512]);

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const WRITE_THROUGH: u64 = 1 << 3;
const NO_CACHE: u64 = 1 << 4;
const HUGE: u64 = 1 << 7;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

static LOCK: SpinLock<()> = SpinLock::new(());

fn cr3() -> u64 {
    let value: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) value) };
    value & ADDRESS
}

// ให้หน่วยความจำของเคอร์เนลทั้งหมดมีที่อยู่ที่สองที่ MIRROR (ตารางชุดเดียวกัน จึงเห็นตรงกันเสมอ) ต้องเรียกก่อน gdt::init
// ทางเข้า/ออก ring 3 (interrupts.rs) อยู่ฝั่งนี้: โปรแกรมที่ใช้ช่วงล่างเองเอาที่อยู่ปกติของเคอร์เนลไปใช้แล้ว
pub fn mirror() {
    unsafe {
        let p4 = cr3() as *mut u64;
        *p4.add((crate::vm::MIRROR >> 39) as usize & 0x1FF) = *p4;
    }
}

// ตารางชั้นถัดไปของช่อง entry (ยังไม่มี = สร้างใหม่ว่าง ๆ)
fn next_table(entry: &mut u64) -> *mut u64 {
    if *entry & PRESENT == 0 {
        // Box::leak = ไม่คืนหน่วยความจำนี้อีกเลย (ตารางหน้าต้องอยู่ตลอด)
        let table = alloc::boxed::Box::leak(zeroed_box::<Table>());
        *entry = table.0.as_ptr() as u64 | PRESENT | WRITABLE;
    }
    (*entry & ADDRESS) as *mut u64
}

// map RAM เหนือ 4 GiB (cache ตามปกติ) ให้ heap ใช้: คืนช่วงที่ใช้ได้จริง ปัดเข้าหาหน้าใหญ่ 2 MiB เต็ม ๆ
// เรียกตอนบูตก่อนมีโปรแกรมหรือคอร์อื่น: ทุกโปรแกรมก๊อปช่อง P4 ของเคอร์เนลไป จึงเห็นตารางชุดเดียวกัน
pub fn map_memory(start: u64, end: u64) -> (u64, u64) {
    let (first, last) = ((start + 0x1F_FFFF) & !0x1F_FFFF, end & !0x1F_FFFF);
    if first >= last {
        return (first, first);
    }
    let _guard = LOCK.lock();
    for page in (first..last).step_by(0x20_0000) {
        unsafe {
            let p4 = cr3() as *mut u64;
            let p3 = next_table(&mut *p4.add((page >> 39) as usize & 0x1FF));
            let p2 = next_table(&mut *p3.add((page >> 30) as usize & 0x1FF));
            *p2.add((page >> 21) as usize & 0x1FF) = page | PRESENT | WRITABLE | HUGE;
        }
    }
    unsafe { core::arch::asm!("mov rax, cr3", "mov cr3, rax", out("rax") _) };
    (first, last)
}

// ทำให้ช่วง [address, address + size) ใช้ได้ (ที่อยู่ใต้ 4 GiB map อยู่แล้ว ไม่ต้องทำอะไร)
pub fn map_device(address: u64, size: u64) {
    if address + size <= 1 << 32 {
        return;
    }
    let _guard = LOCK.lock();
    let mut page = address & !0x1F_FFFF;
    while page < address + size {
        unsafe {
            let p4 = cr3() as *mut u64;
            let p3 = next_table(&mut *p4.add(((page >> 39) & 0x1FF) as usize));
            let p2 = next_table(&mut *p3.add(((page >> 30) & 0x1FF) as usize));
            let entry = p2.add(((page >> 21) & 0x1FF) as usize);
            if *entry & PRESENT == 0 {
                *entry = page | PRESENT | WRITABLE | HUGE | NO_CACHE | WRITE_THROUGH;
            }
        }
        page += 0x20_0000;
    }
    // โหลด CR3 ใหม่ = ล้างความจำตารางหน้าเก่าใน CPU (TLB)
    unsafe { core::arch::asm!("mov rax, cr3", "mov cr3, rax", out("rax") _) };
}

// ---------- หน้ากันชนใต้ stack ----------
// stack โตลงล่าง ถ้าโตเกินที่จองไว้จะเขียนทับของคนอื่นเงียบ ๆ แล้วไปพังที่อื่นแบบหาสาเหตุไม่เจอ
// จึงเอาหน้าล่างสุดของทุก stack ออกจากตารางหน้า: ล้นเมื่อไร CPU แจ้ง page fault ตรงจุดที่ล้นพอดี
// RAM ของเคอร์เนล map เป็นหน้าใหญ่ 2 MiB จะเอาออกแค่ 4 KiB ต้องแตกหน้าใหญ่เป็นตาราง P1 (512 หน้าเล็ก) ก่อน
// ตาราง P1 ไม่คืน: stack อันต่อไปมักได้ RAM ที่เดิม

const GUARD: u64 = 1 << 9; // บิตที่ CPU ไม่ใช้ ให้เราจำว่า "หน้านี้หายไปเพราะเป็นหน้ากันชน"

// ช่องของหน้า 4 KiB ในตารางของเคอร์เนล (split = แตกหน้าใหญ่ให้ถ้าจำเป็น) None = ไม่มีตารางถึงชั้นนั้น
unsafe fn small_entry(address: u64, split: bool) -> Option<*mut u64> {
    let mut table = cr3() as *mut u64;
    for shift in [39, 30] {
        let entry = *table.add((address >> shift) as usize & 0x1FF);
        if entry & PRESENT == 0 || entry & HUGE != 0 {
            return None;
        }
        table = (entry & ADDRESS) as *mut u64;
    }
    let slot = table.add((address >> 21) as usize & 0x1FF);
    let entry = slot.read_volatile();
    if entry & HUGE != 0 {
        if !split {
            return None;
        }
        // เนื้อเหมือนเดิมทุกหน้า คอร์อื่นที่ยังจำแบบหน้าใหญ่อยู่จึงใช้ต่อได้ ไม่ต้องไปบอก
        let small = alloc::boxed::Box::leak(zeroed_box::<Table>());
        for (i, e) in small.0.iter_mut().enumerate() {
            *e = (entry & ADDRESS & !0x1F_FFFF) + i as u64 * 4096 | entry & (WRITABLE | WRITE_THROUGH | NO_CACHE | PRESENT);
        }
        slot.write_volatile(small.0.as_ptr() as u64 | PRESENT | WRITABLE);
    } else if entry & PRESENT == 0 {
        return None;
    }
    Some(((slot.read_volatile() & ADDRESS) as *mut u64).add((address >> 12) as usize & 0x1FF))
}

// เอาหน้านี้ออก/ใส่กลับ (หน้าของ RAM ที่คนเรียกเป็นเจ้าของ)
// คอร์อื่นอาจยังจำหน้าเดิมได้: ใครจะใช้ stack นี้ต้องเรียก forget ก่อน (scheduler ทำให้ทุกครั้งที่สลับงาน)
pub fn set_guard(page: u64, on: bool) {
    let _guard = LOCK.lock();
    unsafe {
        if let Some(entry) = small_entry(page, true) {
            entry.write_volatile(page & ADDRESS | if on { GUARD } else { PRESENT | WRITABLE });
        }
    }
    forget(page);
}

// ให้คอร์นี้ลืมสิ่งที่จำไว้เกี่ยวกับหน้านี้ (TLB)
#[inline]
pub fn forget(page: u64) {
    unsafe { core::arch::asm!("invlpg [{}]", in(reg) page, options(nostack, preserves_flags)) };
}

// ที่อยู่นี้อยู่ในหน้ากันชนไหม (ใช้ใน interrupt ได้: ไม่ถือกุญแจ แค่อ่าน)
pub fn is_guard(address: u64) -> bool {
    unsafe { small_entry(address, false).is_some_and(|e| e.read_volatile() & (PRESENT | GUARD) == GUARD) }
}

// stack ที่อยู่ตลอดไปจาก heap พร้อมหน้ากันชน คืนยอด (คอร์ใหม่ใช้ตอนเริ่มและตอนรับ interrupt)
pub fn permanent_stack(size: usize) -> u64 {
    let layout = core::alloc::Layout::from_size_align(size + 4096, 4096).unwrap();
    let base = unsafe { alloc::alloc::alloc_zeroed(layout) } as u64;
    assert!(base != 0, "out of memory for a stack");
    set_guard(base, true);
    base + size as u64 + 4096
}

// ---------- write-combining สำหรับหน่วยความจำจอ ----------
// หน่วยความจำของอุปกรณ์ปกติเป็นแบบ "ห้าม cache": CPU ต้องส่งทุกคำสั่งเขียนออกไปทีละชิ้นแล้วรอ ช้ามาก
// write-combining (WC) = ให้ CPU สะสมการเขียนที่ติดกันไว้จนเต็ม 64 ไบต์แล้วส่งทีเดียว เหมาะกับจอเพราะเราแค่เขียน ไม่อ่าน
// บอก CPU ผ่านตาราง PAT (Page Attribute Table) 8 ช่อง: ช่อง 4 เดิมซ้ำกับช่อง 0 เราเปลี่ยนเป็น WC
// แล้วตั้งบิต 12 ในหน้าใหญ่ 2 MiB ที่เป็นจอ ให้ใช้ช่อง 4

const PAT_REGISTER: u32 = 0x277;
const HUGE_PAT: u64 = 1 << 12;

fn has_pat() -> bool {
    core::arch::x86_64::__cpuid(1).edx & (1 << 16) != 0
}

// ทุกคอร์ต้องตั้งเหมือนกัน (smp.rs เรียกบนคอร์ใหม่)
pub fn setup_pat() {
    if has_pat() {
        let value = crate::apic::read_msr(PAT_REGISTER);
        crate::apic::write_msr(PAT_REGISTER, value & !(0xFF << 32) | 1 << 32); // 1 = write-combining
    }
}

// เปิด/ปิด WC ให้ช่วงนี้ คืน true ถ้าเป็น WC แล้ว (ช่วงต้องเป็นหน่วยความจำจอล้วน ๆ)
// แตะจอจากคอร์แรกเท่านั้น จึงล้าง TLB แค่คอร์นี้พอ
pub fn set_write_combining(address: u64, size: u64, on: bool) -> bool {
    if !has_pat() || address == 0 || address + size > 1 << 32 {
        return false;
    }
    let _guard = LOCK.lock();
    let first = address & !0x1F_FFFF;
    // หน้า 2 MiB ที่คาบเกี่ยวกับ RAM ปกติ: ไม่แตะ (WC กับ RAM ทำให้ลำดับการเขียนเพี้ยน)
    if (first..address + size).step_by(0x20_0000).any(|page| crate::heap::is_ram(page, 4096)) {
        return false;
    }
    for page in (first..address + size).step_by(0x20_0000) {
        unsafe {
            let p3 = (*(cr3() as *const u64) & ADDRESS) as *const u64;
            let p2 = (*p3.add((page >> 30) as usize & 0x1FF) & ADDRESS) as *mut u64;
            let entry = p2.add((page >> 21) as usize & 0x1FF);
            *entry = if on { *entry | HUGE_PAT } else { *entry & !HUGE_PAT };
        }
    }
    // wbinvd = เขียนของใน cache กลับแล้วทิ้ง (ของเก่าของช่วงนี้อาจค้างอยู่แบบเดิม)
    unsafe { core::arch::asm!("wbinvd", "mov rax, cr3", "mov cr3, rax", out("rax") _) };
    on
}
