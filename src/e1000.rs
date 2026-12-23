// e1000.rs — ไดรเวอร์การ์ดแลน Intel e1000 (82540EM และตระกูลใกล้เคียง)
// QEMU, VirtualBox และ VMware จำลองการ์ดนี้ (QEMU: -nic user,model=e1000)
//
// แนวคิด OS ที่ต่างจาก RTL8139:
// - MMIO (Memory-Mapped I/O): รีจิสเตอร์ของการ์ดถูก "วาง" ไว้ที่ที่อยู่หน่วยความจำช่วงหนึ่ง (จาก BAR0)
//   อ่าน/เขียนรีจิสเตอร์ = อ่าน/เขียนหน่วยความจำที่อยู่นั้น (ต้องใช้ read_volatile/write_volatile
//   เพื่อบอกคอมไพเลอร์ว่าห้ามตัดทิ้งหรือสลับลำดับ เพราะทุกครั้งที่แตะมีผลกับฮาร์ดแวร์)
// - วงแหวน descriptor (descriptor ring): แทนที่จะมีบัฟเฟอร์ก้อนเดียว มีตาราง "ใบสั่งงาน" หลายใบเรียงเป็นวง
//   แต่ละใบบอกที่อยู่บัฟเฟอร์ 1 ก้อน + สถานะ
//   รับ: เราเตรียมใบเปล่าให้การ์ด การ์ดเติมข้อมูลแล้วติ๊ก "เสร็จ" (DD) เราอ่านแล้วคืนใบให้การ์ด (ขยับ tail)
//   ส่ง: เราเขียนใบ (ที่อยู่ + ความยาว) แล้วขยับ tail การ์ดส่งเสร็จก็ติ๊ก DD
//   head = ตำแหน่งที่การ์ดทำถึง, tail = ตำแหน่งที่เราเตรียมถึง (การ์ดทำงานจาก head ไล่ไปจนชน tail)
// การ์ดรุ่นใหม่ ๆ แทบทุกตัว (รวม Realtek RTL8168 ในเครื่องผู้ใช้) ใช้หลักวงแหวนแบบนี้

use crate::pci;
use core::ptr::{read_volatile, write_volatile};

const VENDOR_INTEL: u16 = 0x8086;
// รุ่นที่ใช้ชุดคำสั่งเดียวกัน: 82540EM (QEMU), 82545EM (VMware), 82543GC/82544/82541/82546
const DEVICES: &[u16] = &[0x100E, 0x100F, 0x1004, 0x1008, 0x100C, 0x1015, 0x1026, 0x1076, 0x1079, 0x107C, 0x10D3];

const REG_CTRL: usize = 0x0000;
const REG_STATUS: usize = 0x0008;
const REG_EERD: usize = 0x0014;
const REG_ICR: usize = 0x00C0;
const REG_IMC: usize = 0x00D8;
const REG_RCTL: usize = 0x0100;
const REG_TCTL: usize = 0x0400;
const REG_TIPG: usize = 0x0410;
const REG_RDBAL: usize = 0x2800;
const REG_RDBAH: usize = 0x2804;
const REG_RDLEN: usize = 0x2808;
const REG_RDH: usize = 0x2810;
const REG_RDT: usize = 0x2818;
const REG_TDBAL: usize = 0x3800;
const REG_TDBAH: usize = 0x3804;
const REG_TDLEN: usize = 0x3808;
const REG_TDH: usize = 0x3810;
const REG_TDT: usize = 0x3818;
const REG_MTA: usize = 0x5200;
const REG_RAL: usize = 0x5400;
const REG_RAH: usize = 0x5404;

const RX_COUNT: usize = 32;
const TX_COUNT: usize = 8;
const BUFFER_SIZE: usize = 2048;

