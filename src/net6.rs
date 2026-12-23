// net6.rs — IPv6 (ส่วนหนึ่งของ net.rs)
//
// แนวคิด:
// - IPv4 มีที่อยู่แค่ 4 พันล้านเลข ไม่พอใช้แล้ว IPv6 ใช้เลข 16 ไบต์ เช่น 2001:db8::1 (:: = ศูนย์ยาว ๆ ที่ละไว้)
// - ไม่มี ARP: ถาม MAC ด้วย ICMPv6 ("Neighbor Solicitation" → "Neighbor Advertisement") ส่งแบบ multicast
//   (เฉพาะเครื่องที่ที่อยู่ลงท้ายตรงกันจะสนใจ ไม่รบกวนทุกเครื่องแบบ broadcast)
// - ไม่ต้องมี DHCP: เราเตอร์ประกาศ "วงนี้ขึ้นต้นด้วย 2001:db8:1::" (Router Advertisement) แต่ละเครื่องตั้งครึ่งหลังเอง (SLAAC)
//   แล้วถามในวงก่อนว่ามีใครใช้อยู่ไหม (Duplicate Address Detection) จึงเริ่มใช้
// - เครื่องหนึ่งมีหลายที่อยู่: fe80::... ใช้ในสายเส้นนี้เท่านั้น (link-local) กับที่อยู่จริงที่อินเทอร์เน็ตมองเห็น
//
// ความเป็นส่วนตัว: ครึ่งหลังของที่อยู่จริงสุ่มใหม่ทุกครั้งที่ต่อเน็ต ไม่ได้มาจาก MAC (ไม่งั้นเว็บตามรอยเครื่องนี้ได้ทุกที่ที่ไป)
//
// ความปลอดภัย: ข่าวเรื่องเพื่อนบ้าน/เราเตอร์รับเฉพาะก้อนที่ hop limit = 255 (ก้อนที่ผ่านเราเตอร์มาจะถูกลดเลข
// จึงปลอมจากนอกบ้านไม่ได้) ทุกรายการมีเพดาน ใครส่งมามั่ว ๆ ก็ทำให้หน่วยความจำเต็มไม่ได้
//
// ยังไม่มี: DHCPv6, การแบ่ง/ต่อก้อน (fragment), เข้าร่วมกลุ่ม multicast ของโปรแกรม

use super::*;

