// net.rs — ระบบเครือข่าย (network stack) ทั้งชุด: Ethernet → ARP/IPv4 → ICMP/UDP/TCP → DHCP/DNS
//
// แนวคิด OS: เน็ตทำงานเป็น "ชั้น" ซ้อนกันเหมือนซองจดหมายซ้อนซอง
//   [Ethernet: MAC ปลายทาง/ต้นทาง] [IPv4: IP ปลายทาง/ต้นทาง] [TCP: พอร์ต, เลขลำดับ] [ข้อมูลจริง เช่น HTTP]
// ตอนส่งเราห่อทีละชั้นจากในออกนอก ตอนรับแกะทีละชั้นจากนอกเข้าใน แต่ละชั้นดูแค่หัวของตัวเอง
//
// - Ethernet: ส่งในวง LAN เดียวกัน ใช้ที่อยู่ MAC (เลขประจำการ์ด 6 ไบต์)
// - ARP: ถามในวง LAN ว่า "ใครเป็นเจ้าของ IP นี้ ขอ MAC หน่อย"
// - IPv4: ที่อยู่ระดับอินเทอร์เน็ต 4 ไบต์ เช่น 10.0.2.15 ส่งข้ามเครือข่ายผ่าน "gateway" (เราเตอร์)
// - ICMP: ข้อความควบคุม เช่น ping (echo request/reply)
// - UDP: ส่งก้อนข้อมูลเดี่ยว ๆ ไม่รับประกันว่าถึง (ใช้กับ DHCP, DNS)
// - TCP: ท่อส่งข้อมูลที่ "ถึงครบและเรียงลำดับ" ใช้เลขลำดับ (sequence number) + ตอบรับ (ACK)
//   ก้อนไหนหายก็ส่งใหม่ (retransmit) ใช้กับเว็บ
// - DHCP: ขอ IP อัตโนมัติจากเราเตอร์ตอนเปิดเครื่อง
// - DNS: แปลงชื่อ (example.com) เป็น IP
//
// ใน QEMU (-nic user) เครือข่ายจำลองมีเราเตอร์ 10.0.2.2, DNS 10.0.2.3 และเราจะได้ IP 10.0.2.15
// QEMU ส่งต่อข้อมูลออกอินเทอร์เน็ตจริงผ่าน Windows ให้

use crate::nic::Nic;
use crate::spin::SpinLock;
use crate::tasks;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};

// ---------- ที่อยู่ IP ----------

// struct ห่อ array 4 ไบต์ (เรียกว่า "newtype") เพื่อให้มี Display ของตัวเอง พิมพ์เป็น 10.0.2.15 ได้
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Ip(pub [u8; 4]);

impl Ip {
    pub const ZERO: Ip = Ip([0, 0, 0, 0]);
    pub const BROADCAST: Ip = Ip([255, 255, 255, 255]);

    // แปลงข้อความ "1.2.3.4" เป็น Ip (ไม่ใช่รูปแบบนี้ → None)
    pub fn parse(text: &str) -> Option<Ip> {
        let mut bytes = [0u8; 4];
        let mut parts = text.split('.');
        for byte in bytes.iter_mut() {
            *byte = parts.next()?.parse().ok()?;
        }
        if parts.next().is_some() {
            return None;
        }
        Some(Ip(bytes))
    }

    fn same_subnet(self, other: Ip, mask: Ip) -> bool {
        (0..4).all(|i| self.0[i] & mask.0[i] == other.0[i] & mask.0[i])
    }
}

impl fmt::Display for Ip {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{}.{}.{}", self.0[0], self.0[1], self.0[2], self.0[3])
    }
}

pub struct Mac(pub [u8; 6]);

impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let m = self.0;
        write!(f, "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
    }
}

const BROADCAST_MAC: [u8; 6] = [0xFF; 6];
const ETHERTYPE_IPV4: u16 = 0x0800;
const ETHERTYPE_ARP: u16 = 0x0806;
const PROTO_ICMP: u8 = 1;
const PROTO_TCP: u8 = 6;
const PROTO_UDP: u8 = 17;

const MSS: usize = 1460; // ข้อมูล TCP สูงสุดต่อก้อน (1500 - หัว IP 20 - หัว TCP 20)
const RX_WINDOW: usize = 32 * 1024; // รับข้อมูลค้างไว้ได้เท่านี้ (บอกฝั่งโน้นว่าส่งมาได้อีกเท่าไร)
const MAX_SEND_BUFFER: usize = 64 * 1024;

// อ่านเลข 2/4 ไบต์แบบ "big endian" (ไบต์สำคัญมาก่อน) ซึ่งเป็นลำดับมาตรฐานของเครือข่าย
// x86 เก็บแบบ little endian จึงต้องกลับลำดับเอง
fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

