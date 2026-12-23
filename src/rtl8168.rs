// rtl8168.rs — ไดรเวอร์การ์ดแลน Realtek ตระกูล RTL8111/8168/8169 (Gigabit) ที่อยู่ในคอมทั่วไปจำนวนมาก
// รวมถึงเครื่องของผู้ใช้ (Acer Aspire TC-780: "Realtek PCIe Ethernet Controller")
//
// ⚠ QEMU ไม่มีการ์ดรุ่นนี้ให้จำลอง ไดรเวอร์นี้เขียนตามเอกสารของชิปและวิธีที่ Linux (r8169) ใช้
//   ทดสอบได้บนเครื่องจริงเท่านั้น ผลยืนยันจะได้ตอนผู้ใช้บูตจาก USB
//
// หลักการเหมือน e1000: วงแหวน descriptor ใบละ 16 ไบต์
//   opts1 บิต 31 = OWN: 1 = ใบนี้เป็นของการ์ด (การ์ดกำลังจะใช้), 0 = การ์ดทำเสร็จแล้ว คืนให้เรา
//         บิต 30 = EOR: ใบสุดท้ายของวง (การ์ดวนกลับไปใบแรก)
//         บิต 29/28 = FS/LS: เฟรมเริ่ม/จบในใบนี้ (เราให้หนึ่งเฟรมต่อหนึ่งใบเสมอ)
//         บิต 0-13 = ขนาด (รับ: ขนาดบัฟเฟอร์ตอนให้, ความยาวเฟรมตอนได้คืน / ส่ง: ความยาวเฟรม)
//   ต่างกับ e1000 ตรงที่ไม่มี head/tail: ใช้บิต OWN อย่างเดียวบอกว่าใบไหนเป็นของใคร
//   ส่ง: เขียนใบแล้ว "เคาะ" รีจิสเตอร์ TPPoll ให้การ์ดไปดู

use crate::pci;
use crate::port::{inb, inw, outb, outw};
use core::arch::asm;
use core::ptr::{read_volatile, write_volatile};

const VENDOR_REALTEK: u16 = 0x10EC;
// 8161/8168 = RTL8111/8168 (PCIe Gigabit), 8169 = RTL8169 (PCI), 8136 = RTL810x (PCIe 100 Mbit)
const DEVICES: &[u16] = &[0x8168, 0x8161, 0x8169, 0x8136, 0x8167];

const REG_MAC: u16 = 0x00;
const REG_TX_DESC: u16 = 0x20; // ที่อยู่วงส่ง (64 บิต: 0x20 ต่ำ, 0x24 สูง)
const REG_COMMAND: u16 = 0x37;
const REG_TX_POLL: u16 = 0x38;
const REG_IMR: u16 = 0x3C;
const REG_ISR: u16 = 0x3E;
const REG_TX_CONFIG: u16 = 0x40;
const REG_RX_CONFIG: u16 = 0x44;
const REG_9346CR: u16 = 0x50; // ปลดล็อกการตั้งค่า
const REG_PHY_STATUS: u16 = 0x6C;
const REG_RX_MAX: u16 = 0xDA;
const REG_RX_DESC: u16 = 0xE4; // ที่อยู่วงรับ (0xE4 ต่ำ, 0xE8 สูง)
const REG_TX_MAX: u16 = 0xEC;

const OWN: u32 = 1 << 31;
const EOR: u32 = 1 << 30;
const FS: u32 = 1 << 29;
const LS: u32 = 1 << 28;
const RX_ERROR: u32 = 1 << 21; // RES: เฟรมเสีย

const RX_COUNT: usize = 64;
const TX_COUNT: usize = 16;
const BUFFER_SIZE: usize = 2048;

#[repr(C)]
#[derive(Clone, Copy)]
struct Desc {
    opts1: u32,
    opts2: u32,
    address: u64,
}

const EMPTY: Desc = Desc { opts1: 0, opts2: 0, address: 0 };

// การ์ดต้องการวงที่ที่อยู่หาร 256 ลงตัว
#[repr(C, align(256))]
struct Rings {
    rx: [Desc; RX_COUNT],
    tx: [Desc; TX_COUNT],
    rx_buffers: [[u8; BUFFER_SIZE]; RX_COUNT],
    tx_buffers: [[u8; BUFFER_SIZE]; TX_COUNT],
}

static mut RINGS: Rings = Rings {
    rx: [EMPTY; RX_COUNT],
    tx: [EMPTY; TX_COUNT],
    rx_buffers: [[0; BUFFER_SIZE]; RX_COUNT],
    tx_buffers: [[0; BUFFER_SIZE]; TX_COUNT],
};

pub struct Rtl8168 {
    io: u16,
    pub mac: [u8; 6],
    pub device_id: u16,
    rx_next: usize,
    tx_next: usize,
}

fn outl(port: u16, value: u32) {
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags)) }
}

