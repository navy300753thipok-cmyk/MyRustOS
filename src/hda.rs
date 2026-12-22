// hda.rs — ไดรเวอร์การ์ดเสียง Intel High Definition Audio (HDA) มาตรฐานของ PC แทบทุกเครื่องตั้งแต่ปี 2004
//
// แนวคิด OS:
// - มีชิปสองตัว: "controller" (อยู่ในชิปเซ็ต คุยผ่าน PCI/MMIO) กับ "codec" (ชิป Realtek ฯลฯ ที่แปลงตัวเลขเป็นไฟฟ้า)
// - สั่ง codec ด้วย "verb" (เลข 32 บิต) ใส่ลงวงแหวน CORB แล้วอ่านคำตอบจากวงแหวน RIRB
// - ข้างใน codec เป็นกราฟของกล่องเล็ก ๆ (widget): DAC → mixer → pin (รูเสียบ/ลำโพง)
//   แต่ละยี่ห้อต่อสายข้างในไม่เหมือนกัน เราจึงถามทุกกล่องว่าต่อกับใคร แล้วหาทางจากรูเสียบกลับไปหา DAC เอง
//   (วิธีเดียวกับ "generic parser" ของ Linux: ใช้ได้กับ codec ที่ไม่เคยรู้จัก)
// - เสียงส่งด้วย DMA: เราวางตัวเลขไว้ในบัฟเฟอร์วงกลม ชิปอ่านวนไปเรื่อย ๆ เองโดย CPU ไม่ต้องยุ่ง
//   หน้าที่เราคือเติมของใหม่ให้ทันก่อนที่ชิปจะอ่านมาถึง (ไม่ทัน = เสียงสะดุด)

use crate::ahci::zeroed_box;
use crate::pci;
use crate::usb::delay_us;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};

// บัฟเฟอร์วงกลม: 8192 เฟรม (~170 ms ที่ 48 kHz) หนึ่งเฟรม = ซ้าย + ขวา อย่างละ 16 บิต
pub const RING_FRAMES: usize = 8192;
const CHUNKS: usize = 16;
const FORMAT_48K_STEREO_16: u16 = 0x0011;
const STREAM_TAG: u32 = 1;

// รีจิสเตอร์ของ controller
const GCAP: usize = 0x00;
const GCTL: usize = 0x08;
const STATESTS: usize = 0x0E;
const INTCTL: usize = 0x20;
const CORB: usize = 0x40;
const CORBWP: usize = 0x48;
const CORBRP: usize = 0x4A;
const CORBCTL: usize = 0x4C;
const CORBSIZE: usize = 0x4E;
const RIRB: usize = 0x50;
const RIRBWP: usize = 0x58;
const RINTCNT: usize = 0x5A;
const RIRBCTL: usize = 0x5C;
const RIRBSTS: usize = 0x5D;
const RIRBSIZE: usize = 0x5E;
const DPLBASE: usize = 0x70;
// รีจิสเตอร์ของสายส่งเสียงหนึ่งสาย (นับจากต้นสาย)
const SD_CTL: usize = 0x00;
const SD_LPIB: usize = 0x04;
const SD_CBL: usize = 0x08;
const SD_LVI: usize = 0x0C;
const SD_FMT: usize = 0x12;
const SD_BDPL: usize = 0x18;
const SD_BDPU: usize = 0x1C;

#[repr(C, align(4096))]
struct Memory {
    corb: [u32; 256],
    rirb: [[u32; 2]; 256],
    bdl: [[u32; 4]; CHUNKS], // รายการก้อนของบัฟเฟอร์: ที่อยู่ (2 ช่อง), ความยาว, ธง
}

#[repr(C, align(4096))]
struct Ring([[i16; 2]; RING_FRAMES]);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Jack {
    LineOut,
    Speaker,
    Headphones,
}