// checksum แบบอินเทอร์เน็ต: บวกทีละ 16 บิต เอาส่วนที่ล้นวนกลับมาบวก แล้วกลับบิต
// ผู้รับคำนวณซ้ำ ถ้าข้อมูลเพี้ยนระหว่างทางผลจะไม่ตรง
fn checksum(parts: &[&[u8]]) -> u16 {
    let mut sum: u32 = 0;
    let mut odd: Option<u8> = None; // ไบต์ค้างจากท่อนก่อน (ท่อนความยาวคี่)
    for part in parts {
        for &byte in part.iter() {
            match odd.take() {
                Some(high) => sum += u16::from_be_bytes([high, byte]) as u32,
                None => odd = Some(byte),
            }
        }
    }
    if let Some(high) = odd {
        sum += (high as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

// เปรียบเทียบเลขลำดับ TCP ที่วนกลับได้ (หลัง 4294967295 คือ 0) ด้วยการลบแล้วดูเครื่องหมาย
fn seq_lt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

fn seq_le(a: u32, b: u32) -> bool {
    a == b || seq_lt(a, b)
}

// ---------- TCP ----------

#[derive(Clone, Copy, PartialEq, Eq)]
enum TcpState {
    SynSent,     // ส่ง SYN ไปแล้ว รอตอบ
    Established, // เชื่อมต่อแล้ว ส่ง/รับข้อมูลได้
    Closed,      // จบแล้ว (ฝั่งโน้นปิดครบ หรือ reset หรือหมดเวลา)
}

const FLAG_FIN: u8 = 0x01;
const FLAG_SYN: u8 = 0x02;
const FLAG_RST: u8 = 0x04;
const FLAG_PSH: u8 = 0x08;
const FLAG_ACK: u8 = 0x10;

struct Tcp {
    id: u32,
    local_port: u16,
    remote_ip: Ip,
    remote_port: u16,
    state: TcpState,
    error: Option<&'static str>,
    // ฝั่งส่ง: tx เก็บข้อมูลตั้งแต่ snd_una (ส่งแล้วแต่ยังไม่ได้รับ ACK + ยังไม่ได้ส่ง)
    snd_una: u32, // ไบต์แรกที่ฝั่งโน้นยังไม่ตอบรับ
    snd_nxt: u32, // ไบต์ถัดไปที่จะส่ง
    tx: Vec<u8>,
    peer_window: u32,
    peer_mss: usize,
    // ฝั่งรับ
    rcv_nxt: u32, // ไบต์ถัดไปที่เรารอรับ
    rx: Vec<u8>,  // ข้อมูลที่รับแล้ว รอโปรแกรมมาอ่าน
    advertised: usize,
    // ปิดการเชื่อมต่อ
    want_fin: bool,     // โปรแกรมสั่งปิดแล้ว (ส่งข้อมูลหมดแล้วค่อยส่ง FIN)
    fin_sent: bool,
    fin_acked: bool,
    fin_received: bool, // ฝั่งโน้นส่งครบแล้ว (อ่านหมดแล้วได้ EOF)
    app_closed: bool,   // โปรแกรมเลิกใช้ socket แล้ว ลบทิ้งได้เมื่อปิดเสร็จ
    // ส่งใหม่เมื่อไม่ได้ ACK ทันเวลา
    retransmit_at: u64,
    retries: u32,
    closed_at: u64,
}

// ---------- ตัว stack ----------

pub struct UdpPacket {
    pub dst_port: u16,
    pub data: Vec<u8>,
}

pub struct Stack {
    nic: Nic,
    mac: [u8; 6],
    pub ip: Ip,
    pub netmask: Ip,
    pub gateway: Ip,
    pub dns: Ip,
    arp: Vec<(Ip, [u8; 6])>,
    udp_inbox: Vec<UdpPacket>,
    pings: Vec<(u16, u16)>, // ping ที่ได้คำตอบแล้ว (id, ลำดับ)
    sockets: Vec<Tcp>,
    next_socket: u32,
    next_port: u16,
    ip_id: u16,
    dns_cache: Vec<(String, Ip)>,
    dns_override: Option<Ip>,
    card: &'static str,
    link: bool,
    pub rx_packets: u64,
    pub tx_packets: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

pub static NET: SpinLock<Option<Stack>> = SpinLock::new(None);

// สถานะรวมของเครือข่าย (ให้คำสั่ง ifconfig, browser และ UI ดู)
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Starting,  // ยังไม่ได้เช็กการ์ด
    NoCard,    // ไม่มีการ์ดแลนที่เรารู้จัก
    Disabled,  // ผู้ใช้กด Disconnect
    NoCable,   // การ์ดบอกว่าไม่มีสัญญาณ (สายแลนไม่ได้เสียบ)
    NoAddress, // กำลังขอ IP (DHCP)
    Ready,     // ใช้เน็ตได้
}

impl Status {
    pub fn text(self) -> &'static str {
        match self {
            Status::Starting => "starting",
            Status::NoCard => "no network card",
            Status::Disabled => "disconnected",
            Status::NoCable => "cable unplugged",
            Status::NoAddress => "connecting...",
            Status::Ready => "connected",
        }
    }
}

static STATUS: SpinLock<Status> = SpinLock::new(Status::Starting);
// ปุ่มจาก UI: ผู้ใช้อยากให้เชื่อมต่อไหม / ขอ IP ใหม่
static ENABLED: AtomicBool = AtomicBool::new(true);
static RENEW: AtomicBool = AtomicBool::new(false);
// ข่าวสำหรับแจ้งเตือนบนจอ (desktop มาหยิบไปแสดง)
static EVENTS: SpinLock<Vec<String>> = SpinLock::new(Vec::new());

pub fn status() -> Status {
    *STATUS.lock()
}

fn set_status(s: Status) {
    *STATUS.lock() = s;
}

fn event(text: String) {
    serial_println!("net: {}", text);
    let mut events = EVENTS.lock();
    if events.len() >= 8 {
        events.remove(0);
    }
    events.push(text);
}

// desktop เรียก: เอาข่าวทั้งหมดที่ค้างอยู่ (ไม่มี = Vec ว่าง)
pub fn take_events() -> Vec<String> {
    core::mem::take(&mut *EVENTS.lock())
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

// ขอ IP ใหม่ (เช่นย้ายไปเสียบเราเตอร์ตัวอื่น)
pub fn renew() {
    RENEW.store(true, Ordering::Relaxed);
}

const SETTINGS_FILE: &str = "network.cfg";

// ตั้ง DNS เอง (None = ใช้ที่ DHCP ให้) แล้วจำลงไฟล์ network.cfg บนดิสก์
pub fn set_dns(dns: Option<Ip>) {
    with_stack(|s| {
        s.dns_override = dns;
        s.dns_cache.clear(); // คำตอบเก่ามาจาก DNS ตัวเดิม
    });
    // ใครที่นั่งอยู่หน้าเครื่องตั้งค่าเน็ตได้ (แบบ desktop ของ Linux) แต่ตัวไฟล์เป็นของระบบ
    let _root = crate::tasks::AsUser::root();
    let mut fs = crate::fs::FS.lock();
    match dns {
        Some(ip) => {
            let _ = fs.write(SETTINGS_FILE, alloc::format!("dns={}\n", ip).as_bytes(), false);
        }
        None => {
            let _ = fs.remove(SETTINGS_FILE);
        }
    }
}

fn load_dns_setting() -> Option<Ip> {
    let fs = crate::fs::FS.lock();
    let text = core::str::from_utf8(fs.read(SETTINGS_FILE).ok()?).ok()?;
    text.lines().find_map(|line| line.strip_prefix("dns=")).and_then(|v| Ip::parse(v.trim()))
}

fn now() -> u64 {
    crate::pic::ticks()
}

impl Stack {
    // ---------- ส่ง ----------

    fn send_frame(&mut self, dst_mac: [u8; 6], ethertype: u16, payload: &[u8]) {
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.extend_from_slice(&dst_mac);
        frame.extend_from_slice(&self.mac);
        frame.extend_from_slice(&ethertype.to_be_bytes());
        frame.extend_from_slice(payload);
        if self.nic.send(&frame) {
            self.tx_packets += 1;
            self.tx_bytes += frame.len() as u64;
        }
    }

    // ส่งไปทางไหน: ปลายทางอยู่วงเดียวกับเรา → ส่งตรง, ไม่ใช่ → ส่งให้ gateway ส่งต่อ
    fn next_hop(&self, dst: Ip) -> Ip {
        if dst == Ip::BROADCAST || self.netmask == Ip::ZERO || dst.same_subnet(self.ip, self.netmask) {
            dst
        } else {
            self.gateway
        }
    }

    fn lookup_mac(&self, ip: Ip) -> Option<[u8; 6]> {
        if ip == Ip::BROADCAST {
            return Some(BROADCAST_MAC);
        }
        self.arp.iter().find(|(i, _)| *i == ip).map(|(_, mac)| *mac)
    }

    fn send_arp_request(&mut self, target: Ip) {
        let mut arp = [0u8; 28];
        arp[0..2].copy_from_slice(&1u16.to_be_bytes()); // ฮาร์ดแวร์ = Ethernet
        arp[2..4].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes()); // ถามเรื่อง IPv4
        arp[4] = 6; // ความยาว MAC
        arp[5] = 4; // ความยาว IP
        arp[6..8].copy_from_slice(&1u16.to_be_bytes()); // 1 = คำถาม
        arp[8..14].copy_from_slice(&self.mac);
        arp[14..18].copy_from_slice(&self.ip.0);
        arp[24..28].copy_from_slice(&target.0); // MAC ปลายทางเว้น 0 ไว้ (ไม่รู้ จึงถาม)
        self.send_frame(BROADCAST_MAC, ETHERTYPE_ARP, &arp);
    }

    // ห่อหัว IPv4 แล้วส่ง คืน false ถ้ายังไม่รู้ MAC ของทางผ่าน (ส่งคำถาม ARP ไปแล้ว ให้ลองใหม่ทีหลัง)
    fn send_ip(&mut self, dst: Ip, protocol: u8, payload: &[u8]) -> bool {
        let hop = self.next_hop(dst);
        let Some(mac) = self.lookup_mac(hop) else {
            self.send_arp_request(hop);
            return false;
        };
        let total = 20 + payload.len();
        let mut packet = Vec::with_capacity(total);
        packet.push(0x45); // เวอร์ชัน 4, หัวยาว 5 x 4 = 20 ไบต์
        packet.push(0); // ประเภทบริการ
        packet.extend_from_slice(&(total as u16).to_be_bytes());
        packet.extend_from_slice(&self.ip_id.to_be_bytes());
        self.ip_id = self.ip_id.wrapping_add(1);
        packet.extend_from_slice(&0x4000u16.to_be_bytes()); // ห้ามแบ่งก้อน (Don't Fragment)
        packet.push(64); // TTL: ผ่านเราเตอร์ได้ 64 ตัวก่อนถูกทิ้ง (กันวนไม่รู้จบ)
        packet.push(protocol);
        packet.extend_from_slice(&[0, 0]); // ช่อง checksum ใส่ทีหลัง
        packet.extend_from_slice(&self.ip.0);
        packet.extend_from_slice(&dst.0);
        let sum = checksum(&[&packet[..20]]);
        packet[10..12].copy_from_slice(&sum.to_be_bytes());
        packet.extend_from_slice(payload);
        self.send_frame(mac, ETHERTYPE_IPV4, &packet);
        true
    }

    fn send_udp(&mut self, src_port: u16, dst: Ip, dst_port: u16, data: &[u8]) -> bool {
        let mut udp = Vec::with_capacity(8 + data.len());
        udp.extend_from_slice(&src_port.to_be_bytes());
        udp.extend_from_slice(&dst_port.to_be_bytes());
        udp.extend_from_slice(&((8 + data.len()) as u16).to_be_bytes());
        udp.extend_from_slice(&[0, 0]); // checksum 0 = ไม่ใช้ (UDP บน IPv4 อนุญาต)
        udp.extend_from_slice(data);
        self.send_ip(dst, PROTO_UDP, &udp)
    }

    fn send_ping(&mut self, dst: Ip, id: u16, seq: u16) -> bool {
        let mut icmp = Vec::with_capacity(40);
        icmp.extend_from_slice(&[8, 0, 0, 0]); // type 8 = echo request
        icmp.extend_from_slice(&id.to_be_bytes());
        icmp.extend_from_slice(&seq.to_be_bytes());
        icmp.extend_from_slice(b"MyRustOS ping data 0123456789"); // ข้อมูลอะไรก็ได้ ฝั่งโน้นส่งกลับมาเหมือนเดิม
        let sum = checksum(&[&icmp]);
        icmp[2..4].copy_from_slice(&sum.to_be_bytes());
        self.send_ip(dst, PROTO_ICMP, &icmp)
    }

    fn ephemeral_port(&mut self) -> u16 {
        // พอร์ตชั่วคราวฝั่งเรา 49152-65535 (ช่วงที่มาตรฐานกันไว้ให้)
        self.next_port = if self.next_port >= 65535 { 49152 } else { self.next_port + 1 };
        self.next_port
    }

    // สร้างก้อน TCP: หัว 20 ไบต์ (+ ตัวเลือก MSS ตอน SYN) + ข้อมูล แล้วส่ง
    fn send_segment(&mut self, index: usize, flags: u8, seq: u32, data: &[u8]) -> bool {
        let s = &self.sockets[index];
        let window = RX_WINDOW.saturating_sub(s.rx.len()).min(65535) as u16;
        let options: &[u8] = if flags & FLAG_SYN != 0 { &[2, 4, (MSS >> 8) as u8, MSS as u8] } else { &[] };
        let header_len = 20 + options.len();
        let mut tcp = Vec::with_capacity(header_len + data.len());
        tcp.extend_from_slice(&s.local_port.to_be_bytes());
        tcp.extend_from_slice(&s.remote_port.to_be_bytes());
        tcp.extend_from_slice(&seq.to_be_bytes());
        let ack = if flags & FLAG_ACK != 0 { s.rcv_nxt } else { 0 };
        tcp.extend_from_slice(&ack.to_be_bytes());
        tcp.push(((header_len / 4) as u8) << 4); // ความยาวหัว (หน่วย 4 ไบต์) อยู่ 4 บิตบน
        tcp.push(flags);
        tcp.extend_from_slice(&window.to_be_bytes());
        tcp.extend_from_slice(&[0, 0, 0, 0]); // checksum + urgent pointer
        tcp.extend_from_slice(options);
        tcp.extend_from_slice(data);
        // checksum ของ TCP คิดรวม "หัวเทียม" (IP ต้นทาง/ปลายทาง, โปรโตคอล, ความยาว) ด้วย
        let pseudo = pseudo_header(self.ip, s.remote_ip, PROTO_TCP, tcp.len());
        let sum = checksum(&[&pseudo, &tcp]);
        tcp[16..18].copy_from_slice(&sum.to_be_bytes());
        let remote = s.remote_ip;
        self.sockets[index].advertised = window as usize;
        self.send_ip(remote, PROTO_TCP, &tcp)
    }

    fn send_ack(&mut self, index: usize) {
        let seq = self.sockets[index].snd_nxt;
        self.send_segment(index, FLAG_ACK, seq, &[]);
    }

    // ---------- รับ ----------

    fn handle_frame(&mut self, frame: &[u8]) {
        if frame.len() < 14 {
            return;
        }
        self.rx_packets += 1;
        self.rx_bytes += frame.len() as u64;
        let payload = &frame[14..];
        match be16(frame, 12) {
            ETHERTYPE_ARP => self.handle_arp(payload),
            ETHERTYPE_IPV4 => self.handle_ipv4(payload),
            _ => {} // อย่างอื่น (เช่น IPv6) ไม่สนใจ
        }
    }

    fn handle_arp(&mut self, arp: &[u8]) {
        if arp.len() < 28 {
            return;
        }
        let op = be16(arp, 6);
        let mut sender_mac = [0u8; 6];
        sender_mac.copy_from_slice(&arp[8..14]);
        let sender_ip = Ip([arp[14], arp[15], arp[16], arp[17]]);
        let target_ip = Ip([arp[24], arp[25], arp[26], arp[27]]);
        // จำไว้ว่า IP นี้มี MAC นี้ (ARP cache)
        if let Some(entry) = self.arp.iter_mut().find(|(ip, _)| *ip == sender_ip) {
            entry.1 = sender_mac;
        } else if sender_ip != Ip::ZERO {
            self.arp.push((sender_ip, sender_mac));
        }
        // มีคนถามหา IP ของเรา → ตอบ
        if op == 1 && target_ip == self.ip && self.ip != Ip::ZERO {
            let mut reply = [0u8; 28];
            reply[..8].copy_from_slice(&arp[..8]);
            reply[6..8].copy_from_slice(&2u16.to_be_bytes()); // 2 = คำตอบ
            reply[8..14].copy_from_slice(&self.mac);
            reply[14..18].copy_from_slice(&self.ip.0);
            reply[18..24].copy_from_slice(&sender_mac);
            reply[24..28].copy_from_slice(&sender_ip.0);
            self.send_frame(sender_mac, ETHERTYPE_ARP, &reply);
        }
    }

    fn handle_ipv4(&mut self, packet: &[u8]) {
        if packet.len() < 20 || packet[0] >> 4 != 4 {
            return;
        }
        let header_len = (packet[0] & 0x0F) as usize * 4;
        let total = (be16(packet, 2) as usize).min(packet.len()); // ตัดส่วนที่การ์ดเติมท้ายทิ้ง
        if header_len < 20 || total < header_len {
            return;
        }
        let dst = Ip([packet[16], packet[17], packet[18], packet[19]]);
        if dst != self.ip && dst != Ip::BROADCAST && self.ip != Ip::ZERO {
            return; // ไม่ใช่ของเรา
        }
        let src = Ip([packet[12], packet[13], packet[14], packet[15]]);
        let body = &packet[header_len..total];
        match packet[9] {
            PROTO_ICMP => self.handle_icmp(src, body),
            PROTO_UDP => self.handle_udp(body),
            PROTO_TCP => self.handle_tcp(src, body),
            _ => {}
        }
    }

    fn handle_icmp(&mut self, src: Ip, icmp: &[u8]) {
        if icmp.len() < 8 {
            return;
        }
        match icmp[0] {
            0 => {
                // echo reply: คำตอบของ ping ที่เราส่งไป
                if self.pings.len() < 64 {
                    self.pings.push((be16(icmp, 4), be16(icmp, 6)));
                }
            }
            8 => {
                // มีคน ping เรา → ส่งข้อมูลเดิมกลับไป เปลี่ยน type เป็น 0
                let mut reply = Vec::from(icmp);
                reply[0] = 0;
                reply[2] = 0;
                reply[3] = 0;
                let sum = checksum(&[&reply]);
                reply[2..4].copy_from_slice(&sum.to_be_bytes());
                self.send_ip(src, PROTO_ICMP, &reply);
            }
            _ => {}
        }
    }

    fn handle_udp(&mut self, udp: &[u8]) {
        if udp.len() < 8 {
            return;
        }
        let length = (be16(udp, 4) as usize).clamp(8, udp.len());
        if self.udp_inbox.len() >= 32 {
            self.udp_inbox.remove(0); // ไม่มีใครมารับนานแล้ว ทิ้งของเก่า
        }
        self.udp_inbox.push(UdpPacket {
            dst_port: be16(udp, 2),
            data: Vec::from(&udp[8..length]),
        });
    }

    fn handle_tcp(&mut self, src: Ip, tcp: &[u8]) {
        if tcp.len() < 20 {
            return;
        }
        let src_port = be16(tcp, 0);
        let dst_port = be16(tcp, 2);
        let seq = be32(tcp, 4);
        let ack = be32(tcp, 8);
        let header_len = ((tcp[12] >> 4) as usize * 4).max(20).min(tcp.len());
        let flags = tcp[13];
        let window = be16(tcp, 14) as u32;
        let data = &tcp[header_len..];

        // หา socket ที่ตรงกับ (IP, พอร์ตปลายทาง, พอร์ตเรา)
        let Some(index) = self
            .sockets
            .iter()
            .position(|s| s.remote_ip == src && s.remote_port == src_port && s.local_port == dst_port)
        else {
            return; // ไม่มีใครรอ (ของเก่าค้าง) ทิ้งไป
        };
        let t = now();
        let s = &mut self.sockets[index];
        if s.state == TcpState::Closed {
            return;
        }

        if flags & FLAG_RST != 0 {
            if s.error.is_none() {
                s.error = Some(if s.state == TcpState::SynSent {
                    "connection refused" // ฝั่งโน้นไม่มีโปรแกรมรอที่พอร์ตนี้
                } else {
                    "connection reset by the other side"
                });
            }
            s.state = TcpState::Closed;
            s.closed_at = t;
            return;
        }

        if s.state == TcpState::SynSent {
            // รอ SYN+ACK ที่ตอบ SYN ของเรา
            if flags & FLAG_SYN != 0 && flags & FLAG_ACK != 0 && ack == s.snd_nxt {
                s.snd_una = ack;
                s.rcv_nxt = seq.wrapping_add(1); // SYN กินเลขลำดับ 1 ตัว
                s.peer_window = window;
                s.peer_mss = parse_mss(&tcp[20..header_len]).unwrap_or(536).min(MSS);
                s.state = TcpState::Established;
                s.retries = 0;
                self.send_ack(index); // ขั้นที่ 3 ของ "three-way handshake"
            }
            return;
        }

        // ACK: ฝั่งโน้นได้รับข้อมูลเราถึงไหนแล้ว → ลบส่วนนั้นออกจากบัฟเฟอร์ส่ง
        if flags & FLAG_ACK != 0 && seq_lt(s.snd_una, ack) && seq_le(ack, s.snd_nxt) {
            let acked = ack.wrapping_sub(s.snd_una) as usize;
            let data_acked = acked.min(s.tx.len());
            s.tx.drain(..data_acked); // drain = ลบช่วงหัวออกจาก Vec
            if s.fin_sent && ack == s.snd_nxt {
                s.fin_acked = true;
            }
            s.snd_una = ack;
            s.retries = 0;
            s.retransmit_at = t + retransmit_delay(0);
        }
        if flags & FLAG_ACK != 0 {
            s.peer_window = window;
        }

        // ข้อมูลเข้า: รับเฉพาะส่วนที่ต่อจากที่มีอยู่พอดี (ก้อนที่มาข้ามลำดับทิ้งไป ฝั่งโน้นจะส่งใหม่เอง)
        let mut should_ack = !data.is_empty() || flags & FLAG_FIN != 0;
        let offset = s.rcv_nxt.wrapping_sub(seq) as usize; // ข้อมูลส่วนหัวที่เคยได้แล้ว (ส่งซ้ำ)
        if !s.fin_received && (s.rcv_nxt.wrapping_sub(seq) as i32) >= 0 && offset <= data.len() {
            let fresh = &data[offset..];
            let room = RX_WINDOW.saturating_sub(s.rx.len());
            let take = fresh.len().min(room);
            s.rx.extend_from_slice(&fresh[..take]);
            s.rcv_nxt = s.rcv_nxt.wrapping_add(take as u32);
            if flags & FLAG_FIN != 0 && take == fresh.len() {
                s.rcv_nxt = s.rcv_nxt.wrapping_add(1); // FIN กินเลขลำดับ 1 ตัว
                s.fin_received = true;
            }
            should_ack = true;
        }
        if s.fin_received && s.fin_acked {
            s.state = TcpState::Closed;
            s.closed_at = t;
        }
        if should_ack {
            self.send_ack(index); // ตอบรับเสมอ (ถ้ามาข้ามลำดับ ACK เดิมซ้ำ = บอกว่ายังรอก้อนเก่าอยู่)
        }
    }

    // ---------- งานตามเวลา (เรียกทุกรอบ poll) ----------

    fn service_sockets(&mut self) {
        let t = now();
        let mut index = 0;
        while index < self.sockets.len() {
            let s = &self.sockets[index];
            // ลบ socket ที่โปรแกรมเลิกใช้และปิดเสร็จแล้ว (หรือปิดไม่เสร็จใน 5 วินาที)
            if s.app_closed && (s.state == TcpState::Closed || t > s.closed_at + 500) {
                self.sockets.remove(index);
                continue;
            }
            match s.state {
                TcpState::SynSent => {
                    if t >= s.retransmit_at {
                        if s.retries >= 6 {
                            let s = &mut self.sockets[index];
                            s.state = TcpState::Closed;
                            s.closed_at = t;
                            s.error = Some("connection timed out");
                        } else {
                            let seq = s.snd_una;
                            let s = &mut self.sockets[index];
                            s.retries += 1;
                            s.retransmit_at = t + retransmit_delay(s.retries);
                            self.send_segment(index, FLAG_SYN, seq, &[]);
                        }
                    }
                }
                TcpState::Established => self.transmit(index, t),
                TcpState::Closed => {}
            }
            index += 1;
        }
    }

    // ส่งข้อมูลที่ยังไม่ได้ส่ง (ไม่เกินที่ฝั่งโน้นบอกว่ารับไหว) และส่งซ้ำถ้า ACK มาไม่ทัน
    fn transmit(&mut self, index: usize, t: u64) {
        let s = &mut self.sockets[index];
        let in_flight = s.snd_nxt.wrapping_sub(s.snd_una) as usize;
        if in_flight > 0 && t >= s.retransmit_at {
            if s.retries >= 10 {
                s.state = TcpState::Closed;
                s.closed_at = t;
                s.error = Some("connection timed out");
                return;
            }
            // หมดเวลารอ ACK: ย้อนกลับไปส่งใหม่ตั้งแต่ไบต์แรกที่ยังไม่ได้ตอบรับ (go-back-N)
            s.retries += 1;
            s.snd_nxt = s.snd_una;
            s.fin_sent = false;
        }
        loop {
            let s = &self.sockets[index];
            let sent = (s.snd_nxt.wrapping_sub(s.snd_una) as usize).min(s.tx.len());
            let window = (s.peer_window as usize).max(1);
            let room = window.saturating_sub(sent);
            let available = s.tx.len() - sent;
            if available == 0 || room == 0 {
                break;
            }
            let n = available.min(s.peer_mss).min(room);
            let seq = s.snd_nxt;
            let chunk: Vec<u8> = Vec::from(&s.tx[sent..sent + n]);
            if !self.send_segment(index, FLAG_ACK | FLAG_PSH, seq, &chunk) {
                break; // ยังไม่รู้ MAC (รอ ARP) ไว้รอบหน้า
            }
            let s = &mut self.sockets[index];
            if s.snd_nxt == s.snd_una {
                s.retransmit_at = t + retransmit_delay(s.retries);
            }
            s.snd_nxt = s.snd_nxt.wrapping_add(n as u32);
        }
        // ส่งข้อมูลหมดแล้วและโปรแกรมสั่งปิด → ส่ง FIN
        let s = &self.sockets[index];
        let all_sent = s.snd_nxt.wrapping_sub(s.snd_una) as usize >= s.tx.len();
        if s.want_fin && !s.fin_sent && all_sent {
            let seq = s.snd_nxt;
            if self.send_segment(index, FLAG_FIN | FLAG_ACK, seq, &[]) {
                let s = &mut self.sockets[index];
                if s.snd_nxt == s.snd_una {
                    s.retransmit_at = t + retransmit_delay(s.retries);
                }
                s.snd_nxt = s.snd_nxt.wrapping_add(1);
                s.fin_sent = true;
            }
        }
    }

    fn socket(&self, id: u32) -> Option<usize> {
        self.sockets.iter().position(|s| s.id == id)
    }
}

// เวลารอ ACK ก่อนส่งใหม่: 0.5 วินาที แล้วเพิ่มเป็นสองเท่าทุกครั้ง (exponential backoff) ไม่เกิน 8 วินาที
fn retransmit_delay(retries: u32) -> u64 {
    (50u64 << retries.min(4)).min(800)
}

fn parse_mss(options: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < options.len() {
        match options[i] {
            0 => break,       // จบรายการ
            1 => i += 1,      // ช่องว่าง
            2 if i + 3 < options.len() => return Some(be16(options, i + 2) as usize),
            _ => {
                let len = *options.get(i + 1)? as usize;
                if len < 2 {
                    break;
                }
                i += len;
            }
        }
    }
    None
}

fn pseudo_header(src: Ip, dst: Ip, protocol: u8, length: usize) -> [u8; 12] {
    let mut p = [0u8; 12];
    p[0..4].copy_from_slice(&src.0);
    p[4..8].copy_from_slice(&dst.0);
    p[9] = protocol;
    p[10..12].copy_from_slice(&(length as u16).to_be_bytes());
    p
}

// ---------- ใช้จากข้างนอก ----------

// ทำงานกับ stack ภายใต้กุญแจ (ไม่มีการ์ด → None)
fn with_stack<R>(f: impl FnOnce(&mut Stack) -> R) -> Option<R> {
    let mut guard = NET.lock();
    guard.as_mut().map(f)
}

// รับเฟรมที่ค้างอยู่ทั้งหมด แล้วดูแล TCP (ส่งต่อ/ส่งซ้ำ) เรียกบ่อย ๆ ได้
pub fn poll() {
    with_stack(|stack| {
        let mut buffer = [0u8; 1518];
        for _ in 0..256 {
            let Some(length) = stack.nic.receive(&mut buffer) else { break };
            if length > 0 {
                stack.handle_frame(&buffer[..length]);
            }
        }
        stack.service_sockets();
    });
}

// รอจนกว่า check จะได้ค่า (Some) หรือหมดเวลา (หน่วย tick: 100 = 1 วินาที) ระหว่างรอก็ poll ไปด้วย
fn wait_for<T>(timeout: u64, mut check: impl FnMut(&mut Stack) -> Option<T>) -> Option<T> {
    let deadline = now() + timeout;
    loop {
        poll();
        if let Some(Some(value)) = with_stack(&mut check) {
            return Some(value);
        }
        if now() >= deadline || tasks::should_stop() || !enabled() {
            return None; // หมดเวลา / งานถูกสั่งหยุด / ผู้ใช้กด Disconnect
        }
        tasks::sleep(1);
    }
}

// งานระบบ "net": เปิดการ์ด ขอ IP แล้วคอยรับข้อมูลไปตลอด
pub fn run() -> String {
    let Some(nic) = Nic::init() else {
        set_status(Status::NoCard);
        serial_println!("net: no supported network card (RTL8139, RTL8111/8168, Intel e1000)");
        return String::from("no network card");
    };
    let mac = nic.mac();
    let card = nic.name();
    serial_println!("net: {} found, MAC {}", card, Mac(mac));
    *NET.lock() = Some(Stack {
        nic,
        mac,
        ip: Ip::ZERO,
        netmask: Ip::ZERO,
        gateway: Ip::ZERO,
        dns: Ip::ZERO,
        arp: Vec::new(),
        udp_inbox: Vec::new(),
        pings: Vec::new(),
        sockets: Vec::new(),
        next_socket: 1,
        next_port: 49152 + (crate::random::u32() % 10000) as u16,
        ip_id: 1,
        dns_cache: Vec::new(),
        dns_override: load_dns_setting(),
        card,
        link: true,
        rx_packets: 0,
        tx_packets: 0,
        rx_bytes: 0,
        tx_bytes: 0,
    });
    set_status(Status::NoAddress);
    loop {
        // เช็กสาย + ปุ่ม Connect/Disconnect ทุกรอบ (สถานะเปลี่ยนได้ตลอดเวลา)
        let link = with_stack(|s| {
            s.link = s.nic.link_up();
            s.link
        })
        .unwrap_or(false);
        let wanted = enabled();
        if !wanted || !link {
            let new = if !wanted { Status::Disabled } else { Status::NoCable };
            let old = status();
            if old != new {
                if old == Status::Ready {
                    event(String::from(if !wanted { "Network disconnected" } else { "Network cable unplugged" }));
                }
                forget_address();
                set_status(new);
            }
            poll(); // อ่านทิ้งให้การ์ดไม่ล้น
            tasks::sleep(10);
            continue;
        }
        if RENEW.swap(false, Ordering::Relaxed) && status() == Status::Ready {
            forget_address();
            set_status(Status::NoAddress);
        }
        if status() != Status::Ready {
            set_status(Status::NoAddress);
            match dhcp() {
                Ok(ip) => {
                    set_status(Status::Ready);
                    event(alloc::format!("Connected - IP address {}", ip));
                }
                Err(e) => {
                    serial_println!("net: DHCP failed ({}), trying again", e);
                    // รอ 3 วินาทีแบบแบ่งช่วง: ผู้ใช้กด Disconnect/Renew ระหว่างนี้ก็ตอบสนองทันที
                    for _ in 0..30 {
                        if !enabled() || RENEW.load(Ordering::Relaxed) {
                            break;
                        }
                        tasks::sleep(10);
                    }
                }
            }
            continue;
        }
        poll();
        tasks::sleep(1);
    }
}

// ลืม IP และปิดการเชื่อมต่อทั้งหมด (สายหลุด, กด Disconnect, ขอ IP ใหม่)
fn forget_address() {
    let t = now();
    with_stack(|s| {
        s.ip = Ip::ZERO;
        s.netmask = Ip::ZERO;
        s.gateway = Ip::ZERO;
        s.dns = Ip::ZERO;
        s.arp.clear();
        s.dns_cache.clear();
        for sock in s.sockets.iter_mut() {
            if sock.state != TcpState::Closed {
                sock.state = TcpState::Closed;
                sock.closed_at = t;
                sock.error = Some("the network was disconnected");
            }
        }
    });
}

// ---------- DHCP ----------

// ขอ IP แบบ DHCP 4 ขั้น: DISCOVER (มีใครแจก IP ไหม) → OFFER (เอานี่ไหม)
//                       → REQUEST (ขอตัวนั้นนะ) → ACK (ได้เลย พร้อม gateway, DNS)
fn dhcp() -> Result<Ip, &'static str> {
    let xid = crate::random::u32(); // เลขประจำรอบ ใช้จับคู่คำตอบกับคำถาม
    let mac = with_stack(|s| s.mac).ok_or("no network card")?;
    let discover = dhcp_message(xid, mac, 1, None);
    let offer = dhcp_exchange(&discover, xid, 2).ok_or("no DHCP server answered")?;
    let offered = Ip([offer[16], offer[17], offer[18], offer[19]]); // yiaddr = IP ที่เสนอให้
    let server = dhcp_option(&offer, 54).map(|o| Ip([o[0], o[1], o[2], o[3]]));
    let request = dhcp_message(xid, mac, 3, Some((offered, server.unwrap_or(Ip::ZERO))));
    let ack = dhcp_exchange(&request, xid, 5).ok_or("the DHCP server did not confirm")?;
    let read_ip = |code| dhcp_option(&ack, code).filter(|o| o.len() >= 4).map(|o| Ip([o[0], o[1], o[2], o[3]]));
    with_stack(|s| {
        s.ip = offered;
        s.netmask = read_ip(1).unwrap_or(Ip([255, 255, 255, 0]));
        s.gateway = read_ip(3).unwrap_or(Ip::ZERO);
        s.dns = read_ip(6).unwrap_or(s.gateway);
    });
    Ok(offered)
}

fn dhcp_message(xid: u32, mac: [u8; 6], kind: u8, request: Option<(Ip, Ip)>) -> Vec<u8> {
    let mut m = alloc::vec![0u8; 240];
    m[0] = 1; // 1 = คำขอจาก client
    m[1] = 1; // ฮาร์ดแวร์ Ethernet
    m[2] = 6; // ความยาว MAC
    m[4..8].copy_from_slice(&xid.to_be_bytes());
    m[10] = 0x80; // ขอให้ตอบแบบ broadcast (เรายังไม่มี IP รับแบบปกติไม่ได้)
    m[28..34].copy_from_slice(&mac);
    m[236..240].copy_from_slice(&[99, 130, 83, 99]); // "magic cookie" บอกว่าหลังจากนี้เป็นตัวเลือก DHCP
    m.extend_from_slice(&[53, 1, kind]); // ตัวเลือก 53 = ชนิดข้อความ
    if let Some((ip, server)) = request {
        m.extend_from_slice(&[50, 4]);
        m.extend_from_slice(&ip.0); // 50 = IP ที่ขอ
        m.extend_from_slice(&[54, 4]);
        m.extend_from_slice(&server.0); // 54 = ขอจาก server ตัวไหน
    }
    m.extend_from_slice(&[55, 3, 1, 3, 6]); // 55 = ขอข้อมูล: netmask(1) gateway(3) DNS(6)
    m.push(255); // จบตัวเลือก
    m
}

// ส่งข้อความ DHCP แล้วรอคำตอบชนิด want (ลองส่งซ้ำ 4 ครั้ง)
fn dhcp_exchange(message: &[u8], xid: u32, want: u8) -> Option<Vec<u8>> {
    for _ in 0..4 {
        with_stack(|s| s.send_udp(68, Ip::BROADCAST, 67, message));
        let reply = wait_for(200, |s| {
            let i = s.udp_inbox.iter().position(|p| {
                p.dst_port == 68
                    && p.data.len() >= 240
                    && be32(&p.data, 4) == xid
                    && dhcp_option(&p.data, 53).map(|o| o[0]) == Some(want)
            })?;
            Some(s.udp_inbox.remove(i).data)
        });
        if reply.is_some() {
            return reply;
        }
    }
    None
}

// หาตัวเลือก DHCP หมายเลข code (รูปแบบ: [รหัส][ความยาว][ข้อมูล] ต่อกันไป)
fn dhcp_option(message: &[u8], code: u8) -> Option<&[u8]> {
    let mut i = 240;
    while i + 1 < message.len() {
        match message[i] {
            255 => break,
            0 => i += 1,
            c => {
                let len = message[i + 1] as usize;
                let data = message.get(i + 2..i + 2 + len)?;
                if c == code && !data.is_empty() {
                    return Some(data);
                }
                i += 2 + len;
            }
        }
    }
    None
}

// ---------- ARP + ping ----------

// รอจนรู้ MAC ของทางผ่านไป ip (ถาม ARP ซ้ำทุก 0.3 วินาที รอไม่เกิน 2 วินาที)
fn resolve_route(ip: Ip) -> Result<(), &'static str> {
    for _ in 0..7 {
        let known = with_stack(|s| {
            let hop = s.next_hop(ip);
            let known = s.lookup_mac(hop).is_some();
            if !known {
                s.send_arp_request(hop);
            }
            known
        })
        .ok_or("no network card")?;
        if known {
            return Ok(());
        }
        let found = wait_for(30, |s| s.lookup_mac(s.next_hop(ip)).map(|_| ()));
        if found.is_some() {
            return Ok(());
        }
    }
    Err("no route: the gateway did not answer ARP")
}

