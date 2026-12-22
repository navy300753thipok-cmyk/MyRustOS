// nic.rs — "ตัวกลาง" ของการ์ดแลนทุกรุ่น (NIC = Network Interface Card)
//
// แนวคิด OS: ชั้นนามธรรมของไดรเวอร์ (driver abstraction)
// - การ์ดแต่ละยี่ห้อสั่งงานต่างกันหมด แต่สิ่งที่ network stack ต้องการเหมือนกัน: ส่งเฟรม, รับเฟรม, MAC, สายเสียบไหม
// - เราจึงห่อไดรเวอร์ทุกตัวไว้ใน enum เดียว net.rs เรียก nic.send(...) ได้โดยไม่ต้องรู้ว่าเป็นการ์ดอะไร
//   (Linux ทำแบบเดียวกันด้วย struct net_device + ตารางฟังก์ชัน)
// - ตอนบูตลองหาทีละรุ่น เจอตัวไหนก่อนใช้ตัวนั้น

use crate::e1000::E1000;
use crate::rtl8139::Rtl8139;
use crate::rtl8168::Rtl8168;

pub enum Nic {
    Rtl8139(Rtl8139),
    Rtl8168(Rtl8168),
    E1000(E1000),
}

impl Nic {
    pub fn init() -> Option<Nic> {
        // ลองตัวที่พบบ่อยในเครื่องจริงก่อน แล้วค่อยตัวที่ใช้ในเครื่องจำลอง
        if let Some(n) = Rtl8168::init() {
            return Some(Nic::Rtl8168(n));
        }
        if let Some(n) = E1000::init() {
            return Some(Nic::E1000(n));
        }
        Rtl8139::init().map(Nic::Rtl8139) // map(Nic::Rtl8139) = ห่อค่าข้างใน Option ด้วย variant นี้
    }

    pub fn name(&self) -> &'static str {
        match self {
            Nic::Rtl8139(_) => "Realtek RTL8139",
            Nic::Rtl8168(n) if n.device_id == 0x8136 => "Realtek RTL810x",
            Nic::Rtl8168(_) => "Realtek RTL8111/8168",
            Nic::E1000(_) => "Intel e1000",
        }
    }

    pub fn mac(&self) -> [u8; 6] {
        match self {
            Nic::Rtl8139(n) => n.mac,
            Nic::Rtl8168(n) => n.mac,
            Nic::E1000(n) => n.mac,
        }
    }

    pub fn link_up(&self) -> bool {
        match self {
            Nic::Rtl8139(n) => n.link_up(),
            Nic::Rtl8168(n) => n.link_up(),
            Nic::E1000(n) => n.link_up(),
        }
    }

    pub fn send(&mut self, frame: &[u8]) -> bool {
        match self {
            Nic::Rtl8139(n) => n.send(frame),
            Nic::Rtl8168(n) => n.send(frame),
            Nic::E1000(n) => n.send(frame),
        }
    }

    // รับเฟรมถัดไป: None = ไม่มีรออยู่, Some(0) = เฟรมเสีย (ข้าม), Some(n) = ได้ n ไบต์
    pub fn receive(&mut self, out: &mut [u8; 1518]) -> Option<usize> {
        match self {
            Nic::Rtl8139(n) => n.receive(out),
            Nic::Rtl8168(n) => n.receive(out),
            Nic::E1000(n) => n.receive(out),
        }
    }
}