impl Jack {
    pub fn name(self) -> &'static str {
        match self {
            Jack::LineOut => "Line out",
            Jack::Speaker => "Speaker",
            Jack::Headphones => "Headphones",
        }
    }
}

struct Output {
    pin: u8,
    jack: Jack,
    senses: bool, // บอกได้ไหมว่ามีสายเสียบอยู่
    hp_amp: bool,
}

pub struct Hda {
    base: usize,
    stream: usize,
    memory: Box<Memory>,
    ring: Box<Ring>,
    rirb_read: usize,
    codec: u8,
    outputs: Vec<Output>,
    pub name: String,
    running: bool,
    last_position: usize,
    pub played: u64, // เฟรมที่ชิปเล่นไปแล้วทั้งหมด (นับต่อเนื่อง ไม่วนกลับ)
}

// ชนิดของ widget (บิต 20-23 ของความสามารถ)
const W_DAC: u32 = 0;
const W_MIXER: u32 = 2;
const W_SELECTOR: u32 = 3;
const W_PIN: u32 = 4;

fn wait(us: u32, mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..us / 10 {
        if done() {
            return true;
        }
        delay_us(10);
    }
    done()
}

impl Hda {
    fn read8(&self, r: usize) -> u8 {
        unsafe { read_volatile((self.base + r) as *const u8) }
    }
    fn read16(&self, r: usize) -> u16 {
        unsafe { read_volatile((self.base + r) as *const u16) }
    }
    fn read32(&self, r: usize) -> u32 {
        unsafe { read_volatile((self.base + r) as *const u32) }
    }
    fn write8(&self, r: usize, v: u8) {
        unsafe { write_volatile((self.base + r) as *mut u8, v) }
    }
    fn write16(&self, r: usize, v: u16) {
        unsafe { write_volatile((self.base + r) as *mut u16, v) }
    }
    fn write32(&self, r: usize, v: u32) {
        unsafe { write_volatile((self.base + r) as *mut u32, v) }
    }

    // หาการ์ดเสียงตัวแรกที่มีช่องเสียงแบบอนาล็อก (การ์ดจอก็มี HDA ของตัวเองไว้ส่งเสียงทาง HDMI ข้ามไป)
    pub fn detect() -> Option<Hda> {
        pci::find_class(4, 3, 0).into_iter().chain(pci::find_class(4, 3, 0x80)).find_map(Hda::open)
    }

    fn open(device: pci::Device) -> Option<Hda> {
        device.enable_io_and_dma();
        let base = device.mmio_base(0)? as usize;
        if device.read32(0) & 0xFFFF == 0x8086 {
            // ชิปเซ็ต Intel: ใช้ช่องจราจรปกติ (TC0) และให้ DMA เห็นข้อมูลใน cache ของ CPU (ปิด no-snoop)
            device.write32(0x44, device.read32(0x44) & !7);
            device.write32(0x78, device.read32(0x78) & !(1 << 11));
        }
        let mut hda = Hda {
            base,
            stream: 0,
            memory: zeroed_box(),
            ring: zeroed_box(),
            rirb_read: 0,
            codec: 0,
            outputs: Vec::new(),
            name: String::new(),
            running: false,
            last_position: 0,
            played: 0,
        };
        if !hda.reset() {
            serial_println!("hda: controller {:04x} did not come out of reset", device.device_id());
            return None;
        }
        let present = hda.read16(STATESTS);
        hda.write16(STATESTS, present); // เขียน 1 = รับทราบ
        for codec in 0..15u8 {
            if present & (1 << codec) == 0 {
                continue;
            }
            hda.codec = codec;
            if hda.setup_codec() {
                hda.setup_stream();
                return Some(hda);
            }
        }
        // ไม่ใช้ตัวนี้: หยุด DMA ก่อนคืนหน่วยความจำ ไม่งั้นชิปอาจเขียนทับของคนอื่น
        hda.stop_command_rings();
        None
    }