// ส่ง ping 1 ครั้ง คืนเวลาที่ใช้ (มิลลิวินาที) หรือ None ถ้าไม่มีคำตอบใน 2 วินาที
pub fn ping(ip: Ip, seq: u16) -> Result<Option<u64>, &'static str> {
    require_ready()?;
    resolve_route(ip)?;
    let id = 0x4D52; // "MR"
    let start_ticks = now();
    with_stack(|s| s.send_ping(ip, id, seq));
    let got = wait_for(200, |s| {
        let i = s.pings.iter().position(|&(pid, pseq)| pid == id && pseq == seq)?;
        s.pings.remove(i);
        Some(())
    });
    Ok(got.map(|_| (now() - start_ticks) * 10))
}

pub fn require_ready() -> Result<(), &'static str> {
    match status() {
        Status::Ready => Ok(()),
        Status::NoCard => Err("no network card (in QEMU start with .\\run.ps1, it adds one)"),
        Status::Disabled => Err("the network is disconnected (connect it in Network Settings)"),
        Status::NoCable => Err("the network cable is unplugged"),
        Status::Starting | Status::NoAddress => Err("network is not ready yet (waiting for DHCP), try again"),
    }
}

// ---------- DNS ----------

// แปลงชื่อเป็น IP: เป็นตัวเลขอยู่แล้วก็ใช้เลย, เคยถามแล้วก็ใช้คำตอบเดิม, ไม่งั้นถาม DNS server
pub fn resolve(name: &str) -> Result<Ip, &'static str> {
    if let Some(ip) = Ip::parse(name) {
        return Ok(ip);
    }
    require_ready()?;
    if name.is_empty() || name.len() > 253 {
        return Err("bad host name");
    }
    let name = name.to_ascii_lowercase();
    if let Some(Some(ip)) = with_stack(|s| s.dns_cache.iter().find(|(n, _)| *n == name).map(|(_, ip)| *ip)) {
        return Ok(ip);
    }
    let server = with_stack(|s| s.dns_override.unwrap_or(s.dns)).ok_or("no network card")?;
    resolve_route(server)?;
    let id = crate::random::u32() as u16;
    let query = dns_query(id, &name).ok_or("bad host name")?;
    let port = with_stack(|s| s.ephemeral_port()).ok_or("no network card")?;
    for _ in 0..3 {
        with_stack(|s| s.send_udp(port, server, 53, &query));
        let reply = wait_for(200, |s| {
            let i = s.udp_inbox.iter().position(|p| p.dst_port == port && p.data.len() >= 12 && be16(&p.data, 0) == id)?;
            Some(s.udp_inbox.remove(i).data)
        });
        if let Some(reply) = reply {
            let ip = dns_answer(&reply)?;
            with_stack(|s| {
                if s.dns_cache.len() > 64 {
                    s.dns_cache.remove(0);
                }
                s.dns_cache.push((name.clone(), ip));
            });
            return Ok(ip);
        }
        if tasks::should_stop() {
            break;
        }
    }
    Err("the DNS server did not answer")
}

