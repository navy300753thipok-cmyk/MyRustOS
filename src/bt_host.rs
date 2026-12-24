// bt_host.rs — เชื่อมต่อ จับคู่ และรับแป้น/เมาส์จากอุปกรณ์ Bluetooth (ชั้นเหนือ HCI)
//
// แนวคิด:
// - อะแดปเตอร์ให้ "สาย" กับแต่ละเครื่อง (connection handle) ข้อมูลในสายแบ่งเป็นช่องด้วย L2CAP:
//     LE:      ช่อง 4 = ATT (อ่าน/เขียนค่าของอุปกรณ์), ช่อง 6 = SMP (จับคู่), ช่อง 5 = ต่อรองจังหวะ
//     Classic: ช่อง 1 = คุมช่องอื่น, เปิดช่องใหม่ตาม PSM: 1 = SDP (ถามว่าทำอะไรได้), 0x11/0x13 = แป้น/เมาส์
// - งานเดียวทำทุกอย่าง: ระหว่างรอคำตอบของเครื่องหนึ่ง pump() ยังส่งแป้น/เมาส์ของเครื่องอื่นต่อ
// - ความปลอดภัย: คีย์บอร์ดปลอมพิมพ์คำสั่งแทนเราได้ จึง (1) จับคู่เฉพาะเครื่องที่ผู้ใช้กดเลือกเอง (2) คนอื่นที่ติดต่อมา
//   ไม่รับ (3) รายงานแป้น/เมาส์ก่อนเข้ารหัสเสร็จไม่นับ (4) เครื่องที่เคยจับคู่แต่กุญแจไม่ตรง = ไม่จับคู่ใหม่ให้เอง

use crate::bluetooth::{DeviceKind, Mine, Power, STATE};
use crate::bt_crypto::{self as crypto, Key};
use crate::bt_hid::Reader;
use crate::mouse::{Buttons, MouseEvent};
use crate::{bt_audio, fs, tasks, usb};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

const FILE: &str = "etc/bluetooth.cfg"; // กุญแจของเครื่องที่จับคู่แล้ว (อ่านได้เฉพาะ root)
const ATT: u16 = 4;
const LE_SIGNAL: u16 = 5;
const SMP: u16 = 6;
const SIGNAL: u16 = 1;
const CONTROL: u16 = 0x40; // เลขช่องฝั่งเราของ Classic
const INTERRUPT: u16 = 0x41;
const SDP: u16 = 0x42;
const AV_SIGNAL: u16 = 0x43; // หูฟัง: คุยเรื่องการเล่น / ตัวเสียง / ปุ่มบนหูฟัง
const AV_MEDIA: u16 = 0x44;
const REMOTE: u16 = 0x45;
const SDP_IN: u16 = 0x46; // เครื่องอื่นถามว่าเราทำอะไรได้
const TYPING: u64 = 4500; // ให้เวลาผู้ใช้พิมพ์เลข 45 วินาที

type Res<T> = Result<T, String>;

fn word(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b.get(at).copied().unwrap_or(0), b.get(at + 1).copied().unwrap_or(0)])
}

// เครื่องที่จับคู่แล้ว
#[derive(Clone)]
pub struct Bond {
    pub address: [u8; 6],
    pub random: bool, // ชนิดที่อยู่ของ LE
    pub le: bool,
    pub name: String,
    pub kind: DeviceKind,
    key: Key,         // LTK (LE) หรือ link key (Classic)
    ediv: [u8; 2],    // เลขอ้างกุญแจของแบบเก่า
    rand: [u8; 8],
    irk: Option<Key>, // ไว้จำเครื่องที่เปลี่ยนที่อยู่
    descriptor: Vec<u8>,
    reports: Vec<(u16, u8)>, // (ช่องของ ATT, เลขรายงาน)
    paused: bool,     // ผู้ใช้กด Disconnect: ไม่ต่อกลับเองจนกว่าจะกด Connect
    retry: u64,       // tick ที่ลองใหม่ได้
    called: bool,     // หูฟัง: ลองเรียกหาเองแล้วหนึ่งครั้งหลังเปิดเครื่อง
}

struct Channel {
    psm: u16,
    ours: u16,
    theirs: u16,
    asked: bool,    // เขารับการตั้งค่าของเราแล้ว
    answered: bool, // เรารับการตั้งค่าของเขาแล้ว
    most: usize,    // เขารับได้ก้อนละกี่ไบต์
}

// การเล่นเสียงของสายนี้ (AVDTP)
#[derive(Default)]
struct Av {
    theirs: u8,     // เลขปลายทางเสียงของหูฟัง
    bitpool: usize, // 0 = ยังไม่ตกลงรูปแบบ
    opened: bool,
    started: bool,
    label: u8,
    retry: u64,
}

struct Link {
    av: Av,
    handle: u16,
    address: [u8; 6],
    le: bool,
    incoming: bool,
    encrypted: bool,
    refused: u8, // เหตุที่เข้ารหัสไม่ได้
    live: bool,  // พร้อมรับแป้น/เมาส์
    partial: Vec<u8>,
    inbox: VecDeque<(u16, Vec<u8>)>,
    channels: Vec<Channel>,
    waiting: Vec<(u8, u16, u16)>, // คำขอเปิดช่องที่มาก่อนเข้ารหัสเสร็จ (เลขคำขอ, psm, ช่องของเขา)
    reader: Reader,
    reports: Vec<(u16, u8)>,
    bond: Option<[u8; 6]>, // ที่อยู่ถาวรใน bonds
}

// กำลังจับคู่กับเครื่องนี้ (Classic: อะแดปเตอร์เป็นคนทำ เราแค่ตอบคำถาม)
struct Pairing {
    address: [u8; 6],
    keyboard: bool,
    key: Option<Key>,
}

pub struct Host {
    partial: Vec<u8>, // event ที่ยังมาไม่ครบ (หนึ่ง event ถูกหั่นเป็นหลาย packet ได้)
    acl: Vec<u8>,
    waiting: VecDeque<(u8, Vec<u8>)>,
    links: Vec<Link>,
    pub bonds: Vec<Bond>,
    loaded: bool,
    pairing: Option<Pairing>,
    address: [u8; 6],
    room: usize, // ส่งข้อมูลได้อีกกี่ก้อน
    piece: usize,
    le_room: usize, // 0 ใน le_piece = LE ใช้ที่ร่วมกับ Classic
    le_piece: usize,
    pub scanning: bool,
    visible: bool,
    sound: Option<(u16, u16)>, // หูฟังที่กำลังเล่นอยู่ (สาย, ช่องของเขา)
    test: bool, // ตัวจำลอง (tools/btsim.py): บอกเลขจับคู่ทาง serial ให้สคริปต์ทดสอบพิมพ์
}

impl Host {
    pub fn new() -> Host {
        Host {
            partial: Vec::new(), acl: Vec::new(), waiting: VecDeque::new(), links: Vec::new(), bonds: Vec::new(), loaded: false, pairing: None,
            address: [0; 6], room: 4, piece: 27, le_room: 0, le_piece: 0, scanning: false, visible: false, sound: None, test: false,
        }
    }

    // อะแดปเตอร์ถูกรีเซ็ตหรือถอด: ทุกสายหายหมด (ที่จับคู่ไว้ยังอยู่)
    pub fn forget_links(&mut self) {
        while let Some(handle) = self.links.first().map(|l| l.handle) {
            self.drop_link(handle);
        }
        (self.partial, self.acl, self.waiting) = (Vec::new(), Vec::new(), VecDeque::new());
        (self.scanning, self.visible, self.pairing) = (false, false, None);
    }

    // หลังตั้งค่าทั่วไปแล้ว: ขนาดที่ส่งได้ และเปิดการจับคู่แบบใหม่ของ Classic
    pub fn prepare(&mut self, address: [u8; 6], test: bool) {
        (self.address, self.test) = (address, test);
        if let Some(b) = self.command(0x1005, &[]).filter(|b| b.len() >= 7) {
            (self.piece, self.room) = ((word(&b, 0) as usize).clamp(27, 1021), (word(&b, 3) as usize).max(1));
        }
        if let Some(b) = self.command(0x2002, &[]).filter(|b| b.len() >= 3) {
            (self.le_piece, self.le_room) = ((word(&b, 0) as usize).min(251), b[2] as usize);
        }
        let _ = self.command(0x0C56, &[1]);
    }

    // ---------- รับ/ส่งกับอะแดปเตอร์ ----------

    // event ถัดไปที่ไม่มีใครในนี้จัดการไปแล้ว รอไม่เกิน ticks
    pub fn event(&mut self, ticks: u64) -> Option<(u8, Vec<u8>)> {
        let end = crate::pic::ticks() + ticks;
        loop {
            if let Some(e) = self.waiting.pop_front() {
                if e.0 == 0x0E || e.0 == 0x0F {
                    continue; // คำตอบของคำสั่งที่ไม่มีใครรอ
                }
                return Some(e);
            }
            if !self.pump() {
                if crate::pic::ticks() >= end {
                    return None;
                }
                tasks::sleep(1);
            }
        }
    }

    // รับหนึ่งชิ้นจากอะแดปเตอร์ คืน false = ไม่มีอะไรมา
    fn pump(&mut self) -> bool {
        // เสียงมาก่อน: ไม่ว่ากำลังรออะไรอยู่ เพลงต้องไม่สะดุด
        if let Some((handle, channel)) = self.sound {
            for _ in 0..3 {
                let Some(packet) = bt_audio::next(self.room, self.piece.max(27)) else { break };
                if self.write(handle, channel, &packet).is_err() {
                    break;
                }
            }
        }
        let Some((is_event, data)) = usb::bluetooth_receive() else { return false };
        if is_event {
            self.partial.extend_from_slice(&data);
            if self.partial.len() >= 2 && self.partial.len() >= 2 + self.partial[1] as usize {
                let whole = core::mem::take(&mut self.partial);
                let (code, body) = (whole[0], whole[2..2 + whole[1] as usize].to_vec());
                if !self.on_event(code, &body) && self.waiting.len() < 128 {
                    self.waiting.push_back((code, body));
                }
            }
        } else {
            self.acl.extend_from_slice(&data);
            while self.acl.len() >= 4 {
                let size = 4 + word(&self.acl, 2) as usize;
                if size > 4096 {
                    self.acl.clear(); // ไม่ใช่หัวของจริง: จังหวะเพี้ยนไปแล้ว เริ่มใหม่ที่ชิ้นถัดไป
                    break;
                }
                if self.acl.len() < size {
                    break;
                }
                let packet: Vec<u8> = self.acl.drain(..size).collect();
                self.on_acl(&packet);
            }
        }
        true
    }