    fn stop_command_rings(&self) {
        self.write8(CORBCTL, 0);
        self.write8(RIRBCTL, 0);
        wait(1000, || self.read8(CORBCTL) & 2 == 0 && self.read8(RIRBCTL) & 2 == 0);
    }

    fn reset(&mut self) -> bool {
        self.stop_command_rings();
        self.write32(GCTL, self.read32(GCTL) & !1);
        if !wait(20_000, || self.read32(GCTL) & 1 == 0) {
            return false;
        }
        delay_us(200);
        self.write32(GCTL, self.read32(GCTL) | 1);
        if !wait(20_000, || self.read32(GCTL) & 1 == 1) {
            return false;
        }
        delay_us(2000); // codec ต้องรายงานตัวภายใน 521 ไมโครวินาทีตามมาตรฐาน เผื่อไว้
        self.write32(INTCTL, 0); // ไม่ใช้ interrupt: งาน "audio" ตื่นมาดูตำแหน่งเอง
        self.write32(DPLBASE, 0);
        // วงแหวนคำสั่ง/คำตอบ ขนาด 256 ช่อง
        let corb = self.memory.corb.as_ptr() as u64;
        let rirb = self.memory.rirb.as_ptr() as u64;
        self.write8(CORBSIZE, self.read8(CORBSIZE) & !3 | 2);
        self.write8(RIRBSIZE, self.read8(RIRBSIZE) & !3 | 2);
        self.write32(CORB, corb as u32);
        self.write32(CORB + 4, (corb >> 32) as u32);
        self.write32(RIRB, rirb as u32);
        self.write32(RIRB + 4, (rirb >> 32) as u32);
        self.write16(CORBWP, 0);
        self.write16(CORBRP, 0x8000);
        wait(1000, || self.read16(CORBRP) & 0x8000 != 0);
        self.write16(CORBRP, 0);
        wait(1000, || self.read16(CORBRP) & 0x8000 == 0);
        self.write16(RIRBWP, 0x8000);
        self.write16(RINTCNT, 1);
        self.rirb_read = 0;
        self.write8(CORBCTL, 2);
        self.write8(RIRBCTL, 2 | 1);
        true
    }

    // ส่งคำสั่งดิบหนึ่งตัวแล้วรอคำตอบ (ไม่ตอบ = None)
    fn command(&mut self, value: u32) -> Option<u32> {
        let at = (self.read16(CORBWP) as usize + 1) % 256;
        unsafe { write_volatile(&mut self.memory.corb[at], value) };
        self.write16(CORBWP, at as u16);
        for _ in 0..2000 {
            while self.rirb_read != self.read16(RIRBWP) as usize % 256 {
                self.rirb_read = (self.rirb_read + 1) % 256;
                let [answer, info] = unsafe { read_volatile(&self.memory.rirb[self.rirb_read]) };
                self.write8(RIRBSTS, 5);
                if info & 0x10 == 0 {
                    return Some(answer); // บิต 4 = codec พูดเองโดยไม่ได้ถาม (ข้าม)
                }
            }
            delay_us(5);
        }
        None
    }

    // verb แบบ 12 บิต + ข้อมูล 8 บิต
    fn verb(&mut self, node: u8, verb: u32, data: u8) -> u32 {
        self.command((self.codec as u32) << 28 | (node as u32) << 20 | verb << 8 | data as u32).unwrap_or(0)
    }

    // verb แบบ 4 บิต + ข้อมูล 16 บิต (ตั้งความดัง, รูปแบบเสียง)
    fn verb16(&mut self, node: u8, verb: u32, data: u16) -> u32 {
        self.command((self.codec as u32) << 28 | (node as u32) << 20 | verb << 16 | data as u32).unwrap_or(0)
    }

    fn param(&mut self, node: u8, id: u8) -> u32 {
        self.verb(node, 0xF00, id)
    }

    // ---------- อ่านกราฟของ codec ----------

