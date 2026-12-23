// rtl8139.rs — ไดรเวอร์การ์ดแลน Realtek RTL8139 (QEMU จำลองให้ด้วย -nic user,model=rtl8139)
//
// แนวคิด OS:
// - การ์ดแลนรับส่ง "เฟรม Ethernet" (ก้อนข้อมูล ≤ 1514 ไบต์) ไม่รู้จัก IP หรือเว็บใด ๆ
//   หน้าที่ของไดรเวอร์มีแค่ "ส่งก้อนนี้ออกสาย" กับ "มีก้อนไหนเข้ามาบ้าง" ที่เหลือเป็นงานของ net.rs
// - DMA (Direct Memory Access): การ์ดอ่าน/เขียน RAM เองได้โดยไม่ต้องให้ CPU ก๊อปทีละไบต์
//   เราบอก "ที่อยู่จริง" (physical address) ของบัฟเฟอร์ให้การ์ด แล้วการ์ดเอาเฟรมที่รับมาวางลงในนั้นเอง
//   OS เรา map หน่วยความจำแบบ identity (ที่อยู่ในโปรแกรม = ที่อยู่จริง) จึงส่ง pointer ให้การ์ดได้ตรง ๆ
// - รับ: การ์ดวางเฟรมต่อกันเป็นวง (ring buffer) แต่ละเฟรมมีหัว 4 ไบต์ (สถานะ + ความยาว)
//   เราอ่านไล่ตามไป แล้วบอกการ์ดว่าอ่านถึงไหนแล้ว (CAPR) การ์ดจะได้เขียนทับที่ตรงนั้นได้
// - ส่ง: มีช่องส่ง 4 ช่องใช้วนกัน เขียนที่อยู่บัฟเฟอร์ + ความยาว แล้วการ์ดส่งเอง
// - เราใช้ "polling" (ถามการ์ดเป็นระยะ) แทน interrupt เพื่อให้โค้ดง่าย งาน net ถามทุก 1/100 วินาที

use crate::pci;
use crate::port::{inb, inw, outb, outw};
use core::arch::asm;

const VENDOR_REALTEK: u16 = 0x10EC;
const DEVICE_8139: u16 = 0x8139;

// ตำแหน่งรีจิสเตอร์ของการ์ด (นับจาก I/O port ฐานที่อ่านจาก BAR0)
const REG_MAC: u16 = 0x00;
const REG_TX_STATUS: u16 = 0x10; // 4 ตัว ห่างกัน 4
const REG_TX_ADDR: u16 = 0x20; // 4 ตัว ห่างกัน 4
const REG_RX_BUF: u16 = 0x30;
const REG_COMMAND: u16 = 0x37;
const REG_CAPR: u16 = 0x38; // บอกการ์ดว่าเราอ่านถึงไหน
const REG_IMR: u16 = 0x3C; // เปิด/ปิด interrupt แต่ละแบบ
const REG_ISR: u16 = 0x3E; // สถานะว่าเกิดอะไรขึ้น (เขียน 1 = ล้าง)
const REG_TX_CONFIG: u16 = 0x40;
const REG_RX_CONFIG: u16 = 0x44;
const REG_CONFIG1: u16 = 0x52;

const CMD_RESET: u8 = 0x10;
const CMD_RX_ENABLE: u8 = 0x08;
const CMD_TX_ENABLE: u8 = 0x04;
const CMD_RX_EMPTY: u8 = 0x01;

// บัฟเฟอร์รับ 64 KiB (+16 +1500 เผื่อไว้ตามคู่มือชิป)
const RX_SIZE: usize = 64 * 1024;
const TX_SLOTS: usize = 4;
const TX_SIZE: usize = 1792;

// #[repr(C, align(16))] = จัดวางแบบภาษา C และให้ที่อยู่หาร 16 ลงตัว (การ์ดต้องการ)
#[repr(C, align(16))]
struct Buffers {
    rx: [u8; RX_SIZE + 16 + 1500],
    tx: [[u8; TX_SIZE]; TX_SLOTS],
}

// static mut ใน .bss: ที่อยู่คงที่ตลอด การ์ดจึงเขียนลงได้ตลอดเวลาโดยไม่ต้องกลัวถูกย้าย
static mut BUFFERS: Buffers = Buffers { rx: [0; RX_SIZE + 16 + 1500], tx: [[0; TX_SIZE]; TX_SLOTS] };