// คำถาม DNS: หัว 12 ไบต์ + ชื่อแบบ [ความยาว]ตัวอักษร... เช่น 7example3com0 + ชนิด A (IPv4) + คลาส IN
fn dns_query(id: u16, name: &str) -> Option<Vec<u8>> {
    let mut q = Vec::new();
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&0x0100u16.to_be_bytes()); // ขอให้ server ไปถามต่อให้จนได้คำตอบ (recursion)
    q.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]); // คำถาม 1 ข้อ
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&[0, 1, 0, 1]); // type A, class IN
    Some(q)
}

// ข้ามชื่อในข้อความ DNS (อาจย่อเป็น "pointer" 2 ไบต์ที่ชี้ไปชื่อเดิมข้างหน้า บิตบน 2 บิตเป็น 11)
fn skip_name(m: &[u8], mut i: usize) -> Option<usize> {
    loop {
        let len = *m.get(i)? as usize;
        if len == 0 {
            return Some(i + 1);
        }
        if len & 0xC0 == 0xC0 {
            return Some(i + 2);
        }
        i += 1 + len;
    }
}

fn dns_answer(m: &[u8]) -> Result<Ip, &'static str> {
    let flags = be16(m, 2);
    match flags & 0x000F {
        0 => {}
        3 => return Err("no such host name"),
        _ => return Err("the DNS server reported an error"),
    }
    let questions = be16(m, 4) as usize;
    let answers = be16(m, 6) as usize;
    let mut i = 12;
    for _ in 0..questions {
        i = skip_name(m, i).ok_or("bad DNS reply")? + 4;
    }
    // คำตอบอาจมีหลายข้อ เช่น CNAME (ชื่อเล่น) ก่อน แล้วค่อยเป็น A จึงหาข้อแรกที่เป็น A
    for _ in 0..answers {
        i = skip_name(m, i).ok_or("bad DNS reply")?;
        if i + 10 > m.len() {
            break;
        }
        let kind = be16(m, i);
        let length = be16(m, i + 8) as usize;
        let data = m.get(i + 10..i + 10 + length).ok_or("bad DNS reply")?;
        if kind == 1 && length == 4 {
            return Ok(Ip([data[0], data[1], data[2], data[3]]));
        }
        i += 10 + length;
    }
    Err("the name has no IPv4 address")
}

