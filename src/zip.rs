// zip.rs — อ่านและเขียนไฟล์ .zip (ส่วนที่คุยกับระบบไฟล์อยู่ใน archive.rs ไฟล์นี้ไม่พึ่งเคอร์เนล ทดสอบด้วย tools/ziptest)
//
// แนวคิด:
// - zip = เนื้อไฟล์ที่บีบแล้ววางต่อกัน แต่ละอันมีหัวสั้น ๆ นำหน้า แล้วปิดท้ายด้วย "สารบัญ" ของทุกไฟล์
//   ต้องเริ่มอ่านจากท้าย: หาป้าย PK\5\6 → บอกที่อยู่สารบัญ → บอกที่อยู่ของแต่ละไฟล์
// - เนื้อไฟล์บีบด้วย DEFLATE (แบบเดียวกับ PNG): ถอดทีละก้อน จำย้อนหลังแค่ 32 KB จึงถอดไฟล์ใหญ่กว่า RAM ได้
// - zip มาจากคนอื่น เชื่อไม่ได้: ชื่อแบบ "../../etc/passwd" พยายามเขียนออกนอกโฟลเดอร์ (safe_name กันไว้)
//   ขนาดที่บอกอาจโกหก (หยุดทันทีที่เกิน) และ CRC-32 ต้องตรง

use crate::png::{Bits, Deflate};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

type Res<T> = Result<T, String>;
const WINDOW: usize = 32768;
const PIECE: usize = 1 << 20;
const MAX_LIST: u64 = 128 << 20; // สารบัญใหญ่สุดที่ยอมอ่าน

pub trait Source {
    fn size(&self) -> u64;
    fn read(&self, at: u64, out: &mut [u8]) -> Res<()>; // ต้องได้ครบ ไม่งั้น Err
}

pub struct Item {
    pub name: String, // ตามที่อยู่ใน zip (ใช้เป็น path ต้องผ่าน safe_name ก่อน)
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub packed: u64,
    pub mode: Option<u16>, // สิทธิ์แบบ Unix ถ้าคนทำ zip บอกไว้
    pub time: Option<u32>, // วินาทีนับจาก 1970
    crc: u32,
    method: u16,
    locked: bool,
    at: u64,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u32_at(b, at) as u64 | (u32_at(b, at + 4) as u64) << 32
}

pub struct Crc(u32, [u32; 256]);

impl Crc {
    pub fn new() -> Crc {
        Crc(!0, core::array::from_fn(|i| (0..8).fold(i as u32, |c, _| c >> 1 ^ if c & 1 != 0 { 0xEDB8_8320 } else { 0 })))
    }
    pub fn add(&mut self, data: &[u8]) {
        self.0 = data.iter().fold(self.0, |c, &b| c >> 8 ^ self.1[(c as u8 ^ b) as usize]);
    }
    pub fn get(&self) -> u32 {
        !self.0
    }
}

// ---------- วันที่ ----------
// zip เก็บแบบ DOS: วัน = (ปี-1980)<<9 | เดือน<<5 | วัน, เวลา = ชม.<<11 | นาที<<5 | วินาที/2

fn from_dos(date: u16, time: u16) -> Option<u32> {
    let (y, m, d) = ((date >> 9) as i64 + 1980, (date >> 5 & 15) as i64, (date & 31) as i64);
    if !(1..=12).contains(&m) || d == 0 {
        return None;
    }
    // วันนับจาก 1970: เลื่อนให้ปีเริ่มเดือนมีนาคม วันอธิกสุรทินจะไปอยู่ท้ายปี
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + d - 1 - 719468;
    let seconds = (time >> 11) as i64 * 3600 + (time >> 5 & 63) as i64 * 60 + (time & 31) as i64 * 2;
    u32::try_from(days * 86400 + seconds).ok()
}

fn to_dos(unix: u32) -> (u16, u16) {
    let (z, s) = (unix as i64 / 86400 + 719468, unix as i64 % 86400);
    let era = z / 146097;
    let doe = z % 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + (m <= 2) as i64;
    if !(1980..2108).contains(&y) {
        return (0x21, 0); // 1 ม.ค. 1980 = เก่าสุดที่เก็บได้
    }
    (((y - 1980) << 9 | m << 5 | d) as u16, (s / 3600 << 11 | s / 60 % 60 << 5 | s % 60 / 2) as u16)
}