    // กล่องที่ต่อเข้ามาหากล่องนี้ (แบบย่อ: บิตบนสุดของรายการ = "ช่วงตั้งแต่ตัวก่อนหน้าถึงตัวนี้")
    fn connections(&mut self, node: u8) -> Vec<u8> {
        let length = self.param(node, 0x0E);
        let count = (length & 0x7F).min(64);
        let long = length & 0x80 != 0;
        let mut out: Vec<u8> = Vec::new();
        let per_read = if long { 2 } else { 4 };
        for i in 0..count {
            let data = self.verb(node, 0xF02, (i / per_read * per_read) as u8);
            let (value, range) = if long {
                let v = data >> (i % 2 * 16) & 0xFFFF;
                (v & 0x7FFF, v & 0x8000 != 0)
            } else {
                let v = data >> (i % 4 * 8) & 0xFF;
                (v & 0x7F, v & 0x80 != 0)
            };
            if let (true, Some(&last)) = (range, out.last()) {
                out.extend(last.saturating_add(1)..value as u8);
            }
            out.push(value as u8);
            if out.len() > 128 {
                break;
            }
        }
        out
    }

    // หาทางจาก node กลับไปถึง DAC: คืน [(node, ใช้ทางเข้าที่เท่าไร)] ตัวท้ายคือ DAC (used = DAC ที่รูอื่นใช้แล้ว)
    fn find_path(&mut self, node: u8, used: &[u8], depth: usize) -> Option<Vec<(u8, u8)>> {
        let caps = self.param(node, 0x09);
        let kind = caps >> 20 & 0xF;
        if kind == W_DAC {
            let digital = caps & (1 << 9) != 0;
            return (!digital && !used.contains(&node)).then(|| alloc::vec![(node, 0)]);
        }
        let inside = kind == W_MIXER || kind == W_SELECTOR || (kind == W_PIN && depth == 0);
        if !inside || depth > 5 {
            return None;
        }
        for (i, next) in self.connections(node).into_iter().enumerate() {
            if let Some(mut path) = self.find_path(next, used, depth + 1) {
                path.insert(0, (node, i as u8));
                return Some(path);
            }
        }
        None
    }

    // เปิดเสียงผ่านกล่องนี้ที่ระดับ 0 dB (ไม่ขยายไม่ลด): ความดังจริงคุมด้วยตัวผสมเสียงของเรา (audio.rs)
    fn open_amp(&mut self, group: u8, node: u8, input: Option<u8>) {
        let caps = self.param(node, 0x09);
        let present = if input.is_some() { caps & 2 != 0 } else { caps & 4 != 0 };
        if !present {
            return;
        }
        let from = if caps & 8 != 0 { node } else { group }; // บิต 3 = มีค่าของตัวเอง
        let amp = self.param(from, if input.is_some() { 0x0D } else { 0x12 });
        let gain = (amp & 0x7F) as u16;
        let direction = if input.is_some() { 1 << 14 } else { 1 << 15 };
        self.verb16(node, 3, direction | 0x3000 | (input.unwrap_or(0) as u16) << 8 | gain);
    }

