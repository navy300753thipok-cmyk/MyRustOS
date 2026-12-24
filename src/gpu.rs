// gpu.rs — การ์ดจอ: มีตัวไหนอยู่ในเครื่อง และไดรเวอร์ NVIDIA ขั้นที่ 1 (อ่านข้อมูลจากชิป)
//
// แนวคิด OS:
// - การ์ดจอเป็นคอมพิวเตอร์อีกเครื่องที่มี RAM และหน่วยประมวลผลของตัวเอง คุยกับ CPU ผ่าน PCI Express
//   รีจิสเตอร์ของมันโผล่มาเป็นที่อยู่หน่วยความจำ (MMIO) ช่วงที่ BAR0 บอก: อ่านที่อยู่นั้น = ถามชิป
// - ขั้นนี้ "อ่านอย่างเดียว" ไม่เขียนรีจิสเตอร์ใด ๆ เลย: การ์ดยังทำงานตามที่เฟิร์มแวร์ตั้งไว้ จึงไม่มีทางทำให้จอดับ
//   ภาพบนจอยังวาดด้วย CPU ลง framebuffer เหมือนเดิม
//
// ขั้นต่อไปของ NVIDIA รุ่น Pascal (GT 1030 = GP108):
//   2) ให้ copy engine (วงจรก๊อปหน่วยความจำของการ์ด) ก๊อปและระบายสีแทน CPU: ต้องตั้งตารางหน้าของการ์ด (GMMU),
//      channel และ runlist ก่อน ส่วนนี้ไม่ต้องใช้เฟิร์มแวร์ของ NVIDIA
//   3) งาน 3D ต้องโหลดเฟิร์มแวร์ที่ NVIDIA เซ็นไว้ และต้องมีตัวแปล shader: ใหญ่เกินโปรเจกต์นี้
//
// ที่มาของเลขรีจิสเตอร์: เอกสาร NVIDIA/open-gpu-doc และไดรเวอร์ nouveau ของ Linux (ใช้เป็นข้อมูลอ้างอิง ไม่ได้ก๊อปโค้ด)

use crate::pci::{self, Device};
use crate::spin::SpinLock;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const NVIDIA: u16 = 0x10DE;
const REGISTERS: u64 = 16 << 20; // BAR0 ของ NVIDIA ยาว 16 MiB

const BOOT_0: u64 = 0x00_0000; // เลขชิป (บิต 20-28) และรุ่นย่อย (บิต 0-7)
const TIME_0: u64 = 0x00_9400; // นาฬิกาของชิป หน่วยนาโนวินาที (32 บิตล่าง)
const TEMPERATURE: u64 = 0x02_0460;
const MEMORY_SIZE: u64 = 0x10_0CE0;

#[derive(Clone)]
pub struct Card {
    pub vendor: u16,
    pub device: u16,
    pub place: (u8, u8, u8), // bus, slot, function
    chip: Option<Nvidia>,
}

#[derive(Clone, Copy)]
struct Nvidia {
    base: u64,
    boot: u32,
}

static CARDS: SpinLock<Vec<Card>> = SpinLock::new(Vec::new());

impl Nvidia {
    fn open(device: &Device) -> Option<Nvidia> {
        // บิต 1 ของ command = การ์ดตอบ MMIO อยู่ (เฟิร์มแวร์เปิดให้แล้วถ้าการ์ดนี้ต่อจอ) ไม่เปิดเองในขั้นนี้
        if device.read32(0x04) & 0b10 == 0 {
            return None;
        }
        let base = device.mmio_base(0)?;
        crate::paging::map_device(base, REGISTERS);
        let mut chip = Nvidia { base, boot: 0 };
        chip.boot = chip.read(BOOT_0);
        // ทุกบิตเป็น 1 = ไม่มีใครตอบ (การ์ดหลับหรือหลุด)
        (chip.boot != u32::MAX && chip.boot != 0).then_some(chip)
    }

    fn read(&self, register: u64) -> u32 {
        // SAFETY: base มาจาก BAR0 และ map ไว้ครบ REGISTERS แล้ว ทุก register ในไฟล์นี้อยู่ในช่วงนั้น
        // volatile = ต้องอ่านจากการ์ดจริงทุกครั้ง ห้ามคอมไพเลอร์จำค่าเก่า
        unsafe { core::ptr::read_volatile((self.base + register) as *const u32) }
    }

    fn chipset(&self) -> u32 {
        self.boot >> 20 & 0x1FF
    }

    fn chip_name(&self) -> String {
        let name = match self.chipset() {
            0x130 => "GP100",
            0x132 => "GP102",
            0x134 => "GP104",
            0x136 => "GP106",
            0x137 => "GP107",
            0x138 => "GP108",
            _ => "",
        };
        let family = match self.chipset() {
            0x0C0..=0x0DF => "Fermi",
            0x0E0..=0x10F => "Kepler",
            0x110..=0x12F => "Maxwell",
            0x130..=0x13F => "Pascal",
            0x140..=0x14F => "Volta",
            0x160..=0x16F => "Turing",
            0x170..=0x17F => "Ampere",
            0x190..=0x19F => "Ada",
            _ => "",
        };
        String::from(format!("{} {} (chip {:03X}, revision {:02X})", family, name, self.chipset(), self.boot & 0xFF).trim())
    }