// ---------- อ่าน ----------

pub fn list(src: &dyn Source) -> Res<Vec<Item>> {
    let bad = || String::from("this is not a zip file, or it is damaged");
    let size = src.size();
    let mut tail = vec![0u8; size.min(22 + 65535 + 20) as usize];
    let tail_at = size - tail.len() as u64;
    src.read(tail_at, &mut tail)?;
    let end = (0..(tail.len() + 1).saturating_sub(22)).rev().find(|&i| tail[i..].starts_with(b"PK\x05\x06") && i + 22 + u16_at(&tail, i + 20) as usize <= tail.len()).ok_or_else(bad)?;
    let e = &tail[end..];
    let (mut count, mut bytes, mut at) = (u16_at(e, 10) as u64, u32_at(e, 12) as u64, u32_at(e, 16) as u64);
    let mut list_end = tail_at + end as u64;
    // ไฟล์ใหญ่เกิน 4 GB (zip64): ค่าจริงอยู่อีกที่ มีป้ายบอกทางอยู่หน้าป้ายท้าย
    if (count == 0xFFFF || bytes == u32::MAX as u64 || at == u32::MAX as u64) && end >= 20 && tail[end - 20..].starts_with(b"PK\x06\x07") {
        let mut big = [0u8; 56];
        let big_at = u64_at(&tail, end - 12);
        src.read(big_at, &mut big)?;
        if !big.starts_with(b"PK\x06\x06") {
            return Err(bad());
        }
        (count, bytes, at) = (u64_at(&big, 32), u64_at(&big, 40), u64_at(&big, 48));
        list_end = big_at;
    }
    if bytes > MAX_LIST || bytes > list_end {
        return Err(bad());
    }
    // บางไฟล์มีของอื่นแปะอยู่หน้า zip (เช่นตัวแตกไฟล์เอง) ที่อยู่ทั้งหมดเลื่อนไปเท่ากัน
    let shift = (list_end - bytes).checked_sub(at).ok_or_else(bad)?;
    let mut raw = vec![0u8; bytes as usize];
    src.read(list_end - bytes, &mut raw)?;
    let mut out = Vec::new();
    let mut p = 0;
    for _ in 0..count {
        let h = raw.get(p..).filter(|h| h.len() >= 46 && h.starts_with(b"PK\x01\x02")).ok_or_else(bad)?;
        let (name_n, extra_n, comment_n) = (u16_at(h, 28) as usize, u16_at(h, 30) as usize, u16_at(h, 32) as usize);
        let all = 46 + name_n + extra_n + comment_n;
        if h.len() < all {
            return Err(bad());
        }
        let (name, mut extra) = (&h[46..46 + name_n], &h[46 + name_n..46 + name_n + extra_n]);
        let (mut packed, mut size, mut at) = (u32_at(h, 20) as u64, u32_at(h, 24) as u64, u32_at(h, 42) as u64);
        while extra.len() >= 4 {
            let (id, n) = (u16_at(extra, 0), u16_at(extra, 2) as usize);
            let Some(mut field) = extra.get(4..4 + n) else { break };
            if id == 1 {
                for v in [&mut size, &mut packed, &mut at] {
                    if *v == u32::MAX as u64 && field.len() >= 8 {
                        *v = u64_at(field, 0);
                        field = &field[8..];
                    }
                }
            }
            extra = &extra[4 + n..];
        }
        let flags = u16_at(h, 8);
        let mode = (h[5] == 3).then(|| (u32_at(h, 38) >> 16) as u16).filter(|m| *m != 0);
        let name = decode_name(name, flags & 1 << 11 != 0);
        out.push(Item {
            is_dir: name.ends_with('/') || name.ends_with('\\') || mode.is_some_and(|m| m & 0o170000 == 0o040000),
            is_link: mode.is_some_and(|m| m & 0o170000 == 0o120000),
            name,
            size,
            packed,
            mode: mode.map(|m| m & 0o777),
            time: from_dos(u16_at(h, 14), u16_at(h, 12)),
            crc: u32_at(h, 16),
            method: u16_at(h, 10),
            locked: flags & 1 != 0,
            at: at.checked_add(shift).ok_or_else(bad)?,
        });
        p += all;
    }
    Ok(out)
}

