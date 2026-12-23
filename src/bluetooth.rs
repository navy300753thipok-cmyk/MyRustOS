// bluetooth.rs — คุยกับอะแดปเตอร์ Bluetooth (ชั้น HCI) และค้นหาอุปกรณ์รอบตัว
//
// แนวคิด OS:
// - อะแดปเตอร์จัดการคลื่นวิทยุเอง OS สั่งงานผ่าน HCI (Host Controller Interface) ซึ่งเป็นมาตรฐานกลาง:
//   เราส่ง "command" (เช่น เริ่มค้นหา) มันตอบเป็น "event" (เช่น เจอเครื่องชื่อนี้)
// - Bluetooth มีสองระบบในตัวเดียว: Classic (หูฟัง คีย์บอร์ดรุ่นเก่า) และ Low Energy (เมาส์/คีย์บอร์ดรุ่นใหม่)
//   วิธีค้นหาคนละแบบ เราจึงฟัง LE สักพักแล้วสลับไปถาม Classic
// - ข้อมูลที่อุปกรณ์ประกาศมาเป็นของคนแปลกหน้าในอากาศ: ตรวจความยาวทุกชิ้นก่อนอ่าน

use crate::gfx::Rgb;
use crate::spin::SpinLock;
use crate::bt_host::{self, Host};
use crate::{tasks, usb};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, PartialEq)]
pub enum DeviceKind {
    Keyboard,
    Mouse,
    Audio,
    Phone,
    Computer,
    Watch,
    Other,
}