// ---------- TCP แบบที่โปรแกรมใช้ ----------

// "socket" ฝั่งโปรแกรม: เก็บแค่หมายเลข ตัวข้อมูลจริงอยู่ใน stack
pub struct TcpStream {
    id: u32,
}

pub fn connect(ip: Ip, port: u16) -> Result<TcpStream, &'static str> {
    require_ready()?;
    resolve_route(ip)?;
    let iss = crate::random::u32(); // เลขลำดับเริ่มต้นแบบสุ่ม (กันคนอื่นเดาแล้วแทรกข้อมูล)
    let id = with_stack(|s| {
        let id = s.next_socket;
        s.next_socket += 1;
        let local_port = s.ephemeral_port();
        s.sockets.push(Tcp {
            id,
            local_port,
            remote_ip: ip,
            remote_port: port,
            state: TcpState::SynSent,
            error: None,
            snd_una: iss,
            snd_nxt: iss.wrapping_add(1),
            tx: Vec::new(),
            peer_window: 0,
            peer_mss: 536,
            rcv_nxt: 0,
            rx: Vec::new(),
            advertised: RX_WINDOW,
            want_fin: false,
            fin_sent: false,
            fin_acked: false,
            fin_received: false,
            app_closed: false,
            retransmit_at: now() + retransmit_delay(0),
            retries: 0,
            closed_at: 0,
        });
        let index = s.sockets.len() - 1;
        s.send_segment(index, FLAG_SYN, iss, &[]); // ขั้นที่ 1 ของ three-way handshake
        id
    })
    .ok_or("no network card")?;
    let stream = TcpStream { id };
    // รอขั้นที่ 2 (SYN+ACK) ไม่เกิน 10 วินาที
    let result = wait_for(1000, |s| {
        let s = &s.sockets[s.socket(id)?];
        match s.state {
            TcpState::Established => Some(Ok(())),
            TcpState::Closed => Some(Err(s.error.unwrap_or("connection closed"))),
            TcpState::SynSent => None,
        }
    });
    match result {
        Some(Ok(())) => Ok(stream),
        Some(Err(e)) => Err(e),
        None if tasks::should_stop() => Err("stopped"),
        None => Err("connection timed out"),
    }
}