// ชื่อใน zip: UTF-8 ถ้าติดธงไว้ (หรืออ่านเป็น UTF-8 ได้) ไม่งั้นเดาว่าไทย (Windows-874) แล้วค่อย CP437 ตามมาตรฐานเดิม
fn decode_name(raw: &[u8], utf8: bool) -> String {
    if let Ok(s) = core::str::from_utf8(raw) {
        return String::from(s);
    }
    if utf8 {
        return String::from_utf8_lossy(raw).into_owned();
    }
    if raw.iter().all(|b| matches!(b, 0..=0x7F | 0xA1..=0xDA | 0xDF..=0xFB)) {
        return raw.iter().map(|&b| if b < 0x80 { b as char } else { char::from_u32(b as u32 - 0xA0 + 0x0E00).unwrap_or('_') }).collect();
    }
    const HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{A0}";
    raw.iter().map(|&b| if b < 0x80 { b as char } else { HIGH.chars().nth(b as usize - 0x80).unwrap_or('_') }).collect()
}

// path ที่เขียนลงดิสก์ได้โดยไม่หลุดออกนอกโฟลเดอร์ปลายทาง (None = ไม่ยอม)
pub fn safe_name(name: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for part in name.split(|c| c == '/' || c == '\\').filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." || part.len() > 255 {
            return None;
        }
        parts.push(part.chars().map(|c| if c.is_control() { '_' } else { c }).collect());
    }
    // "C:\..." จาก Windows: ตัดตัวไดรฟ์ทิ้ง
    if parts.first().is_some_and(|p| p.len() == 2 && p.ends_with(':')) {
        parts.remove(0);
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

pub fn unpack(src: &dyn Source, item: &Item, out: &mut dyn FnMut(&[u8]) -> Res<()>) -> Res<()> {
    if item.locked {
        return Err(format!("{} needs a password (not supported)", item.name));
    }
    let damaged = || format!("{} is damaged", item.name);
    let mut head = [0u8; 30];
    src.read(item.at, &mut head)?;
    if !head.starts_with(b"PK\x03\x04") {
        return Err(damaged());
    }
    let from = item.at + 30 + u16_at(&head, 26) as u64 + u16_at(&head, 28) as u64;
    if from.checked_add(item.packed).is_none_or(|e| e > src.size()) {
        return Err(damaged());
    }
    let (mut crc, mut made) = (Crc::new(), 0u64);
    let mut take = |data: &[u8]| {
        made += data.len() as u64;
        if made > item.size {
            return Err(damaged());
        }
        crc.add(data);
        out(data)
    };
    match item.method {
        0 => {
            let mut buffer = vec![0u8; PIECE.min(item.packed as usize)];
            let mut done = 0;
            while done < item.packed {
                let n = (item.packed - done).min(PIECE as u64) as usize;
                src.read(from + done, &mut buffer[..n])?;
                take(&buffer[..n])?;
                done += n as u64;
            }
        }
        8 => {
            let mut input = Input { src, at: from, end: from + item.packed, buffer: Vec::new(), pos: 0, hold: 0, count: 0 };
            inflate(&mut input, &mut take).map_err(|e| if e.is_empty() { damaged() } else { e })?;
        }
        n => return Err(format!("{} is packed in a way this OS does not know ({})", item.name, n)),
    }
    if made != item.size || crc.get() != item.crc {
        return Err(damaged());
    }
    Ok(())
}

// ไฟล์ .gz: หัวสั้น ๆ + DEFLATE + CRC และขนาดท้ายไฟล์
pub fn gunzip(src: &dyn Source, out: &mut dyn FnMut(&[u8]) -> Res<()>) -> Res<()> {
    let damaged = || String::from("the file is damaged");
    let size = src.size();
    if size < 18 {
        return Err(damaged());
    }
    let mut head = vec![0u8; size.min(4096) as usize];
    src.read(0, &mut head)?;
    if !head.starts_with(&[0x1F, 0x8B, 8]) {
        return Err(String::from("not a .gz file"));
    }
    let flags = head[3];
    let mut at = 10;
    if flags & 4 != 0 {
        at += 2 + u16_at(&head, at) as usize;
    }
    for _ in 0..(flags >> 3 & 1) + (flags >> 4 & 1) {
        // ชื่อไฟล์เดิม, หมายเหตุ: จบด้วย \0
        at += head.get(at..).and_then(|h| h.iter().position(|&b| b == 0)).ok_or_else(damaged)? + 1;
    }
    at += (flags >> 1 & 1) as usize * 2;
    let mut tail = [0u8; 8];
    src.read(size - 8, &mut tail)?;
    let (mut crc, mut made) = (Crc::new(), 0u64);
    let mut input = Input { src, at: at as u64, end: size - 8, buffer: Vec::new(), pos: 0, hold: 0, count: 0 };
    inflate(&mut input, &mut |data| {
        crc.add(data);
        made += data.len() as u64;
        out(data)
    })
    .map_err(|e| if e.is_empty() { damaged() } else { e })?;
    if crc.get() != u32_at(&tail, 0) || made as u32 != u32_at(&tail, 4) { Err(damaged()) } else { Ok(()) }
}

struct Input<'a> {
    src: &'a dyn Source,
    at: u64,
    end: u64,
    buffer: Vec<u8>,
    pos: usize,
    hold: u64,
    count: u32,
}