    pub fn send(&mut self, opcode: u16, params: &[u8]) -> bool {
        let mut packet = Vec::with_capacity(3 + params.len());
        packet.extend_from_slice(&opcode.to_le_bytes());
        packet.push(params.len() as u8);
        packet.extend_from_slice(params);
        usb::bluetooth_send(&packet, true)
    }

    // ส่งคำสั่งแล้วรอคำตอบ: คืนข้อมูลหลังไบต์สถานะ (None = ไม่ตอบ หรือสถานะไม่ใช่ 0)
    pub fn command(&mut self, opcode: u16, params: &[u8]) -> Option<Vec<u8>> {
        if !self.send(opcode, params) {
            return None;
        }
        let end = crate::pic::ticks() + 200;
        while crate::pic::ticks() < end {
            // Command Complete: [คิวว่าง, opcode, สถานะ, ผล...]  Command Status: [สถานะ, คิวว่าง, opcode]
            let found = self.waiting.iter().position(|(code, d)| (*code == 0x0E && d.len() >= 3 && word(d, 1) == opcode) || (*code == 0x0F && d.len() >= 4 && word(d, 2) == opcode));
            if let Some((code, data)) = found.and_then(|i| self.waiting.remove(i)) {
                let status = if code == 0x0E { data.get(3).copied().unwrap_or(0) } else { data[0] };
                return (status == 0).then(|| if code == 0x0E { data.get(4..).unwrap_or(&[]).to_vec() } else { Vec::new() });
            }
            if !self.pump() {
                tasks::sleep(1);
            }
        }
        None
    }

    // รอ event ที่ตรงเงื่อนไข (อันอื่นคงไว้ให้คนอื่น)
    fn wait_event(&mut self, ticks: u64, wanted: impl Fn(u8, &[u8]) -> bool) -> Option<Vec<u8>> {
        let end = crate::pic::ticks() + ticks;
        loop {
            if let Some(i) = self.waiting.iter().position(|(c, d)| wanted(*c, d)) {
                return self.waiting.remove(i).map(|e| e.1);
            }
            if !self.pump() {
                if crate::pic::ticks() >= end {
                    return None;
                }
                tasks::sleep(1);
            }
        }
    }

    fn link(&mut self, handle: u16) -> Option<&mut Link> {
        self.links.iter_mut().find(|l| l.handle == handle)
    }

    // รอจนเงื่อนไขของสายนี้เป็นจริง Err = สายหลุดหรือหมดเวลา
    fn wait_link<T>(&mut self, handle: u16, ticks: u64, mut test: impl FnMut(&mut Link) -> Option<T>) -> Res<T> {
        let end = crate::pic::ticks() + ticks;
        loop {
            let link = self.link(handle).ok_or("The device disconnected")?;
            if let Some(v) = test(link) {
                return Ok(v);
            }
            if !self.pump() {
                if crate::pic::ticks() >= end {
                    return Err(String::from("The device did not answer in time"));
                }
                tasks::sleep(1);
            }
        }
    }

    fn write(&mut self, handle: u16, channel: u16, data: &[u8]) -> Res<()> {
        let le = self.link(handle).ok_or("The device disconnected")?.le;
        let shared = le && self.le_piece == 0;
        let piece = if le && !shared { self.le_piece } else if le { self.piece.min(251) } else { self.piece };
        let mut frame = Vec::with_capacity(4 + data.len());
        frame.extend_from_slice(&(data.len() as u16).to_le_bytes());
        frame.extend_from_slice(&channel.to_le_bytes());
        frame.extend_from_slice(data);
        for (i, part) in frame.chunks(piece.max(27)).enumerate() {
            // อะแดปเตอร์มีที่พักจำกัด: เต็ม = รอมันบอกว่าส่งออกไปแล้ว
            let end = crate::pic::ticks() + 200;
            while (if le && !shared { self.le_room } else { self.room }) == 0 {
                if !self.pump() {
                    if crate::pic::ticks() >= end {
                        return Err(String::from("The Bluetooth adapter is stuck"));
                    }
                    tasks::sleep(1);
                }
            }
            if le && !shared { self.le_room -= 1 } else { self.room -= 1 }
            // บิต 12-13: 0 = ชิ้นแรกของ LE, 2 = ชิ้นแรกของ Classic, 1 = ชิ้นต่อ
            let flag = if i > 0 { 1 } else if le { 0 } else { 2 };
            let mut packet = Vec::with_capacity(4 + part.len());
            packet.extend_from_slice(&(handle | flag << 12).to_le_bytes());
            packet.extend_from_slice(&(part.len() as u16).to_le_bytes());
            packet.extend_from_slice(part);
            if !usb::bluetooth_send(&packet, false) {
                return Err(String::from("The Bluetooth adapter does not take data"));
            }
        }
        Ok(())
    }

    // ---------- event ที่จัดการทันที ----------

    fn on_event(&mut self, code: u8, d: &[u8]) -> bool {
        let who = |at: usize| -> Option<[u8; 6]> { d.get(at..at + 6)?.try_into().ok() };
        let with = |a: [u8; 6], rest: &[u8]| [&a[..], rest].concat();
        match code {
            0x05 if d.len() >= 4 => {
                if d[0] == 0 {
                    self.drop_link(word(d, 1) & 0xFFF);
                }
            }
            0x13 if !d.is_empty() => {
                for e in d[1..].chunks_exact(4).take(d[0] as usize) {
                    let (handle, count) = (word(e, 0) & 0xFFF, word(e, 2) as usize);
                    let le = self.link(handle).is_some_and(|l| l.le);
                    if le && self.le_piece > 0 { self.le_room = (self.le_room + count).min(64) } else { self.room = (self.room + count).min(64) }
                }
            }
            // เข้ารหัสเปลี่ยน / เปลี่ยนกุญแจเสร็จ
            0x08 | 0x30 if d.len() >= 3 => {
                let on = d[0] == 0 && (code == 0x30 || d.get(3).copied().unwrap_or(0) != 0);
                let handle = word(d, 1) & 0xFFF;
                let Some(link) = self.link(handle) else { return true };
                (link.encrypted, link.refused) = (on, if on { 0 } else { d[0].max(1) });
                if !on && link.live {
                    link.live = false; // สายที่เคยเข้ารหัสแล้วเลิก: ไม่รับแป้นจากมันอีก
                    self.send(0x0406, &with_handle(handle, &[0x05]));
                }
            }
            0x03 if d.len() >= 11 => {
                if let (0, Some(address)) = (d[0], who(3)) {
                    self.add_link(word(d, 1) & 0xFFF, address, false);
                }
                return false;
            }
            0x3E if d.first() == Some(&1) && d.len() >= 12 => {
                if let (0, Some(address)) = (d[1], who(6)) {
                    self.add_link(word(d, 2) & 0xFFF, address, true);
                }
                return false;
            }
            // เครื่อง Classic ขอเชื่อมต่อเข้ามา: เฉพาะเครื่องที่จับคู่แล้ว
            0x04 if d.len() >= 10 => {
                let Some(address) = who(0) else { return true };
                let known = d[9] == 1 && self.bonds.iter().any(|b| !b.le && !b.paused && b.address == address);
                if known { self.send(0x0409, &with(address, &[0])) } else { self.send(0x040A, &with(address, &[0x0F])) };
            }
            // กุญแจของเครื่องนี้
            0x17 => {
                let Some(address) = who(0) else { return true };
                let ours = self.pairing.as_ref().is_some_and(|p| p.address == address);
                match self.bonds.iter().find(|b| !b.le && b.address == address).filter(|_| !ours).map(|b| b.key) {
                    Some(key) => self.send(0x040B, &with(address, &key)),
                    None => self.send(0x040C, &address),
                };
            }
            0x18 if d.len() >= 23 => {
                if let (Some(p), Some(address)) = (&mut self.pairing, who(0)) {
                    if p.address == address {
                        p.key = d[6..22].try_into().ok();
                    }
                }
            }
            // เครื่องรุ่นเก่ามาก (ก่อน 2.1): ใช้ PIN
            0x16 => {
                let Some(address) = who(0) else { return true };
                match self.pairing.as_ref().filter(|p| p.address == address).map(|p| p.keyboard) {
                    Some(keyboard) => {
                        let pin = if keyboard { self.show_code() } else { String::from("0000") };
                        let mut params = with(address, &[pin.len() as u8]);
                        params.extend_from_slice(pin.as_bytes());
                        params.resize(23, 0);
                        self.send(0x040D, &params)
                    }
                    None => self.send(0x040E, &address),
                };
            }
            // เรามีจอแต่ไม่นับว่ามีแป้น (0): คีย์บอร์ดจะให้ผู้ใช้พิมพ์เลขที่เราแสดง
            0x31 => {
                let Some(address) = who(0) else { return true };
                match self.pairing.as_ref().filter(|p| p.address == address).map(|p| p.keyboard) {
                    Some(keyboard) => self.send(0x042B, &with(address, &[0, 0, if keyboard { 5 } else { 4 }])),
                    None => self.send(0x0434, &with(address, &[0x18])),
                };
            }
            0x33 => {
                let Some(address) = who(0) else { return true };
                let ok = self.pairing.as_ref().is_some_and(|p| p.address == address);
                self.send(if ok { 0x042C } else { 0x042D }, &address);
            }
            0x3B if d.len() >= 10 => {
                if self.pairing.as_ref().is_some_and(|p| Some(p.address) == who(0)) {
                    let number = u32::from_le_bytes([d[6], d[7], d[8], d[9]]);
                    self.show(number % 1_000_000);
                }
            }
            0x32 | 0x36 => {} // ความสามารถของอีกฝ่าย, จับคู่จบ (ผลจริงดูที่ Authentication Complete)
            _ => return false,
        }
        true
    }

    fn show(&mut self, number: u32) {
        let text = format!("{:06}", number);
        if self.test {
            serial_println!("bluetooth: test passkey {}", text);
        }
        STATE.lock().passkey = Some(text);
    }

    fn show_code(&mut self) -> String {
        let number = crate::random::u32() % 1_000_000;
        self.show(number);
        format!("{:06}", number)
    }