pub struct Rtl8139 {
    io: u16,
    pub mac: [u8; 6],
    rx_offset: usize, // อ่านเฟรมรับถึงตำแหน่งไหนแล้ว
    tx_next: usize,   // ช่องส่งถัดไป
    used: u8,         // บิตละช่อง: ช่องไหนเคยส่งแล้ว (ต้องรอส่งเสร็จก่อนใช้ซ้ำ)
}

impl Rtl8139 {
    // หาการ์ดบนบัส PCI แล้วตั้งค่าให้พร้อมใช้ ไม่มีการ์ด → None
    pub fn init() -> Option<Rtl8139> {
        let device = pci::find(VENDOR_REALTEK, DEVICE_8139)?;
        device.enable_io_and_dma();
        let bar0 = device.bar(0);
        if bar0 & 1 == 0 {
            return None; // BAR0 ต้องเป็น I/O port (บิต 0 = 1)
        }
        let io = (bar0 & !0x3) as u16;

        outb(io + REG_CONFIG1, 0x00); // ปลุกการ์ด (power on)
        outb(io + REG_COMMAND, CMD_RESET);
        let mut waited = 0;
        while inb(io + REG_COMMAND) & CMD_RESET != 0 {
            waited += 1;
            if waited > 1_000_000 {
                return None; // รีเซ็ตไม่เสร็จ การ์ดเสีย
            }
        }

        // addr_of_mut! = เอาที่อยู่ของ static mut โดยไม่สร้าง reference (Rust ห้ามสร้าง &mut ให้ static mut ตรง ๆ)
        let rx = unsafe { core::ptr::addr_of_mut!(BUFFERS.rx) } as u32;
        outw(io + REG_IMR, 0); // ไม่ใช้ interrupt (เราถามเอง)
        outw(io + REG_ISR, 0xFFFF);
        outl(io + REG_RX_BUF, rx);
        for i in 0..TX_SLOTS {
            let tx = unsafe { core::ptr::addr_of_mut!(BUFFERS.tx[i]) } as u32;
            outl(io + REG_TX_ADDR + 4 * i as u16, tx);
        }
        // ตัวกรอง multicast 64 บิต: เปิดหมด (IPv6 ใช้หลายกลุ่ม net.rs คัดเองอีกชั้น)
        outl(io + 0x08, u32::MAX);
        outl(io + 0x0C, u32::MAX);
        // รับเฟรม: ส่งถึงเรา (บิต 1) + multicast (บิต 2) + broadcast (บิต 3)
        // บิต 11-12 = 11 → บัฟเฟอร์ 64 KiB (ขนาดนี้การ์ดวนกลับต้นบัฟเฟอร์เสมอ), บิต 8-10 = 111 → DMA ไม่จำกัด
        outl(io + REG_RX_CONFIG, 0b1110 | (0b11 << 11) | (0b111 << 8));
        outl(io + REG_TX_CONFIG, 0b110 << 8); // DMA ส่งทีละ 1024 ไบต์
        outb(io + REG_COMMAND, CMD_RX_ENABLE | CMD_TX_ENABLE);

        let mut mac = [0u8; 6];
        for (i, byte) in mac.iter_mut().enumerate() {
            *byte = inb(io + REG_MAC + i as u16);
        }
        Some(Rtl8139 { io, mac, rx_offset: 0, tx_next: 0, used: 0 })
    }