    // รีจิสเตอร์สองตัวข้างล่างรู้ตำแหน่งแน่เฉพาะตระกูล Pascal ตั้งแต่ GP102
    fn is_known(&self) -> bool {
        (0x132..=0x138).contains(&self.chipset())
    }

    fn memory(&self) -> Option<u64> {
        if !self.is_known() {
            return None;
        }
        memory_size(self.read(MEMORY_SIZE))
    }

    fn temperature(&self) -> Option<u32> {
        if !self.is_known() {
            return None;
        }
        temperature(self.read(TEMPERATURE))
    }
}

// ขนาด = ตัวเลข (บิต 4-9) คูณ 2 ยกกำลัง (บิต 0-3) หน่วย MiB, บิต 30 = เปิด ECC ใช้ได้ 15 ใน 16
fn memory_size(value: u32) -> Option<u64> {
    if value == u32::MAX || value >> 16 == 0xBADF {
        return None; // 0xBADF.... = ชิปบอกว่าอ่านรีจิสเตอร์นี้ไม่ได้
    }
    let size = ((value >> 4 & 0x3F) as u64) << (value & 0xF) << 20;
    let size = if value & 1 << 30 != 0 { size / 16 * 15 } else { size };
    (size > 0).then_some(size)
}

// องศา C แบบทศนิยมฐานสอง (บิต 8 = 1 องศา), บิต 29 = ค่าใช้ได้
fn temperature(value: u32) -> Option<u32> {
    (value != u32::MAX && value >> 16 != 0xBADF && value & 1 << 29 != 0).then_some((value & 0x1_FFF8) >> 8)
}

pub fn init() {
    let mut cards = Vec::new();
    // class 03 = การ์ดจอ: 00 = VGA, 02 = 3D (โน้ตบุ๊กสองการ์ด), 80 = อื่น ๆ
    for subclass in [0x00, 0x02, 0x80] {
        for device in pci::find_class(0x03, subclass, 0) {
            let id = device.read32(0);
            let vendor = id as u16;
            let chip = if vendor == NVIDIA { Nvidia::open(&device) } else { None };
            let card = Card { vendor, device: (id >> 16) as u16, place: (device.bus, device.slot, device.function), chip };
            serial_println!("gpu: {} [{:04x}:{:04x}]", card.name(), card.vendor, card.device);
            cards.push(card);
        }
    }
    *CARDS.lock() = cards;
}

impl Card {
    pub fn name(&self) -> String {
        match (self.vendor, self.device) {
            (NVIDIA, 0x1D01) => String::from("NVIDIA GeForce GT 1030"),
            (NVIDIA, _) => String::from("NVIDIA graphics card"),
            (0x1234, 0x1111) => String::from("QEMU standard VGA"),
            (0x1002, _) => String::from("AMD graphics card"),
            (0x8086, _) => String::from("Intel graphics"),
            (0x15AD, _) => String::from("VMware graphics"),
            (0x1AF4, _) => String::from("virtio graphics"),
            _ => String::from("Unknown graphics card"),
        }
    }

    // ข้อมูลทีละบรรทัด (หัวข้อ, ค่า) อ่านจากชิปสด ๆ
    pub fn details(&self) -> Vec<(&'static str, String)> {
        let (bus, slot, function) = self.place;
        let mut out = alloc::vec![("PCI", format!("{:02x}:{:02x}.{}  [{:04x}:{:04x}]", bus, slot, function, self.vendor, self.device))];
        match &self.chip {
            Some(chip) => {
                out.push(("Chip", chip.chip_name()));
                if let Some(bytes) = chip.memory() {
                    out.push(("Memory", format!("{} MB", bytes >> 20)));
                }
                if let Some(degrees) = chip.temperature() {
                    out.push(("Temperature", format!("{} C", degrees)));
                }
                // นาฬิกาของชิปต้องเดิน: พิสูจน์ว่าคุยกับชิปที่ตื่นอยู่จริง ไม่ใช่อ่านได้ค่าค้าง
                let before = chip.read(TIME_0);
                (0..1000).for_each(|_| core::hint::spin_loop()); // นาฬิกานับทีละไม่กี่สิบนาโนวินาที รอแค่ไมโครวินาทีก็เห็น
                out.push(("Clock", String::from(if chip.read(TIME_0) != before { "running" } else { "not running" })));
            }
            None if self.vendor == crate::virtio::VENDOR => out.extend(crate::virtio_gpu::details()),
            None if self.vendor == NVIDIA => out.push(("Chip", String::from("does not answer"))),
            None => {}
        }
        out
    }

    // บรรทัดเดียวสำหรับ Settings
    pub fn summary(&self) -> String {
        match self.chip.as_ref().and_then(|c| c.memory()) {
            Some(bytes) => format!("{}, {} MB", self.name(), bytes >> 20),
            None => self.name(),
        }
    }
}

pub fn cards() -> Vec<Card> {
    CARDS.lock().clone()
}

// ตรวจการแปลงค่ากับเลขที่รู้คำตอบ (ไม่ต้องมีการ์ด): 2 GB = 32 << 6 MiB
pub fn self_test() -> bool {
    memory_size(32 << 4 | 6) == Some(2048 << 20)
        && memory_size(0xBADF_1234).is_none()
        && memory_size(0).is_none()
        && temperature(1 << 29 | 47 << 8 | 0x80) == Some(47)
        && temperature(47 << 8).is_none()
        && Nvidia { base: 0, boot: 0x1380_00A1 }.chip_name() == "Pascal GP108 (chip 138, revision A1)"
}