    fn add_link(&mut self, handle: u16, address: [u8; 6], le: bool) {
        self.links.retain(|l| l.handle != handle);
        self.links.push(Link {
            av: Av::default(), handle, address, le, incoming: true, encrypted: false, refused: 0, live: false, partial: Vec::new(), inbox: VecDeque::new(),
            channels: Vec::new(), waiting: Vec::new(), reader: Reader::default(), reports: Vec::new(), bond: None,
        });
    }

    fn drop_link(&mut self, handle: u16) {
        let Some(i) = self.links.iter().position(|l| l.handle == handle) else { return };
        let mut link = self.links.remove(i);
        if link.live && link.av.bitpool > 0 {
            self.set_started(handle, false);
            bt_audio::set_sink(None);
            bt_audio::LOST_AT.store(crate::pic::ticks(), Ordering::Release);
        }
        for usage in link.reader.release_all() {
            press(usage, true); // แป้นที่กดค้างตอนสายหลุดต้องถูกปล่อย
        }
        if link.live && link.reader.has_pointer() {
            usb::push_mouse(MouseEvent { dx: 0, dy: 0, wheel: 0, buttons: Buttons { left: false, right: false, middle: false } });
        }
        if let Some(address) = link.bond {
            serial_println!("bluetooth: {} disconnected", text(&address));
            self.power(&address, Power::Off);
        }
    }

    // ---------- L2CAP ----------

    fn on_acl(&mut self, packet: &[u8]) {
        let head = word(packet, 0);
        let Some(link) = self.link(head & 0xFFF) else { return };
        if head >> 12 & 3 == 1 {
            link.partial.extend_from_slice(&packet[4..]);
        } else {
            link.partial = packet[4..].to_vec();
        }
        let size = 4 + word(&link.partial, 0) as usize;
        if link.partial.len() > 4096 {
            link.partial.clear();
        }
        if link.partial.len() < 4 || link.partial.len() < size {
            return;
        }
        let whole = core::mem::take(&mut link.partial);
        self.on_frame(head & 0xFFF, word(&whole, 2), &whole[4..size]);
    }

    fn on_frame(&mut self, handle: u16, channel: u16, d: &[u8]) {
        let Some(link) = self.link(handle) else { return };
        match (link.le, channel) {
            (false, SIGNAL) => self.on_signal(handle, d),
            (true, LE_SIGNAL) => {
                // อุปกรณ์ขอเปลี่ยนจังหวะการคุย (เมาส์อยากเร็ว คีย์บอร์ดอยากประหยัดแบต)
                if d.len() >= 12 && d[0] == 0x12 {
                    let (min, max, skip, limit) = (word(d, 4), word(d, 6), word(d, 8), word(d, 10));
                    let ok = (6..=3200).contains(&min) && min <= max && max <= 3200 && skip < 500 && (10..=3200).contains(&limit) && limit as u32 * 4 > (skip as u32 + 1) * max as u32;
                    let _ = self.write(handle, LE_SIGNAL, &[0x13, d[1], 2, 0, !ok as u8, 0]);
                    if ok {
                        let mut p = with_handle(handle, &d[4..12]);
                        p.extend_from_slice(&[0; 4]);
                        self.send(0x2013, &p);
                    }
                }
            }
            (true, ATT) if matches!(d.first(), Some(0x1B | 0x1D)) => {
                if d[0] == 0x1D {
                    let _ = self.write(handle, ATT, &[0x1E]);
                }
                let target = word(d, 1);
                if let Some(id) = self.link(handle).and_then(|l| l.reports.iter().find(|r| r.0 == target)).map(|r| r.1) {
                    self.report(handle, id, d.get(3..).unwrap_or(&[]));
                }
            }
            // อุปกรณ์ถามเราบ้าง: เราไม่มีอะไรให้อ่าน แต่ต้องตอบ ไม่งั้นมันตัดสาย
            (true, ATT) if matches!(d.first(), Some(2)) => {
                let _ = self.write(handle, ATT, &[3, 23, 0]);
            }
            (true, ATT) if matches!(d.first(), Some(op) if op & 1 == 0 && op & 0x40 == 0 && *op < 0x1E) => {
                let _ = self.write(handle, ATT, &[1, d[0], d.get(1).copied().unwrap_or(0), d.get(2).copied().unwrap_or(0), 0x0A]);
            }
            (false, AV_SIGNAL) if d.len() >= 2 && d[0] & 3 == 0 => self.on_av(handle, d),
            (false, REMOTE) => self.on_remote(handle, d),
            (false, SDP_IN) => self.on_question(handle, d),
            // Classic: 0xA1 = รายงานขาเข้า
            (false, INTERRUPT) => {
                if d.first() == Some(&0xA1) && d.len() >= 2 {
                    let ids = link.reader.ids;
                    if ids { self.report(handle, d[1], &d[2..]) } else { self.report(handle, 0, &d[1..]) }
                }
            }
            _ if link.inbox.len() < 64 => link.inbox.push_back((channel, d.to_vec())),
            _ => {}
        }
    }

    fn report(&mut self, handle: u16, id: u8, data: &[u8]) {
        let Some(link) = self.link(handle).filter(|l| l.live && l.encrypted) else { return };
        let id = if link.reader.ids { id } else { 0 };
        let change = link.reader.feed(id, data);
        for usage in change.released {
            press(usage, true);
        }
        for usage in change.pressed {
            press(usage, false);
        }
        if let Some(m) = change.mouse {
            // HID: บวก = ลง, ของเรา: บวก = ขึ้น
            usb::push_mouse(MouseEvent { dx: m.dx, dy: -m.dy, wheel: -m.wheel, buttons: Buttons { left: m.buttons & 1 != 0, right: m.buttons & 2 != 0, middle: m.buttons & 4 != 0 } });
        }
    }

    // คำสั่งคุมช่องของ Classic (หนึ่ง packet มีได้หลายคำสั่ง)
    fn on_signal(&mut self, handle: u16, mut d: &[u8]) {
        while d.len() >= 4 {
            let (code, id, size) = (d[0], d[1], word(d, 2) as usize);
            let Some(b) = d.get(4..4 + size) else { return };
            d = &d[4 + size..];
            let Some(link) = self.link(handle) else { return };
            let b2 = |v: u16| v.to_le_bytes();
            match code {
                2 if b.len() >= 4 => {
                    link.waiting.push((id, word(b, 0), word(b, 2)));
                    link.waiting.truncate(8);
                    self.open_waiting(handle);
                }
                3 if b.len() >= 8 => {
                    // [ช่องของเขา, ช่องของเรา, ผล, รายละเอียด] ผล 1 = รอก่อน
                    let (theirs, ours, result) = (word(b, 0), word(b, 2), word(b, 4));
                    match result {
                        0 => {
                            if let Some(c) = link.channels.iter_mut().find(|c| c.ours == ours) {
                                c.theirs = theirs;
                                self.configure(handle, theirs);
                            }
                        }
                        1 => {}
                        _ => link.channels.retain(|c| c.ours != ours),
                    }
                }
                4 if b.len() >= 4 => {
                    if let Some(c) = link.channels.iter_mut().find(|c| c.ours == word(b, 0)) {
                        c.answered = true;
                        // ข้อที่ 1 ยาว 2 = ขนาดก้อนใหญ่สุดที่เขารับ
                        if b.len() >= 8 && b[4] & 0x7F == 1 && b[5] == 2 {
                            c.most = word(b, 6) as usize;
                        }
                        let theirs = b2(c.theirs);
                        let _ = self.write(handle, SIGNAL, &[5, id, 6, 0, theirs[0], theirs[1], 0, 0, 0, 0]);
                    }
                }
                5 if b.len() >= 6 => {
                    if let Some(c) = link.channels.iter_mut().find(|c| c.ours == word(b, 0)) {
                        c.asked = word(b, 4) == 0;
                    }
                }
                6 if b.len() >= 4 => {
                    link.channels.retain(|c| c.ours != word(b, 0));
                    let main = if link.av.bitpool > 0 { AV_SIGNAL } else { INTERRUPT };
                    let lost = link.live && !link.channels.iter().any(|c| c.ours == main);
                    if word(b, 0) == AV_MEDIA {
                        link.av.opened = false;
                        self.set_started(handle, false);
                    }
                    let _ = self.write(handle, SIGNAL, &[&[7, id, 4, 0], &b[..4]].concat());
                    if lost {
                        self.send(0x0406, &with_handle(handle, &[0x13]));
                    }
                }
                8 => {
                    let _ = self.write(handle, SIGNAL, &[&[9, id, size as u8, (size >> 8) as u8], b].concat());
                }
                10 if b.len() >= 2 => {
                    // ถามว่าเราทำอะไรได้: ไม่มีของเสริม
                    let answer: &[u8] = match word(b, 0) {
                        2 => &[2, 0, 0, 0, 0, 0, 0, 0],
                        3 => &[3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0],
                        _ => &[1, 0, 1, 0],
                    };
                    let _ = self.write(handle, SIGNAL, &[&[11, id, answer.len() as u8, 0], answer].concat());
                }
                1 | 7 | 9 | 11 => {}
                _ => {
                    let _ = self.write(handle, SIGNAL, &[1, id, 2, 0, 0, 0]);
                }
            }
        }
    }

    // ตอบคำขอเปิดช่อง: เฉพาะช่องที่ใช้กับอุปกรณ์ชนิดนั้น ของเครื่องที่จับคู่แล้ว และหลังเข้ารหัสแล้วเท่านั้น
    fn open_waiting(&mut self, handle: u16) {
        let Some(link) = self.link(handle) else { return };
        let encrypted = link.encrypted;
        let address = link.address;
        let all = core::mem::take(&mut link.waiting);
        let kind = self.bonds.iter().find(|b| !b.le && b.address == address).map(|b| b.kind);
        for (id, psm, theirs) in all {
            let talks = self.link(handle).is_some_and(|l| l.channels.iter().any(|c| c.ours == AV_SIGNAL));
            let ours = match (kind, psm) {
                (Some(_), 1) => SDP_IN,
                (Some(DeviceKind::Audio), 0x19) => if talks { AV_MEDIA } else { AV_SIGNAL },
                (Some(DeviceKind::Audio), 0x17) => REMOTE,
                (Some(DeviceKind::Keyboard | DeviceKind::Mouse), 0x11) => CONTROL,
                (Some(DeviceKind::Keyboard | DeviceKind::Mouse), 0x13) => INTERRUPT,
                _ => 0,
            };
            let t = theirs.to_le_bytes();
            if ours == 0 {
                let _ = self.write(handle, SIGNAL, &[3, id, 8, 0, 0, 0, t[0], t[1], 2, 0, 0, 0]);
            } else if !encrypted {
                let o = ours.to_le_bytes();
                let _ = self.write(handle, SIGNAL, &[3, id, 8, 0, o[0], o[1], t[0], t[1], 1, 0, 1, 0]); // รอก่อน: กำลังยืนยันตัว
                if let Some(l) = self.link(handle) {
                    l.waiting.push((id, psm, theirs));
                }
            } else {
                if let Some(l) = self.link(handle) {
                    l.channels.retain(|c| c.ours != ours);
                    l.channels.push(Channel { psm, ours, theirs, asked: false, answered: false, most: 672 });
                }
                let o = ours.to_le_bytes();
                let _ = self.write(handle, SIGNAL, &[3, id, 8, 0, o[0], o[1], t[0], t[1], 0, 0, 0, 0]);
                self.configure(handle, theirs);
            }
        }
    }