    // ส่งเฟรมหนึ่งก้อน (ต้องมีหัว Ethernet มาแล้ว) คืน false ถ้าช่องส่งยังไม่ว่าง
    pub fn send(&mut self, frame: &[u8]) -> bool {
        let slot = self.tx_next;
        let status_port = self.io + REG_TX_STATUS + 4 * slot as u16;
        // บิต 13 (OWN) = 1 แปลว่าการ์ดก๊อปข้อมูลเสร็จแล้ว ช่องนี้ใช้ได้ (ตอนเริ่มทุกช่องว่าง)
        let mut waited = 0;
        while self.sent_before(slot) && inl(status_port) & (1 << 13) == 0 {
            waited += 1;
            if waited > 1_000_000 {
                return false;
            }
        }
        // เฟรม Ethernet สั้นสุด 60 ไบต์ (ไม่รวม CRC ที่การ์ดเติมให้) สั้นกว่านั้นเติม 0
        let length = frame.len().clamp(60, TX_SIZE);
        unsafe {
            let buffer = &mut *core::ptr::addr_of_mut!(BUFFERS.tx[slot]);
            buffer[..frame.len().min(TX_SIZE)].copy_from_slice(&frame[..frame.len().min(TX_SIZE)]);
            for byte in &mut buffer[frame.len().min(TX_SIZE)..length] {
                *byte = 0;
            }
        }
        // เขียนความยาว (บิต 0-12) และ OWN = 0 → การ์ดเริ่มส่งทันที
        outl(status_port, length as u32);
        self.tx_next = (slot + 1) % TX_SLOTS;
        self.used |= 1 << slot;
        true
    }

    // สายเสียบอยู่ไหม: Media Status (0x58) บิต 2 = 1 แปลว่า "ไม่มี link"
    pub fn link_up(&self) -> bool {
        inb(self.io + 0x58) & 0b100 == 0
    }

    fn sent_before(&self, slot: usize) -> bool {
        self.used & (1 << slot) != 0
    }

    // รับเฟรมถัดไป (ถ้ามี) ก๊อปลง out คืน None ถ้าไม่มีเฟรมรออยู่, Some(0) ถ้าเฟรมเสีย (ข้ามไป)
    pub fn receive(&mut self, out: &mut [u8; 1518]) -> Option<usize> {
        // ล้างสถานะ (รับแล้ว, ส่งแล้ว, บัฟเฟอร์ล้น ฯลฯ) เราไม่ได้ใช้ interrupt แต่ต้องล้างไม่งั้นการ์ดค้าง
        let isr = inw(self.io + REG_ISR);
        if isr != 0 {
            outw(self.io + REG_ISR, isr);
        }
        if inb(self.io + REG_COMMAND) & CMD_RX_EMPTY != 0 {
            return None;
        }
        let rx = unsafe { &*core::ptr::addr_of!(BUFFERS.rx) };
        // หัวเฟรม: 2 ไบต์สถานะ (บิต 0 = รับสำเร็จ) + 2 ไบต์ความยาว (รวม CRC 4 ไบต์ท้าย)
        // read_volatile = บอกคอมไพเลอร์ว่าค่านี้อุปกรณ์เปลี่ยนเองได้ ห้ามเดาหรือจำค่าเก่า
        let at = self.rx_offset;
        let status = unsafe { core::ptr::read_volatile(rx.as_ptr().add(at) as *const u16) };
        let length = unsafe { core::ptr::read_volatile(rx.as_ptr().add(at + 2) as *const u16) } as usize;
        let mut copied = 0;
        if status & 1 != 0 && (64..=1518).contains(&length) {
            // เฟรมที่ตกท้ายบัฟเฟอร์ถูกการ์ดแบ่งเป็นสองท่อน ท่อนหลังวนไปอยู่ต้นบัฟเฟอร์
            // จึงต้องอ่านแบบ "วนรอบ" (% RX_SIZE) ห้ามอ่านต่อเนื่องตรง ๆ ไม่งั้นข้อมูลเพี้ยน
            copied = length - 4;
            for (i, byte) in out[..copied].iter_mut().enumerate() {
                *byte = rx[(at + 4 + i) % RX_SIZE];
            }
        }
        // เลื่อนไปเฟรมถัดไป: ข้ามหัว 4 + ข้อมูล แล้วปัดให้หาร 4 ลงตัว วนกลับเมื่อเกิน 64 KiB
        self.rx_offset = ((at + length + 4 + 3) & !3) % RX_SIZE;
        // CAPR ต้องเขียนเป็น (ตำแหน่ง - 16) เป็นกฎแปลก ๆ ของชิปนี้
        outw(self.io + REG_CAPR, (self.rx_offset as u16).wrapping_sub(16));
        Some(copied)
    }
}

fn outl(port: u16, value: u32) {
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags)) }
}

fn inl(port: u16) -> u32 {
    let value: u32;
    unsafe { asm!("in eax, dx", out("eax") value, in("dx") port, options(nomem, nostack, preserves_flags)) }
    value
}