impl TcpStream {
    // ส่งข้อมูลทั้งหมด (ถ้าบัฟเฟอร์ส่งเต็มก็รอให้ฝั่งโน้นรับไปก่อน)
    pub fn write_all(&self, mut data: &[u8]) -> Result<(), &'static str> {
        while !data.is_empty() {
            let id = self.id;
            let written = wait_for(3000, |s| {
                let index = s.socket(id)?;
                let sock = &mut s.sockets[index];
                if sock.state != TcpState::Established || sock.want_fin {
                    return Some(Err(sock.error.unwrap_or("connection closed")));
                }
                let room = MAX_SEND_BUFFER.saturating_sub(sock.tx.len());
                if room == 0 {
                    return None;
                }
                let n = room.min(data.len());
                sock.tx.extend_from_slice(&data[..n]);
                s.transmit(index, now());
                Some(Ok(n))
            });
            match written {
                Some(Ok(n)) => data = &data[n..],
                Some(Err(e)) => return Err(e),
                None => return Err("timed out while sending"),
            }
        }
        Ok(())
    }

    // อ่านข้อมูลที่มาถึงแล้วต่อท้าย out คืนจำนวนไบต์ (0 = ฝั่งโน้นปิดแล้ว ไม่มีอีก) รอไม่เกิน timeout tick
    pub fn read(&self, out: &mut Vec<u8>, timeout: u64) -> Result<usize, &'static str> {
        let id = self.id;
        let result = wait_for(timeout, |s| {
            let index = s.socket(id)?;
            let sock = &mut s.sockets[index];
            if !sock.rx.is_empty() {
                let n = sock.rx.len();
                out.extend_from_slice(&sock.rx);
                sock.rx.clear();
                // หน้าต่างรับเคยแคบ ตอนนี้ว่างแล้ว → บอกฝั่งโน้นว่าส่งต่อได้ (window update)
                if sock.advertised < 4 * MSS && sock.state == TcpState::Established {
                    s.send_ack(index);
                }
                return Some(Ok(n));
            }
            if sock.fin_received {
                return Some(Ok(0));
            }
            if sock.state == TcpState::Closed {
                return Some(match sock.error {
                    Some(e) => Err(e),
                    None => Ok(0),
                });
            }
            None
        });
        match result {
            Some(r) => r,
            None if tasks::should_stop() => Err("stopped"),
            None => Err("timed out waiting for data"),
        }
    }
}