    // บอกอีกฝ่ายว่ารับได้ก้อนละ 672 ไบต์
    fn configure(&mut self, handle: u16, theirs: u16) {
        let t = theirs.to_le_bytes();
        let _ = self.write(handle, SIGNAL, &[4, 0x10 | (theirs as u8 & 0xF), 8, 0, t[0], t[1], 0, 0, 1, 2, 0xA0, 2]);
    }

    // ขอเปิดช่อง (คำตอบมาทีหลังใน on_signal)
    fn ask_channel(&mut self, handle: u16, psm: u16, ours: u16) -> Res<()> {
        let link = self.link(handle).ok_or("The device disconnected")?;
        if !link.channels.iter().any(|c| c.ours == ours) {
            link.channels.push(Channel { psm, ours, theirs: 0, asked: false, answered: false, most: 672 });
            let (p, o) = (psm.to_le_bytes(), ours.to_le_bytes());
            self.write(handle, SIGNAL, &[2, ours as u8, 4, 0, p[0], p[1], o[0], o[1]])?;
        }
        Ok(())
    }

    fn theirs(&mut self, handle: u16, ours: u16) -> Option<(u16, usize)> {
        self.link(handle)?.channels.iter().find(|c| c.ours == ours && c.theirs != 0).map(|c| (c.theirs, c.most))
    }

    fn open_channel(&mut self, handle: u16, psm: u16, ours: u16) -> Res<()> {
        self.ask_channel(handle, psm, ours)?;
        self.wait_link(handle, 800, |l| match l.channels.iter().find(|c| c.ours == ours) {
            None => Some(Err(String::from("The device refused the connection"))),
            Some(c) => (c.asked && c.answered && c.psm == psm).then_some(Ok(())),
        })?
    }

    // ---------- จับคู่ LE ----------

    fn smp(&mut self, handle: u16, code: u8, ticks: u64) -> Res<Vec<u8>> {
        self.wait_link(handle, ticks, |l| {
            while let Some(i) = l.inbox.iter().position(|m| m.0 == SMP) {
                let m = l.inbox.remove(i)?.1;
                match m.first() {
                    Some(&c) if c == code => return Some(Ok(m[1..].to_vec())),
                    Some(5) => {
                        return Some(Err(String::from(match m.get(1) {
                            Some(1 | 4 | 0xB) => "The code was wrong, try again",
                            Some(9) => "Too many tries, wait a moment",
                            _ => "The device refused to pair",
                        })))
                    }
                    _ => {} // ขอความปลอดภัย, แจ้งว่ากดแป้น: ไม่ต้องทำอะไร
                }
            }
            None
        })?
    }

    fn smp_key(&mut self, handle: u16, code: u8, ticks: u64) -> Res<Key> {
        self.smp(handle, code, ticks)?.as_slice().try_into().map_err(|_| String::from("The device sent a broken answer"))
    }

    fn smp_send(&mut self, handle: u16, code: u8, data: &[u8]) -> Res<()> {
        self.write(handle, SMP, &[&[code], data].concat())
    }

    fn encrypt(&mut self, handle: u16, rand: &[u8; 8], ediv: &[u8; 2], key: &Key) -> Res<()> {
        if let Some(l) = self.link(handle) {
            l.refused = 0;
        }
        let mut p = with_handle(handle, rand);
        p.extend_from_slice(ediv);
        p.extend_from_slice(key);
        self.command(0x2019, &p).ok_or("Encryption could not be started")?;
        self.wait_encrypted(handle)
    }

    fn wait_encrypted(&mut self, handle: u16) -> Res<()> {
        self.wait_link(handle, 1000, |l| match (l.encrypted, l.refused) {
            (true, _) => Some(Ok(())),
            (_, 0) => None,
            (_, 6) => Some(Err(String::from("The device forgot this computer. Remove it here and pair again"))),
            _ => Some(Err(String::from("The keys do not match. Remove the device here and pair again"))),
        })?
    }

    fn pair_le(&mut self, handle: u16, bond: &mut Bond) -> Res<()> {
        let broken = || String::from("The device sent a broken answer");
        let cheat = || String::from("The check failed: somebody may be listening. Not paired");
        let keyboard = bond.kind == DeviceKind::Keyboard;
        let ours = with_kind(self.address, false);
        let theirs = with_kind(bond.address, bond.random);
        // [จอ/แป้น, OOB, ที่ขอ (1 จำไว้, 4 ต้องยืนยันด้วยเลข, 8 แบบใหม่), กุญแจยาว, เราให้กุญแจอะไร, ขอกุญแจอะไร (1 LTK, 2 ตัวตน)]
        let request = [1, 0, 0, if keyboard { 0x0D } else { 0x09 }, 16, 0, 3];
        self.write(handle, SMP, &request)?;
        let answer = self.smp(handle, 2, 1000)?;
        let answer: [u8; 6] = answer.as_slice().try_into().map_err(|_| broken())?;
        let mut response = [2u8; 7];
        response[1..].copy_from_slice(&answer);
        if response[4] != 16 {
            return Err(String::from("The device only offers a weak key: not safe to use"));
        }
        let new_way = response[3] & 8 != 0;
        // เราแสดงเลข เขาพิมพ์: ต้องมีแป้น (2 = มีแต่แป้น, 4 = แป้นและจอ)
        let typed = (request[3] | response[3]) & 4 != 0 && matches!(response[1], 2 | 4);
        if keyboard && !typed {
            let _ = self.smp_send(handle, 5, &[0x03]); // Authentication Requirements
            return Err(String::from("This keyboard cannot verify a pairing code: refusing unauthenticated pairing"));
        }
        let random = || {
            let mut r = [0u8; 16];
            crate::random::fill(&mut r);
            r
        };
        let number = if typed { crate::random::u32() % 1_000_000 } else { 0 };
        let mut code = [0u8; 16];
        code[..4].copy_from_slice(&number.to_le_bytes());

        if !new_way {
            if typed {
                self.show(number);
            }
            let mine = random();
            self.smp_send(handle, 3, &crypto::c1(&code, &mine, &request, &response, &ours, &theirs))?;
            let promise = self.smp_key(handle, 3, TYPING)?;
            self.smp_send(handle, 4, &mine)?;
            let his = self.smp_key(handle, 4, 1000)?;
            if crypto::c1(&code, &his, &request, &response, &ours, &theirs) != promise {
                let _ = self.smp_send(handle, 5, &[4]);
                return Err(cheat());
            }
            STATE.lock().passkey = None;
            let temporary = crypto::s1(&code, &his, &mine);
            self.encrypt(handle, &[0; 8], &[0; 2], &temporary)?;
        } else {
            let pair = crypto::Pair::new(&mut crate::random::fill);
            self.smp_send(handle, 0x0C, &pair.public)?;
            let his_public: [u8; 64] = self.smp(handle, 0x0C, 1000)?.as_slice().try_into().map_err(|_| broken())?;
            let Some(secret) = pair.agree(&his_public) else {
                let _ = self.smp_send(handle, 5, &[0x0B]);
                return Err(cheat());
            };
            let (ax, bx): ([u8; 32], [u8; 32]) = (core::array::from_fn(|i| pair.public[i]), core::array::from_fn(|i| his_public[i]));
            let (mut na, mut nb) = (random(), [0u8; 16]);
            if typed {
                // ทีละบิตของเลข 6 หลัก: คนที่เดาได้รู้ผลทีละบิตเท่านั้น และผิดบิตเดียว = เลิก
                self.show(number);
                for bit in 0..20 {
                    let z = 0x80 | (number >> bit & 1) as u8;
                    na = random();
                    self.smp_send(handle, 3, &crypto::f4(&ax, &bx, &na, z))?;
                    let promise = self.smp_key(handle, 3, if bit == 0 { TYPING } else { 1000 })?;
                    self.smp_send(handle, 4, &na)?;
                    nb = self.smp_key(handle, 4, 1000)?;
                    if crypto::f4(&bx, &ax, &nb, z) != promise {
                        let _ = self.smp_send(handle, 5, &[4]);
                        return Err(cheat());
                    }
                }
                STATE.lock().passkey = None;
            } else {
                let promise = self.smp_key(handle, 3, 1000)?;
                self.smp_send(handle, 4, &na)?;
                nb = self.smp_key(handle, 4, 1000)?;
                if crypto::f4(&bx, &ax, &nb, 0) != promise {
                    let _ = self.smp_send(handle, 5, &[4]);
                    return Err(cheat());
                }
            }
            let (check, key) = crypto::f5(&secret, &na, &nb, &ours, &theirs);
            let io = |m: &[u8; 7]| [m[1], m[2], m[3]];
            self.smp_send(handle, 0x0D, &crypto::f6(&check, &na, &nb, &code, &io(&request), &ours, &theirs))?;
            if self.smp_key(handle, 0x0D, 1000)? != crypto::f6(&check, &nb, &na, &code, &io(&response), &theirs, &ours) {
                let _ = self.smp_send(handle, 5, &[0x0B]);
                return Err(cheat());
            }
            self.encrypt(handle, &[0; 8], &[0; 2], &key)?;
            bond.key = key;
        }
        // เข้ารหัสแล้ว: รับกุญแจถาวร (แบบเก่า) และตัวตนจริง
        if response[6] & 1 != 0 && !new_way {
            bond.key = self.smp_key(handle, 6, 1000)?;
            let id = self.smp(handle, 7, 1000)?;
            if id.len() != 10 {
                return Err(broken());
            }
            bond.ediv.copy_from_slice(&id[..2]);
            bond.rand.copy_from_slice(&id[2..]);
        } else if !new_way {
            return Err(String::from("The device did not give a key to remember it by"));
        }
        if response[6] & 2 != 0 {
            let irk = self.smp_key(handle, 8, 1000)?;
            let id = self.smp(handle, 9, 1000)?;
            if id.len() == 7 && irk != [0; 16] {
                bond.irk = Some(irk);
                bond.random = id[0] & 1 == 1;
                bond.address.copy_from_slice(&id[1..]);
            }
        }
        Ok(())
    }