impl Rtl8168 {
    pub fn init() -> Option<Rtl8168> {
        let device = pci::find_any(VENDOR_REALTEK, DEVICES)?;
        device.enable_io_and_dma();
        let io = device.io_base()?; // การ์ดตระกูลนี้มี I/O port ใน BAR0 เสมอ
        let mut nic = Rtl8168 { io, mac: [0; 6], device_id: device.device_id(), rx_next: 0, tx_next: 0 };

        outb(io + REG_COMMAND, 0x10); // รีเซ็ต
        let mut waited = 0;
        while inb(io + REG_COMMAND) & 0x10 != 0 {
            waited += 1;
            if waited > 1_000_000 {
                return None;
            }
        }
        for (i, byte) in nic.mac.iter_mut().enumerate() {
            *byte = inb(io + REG_MAC + i as u16);
        }

        unsafe {
            let rings = &mut *core::ptr::addr_of_mut!(RINGS);
            for i in 0..RX_COUNT {
                rings.rx[i].address = rings.rx_buffers[i].as_ptr() as u64;
                rings.rx[i].opts2 = 0;
                rings.rx[i].opts1 = OWN | BUFFER_SIZE as u32 | if i == RX_COUNT - 1 { EOR } else { 0 };
            }
            for i in 0..TX_COUNT {
                rings.tx[i].address = rings.tx_buffers[i].as_ptr() as u64;
                rings.tx[i].opts2 = 0;
                rings.tx[i].opts1 = if i == TX_COUNT - 1 { EOR } else { 0 }; // ว่าง (OWN = 0)
            }
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);

        let (rx_ring, tx_ring) = unsafe {
            let rings = &*core::ptr::addr_of!(RINGS);
            (rings.rx.as_ptr() as u64, rings.tx.as_ptr() as u64)
        };
        outb(io + REG_9346CR, 0xC0); // ปลดล็อกรีจิสเตอร์ตั้งค่า
        outw(io + REG_IMR, 0); // ไม่ใช้ interrupt (polling)
        outw(io + REG_ISR, 0xFFFF);
        outw(io + REG_RX_MAX, 1600); // เฟรมรับยาวสุด (ต้องไม่เกินขนาดบัฟเฟอร์)
        outb(io + REG_TX_MAX, 0x3B); // เฟรมส่งยาวสุด (หน่วย 128 ไบต์)
        outl(io + REG_TX_DESC, tx_ring as u32);
        outl(io + REG_TX_DESC + 4, (tx_ring >> 32) as u32);
        outl(io + REG_RX_DESC, rx_ring as u32);
        outl(io + REG_RX_DESC + 4, (rx_ring >> 32) as u32);
        outb(io + REG_COMMAND, 0x0C); // เปิดรับ + ส่ง
        // ตัวกรอง multicast 64 บิต: เปิดหมด (IPv6 ใช้หลายกลุ่ม net.rs คัดเองอีกชั้น)
        outl(io + 0x08, u32::MAX);
        outl(io + 0x0C, u32::MAX);
        // รับ: ส่งถึงเรา/multicast/broadcast (บิต 1-3), DMA ไม่จำกัด (บิต 8-10), ไม่มี threshold (บิต 13-15)
        // ชิปบางรุ่นต้องเขียนหลังเปิดรับส่งแล้ว จึงเขียนตรงนี้
        outl(io + REG_RX_CONFIG, 0b1110 | (0b111 << 8) | (0b111 << 13));
        // ส่ง: DMA ไม่จำกัด (บิต 8-10) + ช่องว่างระหว่างเฟรมมาตรฐาน (บิต 24-25)
        outl(io + REG_TX_CONFIG, (0b111 << 8) | (0b11 << 24));
        outb(io + REG_9346CR, 0x00); // ล็อกคืน
        Some(nic)
    }

    // สายแลนเสียบอยู่และต่อติดไหม (PHYstatus บิต 1)
    pub fn link_up(&self) -> bool {
        inb(self.io + REG_PHY_STATUS) & 0b10 != 0
    }

    pub fn send(&mut self, frame: &[u8]) -> bool {
        let i = self.tx_next;
        let length = frame.len().clamp(60, BUFFER_SIZE); // สั้นกว่า 60 เติมศูนย์
        unsafe {
            let rings = &mut *core::ptr::addr_of_mut!(RINGS);
            let mut waited = 0;
            while read_volatile(&rings.tx[i].opts1) & OWN != 0 {
                waited += 1;
                if waited > 1_000_000 {
                    return false; // การ์ดยังส่งใบนี้ไม่เสร็จ
                }
            }
            let buffer = &mut rings.tx_buffers[i];
            let n = frame.len().min(BUFFER_SIZE);
            buffer[..n].copy_from_slice(&frame[..n]);
            for byte in &mut buffer[n..length] {
                *byte = 0;
            }
            let eor = if i == TX_COUNT - 1 { EOR } else { 0 };
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            write_volatile(&mut rings.tx[i].opts1, OWN | FS | LS | eor | length as u32);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        outb(self.io + REG_TX_POLL, 0x40); // "มีของให้ส่งในคิวปกติ"
        self.tx_next = (i + 1) % TX_COUNT;
        true
    }

    pub fn receive(&mut self, out: &mut [u8; 1518]) -> Option<usize> {
        let isr = inw(self.io + REG_ISR);
        if isr != 0 {
            outw(self.io + REG_ISR, isr); // ล้างสถานะ (เช่นวงรับเต็ม) ไม่งั้นบางรุ่นหยุดรับ
        }
        let i = self.rx_next;
        let copied = unsafe {
            let rings = &mut *core::ptr::addr_of_mut!(RINGS);
            let opts1 = read_volatile(&rings.rx[i].opts1);
            if opts1 & OWN != 0 {
                return None; // ยังเป็นของการ์ด = ไม่มีเฟรมใหม่
            }
            let length = (opts1 & 0x3FFF) as usize;
            let whole = opts1 & (FS | LS) == (FS | LS);
            let copied = if whole && opts1 & RX_ERROR == 0 && (18..=1522).contains(&length) {
                let n = (length - 4).min(1518); // ตัด CRC 4 ไบต์ท้าย
                out[..n].copy_from_slice(&rings.rx_buffers[i][..n]);
                n
            } else {
                0
            };
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            let eor = if i == RX_COUNT - 1 { EOR } else { 0 };
            write_volatile(&mut rings.rx[i].opts1, OWN | eor | BUFFER_SIZE as u32); // คืนใบให้การ์ด
            copied
        };
        self.rx_next = (i + 1) % RX_COUNT;
        Some(copied)
    }
}
