// pci.rs — หาอุปกรณ์บนบัส PCI (การ์ดแลน การ์ดจอ ฯลฯ ต่ออยู่บนบัสนี้)
//
// แนวคิด OS:
// - อุปกรณ์ PCI แต่ละตัวมี "configuration space" 256 ไบต์ บอกว่าเป็นของบริษัทไหน (vendor id)
//   รุ่นอะไร (device id) และใช้ I/O port / หน่วยความจำช่วงไหน (BAR = Base Address Register)
// - เครื่อง PC อ่าน config space ผ่านพอร์ตสองตัว: เขียน "ที่อยู่" ลง 0xCF8 แล้วอ่าน/เขียนข้อมูลที่ 0xCFC
//   ที่อยู่ประกอบจาก bus (0-255) + slot (0-31) + function (0-7) + offset ในช่องนั้น
// - OS ไล่ถามทุกช่อง ช่องไหนตอบ vendor 0xFFFF แปลว่าไม่มีอุปกรณ์ (นี่คือ "PCI enumeration")

use core::arch::asm;

const CONFIG_ADDRESS: u16 = 0xCF8;
const CONFIG_DATA: u16 = 0xCFC;

// ถามหนึ่งครั้งต้องแตะสองพอร์ต: งานสองงานบนคนละคอร์แทรกกันแล้วจะได้คำตอบของอุปกรณ์ผิดตัว จึงต้องมีกุญแจ
static PORTS: crate::spin::SpinLock<()> = crate::spin::SpinLock::new(());

fn outl(port: u16, value: u32) {
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags)) }
}

fn inl(port: u16) -> u32 {
    let value: u32;
    unsafe { asm!("in eax, dx", out("eax") value, in("dx") port, options(nomem, nostack, preserves_flags)) }
    value
}

// ตำแหน่งของอุปกรณ์บนบัส
#[derive(Clone, Copy)]
pub struct Device {
    pub bus: u8,
    pub slot: u8,
    pub function: u8,
}

impl Device {
    // บิต 31 = เปิดใช้, bus อยู่บิต 16-23, slot บิต 11-15, function บิต 8-10, offset ต้องหาร 4 ลงตัว
    fn address(&self, offset: u8) -> u32 {
        (1 << 31)
            | ((self.bus as u32) << 16)
            | ((self.slot as u32) << 11)
            | ((self.function as u32) << 8)
            | (offset as u32 & 0xFC)
    }

    pub fn read32(&self, offset: u8) -> u32 {
        let _guard = PORTS.lock();
        outl(CONFIG_ADDRESS, self.address(offset));
        inl(CONFIG_DATA)
    }

    pub fn write32(&self, offset: u8, value: u32) {
        let _guard = PORTS.lock();
        outl(CONFIG_ADDRESS, self.address(offset));
        outl(CONFIG_DATA, value);
    }

    // BAR ตัวที่ index (0-5) อยู่ที่ offset 0x10 + 4*index
    pub fn bar(&self, index: u8) -> u32 {
        self.read32(0x10 + index * 4)
    }

    // เปิดให้อุปกรณ์ใช้ I/O port (บิต 0), รีจิสเตอร์แบบหน่วยความจำ (MMIO บิต 1)
    // และอ่าน/เขียน RAM เองได้ (bus master บิต 2 = DMA)
    pub fn enable_io_and_dma(&self) {
        let command = self.read32(0x04) & 0xFFFF;
        self.write32(0x04, command | 0b111);
    }

    pub fn device_id(&self) -> u16 {
        (self.read32(0) >> 16) as u16
    }

    // ที่อยู่ MMIO จาก BAR index (BAR แบบ 64 บิตใช้สองช่องต่อกัน) None = เป็น I/O port หรือไม่มี
    // ที่อยู่เหนือ 4 GiB (firmware UEFI ชอบวางไว้สูง) จะถูก map ให้ใช้ได้ด้วย (paging.rs)
    pub fn mmio_base(&self, index: u8) -> Option<u64> {
        let low = self.bar(index);
        if low & 1 != 0 {
            return None;
        }
        let mut address = (low & !0xF) as u64;
        if (low >> 1) & 0b11 == 0b10 {
            address |= (self.bar(index + 1) as u64) << 32; // 64 บิต
        }
        if address == 0 {
            return None;
        }
        // ขนาดรีจิสเตอร์ไม่รู้แน่ (ต้องเขียน BAR เพื่อวัด) map ไว้ 1 MiB พอสำหรับอุปกรณ์ที่เรามี
        crate::paging::map_device(address, 1 << 20);
        Some(address)
    }

    // I/O port ฐานจาก BAR ตัวแรกที่เป็นแบบ I/O
    pub fn io_base(&self) -> Option<u16> {
        (0..6).map(|i| self.bar(i)).find(|bar| bar & 1 == 1 && bar & !0x3 != 0).map(|bar| (bar & !0x3) as u16)
    }
}

// หาอุปกรณ์ทุกตัวตาม "ประเภท" (class, subclass, prog-if) เช่น 01/06/01 = ดิสก์ AHCI, 0C/03/30 = USB xHCI
// ใช้กับอุปกรณ์มาตรฐานที่ทุกยี่ห้อคุยภาษาเดียวกัน (ไม่ต้องรู้รุ่น)
pub fn find_class(class: u8, subclass: u8, prog_if: u8) -> alloc::vec::Vec<Device> {
    let wanted = (class as u32) << 16 | (subclass as u32) << 8 | prog_if as u32;
    all().into_iter().filter(|d| d.read32(0x08) >> 8 == wanted).collect()
}

pub fn all() -> alloc::vec::Vec<Device> {
    let mut found = alloc::vec::Vec::new();
    for bus in 0..=255u8 {
        for slot in 0..32u8 {
            for function in 0..8u8 {
                let d = Device { bus, slot, function };
                if d.read32(0) & 0xFFFF == 0xFFFF {
                    if function == 0 {
                        break;
                    }
                    continue;
                }
                found.push(d); // offset 0x08: บิต 24-31 = class, 16-23 = subclass, 8-15 = prog-if
                // function 0 ที่ไม่ใช่อุปกรณ์หลาย function (บิต 7 ของ header type) ไม่ต้องดู function อื่น
                if function == 0 && (d.read32(0x0C) >> 16) & 0x80 == 0 {
                    break;
                }
            }
        }
    }
    found
}

// หาอุปกรณ์ตาม vendor id และ device id (ไล่ทุก bus/slot/function)
pub fn find(vendor: u16, device: u16) -> Option<Device> {
    find_any(vendor, &[device])
}

// หาอุปกรณ์ของบริษัท vendor ที่เป็นรุ่นใดรุ่นหนึ่งในรายการ
pub fn find_any(vendor: u16, devices: &[u16]) -> Option<Device> {
    for bus in 0..=255u8 {
        for slot in 0..32u8 {
            for function in 0..8u8 {
                let d = Device { bus, slot, function };
                let id = d.read32(0);
                if id & 0xFFFF == 0xFFFF {
                    if function == 0 {
                        break; // ช่องนี้ว่าง ไม่ต้องดู function อื่น
                    }
                    continue;
                }
                if id & 0xFFFF == vendor as u32 && devices.contains(&((id >> 16) as u16)) {
                    return Some(d);
                }
            }
        }
    }
    None
}