// descriptor ฝั่งรับ 16 ไบต์ (รูปแบบตามคู่มือ Intel) #[repr(C)] = วางในหน่วยความจำตามลำดับที่เขียน
#[repr(C)]
#[derive(Clone, Copy)]
struct RxDesc {
    address: u64,
    length: u16,
    checksum: u16,
    status: u8, // บิต 0 = DD (เสร็จ), บิต 1 = EOP (ท้ายเฟรม)
    errors: u8,
    special: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TxDesc {
    address: u64,
    length: u16,
    cso: u8,
    command: u8, // บิต 0 = EOP, บิต 1 = ใส่ CRC ให้, บิต 3 = รายงานสถานะ (RS)
    status: u8,  // บิต 0 = DD
    css: u8,
    special: u16,
}

#[repr(C, align(128))]
struct Rings {
    rx: [RxDesc; RX_COUNT],
    tx: [TxDesc; TX_COUNT],
    rx_buffers: [[u8; BUFFER_SIZE]; RX_COUNT],
    tx_buffers: [[u8; BUFFER_SIZE]; TX_COUNT],
}

const EMPTY_RX: RxDesc = RxDesc { address: 0, length: 0, checksum: 0, status: 0, errors: 0, special: 0 };
const EMPTY_TX: TxDesc = TxDesc { address: 0, length: 0, cso: 0, command: 0, status: 0, css: 0, special: 0 };

static mut RINGS: Rings = Rings {
    rx: [EMPTY_RX; RX_COUNT],
    tx: [EMPTY_TX; TX_COUNT],
    rx_buffers: [[0; BUFFER_SIZE]; RX_COUNT],
    tx_buffers: [[0; BUFFER_SIZE]; TX_COUNT],
};

pub struct E1000 {
    base: usize, // ที่อยู่ MMIO
    pub mac: [u8; 6],
    rx_next: usize,
    tx_next: usize,
}

impl E1000 {
    fn read(&self, reg: usize) -> u32 {
        unsafe { read_volatile((self.base + reg) as *const u32) }
    }

    fn write(&self, reg: usize, value: u32) {
        unsafe { write_volatile((self.base + reg) as *mut u32, value) }
    }

    pub fn init() -> Option<E1000> {
        let device = pci::find_any(VENDOR_INTEL, DEVICES)?;
        device.enable_io_and_dma();
        let base = device.mmio_base(0)?;
        let mut nic = E1000 { base: base as usize, mac: [0; 6], rx_next: 0, tx_next: 0 };

        // รีเซ็ต (CTRL บิต 26) แล้วรอ จากนั้นสั่ง "link up" (บิต 6) + ปรับความเร็วอัตโนมัติ (บิต 5)
        nic.write(REG_CTRL, nic.read(REG_CTRL) | (1 << 26));
        for _ in 0..100_000 {
            if nic.read(REG_CTRL) & (1 << 26) == 0 {
                break;
            }
        }
        nic.write(REG_IMC, 0xFFFF_FFFF); // ปิด interrupt ทุกแบบ (เราใช้ polling)
        let _ = nic.read(REG_ICR);
        nic.write(REG_CTRL, (nic.read(REG_CTRL) | (1 << 6) | (1 << 5)) & !(1 << 3) & !(1 << 31));

        nic.mac = nic.read_mac();
        for i in 0..128 {
            nic.write(REG_MTA + i * 4, 0); // ไม่รับ multicast กลุ่มไหนเป็นพิเศษ
        }

        unsafe {
            let rings = &mut *core::ptr::addr_of_mut!(RINGS);
            for i in 0..RX_COUNT {
                rings.rx[i] = EMPTY_RX;
                rings.rx[i].address = rings.rx_buffers[i].as_ptr() as u64;
            }
            for i in 0..TX_COUNT {
                rings.tx[i] = EMPTY_TX;
                rings.tx[i].address = rings.tx_buffers[i].as_ptr() as u64;
                rings.tx[i].status = 1; // ว่าง (DD = 1)
            }
            let rx_ring = rings.rx.as_ptr() as u64;
            let tx_ring = rings.tx.as_ptr() as u64;
            nic.write(REG_RDBAL, rx_ring as u32);
            nic.write(REG_RDBAH, (rx_ring >> 32) as u32);
            nic.write(REG_RDLEN, (RX_COUNT * 16) as u32);
            nic.write(REG_RDH, 0);
            nic.write(REG_RDT, (RX_COUNT - 1) as u32); // ใบเปล่าให้การ์ดใช้ได้ทุกใบ (เว้นหนึ่ง: head == tail แปลว่าเต็ม)
            nic.write(REG_TDBAL, tx_ring as u32);
            nic.write(REG_TDBAH, (tx_ring >> 32) as u32);
            nic.write(REG_TDLEN, (TX_COUNT * 16) as u32);
            nic.write(REG_TDH, 0);
            nic.write(REG_TDT, 0);
        }
        // รับ: เปิด (บิต 1) + multicast ทุกกลุ่ม (บิต 4, IPv6 ใช้) + broadcast (บิต 15) + ตัด CRC ทิ้งให้ (บิต 26) บัฟเฟอร์ 2048 (บิต 16-17 = 00)
        nic.write(REG_RCTL, (1 << 1) | (1 << 4) | (1 << 15) | (1 << 26));
        // ส่ง: เปิด (บิต 1) + เติมเฟรมสั้นให้ครบ (บิต 3) + ค่ามาตรฐานของ collision
        nic.write(REG_TCTL, (1 << 1) | (1 << 3) | (0x0F << 4) | (0x40 << 12));
        nic.write(REG_TIPG, 0x0060_200A); // ช่องว่างระหว่างเฟรม (ค่าแนะนำในคู่มือ)
        Some(nic)
    }