    // ---------- ถามอุปกรณ์ LE ว่ารายงานอยู่ตรงไหน (GATT) ----------

    // None = อุปกรณ์ตอบว่าไม่มี
    fn att(&mut self, handle: u16, request: &[u8]) -> Res<Option<Vec<u8>>> {
        let asked = request[0];
        self.write(handle, ATT, request)?;
        self.wait_link(handle, 1000, |l| {
            while let Some(i) = l.inbox.iter().position(|m| m.0 == ATT) {
                let m = l.inbox.remove(i)?.1;
                if m.first() == Some(&(asked + 1)) {
                    return Some(Some(m[1..].to_vec()));
                }
                if m.len() >= 5 && m[0] == 1 && m[1] == asked {
                    return Some(None);
                }
            }
            None
        })
    }

    fn read_value(&mut self, handle: u16, at: u16, mtu: usize) -> Res<Vec<u8>> {
        let a = at.to_le_bytes();
        let Some(mut out) = self.att(handle, &[0x0A, a[0], a[1]])? else { return Ok(Vec::new()) };
        // ได้เต็มก้อนพอดี = น่าจะยังมีต่อ
        while out.len() % (mtu - 1) == 0 && !out.is_empty() && out.len() < 2048 {
            let o = (out.len() as u16).to_le_bytes();
            match self.att(handle, &[0x0C, a[0], a[1], o[0], o[1]])? {
                Some(more) if !more.is_empty() => out.extend(more),
                _ => break,
            }
        }
        Ok(out)
    }

    fn discover(&mut self, handle: u16, bond: &mut Bond) -> Res<()> {
        let mtu = self.att(handle, &[2, 185, 0])?.map_or(23, |m| word(&m, 0).clamp(23, 185)) as usize;
        let mut services: Vec<(u16, u16)> = Vec::new();
        let mut from = 1u16;
        while let Some(found) = self.att(handle, &[6, from as u8, (from >> 8) as u8, 0xFF, 0xFF, 0, 0x28, 0x12, 0x18])? {
            services.extend(found.chunks_exact(4).map(|s| (word(s, 0), word(s, 2))));
            match services.last() {
                Some(&(_, end)) if end >= from && end < 0xFFFF && services.len() < 8 => from = end + 1,
                _ => break,
            }
        }
        let (mut descriptor, mut reports) = (Vec::new(), Vec::new());
        for (start, end) in services {
            // ทุกค่าในบริการนี้: (ช่องของค่า, แจ้งเตือนได้ไหม, ชนิด)
            let mut list: Vec<(u16, u8, u16)> = Vec::new();
            let mut from = start;
            while from <= end && list.len() < 64 {
                let (f, e) = (from.to_le_bytes(), end.to_le_bytes());
                let Some(found) = self.att(handle, &[8, f[0], f[1], e[0], e[1], 3, 0x28])? else { break };
                let each = found.first().copied().unwrap_or(0) as usize;
                if each < 7 {
                    break;
                }
                let mut last = 0;
                for c in found[1..].chunks_exact(each) {
                    last = word(c, 0);
                    list.push((word(c, 3), c[2], if each == 7 { word(c, 5) } else { 0 }));
                }
                if last < from || last == 0xFFFF {
                    break;
                }
                from = last + 1;
            }
            for i in 0..list.len() {
                let (at, abilities, kind) = list[i];
                if kind == 0x2A4B && descriptor.is_empty() {
                    descriptor = self.read_value(handle, at, mtu)?;
                }
                if kind != 0x2A4D || abilities & 0x10 == 0 {
                    continue;
                }
                // หลังค่านี้จนถึงค่าถัดไป: สวิตช์แจ้งเตือน (2902) และเลขรายงาน (2908)
                let stop = list.get(i + 1).map_or(end, |n| n.0.saturating_sub(2));
                let (mut switch, mut id) = (0, 0);
                let mut from = at.saturating_add(1);
                while from <= stop && from > at {
                    let (f, e) = (from.to_le_bytes(), stop.to_le_bytes());
                    let Some(found) = self.att(handle, &[4, f[0], f[1], e[0], e[1]])? else { break };
                    if found.first() != Some(&1) || found.len() < 5 {
                        break;
                    }
                    let mut last = 0;
                    for d in found[1..].chunks_exact(4) {
                        last = word(d, 0);
                        match word(d, 2) {
                            0x2902 => switch = last,
                            0x2908 => id = self.read_value(handle, last, mtu)?.first().copied().unwrap_or(0),
                            _ => {}
                        }
                    }
                    if last < from || last == 0xFFFF {
                        break;
                    }
                    from = last + 1;
                }
                if switch != 0 {
                    reports.push((at, id));
                    let s: [u8; 2] = u16::to_le_bytes(switch);
                    self.att(handle, &[0x12, s[0], s[1], 1, 0])?.ok_or("The device does not send its keys")?;
                }
            }
        }
        if descriptor.is_empty() || reports.is_empty() {
            return Err(String::from("This is not a keyboard or mouse"));
        }
        (bond.descriptor, bond.reports) = (descriptor, reports);
        Ok(())
    }

    fn battery(&mut self, handle: u16) -> Option<u8> {
        let found = self.att(handle, &[8, 1, 0, 0xFF, 0xFF, 0x19, 0x2A]).ok()??;
        found.get(3).copied().filter(|&p| p <= 100)
    }

    // ---------- Classic ----------

    fn secure_classic(&mut self, handle: u16, pairing: bool) -> Res<()> {
        self.command(0x0411, &with_handle(handle, &[])).ok_or("The device refused to pair")?;
        let result = self.wait_event(if pairing { TYPING + 1000 } else { 1000 }, |c, d| c == 0x06 && d.len() >= 3 && word(d, 1) & 0xFFF == handle).ok_or("The device did not answer in time")?;
        STATE.lock().passkey = None;
        match result[0] {
            0 => {}
            5 if pairing => return Err(String::from("The code was wrong, try again")),
            5 | 6 => return Err(String::from("The device forgot this computer. Remove it here and pair again")),
            _ => return Err(String::from("The device refused to pair")),
        }
        self.command(0x0413, &with_handle(handle, &[1])).ok_or("Encryption could not be started")?;
        self.wait_encrypted(handle)?;
        // อีกฝ่ายต่อรองให้กุญแจสั้นจนเดาได้ (การโจมตีชื่อ KNOB): ไม่ยอม
        if let Some(size) = self.command(0x1408, &with_handle(handle, &[])) {
            if size.get(2).is_some_and(|&n| n < 7) {
                return Err(String::from("The device only offers a weak key: not safe to use"));
            }
        }
        Ok(())
    }

    // ถาม SDP ว่าคำอธิบายรายงานของเครื่องนี้คืออะไร
    fn ask_descriptor(&mut self, handle: u16) -> Res<Vec<u8>> {
        self.open_channel(handle, 1, SDP)?;
        let theirs = self.link(handle).and_then(|l| l.channels.iter().find(|c| c.ours == SDP)).map_or(0, |c| c.theirs);
        let (mut all, mut more) = (Vec::new(), vec![0u8]);
        for turn in 0..16u8 {
            // ค้นบริการ 0x1124 (HID) ขอเฉพาะข้อ 0x0206 (คำอธิบายรายงาน)
            let mut p = vec![6, 0, turn, 0, 0, 0x35, 3, 0x19, 0x11, 0x24, 2, 0x80, 0x35, 3, 9, 2, 6];
            p.extend_from_slice(&more);
            p[4] = (p.len() - 5) as u8;
            self.write(handle, theirs, &p)?;
            let answer = self.wait_link(handle, 500, |l| {
                let i = l.inbox.iter().position(|m| m.0 == SDP)?;
                l.inbox.remove(i).map(|m| m.1)
            })?;
            let size = answer.get(5..7).map_or(0, |b| (b[0] as usize) << 8 | b[1] as usize);
            let (Some(&7), Some(part)) = (answer.first(), answer.get(7..7 + size)) else { break };
            all.extend_from_slice(part);
            more = answer[7 + size..].to_vec();
            if more.first().copied().unwrap_or(0) == 0 || more.len() > 17 || all.len() > 4096 {
                break;
            }
        }
        // ในคำตอบ: ... 08 22 (ชนิด = คำอธิบายรายงาน) แล้วข้อความยาว n
        let at = all.windows(3).position(|w| w[0] == 8 && w[1] == 0x22 && matches!(w[2], 0x25 | 0x26));
        Ok(at.and_then(|i| {
            let (from, n) = if all[i + 2] == 0x25 { (i + 4, *all.get(i + 3)? as usize) } else { (i + 5, (*all.get(i + 3)? as usize) << 8 | *all.get(i + 4)? as usize) };
            all.get(from..from + n).map(|d| d.to_vec())
        }).unwrap_or_default())
    }

    // ---------- เชื่อมต่อทั้งกระบวน ----------

    fn open_le(&mut self, address: [u8; 6], random: bool) -> Res<u16> {
        self.scan(false);
        // ฟังถี่ 60 ms, จังหวะคุย 7.5-15 ms, ตัดสายเมื่อเงียบ 5 วินาที
        let mut p = vec![0x60, 0, 0x30, 0, 0, random as u8];
        p.extend_from_slice(&address);
        p.extend_from_slice(&[0, 6, 0, 12, 0, 0, 0, 0xF4, 1, 0, 0, 0, 0]);
        self.command(0x200D, &p).ok_or("The adapter cannot connect now")?;
        let done = |c: u8, d: &[u8]| c == 0x3E && d.first() == Some(&1) && d.len() >= 12;
        let result = match self.wait_event(800, done) {
            Some(r) => r,
            None => {
                self.command(0x200E, &[]); // เลิกรอ (ผลมาเป็น event อีกที)
                self.wait_event(100, done).filter(|r| r[1] == 0).ok_or("The device does not answer. Is it switched on and near?")?
            }
        };
        if result[1] != 0 {
            return Err(String::from("The device does not answer. Is it switched on and near?"));
        }
        self.opened(word(&result, 2) & 0xFFF)
    }