// Drop = ทำงานเองตอนตัวแปรหมดอายุ: โปรแกรมเลิกใช้ socket → ส่ง FIN ปิดให้เรียบร้อย แล้วให้ stack ลบทีหลัง
impl Drop for TcpStream {
    fn drop(&mut self) {
        let id = self.id;
        let t = now();
        with_stack(|s| {
            if let Some(index) = s.socket(id) {
                let sock = &mut s.sockets[index];
                sock.want_fin = true;
                sock.app_closed = true;
                if sock.state != TcpState::Closed {
                    sock.closed_at = t;
                }
                s.transmit(index, t);
            }
        });
    }
}

// ข้อมูลสำหรับคำสั่ง ifconfig
pub struct Info {
    pub card: &'static str,
    pub link: bool,
    pub custom_dns: bool,
    pub mac: Mac,
    pub ip: Ip,
    pub netmask: Ip,
    pub gateway: Ip,
    pub dns: Ip,
    pub rx_packets: u64,
    pub tx_packets: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub sockets: usize,
}

pub fn info() -> Option<Info> {
    with_stack(|s| Info {
        card: s.card,
        link: s.link,
        custom_dns: s.dns_override.is_some(),
        mac: Mac(s.mac),
        ip: s.ip,
        netmask: s.netmask,
        gateway: s.gateway,
        dns: s.dns_override.unwrap_or(s.dns),
        rx_packets: s.rx_packets,
        tx_packets: s.tx_packets,
        rx_bytes: s.rx_bytes,
        tx_bytes: s.tx_bytes,
        sockets: s.sockets.len(),
    })
}