impl Input<'_> {
    // ให้มีอย่างน้อย n บิตในมือ (ใกล้จบไฟล์เติมศูนย์ให้ แล้ว drop จะฟ้องเองถ้าใช้เกินจริง)
    fn fill(&mut self, n: u32) -> Res<()> {
        while self.count < n {
            if self.pos == self.buffer.len() {
                let n = (self.end - self.at).min(1 << 16) as usize;
                if n == 0 {
                    return Ok(());
                }
                self.buffer.resize(n, 0);
                self.src.read(self.at, &mut self.buffer)?;
                self.at += n as u64;
                self.pos = 0;
            }
            self.hold |= (self.buffer[self.pos] as u64) << self.count;
            self.pos += 1;
            self.count += 8;
        }
        Ok(())
    }

    fn drop(&mut self, n: u32) -> Res<()> {
        if n > self.count {
            return Err(String::new()); // ข้อมูลหมดก่อนจบ
        }
        self.hold >>= n;
        self.count -= n;
        Ok(())
    }

    fn take(&mut self, n: u32) -> Res<usize> {
        self.fill(n)?;
        let v = self.hold & ((1 << n) - 1);
        self.drop(n)?;
        Ok(v as usize)
    }
}

// ตารางถอดรหัส: เอาบิตถัดไป `bits` ตัวเป็นเลขช่อง ได้ (ตัวอักษร << 4 | รหัสยาวกี่บิต) ทันที
struct Codes {
    table: Vec<u16>,
    bits: u32,
}

impl Codes {
    fn new(lengths: &[u8]) -> Res<Codes> {
        let bits = lengths.iter().copied().max().unwrap_or(0).max(1) as u32;
        let mut table = vec![0u16; 1 << bits];
        let mut code = 0u32;
        for n in 1..=bits {
            for (symbol, _) in lengths.iter().enumerate().filter(|(_, &l)| l as u32 == n) {
                if code >> n != 0 {
                    return Err(String::new()); // รหัสเกินที่มีได้
                }
                let first = (code.reverse_bits() >> (32 - n)) as usize;
                for slot in (first..1 << bits).step_by(1 << n) {
                    table[slot] = (symbol as u16) << 4 | n as u16;
                }
                code += 1;
            }
            code <<= 1;
        }
        Ok(Codes { table, bits })
    }

    fn next(&self, input: &mut Input) -> Res<usize> {
        input.fill(self.bits)?;
        let v = self.table[input.hold as usize & (self.table.len() - 1)];
        if v & 15 == 0 {
            return Err(String::new());
        }
        input.drop(v as u32 & 15)?;
        Ok((v >> 4) as usize)
    }
}