impl DeviceKind {
    pub fn name(self) -> &'static str {
        match self {
            DeviceKind::Keyboard => "Keyboard",
            DeviceKind::Mouse => "Mouse",
            DeviceKind::Audio => "Audio",
            DeviceKind::Phone => "Phone",
            DeviceKind::Computer => "Computer",
            DeviceKind::Watch => "Watch",
            DeviceKind::Other => "Other",
        }
    }

    pub fn letter(self) -> char {
        match self {
            DeviceKind::Audio => '♪',
            DeviceKind::Other => '?',
            _ => self.name().chars().next().unwrap_or('?'),
        }
    }

    pub fn color(self) -> Rgb {
        match self {
            DeviceKind::Keyboard => Rgb(60, 140, 160),
            DeviceKind::Mouse => Rgb(77, 150, 40),
            DeviceKind::Audio => Rgb(236, 92, 134),
            DeviceKind::Phone => Rgb(222, 99, 52),
            DeviceKind::Computer => Rgb(80, 110, 220),
            DeviceKind::Watch => Rgb(130, 90, 200),
            DeviceKind::Other => Rgb(150, 154, 166),
        }
    }

    // Class of Device ของ Classic: บิต 8-12 = หมวดใหญ่, 2-7 = หมวดย่อย
    fn from_class(class: u32) -> DeviceKind {
        match (class >> 8 & 0x1F, class >> 6 & 3) {
            (1, _) => DeviceKind::Computer,
            (2, _) => DeviceKind::Phone,
            (4, _) => DeviceKind::Audio,
            (5, 1 | 3) => DeviceKind::Keyboard,
            (5, 2) => DeviceKind::Mouse,
            (7, _) => DeviceKind::Watch,
            _ => DeviceKind::Other,
        }
    }

    // Appearance ของ LE
    fn from_appearance(value: u16) -> DeviceKind {
        match value {
            0x03C1 => DeviceKind::Keyboard,
            0x03C2 => DeviceKind::Mouse,
            _ => match value >> 6 {
                1 => DeviceKind::Phone,
                2 => DeviceKind::Computer,
                3 => DeviceKind::Watch,
                0x21 | 0x22 | 0x25 => DeviceKind::Audio,
                _ => DeviceKind::Other,
            },
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Found {
    pub address: [u8; 6],
    pub le: bool,
    pub name: String, // ว่าง = ยังไม่รู้ชื่อ
    pub kind: DeviceKind,
    pub rssi: i8,
    random: bool,     // ชนิดที่อยู่ (LE)
    seen: u32,        // เจอในรอบค้นหาที่เท่าไร
    asked: bool,      // ถามชื่อไปแล้ว
}

impl Found {
    pub fn address_text(&self) -> String {
        bt_host::text(&self.address)
    }

    pub fn title(&self) -> String {
        if self.name.is_empty() { self.address_text() } else { self.name.clone() }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Power {
    Off, // ไม่อยู่ใกล้ หรือปิดอยู่
    Connecting,
    On,
}

// เครื่องที่จับคู่แล้ว
#[derive(Clone, PartialEq)]
pub struct Mine {
    pub address: [u8; 6],
    pub le: bool,
    pub name: String,
    pub kind: DeviceKind,
    pub power: Power,
    pub battery: Option<u8>,
}

#[derive(Clone, PartialEq, Default)]
pub struct Info {
    pub mine: Vec<Mine>,
    pub busy: Option<[u8; 6]>,           // กำลังเชื่อมต่อเครื่องนี้ตามที่ผู้ใช้สั่ง
    pub passkey: Option<String>,         // เลขที่ต้องพิมพ์บนคีย์บอร์ดที่กำลังจับคู่
    pub message: Option<(bool, String)>, // ผลของคำสั่งล่าสุด (สำเร็จไหม, ข้อความ)
    pub ready: bool,
    pub searching: bool,
    pub status: String,
    pub devices: Vec<Found>,
}

pub static STATE: SpinLock<Info> = SpinLock::new(Info { mine: Vec::new(), busy: None, passkey: None, message: None, ready: false, searching: false, status: String::new(), devices: Vec::new() });
static SEARCH: AtomicBool = AtomicBool::new(false);

pub fn info() -> Info {
    let mut info = STATE.lock().clone();
    if info.status.is_empty() {
        info.status = String::from("No Bluetooth adapter found");
    }
    info
}

pub fn search() {
    SEARCH.store(true, Ordering::Release);
}

const RESET: u16 = 0x0C03;
const INQUIRY: u16 = 0x0401;
const REMOTE_NAME: u16 = 0x0419;

// ---------- สิ่งที่ผู้ใช้สั่ง ----------

enum Ask {
    Connect([u8; 6], bool),
    Disconnect([u8; 6]),
    Forget([u8; 6]),
}

static ASKED: SpinLock<Vec<Ask>> = SpinLock::new(Vec::new());

// เครื่องที่จับคู่แล้ว = ต่อกลับ, เครื่องใหม่ = จับคู่ (ผลขึ้นใน Info.message)
pub fn connect(address: [u8; 6], le: bool) {
    ASKED.lock().push(Ask::Connect(address, le));
}

pub fn disconnect(address: [u8; 6]) {
    ASKED.lock().push(Ask::Disconnect(address));
}

pub fn forget(address: [u8; 6]) {
    ASKED.lock().push(Ask::Forget(address));
}

// ---------- รายชื่ออุปกรณ์ ----------

// ข้อมูลประกาศตัว: ต่อกันเป็นชิ้น [ความยาว, ชนิด, ข้อมูล] ใช้ทั้ง LE และ Classic (EIR)
fn read_advert(data: &[u8]) -> (String, Option<DeviceKind>) {
    let (mut name, mut kind) = (String::new(), None);
    let mut at = 0;
    while at + 1 < data.len() {
        let length = data[at] as usize;
        if length == 0 || at + 1 + length > data.len() {
            break;
        }
        let value = &data[at + 2..at + 1 + length];
        match data[at + 1] {
            // 8 = ชื่อย่อ, 9 = ชื่อเต็ม (ตัดตัวควบคุมทิ้ง: ชื่อมาจากคนแปลกหน้า)
            9 | 8 if data[at + 1] == 9 || name.is_empty() => name = String::from_utf8_lossy(value).chars().filter(|c| !c.is_control()).take(40).collect(),
            0x19 if value.len() >= 2 => kind = Some(DeviceKind::from_appearance(u16::from_le_bytes([value[0], value[1]]))),
            0x0D if value.len() >= 3 => kind = Some(DeviceKind::from_class(u32::from_le_bytes([value[0], value[1], value[2], 0]))),
            _ => {}
        }
        at += 1 + length;
    }
    (name, kind)
}

fn remember(address: &[u8], le: bool, random: bool, rssi: i8, name: String, kind: Option<DeviceKind>, round: u32) {
    let Ok(address) = <[u8; 6]>::try_from(address) else { return };
    let mut s = STATE.lock();
    match s.devices.iter().position(|d| d.address == address && d.le == le) {
        Some(i) => {
            let d = &mut s.devices[i];
            d.seen = round;
            d.rssi = rssi;
            d.random = random;
            if !name.is_empty() {
                d.name = name;
            }
            if let Some(kind) = kind.filter(|&k| k != DeviceKind::Other) {
                d.kind = kind;
            }
        }
        None if s.devices.len() < 64 => s.devices.push(Found { address, le, name, kind: kind.unwrap_or(DeviceKind::Other), rssi, random, seen: round, asked: false }),
        None => {}
    }
    // ของที่น่าจะใช้ได้ (มีชื่อ รู้ชนิด) ขึ้นก่อน แล้วเรียงตามความใกล้ แบบขั้นละ 10 dBm ไม่ให้แถวสลับไปมา
    s.devices.sort_by_key(|d| (d.name.is_empty(), d.kind == DeviceKind::Other, -(d.rssi as i32) / 10));
}

// แค่อ่านว่าใครประกาศตัว (ฟังเงียบ ๆ รอเครื่องที่จับคู่แล้วกลับมา ไม่ใช่การค้นหา)
fn adverts(data: &[u8]) -> Vec<(u8, [u8; 6], bool)> {
    let mut out = Vec::new();
    let mut at = 2;
    while let Some(head) = data.get(at..at + 9) {
        if let Ok(address) = <[u8; 6]>::try_from(&head[2..8]) {
            out.push((head[0], address, head[1] & 1 == 1));
        }
        at += 10 + head[8] as usize;
    }
    out
}

// คืน true = การค้นหาแบบ Classic จบแล้ว
fn handle(code: u8, data: &[u8], round: u32) -> bool {
    match code {
        0x01 => return true, // Inquiry Complete
        0x02 | 0x22 if !data.is_empty() => {
            // หลายเครื่องในหนึ่ง event: ข้อมูลเครื่องละ 14 ไบต์เรียงต่อกัน
            for d in data[1..].chunks_exact(14).take(data[0] as usize) {
                let (class, rssi) = if code == 0x02 { (&d[9..12], -70) } else { (&d[8..11], d[13] as i8) };
                let class = u32::from_le_bytes([class[0], class[1], class[2], 0]);
                remember(&d[..6], false, false, rssi, String::new(), Some(DeviceKind::from_class(class)), round);
            }
        }
        0x2F if data.len() >= 15 => {
            // Extended Inquiry Result: หนึ่งเครื่อง + ข้อมูลประกาศตัว (มีชื่อมาด้วย)
            let class = u32::from_le_bytes([data[9], data[10], data[11], 0]);
            let (name, _) = read_advert(&data[15..]);
            remember(&data[1..7], false, false, data[14] as i8, name, Some(DeviceKind::from_class(class)), round);
        }
        0x07 if data.len() >= 7 && data[0] == 0 => {
            // Remote Name: ชื่อจบด้วยศูนย์
            let name = data[7..].split(|&b| b == 0).next().unwrap_or(&[]);
            let name: String = String::from_utf8_lossy(name).chars().filter(|c| !c.is_control()).take(40).collect();
            if let Some(d) = STATE.lock().devices.iter_mut().find(|d| !d.le && d.address == data[1..7]) {
                d.name = name;
            }
        }
        0x3E if data.len() >= 2 && data[0] == 0x02 => {
            // LE Advertising Report: [ชนิด, ชนิดที่อยู่, ที่อยู่ 6, ยาว, ข้อมูล, rssi] ต่อกัน
            let mut at = 2;
            for _ in 0..data[1] {
                let Some(head) = data.get(at..at + 9) else { break };
                let length = head[8] as usize;
                let Some(body) = data.get(at + 9..at + 10 + length) else { break };
                let (name, kind) = read_advert(&body[..length]);
                remember(&head[2..8], true, head[1] & 1 == 1, body[length] as i8, name, kind, round);
                at += 10 + length;
            }
        }
        _ => {}
    }
    false
}

// ---------- งาน "bluetooth" ----------

fn start(hci: &mut Host) -> Option<String> {
    hci.command(RESET, &[]).or_else(|| hci.command(RESET, &[]))?;
    let version = hci.command(0x1001, &[]).filter(|v| v.len() >= 8)?;
    let address = hci.command(0x1009, &[]).filter(|a| a.len() >= 6)?;
    let maker = match u16::from_le_bytes([version[4], version[5]]) {
        2 => "Intel",
        10 => "Qualcomm (CSR)",
        15 => "Broadcom",
        93 => "Realtek",
        0x05F1 => "Linux",
        0xFFFF => "Test",
        _ => "Bluetooth",
    };
    // รุ่น HCI 6 = Bluetooth 4.0, 7 = 4.1, 8 = 4.2, 9 = 5.0 ...
    let release = match version[0] {
        6..=8 => format!("4.{}", version[0] - 6),
        9..=12 => format!("5.{}", version[0] - 9),
        _ => String::from("?"),
    };
    // ขอ event ทุกแบบที่ใช้ รวม LE (บิต 61) คำสั่งเสริมตัวไหนไม่รองรับก็ทำต่อได้
    let _ = hci.command(0x0C01, &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x3F]);
    let mut name = [0u8; 248];
    name[..10].copy_from_slice(b"My Rust OS");
    let _ = hci.command(0x0C13, &name);
    let _ = hci.command(0x0C24, &[0x0C, 0x01, 0x20]); // เราเป็นคอมพิวเตอร์ที่ส่งเสียงได้
    let _ = hci.command(0x0C45, &[2]); // ค้นหาแล้วส่งชื่อมาด้วย (EIR)
    let _ = hci.command(0x0C6D, &[1, 0]); // เปิดฝั่ง LE
    let _ = hci.command(0x2001, &[0x1F, 0, 0, 0, 0, 0, 0, 0]);
    let address: [u8; 6] = address[..6].try_into().ok()?;
    hci.prepare(address, maker == "Test");
    Some(format!("{} adapter, Bluetooth {}  ({})", maker, release, bt_host::text(&address)))
}

fn search_once(hci: &mut Host, round: u32) {
    hci.scan(false);
    // LE: ฟังแบบ active (ถามรายละเอียดเพิ่มด้วย) 4 วินาที ช่วงละ 60 ms ฟัง 30 ms
    let _ = hci.command(0x200B, &[1, 0x60, 0, 0x30, 0, 0, 0]);
    if hci.command(0x200C, &[1, 1]).is_some() {
        let end = crate::pic::ticks() + 400;
        while crate::pic::ticks() < end {
            if let Some((code, data)) = hci.event(10) {
                handle(code, &data, round);
            }
        }
        let _ = hci.command(0x200C, &[0, 0]);
    }
    // Classic: รหัสค้นหาทั่วไป 0x9E8B33 นาน 4 x 1.28 วินาที
    if hci.command(INQUIRY, &[0x33, 0x8B, 0x9E, 4, 0]).is_some() {
        let end = crate::pic::ticks() + 800;
        while crate::pic::ticks() < end {
            if let Some((code, data)) = hci.event(10) {
                if handle(code, &data, round) {
                    break;
                }
            }
        }
    }
    // เครื่อง Classic ที่ไม่บอกชื่อมา: ถามทีละเครื่อง (ถามครั้งเดียวต่อเครื่อง)
    for _ in 0..6 {
        let target = {
            let mut s = STATE.lock();
            s.devices.iter_mut().find(|d| !d.le && d.name.is_empty() && !d.asked && d.seen == round).map(|d| {
                d.asked = true;
                d.address
            })
        };
        let Some(address) = target else { break };
        let mut params = address.to_vec();
        params.extend_from_slice(&[1, 0, 0, 0]);
        if hci.command(REMOTE_NAME, &params).is_none() {
            continue;
        }
        let end = crate::pic::ticks() + 600;
        while crate::pic::ticks() < end {
            if let Some((code, data)) = hci.event(10) {
                handle(code, &data, round);
                if code == 0x07 {
                    break;
                }
            }
        }
    }
    // เครื่องที่ไม่เจอสองรอบติดกัน = ปิดหรือไปไกลแล้ว
    STATE.lock().devices.retain(|d| d.seen + 1 >= round);
}

// เรียกได้หลายครั้ง (มีอะแดปเตอร์ตั้งแต่บูต หรือเสียบทีหลัง) เริ่มงานแค่ครั้งแรก
pub fn start_once() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::Relaxed) {
        if let Some(task) = crate::tasks::spawn("bluetooth", false, run) {
            crate::tasks::release(task);
        }
    }
}

fn run() -> String {
    let mut hci = Host::new();
    loop {
        // เสียบอะแดปเตอร์แล้ว: เริ่มใหม่ทั้งหมด (ถอดแล้วเสียบใหม่ก็มาที่นี่)
        while !usb::has_bluetooth() {
            tasks::sleep(50);
        }
        match start(&mut hci) {
            Some(status) => {
                serial_println!("bluetooth: {}", status);
                let mut s = STATE.lock();
                s.status = status;
                s.ready = true;
            }
            None => {
                serial_println!("bluetooth: the adapter does not answer");
                STATE.lock().status = String::from("The Bluetooth adapter does not answer");
            }
        }
        if STATE.lock().ready {
            serve(&mut hci);
        }
        while usb::has_bluetooth() {
            tasks::sleep(50);
        }
        serial_println!("bluetooth: the adapter is gone");
        hci.forget_links();
        let mut s = STATE.lock();
        (s.ready, s.searching, s.busy, s.passkey) = (false, false, None, None);
        s.devices.clear();
        s.status.clear();
    }
}

// ทำงานจนกว่าอะแดปเตอร์จะหายไป
fn serve(hci: &mut Host) {
    let (mut round, mut look) = (0, 0);
    hci.tend(); // เปิดรายชื่อที่จับคู่ไว้ก่อน
    if hci.bonds.is_empty() {
        search(); // ยังไม่มีอุปกรณ์: ค้นให้หนึ่งรอบตอนเปิดเครื่อง
    }
    loop {
        let now = crate::pic::ticks();
        if now >= look {
            look = now + 50;
            if !usb::has_bluetooth() {
                return;
            }
            hci.tend();
        }
        hci.tend_audio();
        let asked = core::mem::take(&mut *ASKED.lock());
        for ask in asked {
            obey(hci, ask);
        }
        if SEARCH.swap(false, Ordering::AcqRel) {
            round += 1;
            STATE.lock().searching = true;
            search_once(hci, round);
            STATE.lock().searching = false;
            continue;
        }
        // มีสายอยู่: เมาส์ส่งมาราวร้อยครั้งต่อวินาที ต้องถามทุก tick
        if let Some((code, data)) = hci.event(if hci.busy() { 1 } else { 5 }) {
            if code == 0x3E && data.first() == Some(&2) && hci.scanning {
                for (kind, address, random) in adverts(&data) {
                    hci.heard(kind, address, random);
                }
            } else {
                handle(code, &data, round);
            }
        }
    }
}

fn obey(hci: &mut Host, ask: Ask) {
    let (address, le) = match ask {
        Ask::Disconnect(a) => return hci.disconnect(&a, false),
        Ask::Forget(a) => return hci.disconnect(&a, true),
        Ask::Connect(address, le) => (address, le),
    };
    {
        let mut s = STATE.lock();
        (s.busy, s.message, s.passkey) = (Some(address), None, None);
    }
    let found = STATE.lock().devices.iter().find(|d| d.address == address && d.le == le).cloned();
    let (name, result) = match (hci.wake(&address), found) {
        (Some(i), _) => (hci.bonds[i].name.clone(), hci.connect(i, None)),
        (None, Some(d)) => (d.title(), hci.pair(address, d.random, le, d.title(), d.kind)),
        (None, None) => (String::new(), Err(String::from("That device is not here any more"))),
    };
    if let Err(e) = &result {
        serial_println!("bluetooth: {}: {}", name, e);
    }
    let mut s = STATE.lock();
    (s.busy, s.passkey) = (None, None);
    s.message = Some(match result {
        Ok(()) => (true, format!("{} is connected", name)),
        Err(e) => (false, e),
    });
}