    // MAC อยู่ในรีจิสเตอร์ RAL/RAH (การ์ดโหลดจาก EEPROM ให้ตอนเปิด) ถ้าว่างค่อยอ่าน EEPROM เอง
    fn read_mac(&self) -> [u8; 6] {
        let low = self.read(REG_RAL);
        let high = self.read(REG_RAH);
        if low != 0 {
            let l = low.to_le_bytes();
            let h = high.to_le_bytes();
            return [l[0], l[1], l[2], l[3], h[0], h[1]];
        }
        let mut mac = [0u8; 6];
        for word in 0..3u32 {
            self.write(REG_EERD, 1 | (word << 8)); // เริ่มอ่าน word ที่ n
            let mut value = 0;
            for _ in 0..100_000 {
                value = self.read(REG_EERD);
                if value & (1 << 4) != 0 {
                    break; // บิต 4 = อ่านเสร็จ
                }
            }
            let data = (value >> 16) as u16;
            mac[word as usize * 2] = data as u8;
            mac[word as usize * 2 + 1] = (data >> 8) as u8;
        }
        // ใส่ MAC ลง RAL/RAH พร้อมบิต "ใช้ได้" (บิต 31) การ์ดจะได้รับเฟรมที่ส่งถึงเรา
        self.write(REG_RAL, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        self.write(REG_RAH, u32::from_le_bytes([mac[4], mac[5], 0, 0]) | (1 << 31));
        mac
    }

    pub fn link_up(&self) -> bool {
        self.read(REG_STATUS) & (1 << 1) != 0
    }

    pub fn send(&mut self, frame: &[u8]) -> bool {
        let i = self.tx_next;
        let length = frame.len().min(BUFFER_SIZE);
        unsafe {
            let rings = &mut *core::ptr::addr_of_mut!(RINGS);
            // ใบนี้ยังส่งไม่เสร็จ (DD ยังไม่ขึ้น) = วงเต็ม รอสักพัก
            let mut waited = 0;
            while read_volatile(&rings.tx[i].status) & 1 == 0 {
                waited += 1;
                if waited > 1_000_000 {
                    return false;
                }
            }
            rings.tx_buffers[i][..length].copy_from_slice(&frame[..length]);
            write_volatile(&mut rings.tx[i].length, length as u16);
            write_volatile(&mut rings.tx[i].status, 0);
            write_volatile(&mut rings.tx[i].command, 0b1011); // EOP + ใส่ CRC + รายงานสถานะ
        }
        // fence = บังคับให้การเขียนข้างบนลงหน่วยความจำก่อนบอกการ์ด (กัน CPU/คอมไพเลอร์สลับลำดับ)
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.tx_next = (i + 1) % TX_COUNT;
        self.write(REG_TDT, self.tx_next as u32);
        true
    }

    pub fn receive(&mut self, out: &mut [u8; 1518]) -> Option<usize> {
        let i = self.rx_next;
        let length = unsafe {
            let rings = &mut *core::ptr::addr_of_mut!(RINGS);
            let status = read_volatile(&rings.rx[i].status);
            if status & 1 == 0 {
                return None; // ใบนี้การ์ดยังไม่เติม = ไม่มีเฟรมใหม่
            }
            let length = read_volatile(&rings.rx[i].length) as usize;
            let errors = read_volatile(&rings.rx[i].errors);
            let ok = status & 2 != 0 && errors == 0 && length <= 1518;
            let copied = if ok {
                out[..length].copy_from_slice(&rings.rx_buffers[i][..length]);
                length
            } else {
                0
            };
            write_volatile(&mut rings.rx[i].status, 0); // คืนใบให้การ์ด
            copied
        };
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.write(REG_RDT, i as u32); // บอกการ์ดว่าใบนี้ใช้ได้อีกแล้ว
        self.rx_next = (i + 1) % RX_COUNT;
        Some(length)
    }
}