fn inflate(input: &mut Input, out: &mut dyn FnMut(&[u8]) -> Res<()>) -> Res<()> {
    let mut made: Vec<u8> = Vec::with_capacity(WINDOW + PIECE + 300);
    let mut sent = 0; // made ถึงตรงนี้ส่งออกไปแล้ว (เก็บไว้เพื่อย้อนดูเท่านั้น)
    loop {
        let last = input.take(1)? == 1;
        let (literal, distance) = match input.take(2)? {
            0 => {
                input.drop(input.count % 8)?;
                let n = input.take(16)?;
                if input.take(16)? != n ^ 0xFFFF {
                    return Err(String::new());
                }
                for _ in 0..n {
                    let b = input.take(8)? as u8;
                    made.push(b);
                }
                room(&mut made, &mut sent, out)?;
                if last {
                    break;
                }
                continue;
            }
            1 => {
                let lengths: Vec<u8> = (0..288).map(|i| match i { 0..=143 => 8, 144..=255 => 9, 256..=279 => 7, _ => 8 }).collect();
                (Codes::new(&lengths)?, Codes::new(&[5; 32])?)
            }
            2 => {
                let (nl, nd, nc) = (input.take(5)? + 257, input.take(5)? + 1, input.take(4)? + 4);
                let mut small = [0u8; 19];
                for i in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15].into_iter().take(nc) {
                    small[i] = input.take(3)? as u8;
                }
                let small = Codes::new(&small)?;
                let mut lengths: Vec<u8> = Vec::new();
                while lengths.len() < nl + nd {
                    let (v, n) = match small.next(input)? {
                        16 => (*lengths.last().ok_or_else(String::new)?, 3 + input.take(2)?),
                        17 => (0, 3 + input.take(3)?),
                        18 => (0, 11 + input.take(7)?),
                        v => (v as u8, 1),
                    };
                    lengths.extend(core::iter::repeat_n(v, n));
                }
                if lengths.len() != nl + nd {
                    return Err(String::new());
                }
                (Codes::new(&lengths[..nl])?, Codes::new(&lengths[nl..])?)
            }
            _ => return Err(String::new()),
        };
        loop {
            match literal.next(input)? {
                b @ 0..=255 => made.push(b as u8),
                256 => break,
                s => {
                    let &(base, bits) = crate::png::LENGTHS.get(s - 257).ok_or_else(String::new)?;
                    let n = base as usize + input.take(bits as u32)?;
                    let &(base, bits) = crate::png::DISTANCES.get(distance.next(input)?).ok_or_else(String::new)?;
                    let back = base as usize + input.take(bits as u32)?;
                    let from = made.len().checked_sub(back).ok_or_else(String::new)?;
                    if back >= n {
                        made.extend_from_within(from..from + n);
                    } else {
                        for i in from..from + n {
                            made.push(made[i]);
                        }
                    }
                }
            }
            if made.len() >= WINDOW + PIECE {
                room(&mut made, &mut sent, out)?;
            }
        }
        if last {
            break;
        }
    }
    out(&made[sent..])
}

// ส่งของที่ถอดแล้วออกไป เหลือไว้ 32 KB ท้าย (ไกลสุดที่ DEFLATE ย้อนดูได้)
fn room(made: &mut Vec<u8>, sent: &mut usize, out: &mut dyn FnMut(&[u8]) -> Res<()>) -> Res<()> {
    if made.len() >= WINDOW + PIECE {
        out(&made[*sent..])?;
        made.drain(..made.len() - WINDOW);
        *sent = WINDOW;
    }
    Ok(())
}

// ---------- เขียน ----------

pub trait Sink {
    fn write(&mut self, at: u64, data: &[u8]) -> Res<()>;
}

pub struct Packer<'a> {
    out: &'a mut dyn Sink,
    at: u64,
    list: Vec<u8>, // สารบัญ เขียนตอนจบ
    count: usize,
}