    fn setup_codec(&mut self) -> bool {
        let id = self.param(0, 0x00);
        let groups = self.param(0, 0x04);
        let (first, count) = (groups >> 16 & 0xFF, groups & 0xFF);
        let Some(group) = (first..first + count.min(16)).map(|n| n as u8).find(|&n| self.param(n, 0x05) & 0xFF == 1) else { return false };
        self.verb(group, 0x705, 0); // ปลุกขึ้นมาทำงานเต็มที่ (D0)
        wait(100_000, || false);
        let nodes = self.param(group, 0x04);
        let (first, count) = (nodes >> 16 & 0xFF, nodes & 0xFF);
        let mut used: Vec<u8> = Vec::new();
        let mut dacs: Vec<u8> = Vec::new();
        for node in (first..first + count).map(|n| n as u8) {
            let caps = self.param(node, 0x09);
            if caps >> 20 & 0xF != W_PIN || caps & (1 << 9) != 0 {
                continue; // เอาเฉพาะรูเสียบแบบอนาล็อก
            }
            // BIOS จดไว้ใน codec ว่ารูนี้ต่อกับอะไรบนเคสจริง
            let config = self.verb(node, 0xF1C, 0);
            let pin_caps = self.param(node, 0x0C);
            let jack = match config >> 20 & 0xF {
                0 => Jack::LineOut,
                1 => Jack::Speaker,
                2 => Jack::Headphones,
                _ => continue,
            };
            if config >> 30 == 1 || pin_caps & 0x10 == 0 {
                continue; // ไม่ได้ต่ออะไรไว้ หรือส่งเสียงออกไม่ได้
            }
            // รูละหนึ่ง DAC ถ้ามีพอ ไม่พอก็ใช้ร่วมกัน
            let Some(path) = self.find_path(node, &used, 0).or_else(|| self.find_path(node, &[], 0)) else { continue };
            for &(n, input) in &path {
                let caps = self.param(n, 0x09);
                if caps & (1 << 10) != 0 {
                    self.verb(n, 0x705, 0);
                }
                let sources = if caps & (1 << 8) != 0 { self.param(n, 0x0E) & 0x7F } else { 0 };
                if caps >> 20 & 0xF == W_MIXER {
                    for other in (0..sources as u16).filter(|&i| i != input as u16) {
                        self.verb16(n, 3, 1 << 14 | 0x3000 | other << 8 | 0x80); // ปิดทางเข้าอื่น (ไมค์ ฯลฯ) กันเสียงซ่า
                    }
                } else if sources > 1 {
                    self.verb(n, 0x701, input);
                }
                if caps >> 20 & 0xF != W_DAC && caps >> 20 & 0xF != W_PIN {
                    self.open_amp(group, n, Some(input));
                }
                self.open_amp(group, n, None);
            }
            if pin_caps & (1 << 16) != 0 {
                self.verb(node, 0x70C, 2); // EAPD: เปิดไฟเลี้ยงภาคขยายภายนอก
            }
            let dac = path.last().map_or(0, |p| p.0);
            used.push(dac);
            if !dacs.contains(&dac) {
                dacs.push(dac);
            }
            serial_println!("hda: pin {:#x} {} <- DAC {:#x} ({} steps)", node, jack.name(), dac, path.len());
            let senses = pin_caps & 4 != 0 && config >> 8 & 1 == 0 && config >> 30 != 2;
            self.outputs.push(Output { pin: node, jack, senses, hp_amp: pin_caps & 8 != 0 && jack != Jack::Speaker });
        }
        if self.outputs.is_empty() {
            return false;
        }
        for dac in dacs {
            self.verb16(dac, 2, FORMAT_48K_STEREO_16);
            self.verb(dac, 0x706, (STREAM_TAG as u8) << 4); // ฟังสายหมายเลข 1 ช่องแรก
        }
        self.name = match id >> 16 {
            0x10EC => format!("Realtek ALC{:x}", id & 0xFFFF),
            0x1AF4 => String::from("QEMU HD Audio"),
            0x8086 => format!("Intel HD Audio {:04x}", id & 0xFFFF),
            0x11D4 => format!("Analog Devices {:04x}", id & 0xFFFF),
            0x14F1 => format!("Conexant {:04x}", id & 0xFFFF),
            0x1106 => format!("VIA {:04x}", id & 0xFFFF),
            0x111D => format!("IDT {:04x}", id & 0xFFFF),
            _ => format!("HD Audio {:08x}", id),
        };
        true
    }

    // ---------- รูเสียบ ----------

