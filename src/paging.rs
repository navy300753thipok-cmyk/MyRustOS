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

// ตารางชั้นถัดไปของช่อง entry (ยังไม่มี = สร้างใหม่ว่าง ๆ)
fn next_table(entry: &mut u64) -> *mut u64 {
    if *entry & PRESENT == 0 {
        // Box::leak = ไม่คืนหน่วยความจำนี้อีกเลย (ตารางหน้าต้องอยู่ตลอด)
        let table = alloc::boxed::Box::leak(zeroed_box::<Table>());
        *entry = table.0.as_ptr() as u64 | PRESENT | WRITABLE;
    }
    (*entry & ADDRESS) as *mut u64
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