impl Packer<'_> {
    pub fn new(out: &mut dyn Sink) -> Packer<'_> {
        Packer { out, at: 0, list: Vec::new(), count: 0 }
    }

    // ชื่อโฟลเดอร์ลงท้ายด้วย / และไม่มีเนื้อ
    pub fn add(&mut self, name: &str, mode: u16, time: u32, src: &dyn Source) -> Res<()> {
        const TOO_BIG: &str = "a zip bigger than 4 GB cannot be made yet";
        let (size, start) = (src.size(), self.at);
        if size >= 0xFFF0_0000 || start >= 0xFFF0_0000 || self.count >= 0xFFFF {
            return Err(String::from(TOO_BIG));
        }
        let (date, clock) = to_dos(time);
        // หัวไฟล์: ขนาดกับ crc ยังไม่รู้ เขียนที่ไว้ก่อนแล้วกลับมาเติม
        let mut head = Vec::from(*b"PK\x03\x04\x14\0\0\x08");
        head.extend_from_slice(&[0; 2]);
        for v in [clock, date] {
            head.extend_from_slice(&v.to_le_bytes());
        }
        head.extend_from_slice(&[0; 12]);
        head.extend_from_slice(&(name.len() as u16).to_le_bytes());
        head.extend_from_slice(&[0; 2]);
        head.extend_from_slice(name.as_bytes());
        self.out.write(self.at, &head)?;
        self.at += head.len() as u64;

        // ลองบีบต้นไฟล์ดูก่อน: รูป วิดีโอ เพลง บีบมาแล้ว บีบอีกก็ไม่เล็กลง เก็บตรง ๆ เร็วกว่า
        let mut buffer = vec![0u8; size.min(PIECE as u64) as usize];
        let probe = buffer.len().min(1 << 16);
        src.read(0, &mut buffer[..probe])?;
        let mut trial = Bits::default();
        Deflate::new().add(&buffer[..probe], true, &mut trial);
        let pack = trial.out.len() < probe / 100 * 97;
        let (mut crc, mut done, mut deflate, mut bits) = (Crc::new(), 0u64, Deflate::new(), Bits::default());
        let data_at = self.at;
        while done < size {
            let n = (size - done).min(PIECE as u64) as usize;
            src.read(done, &mut buffer[..n])?;
            done += n as u64;
            crc.add(&buffer[..n]);
            if pack {
                deflate.add(&buffer[..n], done == size, &mut bits);
                if done == size {
                    bits.finish();
                }
                self.out.write(self.at, &bits.out)?;
                self.at += bits.out.len() as u64;
                bits.out.clear();
            } else {
                self.out.write(self.at, &buffer[..n])?;
                self.at += n as u64;
            }
            if self.at >= 0xFFFF_0000 {
                return Err(String::from(TOO_BIG));
            }
        }
        let mut facts = Vec::new();
        for v in [crc.get(), (self.at - data_at) as u32, size as u32] {
            facts.extend_from_slice(&v.to_le_bytes());
        }
        let method = if pack { 8u16 } else { 0 }.to_le_bytes();
        self.out.write(start + 8, &method)?;
        self.out.write(start + 14, &facts)?;

        let kind = if name.ends_with('/') { 0o040000 } else { 0o100000 };
        self.list.extend_from_slice(b"PK\x01\x02\x14\x03\x14\0\0\x08");
        self.list.extend_from_slice(&method);
        self.list.extend_from_slice(&head[10..14]);
        self.list.extend_from_slice(&facts);
        self.list.extend_from_slice(&(name.len() as u16).to_le_bytes());
        self.list.extend_from_slice(&[0; 8]);
        self.list.extend_from_slice(&(((kind | mode as u32) << 16) | if kind == 0o040000 { 0x10 } else { 0 }).to_le_bytes());
        self.list.extend_from_slice(&(start as u32).to_le_bytes());
        self.list.extend_from_slice(name.as_bytes());
        self.count += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Res<u64> {
        let count = (self.count as u16).to_le_bytes();
        let mut end = core::mem::take(&mut self.list);
        let bytes = end.len() as u32;
        end.extend_from_slice(b"PK\x05\x06\0\0\0\0");
        end.extend_from_slice(&count);
        end.extend_from_slice(&count);
        end.extend_from_slice(&bytes.to_le_bytes());
        end.extend_from_slice(&(self.at as u32).to_le_bytes());
        end.extend_from_slice(&[0; 2]);
        self.out.write(self.at, &end)?;
        Ok(self.at + end.len() as u64)
    }
}