    // [(ชนิด, เสียบอยู่ไหม: None = รูนี้บอกไม่ได้)]
    pub fn jacks(&mut self) -> Vec<(Jack, Option<bool>)> {
        (0..self.outputs.len())
            .map(|i| {
                let (pin, jack, senses) = (self.outputs[i].pin, self.outputs[i].jack, self.outputs[i].senses);
                (jack, senses.then(|| self.verb(pin, 0xF09, 0) & 1 << 31 != 0))
            })
            .collect()
    }

    // ให้เสียงออกเฉพาะรูที่เลือก
    pub fn select(&mut self, on: &[bool]) {
        for i in 0..self.outputs.len() {
            let o = &self.outputs[i];
            let (pin, amp) = (o.pin, o.hp_amp && o.jack == Jack::Headphones);
            let enabled = on.get(i).copied().unwrap_or(false);
            self.verb(pin, 0x707, if !enabled { 0 } else if amp { 0xC0 } else { 0x40 });
        }
    }

    // ---------- สายส่งเสียง (DMA) ----------

    fn setup_stream(&mut self) {
        let caps = self.read16(GCAP) as usize;
        self.stream = 0x80 + (caps >> 8 & 0xF) * 0x20; // สายขาเข้า (ไมค์) มาก่อน สายขาออกตัวแรกอยู่ถัดจากนั้น
        let start = self.ring.0.as_ptr() as u64;
        let bytes = RING_FRAMES * 4 / CHUNKS;
        for i in 0..CHUNKS {
            let at = start + (i * bytes) as u64;
            self.memory.bdl[i] = [at as u32, (at >> 32) as u32, bytes as u32, 0];
        }
        self.prepare_stream();
    }

    fn prepare_stream(&mut self) {
        let s = self.stream;
        self.write32(s + SD_CTL, self.read32(s + SD_CTL) & 0xFF_FFFD);
        wait(1000, || self.read32(s + SD_CTL) & 2 == 0);
        self.write32(s + SD_CTL, 1); // รีเซ็ตสาย
        wait(1000, || self.read32(s + SD_CTL) & 1 == 1);
        self.write32(s + SD_CTL, 0);
        wait(1000, || self.read32(s + SD_CTL) & 1 == 0);
        let bdl = self.memory.bdl.as_ptr() as u64;
        self.write32(s + SD_BDPL, bdl as u32);
        self.write32(s + SD_BDPU, (bdl >> 32) as u32);
        self.write32(s + SD_CBL, (RING_FRAMES * 4) as u32);
        self.write16(s + SD_LVI, (CHUNKS - 1) as u16);
        self.write16(s + SD_FMT, FORMAT_48K_STEREO_16);
        self.write32(s + SD_CTL, STREAM_TAG << 20);
        self.last_position = 0;
        self.played = 0;
    }

    pub fn start(&mut self) {
        if self.running {
            return;
        }
        for frame in self.ring.0.iter_mut() {
            *frame = [0, 0];
        }
        self.prepare_stream();
        self.write32(self.stream + SD_CTL, STREAM_TAG << 20 | 2);
        self.running = true;
    }

    pub fn stop(&mut self) {
        if self.running {
            self.write32(self.stream + SD_CTL, STREAM_TAG << 20);
            self.running = false;
        }
    }

    // ชิปเล่นถึงเฟรมไหนแล้ว (ต้องถามบ่อยกว่ารอบละ 170 ms ไม่งั้นนับรอบหาย)
    pub fn position(&mut self) -> u64 {
        let now = self.read32(self.stream + SD_LPIB) as usize / 4 % RING_FRAMES;
        self.played += ((now + RING_FRAMES - self.last_position) % RING_FRAMES) as u64;
        self.last_position = now;
        self.played
    }

    // วางเสียงที่ตำแหน่ง at (นับต่อเนื่องแบบเดียวกับ position)
    pub fn put(&mut self, at: u64, frames: &[[i16; 2]]) {
        for (i, f) in frames.iter().enumerate() {
            unsafe { write_volatile(&mut self.ring.0[(at as usize + i) % RING_FRAMES], *f) };
        }
    }
}