    fn open_classic(&mut self, address: [u8; 6]) -> Res<u16> {
        if let Some(l) = self.links.iter().find(|l| !l.le && l.address == address) {
            return Ok(l.handle);
        }
        let mut p = address.to_vec();
        p.extend_from_slice(&[0x18, 0xCC, 1, 0, 0, 0, 1]);
        self.command(0x0405, &p).ok_or("The adapter cannot connect now")?;
        let result = self.wait_event(1000, |c, d| c == 0x03 && d.len() >= 11 && d[3..9] == address).filter(|r| r[0] == 0);
        self.opened(word(&result.ok_or("The device does not answer. Is it switched on and near?")?, 1) & 0xFFF)
    }

    fn opened(&mut self, handle: u16) -> Res<u16> {
        self.link(handle).ok_or("The device disconnected")?.incoming = false;
        Ok(handle)
    }

    pub fn close(&mut self, handle: u16) {
        if self.link(handle).is_some() {
            self.command(0x0406, &with_handle(handle, &[0x13]));
            let _ = self.wait_link(handle, 200, |_| None::<()>); // จบเมื่อสายหายไป
            self.drop_link(handle);
        }
    }

    // เครื่องใหม่ที่ผู้ใช้เลือก
    pub fn pair(&mut self, address: [u8; 6], random: bool, le: bool, name: String, kind: DeviceKind) -> Res<()> {
        let mut bond = Bond { address, random, le, name, kind, key: [0; 16], ediv: [0; 2], rand: [0; 8], irk: None, descriptor: Vec::new(), reports: Vec::new(), paused: false, retry: 0, called: true };
        let handle = if le { self.open_le(address, random)? } else {
            self.pairing = Some(Pairing { address, keyboard: kind == DeviceKind::Keyboard, key: None });
            self.open_classic(address)?
        };
        let result = if le { self.pair_le(handle, &mut bond).and_then(|_| self.discover(handle, &mut bond)) } else { self.pair_classic(handle, &mut bond) };
        self.pairing = None;
        STATE.lock().passkey = None;
        if let Err(e) = result {
            self.close(handle);
            return Err(e);
        }
        let reader = Reader::new(&bond.descriptor);
        if bond.kind == DeviceKind::Other {
            bond.kind = if reader.has_keys() { DeviceKind::Keyboard } else { DeviceKind::Mouse };
        }
        self.bonds.retain(|b| b.address != bond.address || b.le != bond.le);
        self.bonds.push(bond.clone());
        self.save();
        self.go_live(handle, &bond);
        Ok(())
    }

    fn pair_classic(&mut self, handle: u16, bond: &mut Bond) -> Res<()> {
        self.secure_classic(handle, true)?;
        bond.key = self.pairing.as_ref().and_then(|p| p.key).ok_or("The device did not give a key to remember it by")?;
        if bond.kind == DeviceKind::Audio {
            return self.open_audio(handle);
        }
        // บางเครื่องไม่มีคำอธิบายให้ถาม: ใช้แบบมาตรฐานขั้นต่ำ
        bond.descriptor = self.ask_descriptor(handle).unwrap_or_default();
        self.open_hid(handle, bond)
    }

    fn open_hid(&mut self, handle: u16, bond: &Bond) -> Res<()> {
        self.open_channel(handle, 0x11, CONTROL)?;
        self.open_channel(handle, 0x13, INTERRUPT)?;
        if bond.descriptor.is_empty() {
            let theirs = self.link(handle).and_then(|l| l.channels.iter().find(|c| c.ours == CONTROL)).map_or(0, |c| c.theirs);
            self.write(handle, theirs, &[0x70])?; // SET_PROTOCOL: boot
        }
        Ok(())
    }

    // เครื่องที่จับคู่แล้ว
    fn resume(&mut self, handle: u16, bond: &Bond) -> Res<()> {
        if bond.le {
            return self.encrypt(handle, &bond.rand, &bond.ediv, &bond.key);
        }
        self.secure_classic(handle, false)?;
        // อุปกรณ์ที่ติดต่อเข้ามาเองมักเปิดช่องเองด้วย: ให้โอกาสมันก่อน
        self.open_waiting(handle);
        if bond.kind == DeviceKind::Audio {
            return self.open_audio(handle);
        }
        if self.link(handle).is_some_and(|l| l.incoming) {
            let _ = self.wait_link(handle, 300, |l| l.channels.iter().any(|c| c.ours == INTERRUPT && c.asked && c.answered).then_some(()));
        }
        self.open_hid(handle, bond)
    }

    fn go_live(&mut self, handle: u16, bond: &Bond) {
        let Some(link) = self.link(handle) else { return };
        link.reader = if bond.descriptor.is_empty() { Reader::boot() } else { Reader::new(&bond.descriptor) };
        link.reports = bond.reports.clone();
        link.bond = Some(bond.address);
        link.live = link.encrypted;
        let live = link.live;
        serial_println!("bluetooth: {} {} connected{}", bond.kind.name(), text(&bond.address), if live { ", encrypted" } else { " WITHOUT encryption, ignored" });
        if live && bond.kind == DeviceKind::Audio {
            let most = self.theirs(handle, AV_MEDIA).map_or(672, |c| c.1);
            let bitpool = self.link(handle).map_or(53, |l| l.av.bitpool);
            // ก้อนละ 5 เฟรม (13 ms) พอดีกับ packet วิทยุขนาดกลาง ถ้าหูฟังรับก้อนเล็กกว่านั้นก็ลดลง
            let frames = (most.saturating_sub(13) / crate::sbc::Encoder::size(bitpool)).clamp(1, 5);
            bt_audio::set_sink(Some(bt_audio::Sink { name: bond.name.clone(), bitpool, frames }));
            let _ = self.ask_channel(handle, 0x17, REMOTE); // ปุ่มบนหูฟัง (ไม่มีก็ไม่เป็นไร)
        }
        self.power(&bond.address, Power::On);
        if bond.le {
            let level = self.battery(handle);
            if let Some(m) = STATE.lock().mine.iter_mut().find(|m| m.address == bond.address) {
                m.battery = level;
            }
        }
    }

    // current = ที่อยู่ที่ใช้อยู่ตอนนี้ (เครื่องที่เปลี่ยนที่อยู่ได้)
    pub fn connect(&mut self, i: usize, current: Option<([u8; 6], bool)>) -> Res<()> {
        let bond = self.bonds[i].clone();
        if self.links.iter().any(|l| l.live && l.bond == Some(bond.address)) {
            return Ok(());
        }
        self.power(&bond.address, Power::Connecting);
        let (address, random) = current.unwrap_or((bond.address, bond.random));
        let result = (|| {
            let handle = if bond.le { self.open_le(address, random)? } else { self.open_classic(address)? };
            self.resume(handle, &bond).inspect_err(|_| self.close(handle))?;
            self.go_live(handle, &bond);
            Ok(())
        })();
        if result.is_err() {
            self.power(&bond.address, Power::Off);
        }
        if let Some(b) = self.bonds.iter_mut().find(|b| b.address == bond.address) {
            b.retry = crate::pic::ticks() + if result.is_err() { 1000 } else { 100 };
        }
        result
    }

    pub fn disconnect(&mut self, address: &[u8; 6], forget: bool) {
        if let Some(b) = self.bonds.iter_mut().find(|b| b.address == *address) {
            b.paused = true;
        }
        if let Some(handle) = self.links.iter().find(|l| l.bond == Some(*address)).map(|l| l.handle) {
            self.close(handle);
        }
        if forget {
            self.bonds.retain(|b| b.address != *address);
            self.save();
            self.publish();
        }
    }

    pub fn wake(&mut self, address: &[u8; 6]) -> Option<usize> {
        let i = self.bonds.iter().position(|b| b.address == *address)?;
        self.bonds[i].paused = false;
        Some(i)
    }

    // ---------- หูฟัง (A2DP) ----------
    // เราเป็น "แหล่งเสียง" (source) หูฟังเป็น "ปลายทาง" (sink) ตกลงรูปแบบกันก่อนแล้วค่อยเปิดช่องเสียง
    // ใครเริ่มคุยก่อนก็ได้: ครั้งแรกเราเริ่ม แต่ตอนเปิดหูฟังแล้วมันต่อกลับเอง มันมักเป็นคนเริ่ม

    // รูปแบบเดียวที่เราทำ: 48 kHz + joint stereo, 16 ช่วง + 8 ย่าน + loudness, bitpool 2-53 (มาตรฐานบังคับให้หูฟังทุกตัวรองรับ)
    const FORMAT: [u8; 10] = [1, 0, 7, 6, 0, 0, 0x11, 0x15, 2, 53];

    fn av(&mut self, handle: u16, signal: u8, body: &[u8]) -> Res<Vec<u8>> {
        let link = self.link(handle).ok_or("The device disconnected")?;
        link.av.label = (link.av.label + 1) & 15;
        let label = link.av.label;
        let to = self.theirs(handle, AV_SIGNAL).ok_or("The headphones closed the connection")?.0;
        self.write(handle, to, &[&[label << 4, signal], body].concat())?;
        self.wait_link(handle, 500, |l| {
            while let Some(i) = l.inbox.iter().position(|m| m.0 == AV_SIGNAL) {
                let m = l.inbox.remove(i)?.1;
                if m.len() >= 2 && m[0] >> 4 == label {
                    return Some(if m[0] & 3 == 2 { Ok(m[2..].to_vec()) } else { Err(String::from("The headphones refused to play")) });
                }
            }
            None
        })?
    }