pub const PROTO_ICMP6: u8 = 58;
pub const ETHERTYPE_IPV6: u16 = 0x86DD;
const HEADER: usize = 40;
const SECOND: u64 = 100;
const MIN_MTU: usize = 1280; // ทุกสายที่มี IPv6 ต้องส่งก้อนขนาดนี้ได้
const ALL_NODES: Ip = Ip::V6([0xFF, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
const ALL_ROUTERS: Ip = Ip::V6([0xFF, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2]);

struct Address {
    ip: [u8; 16],
    ready_at: u64, // กำลังถามว่าซ้ำกับใครไหม ใช้ได้เมื่อถึงเวลานี้
    ready: bool,
    preferred_until: u64, // หลังจากนี้ไม่ใช้เปิดสายใหม่
    valid_until: u64,
}

#[derive(Default)]
pub struct V6 {
    started: bool,
    next: u64, // ดูแลรายการครั้งถัดไปเมื่อไร
    addresses: Vec<Address>,
    prefixes: Vec<([u8; 16], usize, u64)>, // ที่อยู่ที่ส่งถึงกันตรง ๆ ได้ (ขึ้นต้นด้วย, กี่บิต, หมดอายุ)
    routers: Vec<([u8; 16], u64)>,
    dns: Vec<([u8; 16], u64)>,
    asked: u8, // ถามหาเราเตอร์ไปกี่ครั้งแล้ว
    ask_at: u64,
}

// ขอบเขตของที่อยู่: ส่งข้ามขอบเขตกันไม่ได้ (fe80 → อินเทอร์เน็ต) หรือไม่ควร
fn scope(ip: &[u8; 16]) -> u8 {
    match (ip[0], ip[1] & 0xC0) {
        (0xFE, 0x80) => 1,       // ในสายเส้นนี้
        (0xFE, 0xC0) => 2,       // site-local (เลิกใช้แล้ว แต่เครือข่ายจำลองของ QEMU ใช้)
        (0xFC | 0xFD, _) => 3,   // ภายในองค์กร/บ้าน
        _ => 4,                  // อินเทอร์เน็ต
    }
}

fn common_bits(a: &[u8; 16], b: &[u8; 16]) -> usize {
    (u128::from_be_bytes(*a) ^ u128::from_be_bytes(*b)).leading_zeros() as usize
}

fn lifetime(seconds: u32) -> u64 {
    if seconds == u32::MAX { u64::MAX } else { now() + seconds as u64 * SECOND }
}

// กลุ่ม multicast ที่เจ้าของที่อยู่นี้ฟังอยู่ (ff02::1:ff + 3 ไบต์ท้าย)
fn solicited(ip: &[u8; 16]) -> Ip {
    let mut group = [0xFF, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0xFF, 0, 0, 0];
    group[13..].copy_from_slice(&ip[13..]);
    Ip::V6(group)
}

fn sixteen(b: &[u8], at: usize) -> Option<[u8; 16]> {
    b.get(at..at + 16)?.try_into().ok()
}

impl Stack {
    // ---------- ถามสถานะ ----------

    fn own6(&self, ip: &[u8; 16]) -> bool {
        self.v6.addresses.iter().any(|a| a.ready && a.ip == *ip)
    }

    pub(super) fn is_self6(&self, ip: &[u8; 16]) -> bool {
        Ip::V6(*ip).is_local() || self.own6(ip)
    }

    // จะส่งหา dst ในนามที่อยู่ไหนของเรา: ขอบเขตเดียวกันก่อน แล้วดูว่าขึ้นต้นเหมือนกันมากสุด
    pub(super) fn source6(&self, dst: &[u8; 16]) -> Option<[u8; 16]> {
        if self.is_self6(dst) {
            return Some(*dst);
        }
        let want = if dst[0] == 0xFF { 1 } else { scope(dst) };
        let t = now();
        self.v6
            .addresses
            .iter()
            .filter(|a| a.ready && (scope(&a.ip) == 1) == (want == 1))
            .max_by_key(|a| (a.preferred_until > t, scope(&a.ip) == want, common_bits(&a.ip, dst)))
            .map(|a| a.ip)
    }

    // ส่งก้อนให้ใครต่อ: อยู่วงเดียวกัน = ส่งตรง ไม่งั้นให้เราเตอร์
    pub(super) fn next_hop6(&self, dst: &[u8; 16]) -> Option<[u8; 16]> {
        if dst[0] == 0xFF || scope(dst) == 1 || self.is_self6(dst) || self.v6.prefixes.iter().any(|(p, bits, _)| common_bits(p, dst) >= *bits) {
            return Some(*dst);
        }
        self.v6.routers.first().map(|r| r.0)
    }

    pub(super) fn can_reach6(&self, dst: &[u8; 16]) -> bool {
        self.source6(dst).is_some() && self.next_hop6(dst).is_some()
    }

    // ต่อออกไปไกลกว่าสายเส้นนี้ได้แล้ว
    pub(super) fn online6(&self) -> bool {
        !self.v6.routers.is_empty() && self.v6.addresses.iter().any(|a| a.ready && scope(&a.ip) > 1)
    }

    // น้อย = ควรลองก่อน (IPv4 = 1): IPv6 ไปก่อนเฉพาะเมื่อเรามีที่อยู่ชนิดเดียวกับปลายทาง
    pub(super) fn rank6(&self, dst: &[u8; 16]) -> u8 {
        match self.source6(dst) {
            Some(src) if scope(&src) == scope(dst) => 0,
            _ => 2,
        }
    }

    pub(super) fn dns6(&self) -> Option<Ip> {
        self.v6.dns.first().map(|d| Ip::V6(d.0))
    }

    pub(super) fn addresses6(&self) -> Vec<Ip> {
        let mut all: Vec<[u8; 16]> = self.v6.addresses.iter().filter(|a| a.ready).map(|a| a.ip).collect();
        all.sort_by_key(|ip| core::cmp::Reverse(scope(ip))); // ที่อยู่ที่ใช้จริงขึ้นก่อน
        all.into_iter().map(Ip::V6).collect()
    }

    pub(super) fn router6(&self) -> Option<Ip> {
        self.v6.routers.first().map(|r| Ip::V6(r.0))
    }

    // ---------- ส่ง ----------

    pub(super) fn send_ip6(&mut self, src: [u8; 16], dst: [u8; 16], protocol: u8, hops: u8, payload: &[u8]) -> bool {
        let to_self = self.is_self6(&dst);
        let mac = if to_self {
            self.mac
        } else if dst[0] == 0xFF {
            [0x33, 0x33, dst[12], dst[13], dst[14], dst[15]] // multicast: MAC คำนวณจากที่อยู่ได้เลย
        } else {
            let Some(hop) = self.next_hop6(&dst) else { return false };
            match self.lookup_mac(Ip::V6(hop)) {
                Some(mac) => mac,
                None => {
                    self.ask_neighbour(hop);
                    return false;
                }
            }
        };
        let mut packet = Vec::with_capacity(HEADER + payload.len());
        packet.extend_from_slice(&[0x60, 0, 0, 0]); // เวอร์ชัน 6
        packet.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        packet.extend_from_slice(&[protocol, hops]);
        packet.extend_from_slice(&src);
        packet.extend_from_slice(&dst);
        packet.extend_from_slice(payload);
        if to_self {
            if self.loopback.len() >= 512 {
                return false;
            }
            self.loopback.push_back(packet);
        } else {
            self.send_frame(mac, ETHERTYPE_IPV6, &packet);
        }
        true
    }

    // ข้อความ ICMPv6: ชนิด + เนื้อหา (checksum รวมหัวเทียม)
    fn send_icmp6(&mut self, src: [u8; 16], dst: Ip, kind: u8, hops: u8, body: &[u8]) -> bool {
        let Ip::V6(to) = dst else { return false };
        let mut m = Vec::with_capacity(4 + body.len());
        m.extend_from_slice(&[kind, 0, 0, 0]);
        m.extend_from_slice(body);
        let sum = checksum(&[pseudo_header(Ip::V6(src), dst, PROTO_ICMP6, m.len()).bytes(), &m]);
        m[2..4].copy_from_slice(&sum.to_be_bytes());
        self.send_ip6(src, to, PROTO_ICMP6, hops, &m)
    }

    pub(super) fn send_ping6(&mut self, dst: [u8; 16], id: u16, seq: u16) -> bool {
        let Some(src) = self.source6(&dst) else { return false };
        let mut body = Vec::from(&id.to_be_bytes()[..]);
        body.extend_from_slice(&seq.to_be_bytes());
        body.extend_from_slice(b"MyRustOS ping data 0123456789");
        self.send_icmp6(src, Ip::V6(dst), 128, 64, &body)
    }

    // "ใครใช้ที่อยู่นี้ ขอ MAC หน่อย" (งานเดียวกับ ARP)
    pub(super) fn ask_neighbour(&mut self, target: [u8; 16]) {
        let Some(src) = self.source6(&target) else { return };
        let mut body = Vec::from(&[0u8; 4][..]);
        body.extend_from_slice(&target);
        body.extend_from_slice(&[1, 1]); // ตัวเลือก: MAC ของผู้ถาม (จะได้ตอบกลับได้เลย)
        body.extend_from_slice(&self.mac);
        self.send_icmp6(src, solicited(&target), 135, 255, &body);
    }

    // ---------- ตั้งที่อยู่เอง ----------

    // สายเพิ่งพร้อม: ตั้ง fe80::... แล้วถามหาเราเตอร์
    pub(super) fn start6(&mut self) {
        if self.v6.started {
            return;
        }
        self.v6 = V6 { started: true, ..V6::default() };
        let mut ip = [0u8; 16];
        (ip[0], ip[1]) = (0xFE, 0x80);
        self.add_address(ip, u64::MAX, u64::MAX);
    }

    pub(super) fn stop6(&mut self) {
        self.v6 = V6::default();
    }

    // prefix 8 ไบต์แรก + สุ่ม 8 ไบต์หลัง แล้วถามในวงว่ามีใครใช้หรือยัง
    fn add_address(&mut self, prefix: [u8; 16], preferred_until: u64, valid_until: u64) {
        let mut ip = prefix;
        crate::random::fill(&mut ip[8..]);
        ip[8] &= !2; // บิต "มาจาก MAC จริง" = ไม่ใช่
        self.v6.addresses.push(Address { ip, ready_at: now() + SECOND, ready: false, preferred_until, valid_until });
        let mut body = Vec::from(&[0u8; 4][..]);
        body.extend_from_slice(&ip);
        self.send_icmp6([0; 16], solicited(&ip), 135, 255, &body);
        self.v6.next = 0;
    }

    // เรียกทุกรอบ poll (ทำจริงทุก 0.1 วินาที)
    pub(super) fn service6(&mut self) {
        let t = now();
        if !self.v6.started || t < self.v6.next {
            return;
        }
        self.v6.next = t + 10;
        let was_online = self.online6();
        let v = &mut self.v6;
        v.addresses.iter_mut().filter(|a| t >= a.ready_at).for_each(|a| a.ready = true); // ไม่มีใครค้าน = เป็นของเรา
        v.addresses.retain(|a| t < a.valid_until);
        v.prefixes.retain(|p| t < p.2);
        v.routers.retain(|r| t < r.1);
        v.dns.retain(|d| t < d.1);
        if v.routers.is_empty() && v.asked >= 3 && t >= v.ask_at + 60 * SECOND {
            v.asked = 2; // เราเตอร์หายไปหรือยังไม่เปิด: ถามใหม่นาน ๆ ครั้ง
        }
        if v.routers.is_empty() && v.asked < 3 && t >= v.ask_at {
            v.asked += 1;
            v.ask_at = t + 4 * SECOND;
            let link = v.addresses.iter().find(|a| a.ready && scope(&a.ip) == 1).map(|a| a.ip);
            let mut body = Vec::from(&[0u8; 4][..]);
            if link.is_some() {
                body.extend_from_slice(&[1, 1]);
                body.extend_from_slice(&self.mac);
            }
            self.send_icmp6(link.unwrap_or([0; 16]), ALL_ROUTERS, 133, 255, &body);
        }
        if self.online6() && !was_online {
            self.dns_cache.clear(); // คำตอบเก่าถามไว้แต่ IPv4
            serial_println!("net: IPv6 address {}", self.addresses6()[0]);
        }
    }

    // ---------- รับ ----------

    pub(super) fn handle_ipv6(&mut self, packet: &[u8], local: bool) {
        if packet.len() < HEADER || packet[0] >> 4 != 6 {
            return;
        }
        let length = be16(packet, 4) as usize;
        let Some(mut body) = packet.get(HEADER..HEADER + length) else { return };
        let (Some(src), Some(dst)) = (sixteen(packet, 8), sixteen(packet, 24)) else { return };
        let (from, to) = (Ip::V6(src), Ip::V6(dst));
        let multicast = dst[0] == 0xFF;
        if src[0] == 0xFF {
            return;
        }
        if !local {
            if from.is_local() || to.is_local() || Ip::from_v6(src) != from || Ip::from_v6(dst) != to {
                return; // คนข้างนอกแอบอ้างว่าเป็นเครื่องเราเอง หรือเอา IPv4 มาห่อเป็น IPv6
            }
            // ที่อยู่ที่ยังถามไม่เสร็จก็ฟังไว้ (จะได้รู้ว่ามีคนค้าน)
            if !(to == ALL_NODES || self.v6.addresses.iter().any(|a| a.ip == dst || solicited(&a.ip) == to)) {
                return;
            }
        }
        // ข้ามหัวเสริม (hop-by-hop, routing, destination options) จนถึงเนื้อจริง
        let mut kind = packet[6];
        for _ in 0..4 {
            if !matches!(kind, 0 | 43 | 60) || body.len() < 8 {
                break;
            }
            let skip = (body[1] as usize + 1) * 8;
            kind = body[0];
            let Some(rest) = body.get(skip..) else { return };
            body = rest;
        }
        // หัว IPv6 ไม่มี checksum ของตัวเอง: ต้องตรวจจากชั้นบน (รวมที่อยู่ไว้ในหัวเทียมแล้ว)
        if !matches!(kind, PROTO_TCP | PROTO_UDP | PROTO_ICMP6) || checksum(&[pseudo_header(from, to, kind, body.len()).bytes(), body]) != 0 {
            return;
        }
        if kind == PROTO_ICMP6 {
            return self.handle_icmp6(src, dst, packet[7], body);
        }
        if multicast || !(local || self.own6(&dst)) {
            return;
        }
        match kind {
            PROTO_UDP => self.handle_udp(from, to, body),
            _ => self.handle_tcp(from, to, body),
        }
    }

    fn handle_icmp6(&mut self, src: [u8; 16], dst: [u8; 16], hops: u8, m: &[u8]) {
        if m.len() < 8 {
            return;
        }
        let from = Ip::V6(src);
        match m[0] {
            1..=4 => self.handle_error6(m),
            128 if src != [0; 16] => {
                let me = if dst[0] == 0xFF { self.source6(&src) } else { Some(dst) };
                if let Some(me) = me {
                    self.send_icmp6(me, from, 129, 64, &m[4..]);
                }
            }
            129 => {
                if self.pings.len() < 64 {
                    self.pings.push((be16(m, 4), be16(m, 6)));
                }
            }
            134 if hops == 255 && scope(&src) == 1 => self.handle_router(src, m),
            135 | 136 if hops == 255 && m.len() >= 24 => {
                let Some(target) = sixteen(m, 8) else { return };
                let mac = find_option(&m[24..], if m[0] == 135 { 1 } else { 2 }).and_then(|o| <[u8; 6]>::try_from(o.get(..6)?).ok());
                if m[0] == 136 || src == [0; 16] {
                    // มีคนใช้ (หรือกำลังจะใช้) ที่อยู่ที่เราเล็งไว้: เปลี่ยนเลขใหม่
                    if let Some(i) = self.v6.addresses.iter().position(|a| !a.ready && a.ip == target) {
                        let old = self.v6.addresses.remove(i);
                        serial_println!("net: {} is already in use", Ip::V6(target));
                        let mut prefix = target;
                        prefix[8..].fill(0);
                        return self.add_address(prefix, old.preferred_until, old.valid_until);
                    }
                }
                if m[0] == 136 {
                    // คำตอบ: เชื่อเมื่อเราเป็นคนถาม (บิต solicited) หรือเป็นคนที่รู้จักอยู่แล้ว
                    let known = self.arp.iter().any(|(ip, _)| *ip == Ip::V6(target));
                    if let (Some(mac), true) = (mac, known || m[4] & 0x40 != 0) {
                        self.learn(Ip::V6(target), mac);
                    }
                    return;
                }
                if let (Some(mac), true) = (mac, src != [0; 16]) {
                    self.learn(from, mac);
                }
                if self.own6(&target) {
                    // ตอบว่า "ที่อยู่นี้ของฉัน" (คนถามยังไม่มีที่อยู่ = ประกาศให้ทุกคนฟัง)
                    let anonymous = src == [0; 16];
                    let mut body = alloc::vec![if anonymous { 0x20 } else { 0x60 }, 0, 0, 0];
                    body.extend_from_slice(&target);
                    body.extend_from_slice(&[2, 1]);
                    body.extend_from_slice(&self.mac);
                    self.send_icmp6(target, if anonymous { ALL_NODES } else { from }, 136, 255, &body);
                }
            }
            _ => {}
        }
    }

    // เราเตอร์ประกาศ: ทางออกอินเทอร์เน็ต, ที่อยู่ขึ้นต้นด้วยอะไร, DNS ตัวไหน
    fn handle_router(&mut self, src: [u8; 16], m: &[u8]) {
        if m.len() < 16 || !self.v6.started {
            return;
        }
        let until = lifetime(be16(m, 6) as u32);
        set_item(&mut self.v6.routers, 4, src, until);
        let mut rest = &m[16..];
        while rest.len() >= 8 {
            let size = rest[1] as usize * 8;
            let Some(option) = rest.get(..size).filter(|o| !o.is_empty()) else { break };
            match option[0] {
                1 => {
                    if let Ok(mac) = option[2..8].try_into() {
                        self.learn(Ip::V6(src), mac);
                    }
                }
                3 if size == 32 => self.handle_prefix(option),
                25 if size >= 24 => {
                    let until = lifetime(be32(option, 4));
                    for ip in option[8..].chunks_exact(16) {
                        set_item(&mut self.v6.dns, 3, sixteen(ip, 0).unwrap_or_default(), until);
                    }
                }
                _ => {}
            }
            rest = &rest[size..];
        }
    }

    fn handle_prefix(&mut self, option: &[u8]) {
        let (bits, flags) = (option[2] as usize, option[3]);
        let (valid, preferred) = (be32(option, 4), be32(option, 8));
        let Some(mut prefix) = sixteen(option, 16) else { return };
        if bits > 128 || scope(&prefix) == 1 || prefix[0] == 0xFF || preferred > valid {
            return;
        }
        let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
        prefix = (u128::from_be_bytes(prefix) & mask).to_be_bytes();
        if flags & 0x80 != 0 && bits > 0 {
            let list = &mut self.v6.prefixes;
            list.retain(|p| (p.0, p.1) != (prefix, bits));
            if valid > 0 && list.len() < 8 {
                list.push((prefix, bits, lifetime(valid)));
            }
        }
        if flags & 0x40 == 0 || bits != 64 {
            return;
        }
        let until = lifetime(valid);
        let mut known = false;
        for a in self.v6.addresses.iter_mut().filter(|a| a.ip[..8] == prefix[..8]) {
            known = true;
            a.preferred_until = lifetime(preferred);
            // กติกา 2 ชั่วโมง: ประกาศปลอมครั้งเดียวทำให้ที่อยู่ที่ใช้อยู่หายทันทีไม่ได้
            let soon = now() + 7200 * SECOND;
            if until > soon || until > a.valid_until {
                a.valid_until = until;
            } else if a.valid_until > soon {
                a.valid_until = soon;
            }
        }
        if !known && valid > 0 && preferred > 0 && self.v6.addresses.len() < 8 {
            self.add_address(prefix, lifetime(preferred), until);
        }
    }

    // ก้อนที่เราส่งไปไม่ถึง: ข้อความแนบหัวของก้อนนั้นกลับมาให้ดู
    fn handle_error6(&mut self, m: &[u8]) {
        let sent = &m[8..];
        let (Some(src), Some(dst)) = (sixteen(sent, 8), sixteen(sent, 24)) else { return };
        if sent.len() < HEADER + 8 || sent[6] != PROTO_TCP || !self.own6(&src) {
            return;
        }
        let (ours, theirs, seq) = (be16(sent, HEADER), be16(sent, HEADER + 2), be32(sent, HEADER + 4));
        let t = now();
        let Some(s) = self.sockets.iter_mut().find(|s| s.remote_ip == Ip::V6(dst) && s.local_ip == Ip::V6(src) && s.local_port == ours && s.remote_port == theirs) else { return };
        if !(seq_le(s.snd_una, seq) && seq_le(seq, s.snd_nxt)) {
            return; // ไม่ใช่ก้อนที่ค้างอยู่จริง (เดาสุ่มมาแกล้ง)
        }
        if m[0] == 2 {
            // "ก้อนใหญ่เกินไปสำหรับทางช่วงหนึ่ง": ส่งก้อนเล็กลง
            let most = (be32(m, 4) as usize).clamp(MIN_MTU, 1500) - HEADER - 20;
            if most < s.peer_mss {
                s.peer_mss = most;
                s.retransmit_at = t;
            }
        } else if s.state == TcpState::SynSent {
            s.state = TcpState::Closed;
            s.closed_at = t;
            s.error = Some("the other side cannot be reached");
        }
    }
}

// จำ/ต่ออายุ/ลบ (หมดอายุแล้ว = ลบ) รายการที่มีเพดาน
fn set_item(list: &mut Vec<([u8; 16], u64)>, most: usize, ip: [u8; 16], until: u64) {
    if until <= now() {
        list.retain(|i| i.0 != ip);
    } else if let Some(i) = list.iter_mut().find(|i| i.0 == ip) {
        i.1 = until;
    } else if list.len() < most {
        list.push((ip, until));
    }
}

fn find_option(mut rest: &[u8], kind: u8) -> Option<&[u8]> {
    while rest.len() >= 8 {
        let size = rest[1] as usize * 8;
        let option = rest.get(..size).filter(|o| !o.is_empty())?;
        if option[0] == kind {
            return Some(&option[2..]);
        }
        rest = &rest[size..];
    }
    None
}