    fn open_audio(&mut self, handle: u16) -> Res<()> {
        let theirs_first = self.link(handle).is_some_and(|l| l.incoming);
        if theirs_first {
            // รอให้หูฟังตั้งค่าเองจนเสร็จก่อน ไม่ทำก็ทำให้
            let _ = self.wait_link(handle, 250, |l| (l.av.opened && l.channels.iter().any(|c| c.ours == AV_MEDIA && c.asked && c.answered)).then_some(()));
        }
        self.open_channel(handle, 0x19, AV_SIGNAL)?;
        if self.link(handle).is_some_and(|l| l.av.bitpool == 0) {
            let list = self.av(handle, 1, &[])?;
            let mut chosen = None;
            for e in list.chunks_exact(2).filter(|e| e[0] & 2 == 0 && e[1] >> 3 == 1).take(8) {
                let seid = e[0] >> 2; // ว่างอยู่ เป็นเสียง เป็นปลายทาง
                let abilities = self.av(handle, 2, &[seid << 2])?;
                let mut at = 0;
                while let Some(head) = abilities.get(at..at + 2) {
                    let body = abilities.get(at + 2..at + 2 + head[1] as usize).unwrap_or(&[]);
                    if head[0] == 7 && body.len() >= 6 && body[1] == 0 && body[2] & 0x11 == 0x11 && body[3] & 0x15 == 0x15 && chosen.is_none() {
                        chosen = Some((seid, body[4].max(2), body[5].min(53)));
                    }
                    at += 2 + head[1] as usize;
                }
            }
            let (seid, low, high) = chosen.filter(|c| c.1 <= c.2).ok_or("These headphones need a sound format this OS cannot make")?;
            let mut setup = vec![seid << 2, 1 << 2];
            setup.extend_from_slice(&Self::FORMAT);
            (setup[10], setup[11]) = (low, high);
            self.av(handle, 3, &setup)?;
            self.av(handle, 6, &[seid << 2])?;
            let link = self.link(handle).ok_or("The device disconnected")?;
            (link.av.theirs, link.av.bitpool, link.av.opened) = (seid, high as usize, true);
        }
        self.open_channel(handle, 0x19, AV_MEDIA)
    }

    // หูฟังสั่งเรา
    fn on_av(&mut self, handle: u16, d: &[u8]) {
        let Some(link) = self.link(handle) else { return };
        let (head, signal, body) = (d[0] & 0xF0, d[1] & 0x3F, &d[2..]);
        if !link.encrypted {
            return;
        }
        let mut answer: Res<Vec<u8>> = Ok(Vec::new());
        match signal {
            1 => answer = Ok(vec![1 << 2 | (link.av.bitpool > 0) as u8 * 2, 0]), // เรามีแหล่งเสียงเดียว เลข 1
            2 | 0xC => answer = Ok(Self::FORMAT.to_vec()),
            3 => {
                // [เลขของเรา, เลขของเขา, ข้อตกลง...] รับเฉพาะรูปแบบที่เราทำได้
                let codec = body.windows(8).skip(2).find(|w| w[..4] == [7, 6, 0, 0]);
                match codec.filter(|w| w[4] == 0x11 && w[5] == 0x15 && w[6] <= w[7] && (2..=53).contains(&w[7])) {
                    Some(w) if !link.av.started => (link.av.theirs, link.av.bitpool) = (body[1] >> 2, w[7] as usize),
                    _ => answer = Err(String::new()),
                }
            }
            6 if link.av.bitpool > 0 => link.av.opened = true,
            7 if link.av.opened => self.set_started(handle, true),
            9 => {
                link.av.retry = crate::pic::ticks() + 100;
                self.set_started(handle, false);
            }
            8 | 0xA => {
                (link.av.opened, link.av.bitpool) = (false, 0);
                self.set_started(handle, false);
            }
            0xD => {} // บอกว่าหูฟังหน่วงเสียงเท่าไร
            _ => answer = Err(String::new()),
        }
        let Some((to, _)) = self.theirs(handle, AV_SIGNAL) else { return };
        let _ = match answer {
            Ok(data) => self.write(handle, to, &[&[head | 2, signal], &data[..]].concat()),
            Err(_) if signal == 3 => self.write(handle, to, &[head | 3, 3, 7, 0xC3]),
            Err(_) => self.write(handle, to, &[head | 3, signal, 0x31]),
        };
    }

    fn set_started(&mut self, handle: u16, on: bool) {
        let to = self.theirs(handle, AV_MEDIA).map(|c| c.0).filter(|_| on);
        if let Some(l) = self.link(handle) {
            l.av.started = to.is_some();
        }
        self.sound = to.map(|to| (handle, to));
        bt_audio::clear();
        bt_audio::PLAYING.store(to.is_some(), Ordering::Release);
        tasks::set_realtime(to.is_some()); // ระหว่างเล่นเพลง งานนี้ต้องได้ CPU ตรงเวลา
    }

    // เริ่ม/พักหูฟังตามว่ามีเสียงจะเล่นไหม
    pub fn tend_audio(&mut self) {
        let wanted = bt_audio::WANTED.load(Ordering::Acquire);
        let now = crate::pic::ticks();
        let Some((handle, seid)) = self.links.iter().find(|l| l.live && l.av.opened && l.av.started != wanted && now >= l.av.retry).map(|l| (l.handle, l.av.theirs)) else { return };
        if !wanted {
            self.set_started(handle, false); // หยุดส่งก่อนแล้วค่อยบอก
        }
        let result = self.av(handle, if wanted { 7 } else { 9 }, &[seid << 2]);
        if let Some(l) = self.link(handle) {
            l.av.retry = now + if result.is_ok() { 0 } else { 200 };
        }
        if wanted && result.is_ok() {
            self.set_started(handle, true);
        }
    }

    // ปุ่มบนหูฟัง (AVRCP): เราเป็นฝ่ายถูกสั่ง
    fn on_remote(&mut self, handle: u16, d: &[u8]) {
        // [เลขคู่ถามตอบ, 11 0E, ชนิด, หน่วย, คำสั่ง, ...]
        if d.len() < 6 || d[0] & 0xE != 0 || d[1..3] != [0x11, 0x0E] {
            return;
        }
        let live = self.link(handle).is_some_and(|l| l.live && l.encrypted);
        let mut answer = d.to_vec();
        answer[0] |= 2;
        match d[5] {
            // กดปุ่ม: บิต 7 = ปล่อย
            0x7C if d.len() >= 7 => {
                answer[3] = 9;
                let code = match d[6] {
                    0x44 | 0x46 | 0x45 => 0xE022, // เล่น หยุดชั่วคราว หยุด
                    0x4B => 0xE019,
                    0x4C => 0xE010,
                    _ => 0,
                };
                if live && code != 0 {
                    usb::push_code(code, false);
                    usb::push_code(code, true);
                }
            }
            0x30 | 0x31 => {
                answer.truncate(6);
                answer[3] = 0xC;
                answer.extend_from_slice(if d[5] == 0x30 { &[7, 0x48, 0, 0x19, 0x58] } else { &[7, 0x48, 0xFF, 0xFF, 0xFF] });
            }
            // คำสั่งเสริม (ชื่อเพลง สถานะ): ยังไม่มี
            0 if d.len() >= 13 => {
                answer.truncate(10);
                answer[3] = 0xA;
                answer.extend_from_slice(&[0, 0, 1, 0]);
            }
            _ => answer[3] = 8,
        }
        if let Some((to, _)) = self.theirs(handle, REMOTE) {
            let _ = self.write(handle, to, &answer);
        }
    }

    // เครื่องอื่นถามว่าเราทำอะไรได้ (SDP): แหล่งเสียง และรับปุ่มสั่งงาน
    fn on_question(&mut self, handle: u16, d: &[u8]) {
        let Some((to, most)) = self.theirs(handle, SDP_IN) else { return };
        if let Some(answer) = sdp_answer(d, most) {
            let _ = self.write(handle, to, &answer);
        }
    }

    // ---------- ต่อกลับเอง ----------

    pub fn busy(&self) -> bool {
        self.links.iter().any(|l| l.live)
    }

    fn away(&self, b: &Bond) -> bool {
        !b.paused && !self.links.iter().any(|l| l.bond == Some(b.address))
    }

    pub fn scan(&mut self, on: bool) {
        if on != self.scanning {
            if on {
                // ฟังเงียบ ๆ 30 ms ทุก 200 ms: พอให้เครื่องที่เปิดขึ้นมาต่อติดในราวหนึ่งวินาที โดยไม่กวนสายที่ใช้อยู่
                let _ = self.command(0x200B, &[0, 0x40, 1, 0x30, 0, 0, 0]);
            }
            let ok = self.command(0x200C, &[on as u8, 0]).is_some();
            self.scanning = on && ok;
        }
    }

    // เรียกเป็นระยะตอนไม่มีงานอื่น
    pub fn tend(&mut self) {
        self.load();
        let wanted = self.bonds.iter().any(|b| b.le && self.away(b));
        self.scan(wanted);
        // Classic: เปิดให้เครื่องที่จับคู่แล้วเรียกเข้ามาได้ (คนอื่นถูกปฏิเสธใน on_event) แต่ค้นหาเราไม่เจอ
        let visible = self.bonds.iter().any(|b| !b.le);
        if visible != self.visible && self.command(0x0C1A, &[if visible { 2 } else { 0 }]).is_some() {
            self.visible = visible;
        }
        // หูฟังที่เปิดรออยู่ก่อนเราเปิดเครื่อง ไม่เรียกหาเราเอง: เรียกมันหนึ่งครั้ง
        if let Some(i) = self.bonds.iter().position(|b| b.kind == DeviceKind::Audio && !b.called && self.away(b)) {
            self.bonds[i].called = true;
            let _ = self.connect(i, None);
        }
        let caller = self.links.iter().find(|l| !l.le && l.incoming && !l.live).map(|l| (l.handle, l.address));
        if let Some((handle, address)) = caller {
            let bond = self.bonds.iter().find(|b| !b.le && b.address == address).cloned();
            match bond {
                Some(bond) if self.resume(handle, &bond).is_ok() => self.go_live(handle, &bond),
                _ => self.close(handle),
            }
        }
    }

    // ได้ยินประกาศตัว: ถ้าเป็นเครื่องของเราที่รอต่อกลับ ต่อเลย (ชนิด 0, 1 = พร้อมให้ต่อ)
    pub fn heard(&mut self, kind: u8, address: [u8; 6], random: bool) {
        if kind > 1 || !self.scanning {
            return;
        }
        let now = crate::pic::ticks();
        let found = self.bonds.iter().position(|b| {
            b.le && now >= b.retry && self.away(b) && ((b.address == address && b.random == random) || (random && b.irk.is_some_and(|k| crypto::is_same_device(&k, &address))))
        });
        if let Some(i) = found {
            if let Err(e) = self.connect(i, Some((address, random))) {
                serial_println!("bluetooth: cannot connect again: {}", e);
            }
        }
    }

    // ---------- จำข้ามการปิดเครื่อง ----------

    fn power(&self, address: &[u8; 6], power: Power) {
        self.publish();
        if let Some(m) = STATE.lock().mine.iter_mut().find(|m| m.address == *address) {
            m.power = power;
        }
    }

    pub fn publish(&self) {
        let mut s = STATE.lock();
        let old = core::mem::take(&mut s.mine);
        s.mine = self.bonds.iter().map(|b| {
            let power = if self.links.iter().any(|l| l.live && l.bond == Some(b.address)) { Power::On } else { Power::Off };
            let battery = old.iter().find(|m| m.address == b.address).and_then(|m| m.battery);
            Mine { address: b.address, le: b.le, name: b.name.clone(), kind: b.kind, power, battery }
        }).collect();
    }

    fn load(&mut self) {
        if self.loaded || crate::storage::is_locked() {
            return;
        }
        self.loaded = true;
        let _root = tasks::AsUser::root();
        let Ok(data) = fs::read_any(FILE) else { return };
        self.bonds = String::from_utf8_lossy(&data).lines().filter_map(parse).take(32).collect();
        self.publish();
    }

    fn save(&mut self) {
        self.loaded = true;
        let _root = tasks::AsUser::root();
        let mut out = String::new();
        for b in &self.bonds {
            let reports: Vec<String> = b.reports.iter().map(|r| format!("{}:{}", r.0, r.1)).collect();
            out.push_str(&format!(
                "{} {} {} {} {} {} {} {} {} {}\n",
                if b.le { "le" } else { "classic" }, hex(&b.address), b.random as u8, b.kind as u8, hex(&b.key), hex(&[&b.ediv[..], &b.rand].concat()),
                b.irk.map_or(String::from("-"), |k| hex(&k)), hex(&b.descriptor), if reports.is_empty() { String::from("-") } else { reports.join(",") }, b.name
            ));
        }
        // ปิดสิทธิ์ก่อนใส่กุญแจลงไป
        let ok = fs::write_any(FILE, &[]).and_then(|_| fs::FS.lock().chmod(FILE, 0o600)).and_then(|_| fs::write_any(FILE, out.as_bytes()));
        if let Err(e) = ok {
            serial_println!("bluetooth: cannot remember the devices: {}", e);
        }
    }
}

fn with_handle(handle: u16, rest: &[u8]) -> Vec<u8> {
    [&handle.to_le_bytes()[..], rest].concat()
}

fn with_kind(address: [u8; 6], random: bool) -> crypto::Address {
    let mut out = [random as u8; 7];
    out[..6].copy_from_slice(&address);
    out
}

pub fn text(a: &[u8; 6]) -> String {
    format!("{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}", a[5], a[4], a[3], a[2], a[1], a[0])
}

fn hex(b: &[u8]) -> String {
    if b.is_empty() { String::from("-") } else { b.iter().map(|b| format!("{:02x}", b)).collect() }
}

fn unhex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.chars().filter_map(|c| c.to_digit(16)).map(|d| d as u8).collect();
    digits.chunks_exact(2).map(|p| p[0] << 4 | p[1]).collect()
}

fn parse(line: &str) -> Option<Bond> {
    let f: Vec<&str> = line.splitn(10, ' ').collect();
    let [kind, address, random, device, key, id, irk, descriptor, reports, name] = f[..] else { return None };
    let id = unhex(id);
    Some(Bond {
        address: unhex(address).try_into().ok()?,
        random: random == "1",
        le: kind == "le",
        name: String::from(name),
        kind: match device.parse::<u8>().ok()? {
            k if k == DeviceKind::Keyboard as u8 => DeviceKind::Keyboard,
            k if k == DeviceKind::Audio as u8 => DeviceKind::Audio,
            _ => DeviceKind::Mouse,
        },
        key: unhex(key).try_into().ok()?,
        ediv: id.get(..2)?.try_into().ok()?,
        rand: id.get(2..10)?.try_into().ok()?,
        irk: unhex(irk).try_into().ok(),
        descriptor: unhex(descriptor),
        reports: reports.split(',').filter_map(|r| r.split_once(':')).filter_map(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))).collect(),
        paused: false,
        retry: 0,
        called: false,
    })
}

// ปุ่มตาม HID → รหัสแป้นแบบเดียวกับคีย์บอร์ดอื่น
fn press(usage: u32, released: bool) {
    match (usage >> 16, usage & 0xFFFF) {
        (7, n) if n < 0x100 => usb::push_key(n as u8, released),
        (0xC, 0xE9) => usb::push_code(0xE030, released),
        (0xC, 0xEA) => usb::push_code(0xE02E, released),
        (0xC, 0xE2) => usb::push_code(0xE020, released),
        (0xC, 0xCD) => usb::push_code(0xE022, released),
        (0xC, 0xB5) => usb::push_code(0xE019, released),
        (0xC, 0xB6) => usb::push_code(0xE010, released),
        _ => {}
    }
}

// ---------- บริการที่เราประกาศ (SDP) ----------

// ข้อมูลย่อยในกอง (35 = ยาวหนึ่งไบต์, 36 = สองไบต์): คืน (ข้างใน, ที่เหลือ)
fn sequence(d: &[u8]) -> Option<(&[u8], &[u8])> {
    let (from, n) = match *d.first()? {
        0x35 => (2, *d.get(1)? as usize),
        0x36 => (3, (*d.get(1)? as usize) << 8 | *d.get(2)? as usize),
        _ => return None,
    };
    Some((d.get(from..from + n)?, &d[from + n..]))
}

fn group(parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    [&[0x35, body.len() as u8], &body[..]].concat()
}

fn sdp_answer(d: &[u8], most: usize) -> Option<Vec<u8>> {
    let id = |n: u16| [&[0x19u8][..], &n.to_be_bytes()].concat();
    let number = |n: u16| [&[9u8][..], &n.to_be_bytes()].concat();
    // (บริการ, ช่อง L2CAP, โปรโตคอล, รุ่น, โปรไฟล์, รุ่น)
    let records: Vec<(u32, u16, Vec<(u16, Vec<u8>)>)> = [(0x110A, 0x19, 0x19, 0x0103, 0x110D, 0x0103), (0x110C, 0x17, 0x17, 0x0104, 0x110E, 0x0103)]
        .into_iter()
        .enumerate()
        .map(|(i, (service, psm, protocol, a, profile, b))| {
            let handle = 0x1_0001 + i as u32;
            (handle, service, vec![
                (0, [&[0x0A][..], &handle.to_be_bytes()].concat()),
                (1, group(&[&id(service)])),
                (4, group(&[&group(&[&id(0x0100), &number(psm)]), &group(&[&id(protocol), &number(a)])])),
                (5, group(&[&id(0x1002)])),
                (9, group(&[&group(&[&id(profile), &number(b)])])),
                (0x311, number(1)),
            ])
        })
        .collect();
    let (&kind, turn) = (d.first()?, d.get(1..3)?);
    let body = d.get(5..)?;
    let wants = |pattern: &[u8], r: &(u32, u16, Vec<(u16, Vec<u8>)>)| {
        let mut p = pattern;
        while let Some((&tag, rest)) = p.split_first() {
            let (n, at) = match tag { 0x19 => (2, 0), 0x1A => (4, 2), 0x1C => (16, 2), _ => return false };
            let Some(u) = rest.get(at..at + 2) else { return false };
            let u = (u[0] as u16) << 8 | u[1] as u16;
            // 0x0100 = L2CAP และ 0x1002 = รายการทั้งหมด: ทุกบริการมี
            if !(u == r.1 || u == 0x0100 || u == 0x1002) {
                return false;
            }
            p = rest.get(n..).unwrap_or(&[]);
        }
        true
    };
    let (found, rest) = if kind == 4 {
        let handle = u32::from_be_bytes(body.get(..4)?.try_into().ok()?);
        (records.iter().filter(|r| r.0 == handle).collect::<Vec<_>>(), &body[4..])
    } else {
        let (pattern, rest) = sequence(body)?;
        (records.iter().filter(|r| wants(pattern, r)).collect(), rest)
    };
    let mut out = vec![kind + 1, turn[0], turn[1], 0, 0];
    if kind == 2 {
        let n = found.len() as u8;
        out.extend_from_slice(&[0, n, 0, n]);
        found.iter().for_each(|r| out.extend_from_slice(&r.0.to_be_bytes()));
        out.push(0);
    } else if matches!(kind, 4 | 6) {
        let limit = (*rest.first()? as usize) << 8 | *rest.get(1)? as usize;
        let (asked, more) = sequence(rest.get(2..)?)?;
        let listed = |n: u16| {
            let mut a = asked;
            while let Some((&tag, rest)) = a.split_first() {
                let size = if tag == 0x0A { 4 } else { 2 };
                let Some(v) = rest.get(..size) else { return false };
                let get = |i: usize| (v[i] as u16) << 8 | v[i + 1] as u16;
                if if size == 4 { (get(0)..=get(2)).contains(&n) } else { get(0) == n } {
                    return true;
                }
                a = &rest[size..];
            }
            false
        };
        let lists: Vec<Vec<u8>> = found.iter().map(|r| {
            let parts: Vec<Vec<u8>> = r.2.iter().filter(|(n, _)| listed(*n)).map(|(n, v)| [number(*n), v.clone()].concat()).collect();
            group(&parts.iter().map(|p| &p[..]).collect::<Vec<_>>())
        }).collect();
        let whole = if kind == 4 { lists.into_iter().next().unwrap_or_else(|| group(&[])) } else { group(&lists.iter().map(|l| &l[..]).collect::<Vec<_>>()) };
        // ยาวเกินที่เขารับ: ส่งทีละท่อน เขาส่งเลขที่ค้างกลับมาถามต่อ
        let at = if more.first() == Some(&2) { (*more.get(1)? as usize) << 8 | *more.get(2)? as usize } else { 0 };
        let part = whole.get(at..)?;
        let part = &part[..part.len().min(limit.max(7)).min(most.max(48) - 12)];
        out.extend_from_slice(&(part.len() as u16).to_be_bytes());
        out.extend_from_slice(part);
        let next = at + part.len();
        if next < whole.len() { out.extend_from_slice(&[2, (next >> 8) as u8, next as u8]) } else { out.push(0) }
    } else {
        return Some(vec![1, turn[0], turn[1], 0, 2, 0, 3]);
    }
    let size = (out.len() - 5) as u16;
    out[3..5].copy_from_slice(&size.to_be_bytes());
    Some(out)
}
