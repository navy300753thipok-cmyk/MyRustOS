// webp.rs — ถอดรหัสรูป WebP (ไม่พึ่งเคอร์เนล ทดสอบบน Windows ด้วย tools/webptest)
//
// WebP คือกล่อง RIFF (ก้อนละ "ชื่อ 4 ตัว + ความยาว + เนื้อ") ข้างในเป็นได้สองแบบที่ไม่เกี่ยวกันเลย:
// - "VP8 " (lossy) = หนึ่งเฟรมของวิดีโอ VP8: แบ่งรูปเป็นช่อง 16x16 "เดา" แต่ละช่องจากพิกเซลบน/ซ้ายที่ถอดแล้ว
//   ไฟล์เก็บแค่ส่วนที่เดาผิด (แปลงเป็นความถี่แบบ JPEG) เสร็จแล้วเกลี่ยรอยต่อระหว่างช่อง (loop filter)
//   ตัวเลขทุกตัวผ่าน "bool decoder": แต่ละบิตมีโอกาสเป็น 0 ไม่เท่ากัน บิตที่เดาง่ายจึงกินที่ไม่ถึงหนึ่งบิต
// - "VP8L" (lossless) = Huffman + ก๊อปของเดิม (แบบ zip) + ตารางสีที่เพิ่งใช้ + การแปลงที่ย้อนกลับได้พอดี
// ความใสของแบบ lossy อยู่ในก้อน "ALPH" แยกต่างหาก รูปเคลื่อนไหวแสดงแค่ภาพแรก
//
// ไฟล์มาจากเว็บ เชื่ออะไรไม่ได้: ความยาวทุกตัวเช็กก่อนใช้ ข้อมูลหมดกลางคัน = อ่านได้ศูนย์ ไม่ panic

use crate::webp_tables::{AC, BLOCK_MODES, COEFFICIENTS, DC, NEAR, UPDATE};
use alloc::vec;
use alloc::vec::Vec;

type Result<T> = core::result::Result<T, &'static str>;

const DAMAGED: &str = "the WebP picture is damaged";

pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>, // 0xAARRGGBB
}

fn le24(d: &[u8], at: usize) -> Option<usize> {
    Some(*d.get(at)? as usize | (*d.get(at + 1)? as usize) << 8 | (*d.get(at + 2)? as usize) << 16)
}

// เดินทีละก้อนในกล่อง RIFF ก้อนสุดท้ายที่ขาดได้เท่าที่มี
struct Chunks<'a>(&'a [u8]);

impl<'a> Iterator for Chunks<'a> {
    type Item = (&'a [u8], &'a [u8]);
    fn next(&mut self) -> Option<Self::Item> {
        let d = self.0;
        if d.len() < 8 {
            return None;
        }
        let size = u32::from_le_bytes([d[4], d[5], d[6], d[7]]) as usize;
        let end = (8 + size).min(d.len());
        self.0 = &d[(end + (size & 1)).min(d.len())..]; // เนื้อยาวเป็นเลขคี่ = มีไบต์เปล่าต่อท้าย
        Some((&d[..4], &d[8..end]))
    }
}

pub fn is_webp(data: &[u8]) -> bool {
    data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP"
}

pub fn dimensions(data: &[u8]) -> Option<(usize, usize)> {
    if !is_webp(data) {
        return None;
    }
    let (name, body) = Chunks(&data[12..]).next()?;
    match name {
        b"VP8X" => Some((le24(body, 4)? + 1, le24(body, 7)? + 1)),
        b"VP8 " => lossy_size(body),
        b"VP8L" => lossless_size(body).map(|(w, h, _)| (w, h)),
        _ => None,
    }
}

fn lossy_size(d: &[u8]) -> Option<(usize, usize)> {
    if d.len() < 10 || d[0] & 1 != 0 || d[3..6] != [0x9D, 0x01, 0x2A] {
        return None;
    }
    let two = |i: usize| (d[i] as usize | (d[i + 1] as usize) << 8) & 0x3FFF; // สองบิตบนคืออัตราขยาย ไม่ใช้
    Some((two(6), two(8)))
}

fn lossless_size(d: &[u8]) -> Option<(usize, usize, bool)> {
    if d.len() < 5 || d[0] != 0x2F {
        return None;
    }
    let v = u32::from_le_bytes([d[1], d[2], d[3], d[4]]);
    (v >> 29 == 0).then_some(((v & 0x3FFF) as usize + 1, (v >> 14 & 0x3FFF) as usize + 1, v >> 28 & 1 != 0))
}

// ผู้เรียกต้องเช็กขนาดจาก dimensions() ก่อน; ภาพข้างในใหญ่กว่ากรอบไม่ได้
pub fn decode(data: &[u8]) -> Result<Picture> {
    let (width, height) = dimensions(data).ok_or(DAMAGED)?;
    let mut alpha = None;
    for (name, body) in Chunks(&data[12..]) {
        match name {
            b"ALPH" => alpha = Some(body),
            b"VP8 " | b"VP8L" => return one(name, body, alpha, width, height),
            b"ANMF" => {
                // ภาพแรกของรูปเคลื่อนไหว: วางลงบนกรอบใสตามตำแหน่งที่บอก
                let at = |i| le24(body, i).ok_or(DAMAGED);
                let (x, y, w, h) = (at(0)? * 2, at(3)? * 2, at(6)? + 1, at(9)? + 1);
                if x + w > width || y + h > height {
                    return Err(DAMAGED);
                }
                let mut alpha = None;
                for (name, body) in Chunks(body.get(16..).ok_or(DAMAGED)?) {
                    match name {
                        b"ALPH" => alpha = Some(body),
                        b"VP8 " | b"VP8L" => {
                            let part = one(name, body, alpha, w, h)?;
                            if (w, h) == (width, height) {
                                return Ok(part);
                            }
                            let mut pixels = vec![0; width * height];
                            for (row, line) in part.pixels.chunks_exact(w).enumerate() {
                                let to = (y + row) * width + x;
                                pixels[to..to + w].copy_from_slice(line);
                            }
                            return Ok(Picture { width, height, pixels });
                        }
                        _ => {}
                    }
                }
                return Err(DAMAGED);
            }
            _ => {}
        }
    }
    Err(DAMAGED)
}

fn one(name: &[u8], body: &[u8], alpha: Option<&[u8]>, width: usize, height: usize) -> Result<Picture> {
    if name == b"VP8L" {
        let (w, h, has_alpha) = lossless_size(body).ok_or(DAMAGED)?;
        if (w, h) != (width, height) {
            return Err(DAMAGED);
        }
        let mut pixels = lossless(&body[5..], w, h)?;
        if !has_alpha {
            pixels.iter_mut().for_each(|p| *p |= 0xFF00_0000);
        }
        return Ok(Picture { width, height, pixels });
    }
    if lossy_size(body) != Some((width, height)) {
        return Err(DAMAGED);
    }
    let mut pixels = Lossy::new(body)?.decode();
    if let Some(a) = alpha {
        add_alpha(a, width, height, &mut pixels)?;
    }
    Ok(Picture { width, height, pixels })
}

fn add_alpha(d: &[u8], w: usize, h: usize, pixels: &mut [u32]) -> Result<()> {
    let (&head, rest) = d.split_first().ok_or(DAMAGED)?;
    let mut plane: Vec<u8> = match head & 3 {
        0 => rest.get(..w * h).ok_or(DAMAGED)?.to_vec(),
        1 => lossless(rest, w, h)?.iter().map(|p| (p >> 8) as u8).collect(), // ความใสซ่อนอยู่ในช่องสีเขียว
        _ => return Err(DAMAGED),
    };
    // แต่ละจุดเก็บผลต่างจากเพื่อนบ้าน: 1 = ซ้าย, 2 = บน, 3 = ซ้าย + บน - เฉียง
    let filter = head >> 2 & 3;
    if filter != 0 {
        for i in 1..w * h {
            let (x, y) = (i % w, i / w);
            let guess = match filter {
                _ if y == 0 => plane[i - 1],
                _ if x == 0 => plane[i - w],
                1 => plane[i - 1],
                2 => plane[i - w],
                _ => (plane[i - 1] as i32 + plane[i - w] as i32 - plane[i - w - 1] as i32).clamp(0, 255) as u8,
            };
            plane[i] = plane[i].wrapping_add(guess);
        }
    }
    for (p, a) in pixels.iter_mut().zip(plane) {
        *p = *p & 0xFF_FFFF | (a as u32) << 24;
    }
    Ok(())
}

// ======================= VP8 (lossy) =======================

// อ่านบิตที่มีโอกาสเป็น 0 เท่ากับ prob/256
struct Bool<'a> {
    data: &'a [u8],
    value: u64, // บิตที่อ่านมารอ
    bits: i32,  // มีรออยู่กี่บิต เกินจาก 8 บิตที่กำลังเทียบ
    range: u32, // 128..=255
}

impl<'a> Bool<'a> {
    fn new(data: &'a [u8]) -> Self {
        Bool { data, value: 0, bits: -8, range: 255 }
    }

    #[inline]
    fn bit(&mut self, prob: u8) -> bool {
        if self.bits < 0 {
            // เติมทีละหลายไบต์ หมดแล้วเติมศูนย์
            while self.bits < 40 {
                let byte = match self.data.split_first() {
                    Some((&b, rest)) => {
                        self.data = rest;
                        b
                    }
                    None => 0,
                };
                self.value = self.value << 8 | byte as u64;
                self.bits += 8;
            }
        }
        let split = 1 + ((self.range - 1) * prob as u32 >> 8);
        let big = (split as u64) << self.bits;
        let one = self.value >= big;
        if one {
            self.range -= split;
            self.value -= big;
        } else {
            self.range = split;
        }
        let shift = self.range.leading_zeros() as i32 - 24; // ขยายให้กลับมา >= 128
        self.range <<= shift;
        self.bits -= shift;
        one
    }

    fn flag(&mut self) -> bool {
        self.bit(128)
    }

    fn number(&mut self, bits: u32) -> i32 {
        (0..bits).fold(0, |v, _| v << 1 | self.flag() as i32)
    }

    fn signed(&mut self, bits: u32) -> i32 {
        let v = self.number(bits);
        if self.flag() { -v } else { v }
    }

    // มีธงนำหน้า: 0 = ไม่ได้บอก
    fn maybe(&mut self, bits: u32) -> i32 {
        if self.flag() { self.signed(bits) } else { 0 }
    }
}

// วิธีเดา (เลขเดียวกันใช้ได้ทั้งช่องใหญ่และบล็อกเล็ก)
const P_DC: u8 = 0; // ค่าเฉลี่ยของขอบ
const P_TM: u8 = 1; // ซ้าย + บน - เฉียง
const P_V: u8 = 2; // ก๊อปลงมาจากบน
const P_H: u8 = 3; // ก๊อปมาจากซ้าย
const P_LD: u8 = 4; // ที่เหลือ = ลากเฉียงทิศต่าง ๆ
const P_RD: u8 = 5;
const P_VR: u8 = 6;
const P_VL: u8 = 7;
const P_HD: u8 = 8;
const P_HU: u8 = 9;

const ZIGZAG: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const BANDS: [usize; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];

type Probs = [[[u8; 11]; 3]; 8];

// อ่านความถี่ของบล็อก 4x4 หนึ่งบล็อก คืนตำแหน่งหลังตัวสุดท้าย
fn coefficients(r: &mut Bool, probs: &Probs, context: usize, factor: [i32; 2], first: usize, out: &mut [i32]) -> usize {
    let mut n = first;
    let mut p = &probs[BANDS[n]][context];
    while n < 16 {
        if !r.bit(p[0]) {
            return n; // ที่เหลือเป็นศูนย์หมด
        }
        while !r.bit(p[1]) {
            n += 1;
            if n == 16 {
                return 16;
            }
            p = &probs[BANDS[n]][0];
        }
        let next = &probs[BANDS[n + 1]];
        let v = if !r.bit(p[2]) {
            p = &next[1];
            1
        } else {
            let v = large(r, p);
            p = &next[2];
            v
        };
        // เก็บแค่ 16 บิตเหมือนตัวถอดต้นฉบับ (ไฟล์ที่แก้มั่ว ๆ ให้ค่าใหญ่กว่านั้นได้)
        out[ZIGZAG[n]] = (if r.flag() { -v } else { v } * factor[(n > 0) as usize]) as i16 as i32;
        n += 1;
    }
    16
}

fn large(r: &mut Bool, p: &[u8; 11]) -> i32 {
    if !r.bit(p[3]) {
        return if !r.bit(p[4]) { 2 } else { 3 + r.bit(p[5]) as i32 };
    }
    if !r.bit(p[6]) {
        return if !r.bit(p[7]) { 5 + r.bit(159) as i32 } else { 7 + 2 * r.bit(165) as i32 + r.bit(145) as i32 };
    }
    const MORE: [&[u8]; 4] = [&[173, 148, 140], &[176, 155, 140, 135], &[180, 157, 141, 134, 130], &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129]];
    let high = r.bit(p[8]) as usize;
    let kind = 2 * high + r.bit(p[9 + high]) as usize;
    MORE[kind].iter().fold(0, |v, &q| v * 2 + r.bit(q) as i32) + 3 + (8 << kind)
}

// ความถี่ → ส่วนที่เดาผิด แล้วบวกลงบนที่เดาไว้
fn add_block(c: &[i32], plane: &mut [u8], at: usize, stride: usize) {
    let m1 = |a: i32| (a.wrapping_mul(20091) >> 16) + a;
    let m2 = |a: i32| a.wrapping_mul(35468) >> 16;
    let mut t = [0i32; 16];
    for i in 0..4 {
        let (a, b) = (c[i] + c[8 + i], c[i] - c[8 + i]);
        let (e, d) = (m2(c[4 + i]) - m1(c[12 + i]), m1(c[4 + i]) + m2(c[12 + i]));
        t[i * 4..i * 4 + 4].copy_from_slice(&[a + d, b + e, b - e, a - d]);
    }
    for y in 0..4 {
        let dc = t[y] + 4;
        let (a, b) = (dc + t[8 + y], dc - t[8 + y]);
        let (e, d) = (m2(t[4 + y]) - m1(t[12 + y]), m1(t[4 + y]) + m2(t[12 + y]));
        let row = &mut plane[at + y * stride..at + y * stride + 4];
        for (p, v) in row.iter_mut().zip([a + d, b + e, b - e, a - d]) {
            *p = (*p as i32 + (v >> 3)).clamp(0, 255) as u8;
        }
    }
}

// ค่าเฉลี่ยของ 16 บล็อกแปลงรวมกันอีกชั้น (Walsh-Hadamard)
fn spread(c: &[i32; 16], out: &mut [i32]) {
    let mut t = [0i32; 16];
    for i in 0..4 {
        let (a0, a1) = (c[i] + c[12 + i], c[4 + i] + c[8 + i]);
        let (a2, a3) = (c[4 + i] - c[8 + i], c[i] - c[12 + i]);
        (t[i], t[4 + i], t[8 + i], t[12 + i]) = (a0 + a1, a3 + a2, a0 - a1, a3 - a2);
    }
    for i in 0..4 {
        let r = &t[i * 4..i * 4 + 4];
        let dc = r[0] + 3;
        let (a0, a1, a2, a3) = (dc + r[3], r[1] + r[2], r[1] - r[2], dc - r[3]);
        for (k, v) in [a0 + a1, a3 + a2, a0 - a1, a3 - a2].into_iter().enumerate() {
            out[(i * 4 + k) * 16] = (v >> 3) as i16 as i32;
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Segment {
    y1: [i32; 2], // ตัวคูณ (ค่าเฉลี่ย, รายละเอียด)
    y2: [i32; 2],
    uv: [i32; 2],
    level: i32,
}

#[derive(Clone, Copy, Default)]
struct Smooth {
    limit: i32, // 0 = ไม่เกลี่ย
    inside: i32,
    sharp: i32,
    all: bool, // เกลี่ยรอยต่อข้างในช่องด้วย
}

// ผืนสีหนึ่งผืน มีขอบสมมติ 1 จุดด้านบนและซ้าย (การเดาใช้) และขวาอีก 4 จุด
struct Plane {
    data: Vec<u8>,
    stride: usize,
}

impl Plane {
    fn new(w: usize, h: usize) -> Plane {
        let stride = w + 5;
        let mut data = vec![0; stride * (h + 1)];
        data[..stride].fill(127);
        for y in 1..=h {
            data[y * stride] = 129;
        }
        Plane { data, stride }
    }

    fn at(&self, x: usize, y: usize) -> usize {
        (y + 1) * self.stride + x + 1
    }

    fn row(&self, y: usize) -> &[u8] {
        &self.data[self.at(0, y)..]
    }

    // เดาทั้งช่อง size x size
    fn guess(&mut self, mode: u8, x: usize, y: usize, size: usize) {
        let (at, stride) = (self.at(x, y), self.stride);
        let d = &mut self.data;
        match mode {
            P_DC => {
                let (mut sum, mut count) = (0, 0);
                if y > 0 {
                    sum += (0..size).map(|i| d[at - stride + i] as usize).sum::<usize>();
                    count += size;
                }
                if x > 0 {
                    sum += (0..size).map(|i| d[at + i * stride - 1] as usize).sum::<usize>();
                    count += size;
                }
                let v = if count == 0 { 128 } else { (sum + count / 2) / count } as u8;
                for row in 0..size {
                    d[at + row * stride..][..size].fill(v);
                }
            }
            P_V => {
                for row in 0..size {
                    d.copy_within(at - stride..at - stride + size, at + row * stride);
                }
            }
            P_H => {
                for row in 0..size {
                    let v = d[at + row * stride - 1];
                    d[at + row * stride..][..size].fill(v);
                }
            }
            _ => true_motion(d, at, stride, size),
        }
    }

    // เดาบล็อก 4x4; right = สี่จุดบนขวา
    fn guess_small(&mut self, mode: u8, at: usize, right: [u8; 4]) {
        let s = self.stride;
        let d = &mut self.data;
        // ขอบเรียงต่อกันเป็นเส้นเดียว: ซ้ายล่าง → ซ้ายบน → เฉียง → บน → บนขวา
        let mut e = [0i32; 13];
        for i in 0..4 {
            e[i] = d[at + (3 - i) * s - 1] as i32;
            e[5 + i] = d[at - s + i] as i32;
            e[9 + i] = right[i] as i32;
        }
        e[4] = d[at - s - 1] as i32;
        let two = |a: usize| (e[a] + e[a + 1] + 1 >> 1) as u8; // เฉลี่ยสองจุดที่ติดกันบนเส้น
        let three = |a: usize| (e[a] + 2 * e[a + 1] + e[a + 2] + 2 >> 2) as u8;
        let last = |a: usize, b: usize| (e[a] + 3 * e[b] + 2 >> 2) as u8; // สุดเส้นแล้ว ใช้ตัวสุดท้ายซ้ำ
        let mut b = [[0u8; 4]; 4]; // [แถว][คอลัมน์]
        match mode {
            P_DC => b = [[((e[0] + e[1] + e[2] + e[3] + e[5] + e[6] + e[7] + e[8] + 4) >> 3) as u8; 4]; 4],
            P_TM => return true_motion(d, at, s, 4),
            P_V => b = [[three(4), three(5), three(6), three(7)]; 4],
            P_H => b = [[three(2); 4], [three(1); 4], [three(0); 4], [last(1, 0); 4]],
            P_LD => {
                for y in 0..4 {
                    for x in 0..4 {
                        b[y][x] = if x + y == 6 { last(11, 12) } else { three(5 + x + y) };
                    }
                }
            }
            P_RD => {
                for y in 0..4 {
                    for x in 0..4 {
                        b[y][x] = three(3 + x - y);
                    }
                }
            }
            P_VR => {
                b[0] = [two(4), two(5), two(6), two(7)];
                b[1] = [three(3), three(4), three(5), three(6)];
                b[2] = [three(2), b[0][0], b[0][1], b[0][2]];
                b[3] = [three(1), b[1][0], b[1][1], b[1][2]];
            }
            P_VL => {
                b[0] = [two(5), two(6), two(7), two(8)];
                b[1] = [three(5), three(6), three(7), three(8)];
                b[2] = [b[0][1], b[0][2], b[0][3], three(9)];
                b[3] = [b[1][1], b[1][2], b[1][3], three(10)];
            }
            P_HD => {
                b[0] = [two(3), three(3), three(4), three(5)];
                b[1] = [two(2), three(2), b[0][0], b[0][1]];
                b[2] = [two(1), three(1), b[1][0], b[1][1]];
                b[3] = [two(0), three(0), b[2][0], b[2][1]];
            }
            _ => {
                let l = e[0] as u8;
                b[0] = [two(2), three(1), two(1), three(0)];
                b[1] = [two(1), three(0), two(0), last(1, 0)];
                b[2] = [two(0), last(1, 0), l, l];
                b[3] = [l; 4];
            }
        }
        for (y, row) in b.iter().enumerate() {
            d[at + y * s..][..4].copy_from_slice(row);
        }
    }
}

fn true_motion(d: &mut [u8], at: usize, stride: usize, size: usize) {
    let corner = d[at - stride - 1] as i32;
    for y in 0..size {
        let left = d[at + y * stride - 1] as i32 - corner;
        for x in 0..size {
            d[at + y * stride + x] = (left + d[at - stride + x] as i32).clamp(0, 255) as u8;
        }
    }
}

struct Lossy<'a> {
    head: Bool<'a>,
    parts: Vec<Bool<'a>>, // เนื้อแบ่งเป็น 1-8 สาย แถวละสายวนไป
    width: usize,
    height: usize,
    probs: [Probs; 4],
    segments: [Segment; 4],
    segment_probs: Option<[u8; 3]>,
    skip_prob: Option<u8>,
    simple: bool,
    level: i32,
    sharpness: i32,
    small_delta: i32, // ปรับความแรงของช่องที่เดาเป็นบล็อกเล็ก
    planes: [Plane; 3],
}

impl<'a> Lossy<'a> {
    fn new(d: &'a [u8]) -> Result<Lossy<'a>> {
        let (width, height) = lossy_size(d).ok_or(DAMAGED)?;
        if width == 0 || height == 0 {
            return Err(DAMAGED);
        }
        let first = le24(d, 0).ok_or(DAMAGED)? >> 5;
        let rest = &d[10..];
        if first > rest.len() {
            return Err(DAMAGED);
        }
        let (head, tail) = rest.split_at(first);
        let mut r = Bool::new(head);
        r.number(2); // ชนิดสี + ต้องตัดค่าไหม: มีแบบเดียวที่ใช้กัน

        // รูปแบ่งเป็นกลุ่มได้ 4 กลุ่ม แต่ละกลุ่มละเอียดไม่เท่ากัน
        let (mut absolute, mut quant, mut levels, mut segment_probs) = (false, [0; 4], [0; 4], None);
        let segmented = r.flag();
        if segmented {
            let map = r.flag();
            if r.flag() {
                absolute = r.flag();
                quant = core::array::from_fn(|_| r.maybe(7));
                levels = core::array::from_fn(|_| r.maybe(6));
            }
            if map {
                segment_probs = Some(core::array::from_fn(|_| if r.flag() { r.number(8) as u8 } else { 255 }));
            }
        }
        let simple = r.flag();
        let level = r.number(6);
        let sharpness = r.number(3);
        let (mut key_delta, mut small_delta) = (0, 0);
        if r.flag() && r.flag() {
            let deltas: [i32; 8] = core::array::from_fn(|_| r.maybe(6));
            (key_delta, small_delta) = (deltas[0], deltas[4]);
        }

        let count = 1 << r.number(2);
        let sizes = 3 * (count - 1);
        let mut body = tail.get(sizes..).ok_or(DAMAGED)?;
        let mut parts = Vec::with_capacity(count);
        for i in 0..count {
            let size = if i + 1 < count { le24(tail, i * 3).ok_or(DAMAGED)?.min(body.len()) } else { body.len() };
            let (part, rest) = body.split_at(size);
            parts.push(Bool::new(part));
            body = rest;
        }

        let base = r.number(7);
        let [y1dc, y2dc, y2ac, uvdc, uvac]: [i32; 5] = core::array::from_fn(|_| r.maybe(4));
        let segments = core::array::from_fn(|i| {
            let q = if !segmented { base } else if absolute { quant[i] } else { base + quant[i] };
            let dc = |delta: i32, most: i32| DC[(q + delta).clamp(0, most) as usize] as i32;
            let ac = |delta: i32| AC[(q + delta).clamp(0, 127) as usize] as i32;
            let l = if !segmented { level } else if absolute { levels[i] } else { level + levels[i] };
            Segment { y1: [dc(y1dc, 127), ac(0)], y2: [dc(y2dc, 127) * 2, (ac(y2ac) * 155 / 100).max(8)], uv: [dc(uvdc, 117), ac(uvac)], level: l + key_delta }
        });
        r.flag(); // เก็บตารางไว้ใช้กับเฟรมถัดไปไหม: ไม่มีเฟรมถัดไป
        let mut probs = COEFFICIENTS;
        for (kind, changes) in probs.iter_mut().zip(&UPDATE) {
            for (p, &change) in kind.as_flattened_mut().as_flattened_mut().iter_mut().zip(changes.as_flattened().as_flattened()) {
                if r.bit(change) {
                    *p = r.number(8) as u8;
                }
            }
        }
        let skip_prob = if r.flag() { Some(r.number(8) as u8) } else { None };
        let (mw, mh) = (width.div_ceil(16), height.div_ceil(16));
        let planes = [Plane::new(mw * 16, mh * 16), Plane::new(mw * 8, mh * 8), Plane::new(mw * 8, mh * 8)];
        Ok(Lossy { head: r, parts, width, height, probs, segments, segment_probs, skip_prob, simple, level, sharpness, small_delta, planes })
    }

    fn decode(mut self) -> Vec<u32> {
        let (mw, mh) = (self.width.div_ceil(16), self.height.div_ceil(16));
        let mut smooth = vec![Smooth::default(); mw * mh];
        let mut top_modes = vec![[P_DC; 4]; mw]; // วิธีเดาของบล็อกแถวล่างสุดของช่องข้างบน
        let mut top_some = vec![[false; 9]; mw]; // บล็อกข้างบนมีตัวเลขไหม: Y 4, U 2, V 2, Y2
        for my in 0..mh {
            let mut left_modes = [P_DC; 4];
            let mut left_some = [false; 9];
            for mx in 0..mw {
                smooth[my * mw + mx] = self.block(mx, my, mw, &mut top_modes[mx], &mut left_modes, &mut top_some[mx], &mut left_some);
            }
        }
        // การเดาใช้พิกเซลที่ยังไม่เกลี่ย จึงเกลี่ยหลังถอดครบทั้งรูป
        if self.level > 0 {
            for my in 0..mh {
                for mx in 0..mw {
                    self.smooth(mx, my, smooth[my * mw + mx]);
                }
            }
        }
        self.colors()
    }

    fn block(&mut self, mx: usize, my: usize, mw: usize, top_modes: &mut [u8; 4], left_modes: &mut [u8; 4], top: &mut [bool; 9], left: &mut [bool; 9]) -> Smooth {
        // หัวของช่อง: กลุ่ม, มีตัวเลขไหม, เดายังไง
        let r = &mut self.head;
        let segment = match self.segment_probs {
            Some(p) => if !r.bit(p[0]) { r.bit(p[1]) as usize } else { 2 + r.bit(p[2]) as usize },
            None => 0,
        };
        let skip = self.skip_prob.is_some_and(|p| r.bit(p));
        let mut small = [[P_DC; 4]; 4];
        let whole = if !r.bit(145) {
            None
        } else if r.bit(156) {
            Some(if r.bit(128) { P_TM } else { P_H })
        } else {
            Some(if r.bit(163) { P_V } else { P_DC })
        };
        if let Some(mode) = whole {
            *top_modes = [mode; 4];
            *left_modes = [mode; 4];
        } else {
            for y in 0..4 {
                for x in 0..4 {
                    let mode = small_mode(r, &BLOCK_MODES[top_modes[x] as usize][left_modes[y] as usize]);
                    (top_modes[x], left_modes[y], small[y][x]) = (mode, mode, mode);
                }
            }
        }
        let color = if !r.bit(142) { P_DC } else if !r.bit(114) { P_V } else if r.bit(183) { P_TM } else { P_H };

        // ตัวเลขความถี่: 16 บล็อกของ Y, 4 ของ U, 4 ของ V
        let mut c = [0i32; 24 * 16];
        let mut filled = [false; 24];
        let q = self.segments[segment];
        if skip {
            top[..8].fill(false);
            left[..8].fill(false);
            if whole.is_some() {
                (top[8], left[8]) = (false, false);
            }
        } else {
            let count = self.parts.len();
            let r = &mut self.parts[my % count];
            let (kind, first) = if whole.is_some() {
                let mut dc = [0i32; 16];
                let some = coefficients(r, &self.probs[1], top[8] as usize + left[8] as usize, q.y2, 0, &mut dc) > 0;
                (top[8], left[8]) = (some, some);
                spread(&dc, &mut c);
                (0, 1)
            } else {
                (3, 0)
            };
            for i in 0..24 {
                // (ช่องจำของข้างบน/ข้างซ้าย, ตารางโอกาส, ตัวคูณ)
                let (t, l, kind, factor, first) = if i < 16 { (i % 4, i / 4, kind, q.y1, first) } else { let k = i - 16; (4 + k / 4 * 2 + k % 2, 4 + k / 4 * 2 + k / 2 % 2, 2, q.uv, 0) };
                let block = &mut c[i * 16..i * 16 + 16];
                let n = coefficients(r, &self.probs[kind], top[t] as usize + left[l] as usize, factor, first, block);
                (top[t], left[l]) = (n > first, n > first);
                filled[i] = n > 1 || block[0] != 0;
            }
        }

        // เดา แล้วบวกส่วนที่เดาผิด
        let y_plane = &mut self.planes[0];
        let (x0, y0) = (mx * 16, my * 16);
        if let Some(mode) = whole {
            y_plane.guess(mode, x0, y0, 16);
            for i in 0..16 {
                if filled[i] {
                    let at = y_plane.at(x0 + i % 4 * 4, y0 + i / 4 * 4);
                    add_block(&c[i * 16..], &mut y_plane.data, at, y_plane.stride);
                }
            }
        } else {
            // สี่จุดบนขวาของช่อง: ใช้กับบล็อกคอลัมน์ขวาทุกแถว (ช่องทางขวาข้างล่างยังไม่ได้ถอด)
            let above = y_plane.at(x0, y0) - y_plane.stride;
            let corner: [u8; 4] = if my > 0 && mx + 1 == mw { [y_plane.data[above + 15]; 4] } else { core::array::from_fn(|i| y_plane.data[above + 16 + i]) };
            for i in 0..16 {
                let (bx, by) = (i % 4, i / 4);
                let at = y_plane.at(x0 + bx * 4, y0 + by * 4);
                let right = if bx == 3 { corner } else { core::array::from_fn(|k| y_plane.data[at - y_plane.stride + 4 + k]) };
                y_plane.guess_small(small[by][bx], at, right);
                if filled[i] {
                    add_block(&c[i * 16..], &mut y_plane.data, at, y_plane.stride);
                }
            }
        }
        for k in 0..2 {
            let plane = &mut self.planes[1 + k];
            plane.guess(color, mx * 8, my * 8, 8);
            for i in 0..4 {
                let n = 16 + k * 4 + i;
                if filled[n] {
                    let at = plane.at(mx * 8 + i % 2 * 4, my * 8 + i / 2 * 4);
                    add_block(&c[n * 16..], &mut plane.data, at, plane.stride);
                }
            }
        }

        // ความแรงของการเกลี่ยรอยต่อ
        let level = (q.level + if whole.is_none() { self.small_delta } else { 0 }).clamp(0, 63);
        if level == 0 {
            return Smooth::default();
        }
        let mut inside = level;
        if self.sharpness > 0 {
            inside = (inside >> if self.sharpness > 4 { 2 } else { 1 }).min(9 - self.sharpness);
        }
        let inside = inside.max(1);
        Smooth { limit: 2 * level + inside, inside, sharp: (level >= 40) as i32 + (level >= 15) as i32, all: whole.is_none() || filled.contains(&true) }
    }

    fn smooth(&mut self, mx: usize, my: usize, f: Smooth) {
        if f.limit == 0 {
            return;
        }
        let count = if self.simple { 1 } else { 3 };
        for (k, plane) in self.planes[..count].iter_mut().enumerate() {
            let size = if k == 0 { 16 } else { 8 };
            let (at, stride) = (plane.at(mx * size, my * size), plane.stride);
            let d = &mut plane.data;
            // (ข้ามรอยต่อ, เดินตามรอยต่อ): รอยตั้งก่อนแล้วรอยนอน
            for (across, along, outer) in [(1, stride, mx > 0), (stride, 1, my > 0)] {
                if outer {
                    for i in 0..size {
                        edge(d, at + i * along, across, f.limit + 4, &f, self.simple, true);
                    }
                }
                if f.all {
                    for line in (4..size).step_by(4) {
                        for i in 0..size {
                            edge(d, at + line * across + i * along, across, f.limit, &f, self.simple, false);
                        }
                    }
                }
            }
        }
    }

    // YUV → RGB; สีเก็บไว้ครึ่งความละเอียด จึงไล่ระหว่างจุดสีที่ใกล้สุด 4 จุด (9:3:3:1)
    fn colors(&self) -> Vec<u32> {
        let (w, h) = (self.width, self.height);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let mut out = vec![0u32; w * h];
        for (y, line) in out.chunks_exact_mut(w).enumerate() {
            let near = y / 2;
            let far = if y % 2 == 1 { (near + 1).min(ch - 1) } else { near.saturating_sub(1) };
            let bright = self.planes[0].row(y);
            let [un, uf] = [near, far].map(|r| self.planes[1].row(r));
            let [vn, vf] = [near, far].map(|r| self.planes[2].row(r));
            // คู่ (u, v) อยู่ในเลขเดียว ครึ่งละ 16 บิต คำนวณพร้อมกัน
            let pair = |u: &[u8], v: &[u8], x: usize| u[x] as u32 | (v[x] as u32) << 16;
            let edge = |x: usize| (3 * pair(un, vn, x) + pair(uf, vf, x) + 0x0002_0002) >> 2 & 0x00FF_00FF;
            line[0] = rgb(bright[0], edge(0));
            let (mut a, mut c) = (pair(un, vn, 0), pair(uf, vf, 0));
            for x in 1..cw {
                let (b, d) = (pair(un, vn, x), pair(uf, vf, x));
                let sum = a + b + c + d + 0x0008_0008;
                let one = (sum + 2 * (b + c)) >> 3 & 0x1FFF_1FFF;
                let two = (sum + 2 * (a + d)) >> 3 & 0x1FFF_1FFF;
                line[2 * x - 1] = rgb(bright[2 * x - 1], (one + a) >> 1 & 0x00FF_00FF);
                if 2 * x < w {
                    line[2 * x] = rgb(bright[2 * x], (two + b) >> 1 & 0x00FF_00FF);
                }
                (a, c) = (b, d);
            }
            if w % 2 == 0 {
                line[w - 1] = rgb(bright[w - 1], edge(cw - 1));
            }
        }
        out
    }
}

fn small_mode(r: &mut Bool, p: &[u8; 9]) -> u8 {
    if !r.bit(p[0]) {
        return P_DC;
    }
    if !r.bit(p[1]) {
        return P_TM;
    }
    if !r.bit(p[2]) {
        return P_V;
    }
    if !r.bit(p[3]) {
        return if !r.bit(p[4]) { P_H } else if !r.bit(p[5]) { P_RD } else { P_VR };
    }
    if !r.bit(p[6]) {
        P_LD
    } else if !r.bit(p[7]) {
        P_VL
    } else if !r.bit(p[8]) {
        P_HD
    } else {
        P_HU
    }
}

// เกลี่ยหนึ่งจุดของรอยต่อ: at = จุดแรกหลังรอย, s = ระยะไปจุดถัดไปข้ามรอย
#[inline]
fn edge(d: &mut [u8], at: usize, s: usize, limit: i32, f: &Smooth, simple: bool, outer: bool) {
    let v = |i: isize| d[(at as isize + i * s as isize) as usize] as i32;
    let (p1, p0, q0, q1) = (v(-2), v(-1), v(0), v(1));
    if 4 * (p0 - q0).abs() + (p1 - q1).abs() > 2 * limit + 1 {
        return; // ต่างกันมาก = เป็นขอบจริงในภาพ ไม่ใช่รอยต่อ
    }
    let small = |x: i32| x.clamp(-128, 127);
    let clip = |x: i32| x.clamp(0, 255) as u8;
    let rough = if simple {
        true
    } else {
        let (p3, p2, q2, q3) = (v(-4), v(-3), v(2), v(3));
        let i = f.inside;
        if (p3 - p2).abs() > i || (p2 - p1).abs() > i || (p1 - p0).abs() > i || (q3 - q2).abs() > i || (q2 - q1).abs() > i || (q1 - q0).abs() > i {
            return;
        }
        (p1 - p0).abs() > f.sharp || (q1 - q0).abs() > f.sharp
    };
    if rough {
        let a = 3 * (q0 - p0) + small(p1 - q1);
        d[at] = clip(q0 - (small(a + 4) >> 3));
        d[at - s] = clip(p0 + (small(a + 3) >> 3));
    } else if outer {
        let (p2, q2) = (v(-3), v(2));
        let a = small(3 * (q0 - p0) + small(p1 - q1));
        let (a1, a2, a3) = (27 * a + 63 >> 7, 18 * a + 63 >> 7, 9 * a + 63 >> 7);
        d[at - 3 * s] = clip(p2 + a3);
        d[at - 2 * s] = clip(p1 + a2);
        d[at - s] = clip(p0 + a1);
        d[at] = clip(q0 - a1);
        d[at + s] = clip(q1 - a2);
        d[at + 2 * s] = clip(q2 - a3);
    } else {
        let a = 3 * (q0 - p0);
        let (a1, a2) = (small(a + 4) >> 3, small(a + 3) >> 3);
        let a3 = a1 + 1 >> 1;
        d[at - 2 * s] = clip(p1 + a3);
        d[at - s] = clip(p0 + a2);
        d[at] = clip(q0 - a1);
        d[at + s] = clip(q1 - a3);
    }
}

#[inline]
fn rgb(y: u8, uv: u32) -> u32 {
    let (y, u, v) = ((y as i32 * 19077) >> 8, (uv & 0xFF) as i32, (uv >> 16) as i32);
    let clip = |x: i32| (x >> 6).clamp(0, 255) as u32;
    let r = clip(y + (v * 26149 >> 8) - 14234);
    let g = clip(y - (u * 6419 >> 8) - (v * 13320 >> 8) + 8708);
    let b = clip(y + (u * 33050 >> 8) - 17685);
    0xFF00_0000 | r << 16 | g << 8 | b
}

// ======================= VP8L (lossless) =======================

// บิตเรียงจากต่ำไปสูง หมดแล้วได้ศูนย์ (over = อ่านเลยมากี่ไบต์)
struct Bits<'a> {
    data: &'a [u8],
    value: u64,
    count: u32,
    over: u32,
}

impl Bits<'_> {
    #[inline]
    fn fill(&mut self) {
        while self.count <= 56 {
            match self.data.split_first() {
                Some((&b, rest)) => {
                    self.value |= (b as u64) << self.count;
                    self.data = rest;
                }
                None => self.over += 1,
            }
            self.count += 8;
        }
    }

    fn skip(&mut self, n: u32) {
        self.value >>= n;
        self.count -= n;
    }

    #[inline]
    fn read(&mut self, n: u32) -> usize {
        if self.count < n {
            self.fill();
        }
        let v = self.value & ((1 << n) - 1);
        self.skip(n);
        v as usize
    }

    // ใช้บิตที่ไม่มีจริงไปแล้วไหม
    fn ended(&self) -> bool {
        self.over * 8 > self.count
    }
}

// ตาราง Huffman: รหัสสั้น (≤ 8 บิต) เปิดตารางได้ทันที รหัสยาวไล่ทีละบิต
struct Code {
    fast: [u16; 256], // สัญลักษณ์ << 4 | ความยาว; 0 = รหัสยาว
    counts: [u16; 16],
    symbols: Vec<u16>,
    only: Option<u16>, // มีตัวเดียว = ไม่กินบิตเลย
}

impl Code {
    fn new(lengths: &[u8]) -> Result<Code> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        let used: usize = counts.iter().map(|&c| c as usize).sum();
        let mut code = Code { fast: [0; 256], counts, symbols: vec![0; used], only: None };
        if used == 1 {
            code.only = lengths.iter().position(|&l| l != 0).map(|s| s as u16);
            return Ok(code);
        }
        // รหัสต้องใช้พื้นที่ครบพอดี ไม่ขาดไม่เกิน
        let space: usize = (1..16).map(|l| (counts[l] as usize) << (15 - l)).sum();
        if space != 1 << 15 {
            return Err(DAMAGED);
        }
        let (mut place, mut next, mut start, mut first) = ([0usize; 16], [0usize; 16], 0, 0);
        for l in 1..16 {
            first = (first + counts[l - 1] as usize) << 1;
            (place[l], next[l]) = (start, first);
            start += counts[l] as usize;
        }
        for (symbol, &l) in lengths.iter().enumerate().filter(|(_, &l)| l != 0) {
            let l = l as usize;
            code.symbols[place[l]] = symbol as u16;
            place[l] += 1;
            if l <= 8 {
                let bits = (next[l] as u16).reverse_bits() as usize >> (16 - l);
                for i in (bits..256).step_by(1 << l) {
                    code.fast[i] = (symbol as u16) << 4 | l as u16;
                }
            }
            next[l] += 1;
        }
        Ok(code)
    }

    #[inline]
    fn read(&self, b: &mut Bits) -> usize {
        if let Some(s) = self.only {
            return s as usize;
        }
        if b.count < 16 {
            b.fill();
        }
        let e = self.fast[b.value as usize & 255];
        if e != 0 {
            b.skip(e as u32 & 15);
            return (e >> 4) as usize;
        }
        let (mut code, mut first, mut index) = (0usize, 0usize, 0usize);
        for l in 1..16 {
            code |= b.read(1);
            let count = self.counts[l] as usize;
            if code < first + count {
                return self.symbols[index + code - first] as usize;
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        0 // ไม่ถึงตรงนี้: ตารางครบพอดีเสมอ
    }

    fn load(b: &mut Bits, size: usize) -> Result<Code> {
        let mut lengths = vec![0u8; size];
        if b.read(1) == 1 {
            // แบบสั้น: บอกสัญลักษณ์ตรง ๆ หนึ่งหรือสองตัว
            let two = b.read(1) == 1;
            let wide = if b.read(1) == 1 { 8 } else { 1 };
            let first = b.read(wide);
            *lengths.get_mut(first).ok_or(DAMAGED)? = 1;
            if two {
                *lengths.get_mut(b.read(8)).ok_or(DAMAGED)? = 1;
            }
            return Code::new(&lengths);
        }
        const ORDER: [usize; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let mut small = [0u8; 19];
        let count = b.read(4) + 4;
        for &i in &ORDER[..count] {
            small[i] = b.read(3) as u8;
        }
        let code = Code::new(&small)?;
        let mut left = if b.read(1) == 1 {
            let bits = 2 + 2 * b.read(3) as u32;
            2 + b.read(bits)
        } else {
            size
        };
        let (mut at, mut before) = (0, 8u8);
        while at < size && left > 0 {
            left -= 1;
            let s = code.read(b);
            if s < 16 {
                lengths[at] = s as u8;
                at += 1;
                if s != 0 {
                    before = s as u8;
                }
                continue;
            }
            let (value, times) = match s {
                16 => (before, 3 + b.read(2)),
                17 => (0, 3 + b.read(3)),
                _ => (0, 11 + b.read(7)),
            };
            lengths.get_mut(at..at + times).ok_or(DAMAGED)?.fill(value);
            at += times;
        }
        if b.ended() {
            return Err(DAMAGED);
        }
        Code::new(&lengths)
    }
}

enum Transform {
    Predict(u32, Vec<u32>),
    Cross(u32, Vec<u32>),
    Green,
    Palette(u32, Vec<u32>, usize), // (หนึ่งพิกเซลเก็บ 2^n ดัชนี, สี, ความกว้างก่อนรวม)
}

fn lossless(data: &[u8], w: usize, h: usize) -> Result<Vec<u32>> {
    let mut b = Bits { data, value: 0, count: 0, over: 0 };
    let mut width = w;
    let mut transforms: Vec<Transform> = Vec::new();
    let mut seen = 0;
    while b.read(1) == 1 {
        let kind = b.read(2);
        if seen >> kind & 1 == 1 {
            return Err(DAMAGED); // อย่างละครั้งเดียว
        }
        seen |= 1 << kind;
        transforms.push(match kind {
            0 | 1 => {
                let bits = b.read(3) as u32 + 2;
                let map = entropy_image(&mut b, blocks(width, bits), blocks(h, bits), false)?;
                if kind == 0 { Transform::Predict(bits, map) } else { Transform::Cross(bits, map) }
            }
            2 => Transform::Green,
            _ => {
                let count = b.read(8) + 1;
                let mut colors = entropy_image(&mut b, count, 1, false)?;
                for i in 1..count {
                    colors[i] = add(colors[i], colors[i - 1]);
                }
                let bits = match count {
                    0..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                let full = width;
                width = blocks(width, bits);
                Transform::Palette(bits, colors, full)
            }
        });
    }
    let mut p = entropy_image(&mut b, width, h, true)?;
    for t in transforms.iter().rev() {
        match t {
            Transform::Predict(bits, map) => predict(&mut p, width, *bits, map),
            Transform::Cross(bits, map) => {
                let across = blocks(width, *bits);
                for (i, p) in p.iter_mut().enumerate() {
                    let m = map[(i / width >> bits) * across + (i % width >> bits)];
                    let delta = |a: u32, c: u32| (a as u8 as i8 as i32 * c as u8 as i8 as i32 >> 5) as u32;
                    let green = *p >> 8;
                    let red = (*p >> 16).wrapping_add(delta(m, green)) & 255;
                    let blue = p.wrapping_add(delta(m >> 8, green)).wrapping_add(delta(m >> 16, red)) & 255;
                    *p = *p & 0xFF00_FF00 | red << 16 | blue;
                }
            }
            Transform::Green => p.iter_mut().for_each(|p| {
                let g = *p >> 8 & 255;
                *p = *p & 0xFF00_FF00 | (*p & 0x00FF_00FF) + (g << 16 | g) & 0x00FF_00FF;
            }),
            Transform::Palette(bits, colors, full) => {
                let color = |i: u32| colors.get(i as usize).copied().unwrap_or(0);
                if *bits == 0 {
                    p.iter_mut().for_each(|p| *p = color(*p >> 8 & 255));
                } else {
                    let (each, mask) = (8 >> bits, (1u32 << (8 >> bits)) - 1);
                    let mut out = Vec::with_capacity(full * h);
                    for row in p.chunks_exact(width) {
                        out.extend((0..*full).map(|x| color((row[x >> bits] >> 8 & 255) >> ((x & (1 << bits) - 1) * each) & mask)));
                    }
                    p = out;
                }
                width = *full;
            }
        }
    }
    Ok(p)
}

fn blocks(size: usize, bits: u32) -> usize {
    size.div_ceil(1 << bits)
}

// ข้อมูลหนึ่งผืน: สีของรูปจริง หรือตารางประกอบ (ซึ่งเก็บเป็นรูปเล็ก ๆ เหมือนกัน)
fn entropy_image(b: &mut Bits, w: usize, h: usize, main: bool) -> Result<Vec<u32>> {
    let cache_bits = if b.read(1) == 1 {
        let n = b.read(4) as u32;
        if !(1..=11).contains(&n) {
            return Err(DAMAGED);
        }
        n
    } else {
        0
    };
    // รูปใหญ่ใช้ตาราง Huffman หลายชุด ชุดไหนใช้กับช่วงไหนดูจากแผนที่
    let (mut map, mut map_bits, mut groups) = (Vec::new(), 0, 1);
    if main && b.read(1) == 1 {
        map_bits = b.read(3) as u32 + 2;
        map = entropy_image(b, blocks(w, map_bits), blocks(h, map_bits), false)?;
        map.iter_mut().for_each(|p| *p = *p >> 8 & 0xFFFF);
        groups = *map.iter().max().ok_or(DAMAGED)? as usize + 1;
    }
    if groups > 16384 {
        return Err("the WebP picture is too complicated"); // ชุดละราว 4 KB
    }
    let cache_size = if cache_bits > 0 { 1 << cache_bits } else { 0 };
    let mut codes: Vec<[Code; 5]> = Vec::new();
    for _ in 0..groups {
        codes.push([Code::load(b, 280 + cache_size)?, Code::load(b, 256)?, Code::load(b, 256)?, Code::load(b, 256)?, Code::load(b, 40)?]);
    }

    let total = w * h;
    let map_width = blocks(w, map_bits);
    let mut out = vec![0u32; total];
    let mut cache = vec![0u32; cache_size];
    let slot = |p: u32| (0x1E35_A7BDu32.wrapping_mul(p) >> (32 - cache_bits)) as usize;
    let mut at = 0;
    let mut group = &codes[map.first().copied().unwrap_or(0) as usize];
    let mask = (1 << map_bits) - 1;
    while at < total {
        if !map.is_empty() && at % w & mask == 0 {
            group = &codes[map[(at / w >> map_bits) * map_width + (at % w >> map_bits)] as usize];
        }
        let s = group[0].read(b);
        if s < 256 {
            let (r, blue, a) = (group[1].read(b), group[2].read(b), group[3].read(b));
            let p = (a << 24 | r << 16 | s << 8 | blue) as u32;
            out[at] = p;
            if cache_bits > 0 {
                cache[slot(p)] = p;
            }
            at += 1;
        } else if s < 280 {
            // ก๊อปของเดิม: ยาวเท่าไร จากไกลแค่ไหน
            let length = prefixed(b, s - 256);
            let code = group[4].read(b);
            let far = prefixed(b, code);
            let distance = if far > 120 {
                far - 120
            } else {
                let [x, y] = NEAR[far - 1];
                (x as isize + y as isize * w as isize).max(1) as usize
            };
            if distance > at || length > total - at {
                return Err(DAMAGED);
            }
            for i in at..at + length {
                let p = out[i - distance];
                out[i] = p;
                if cache_bits > 0 {
                    cache[slot(p)] = p;
                }
            }
            at += length;
            if !map.is_empty() && at < total {
                group = &codes[map[(at / w >> map_bits) * map_width + (at % w >> map_bits)] as usize];
            }
        } else {
            let p = cache[s - 280]; // ขนาดตารางรหัสกันไว้แล้วว่าไม่เกิน
            out[at] = p;
            cache[slot(p)] = p;
            at += 1;
        }
        if b.ended() {
            return Err(DAMAGED);
        }
    }
    Ok(out)
}

fn prefixed(b: &mut Bits, code: usize) -> usize {
    if code < 4 {
        return code + 1;
    }
    let extra = (code as u32 - 2) >> 1;
    ((2 + (code & 1)) << extra) + b.read(extra) + 1
}

// บวกทีละช่องสี ล้นแล้ววน
#[inline]
fn add(a: u32, b: u32) -> u32 {
    (a & 0xFF00_FF00).wrapping_add(b & 0xFF00_FF00) & 0xFF00_FF00 | (a & 0x00FF_00FF) + (b & 0x00FF_00FF) & 0x00FF_00FF
}

#[inline]
fn average(a: u32, b: u32) -> u32 {
    ((a ^ b) & 0xFEFE_FEFE) / 2 + (a & b)
}

fn channels(f: impl Fn(u32) -> i32) -> u32 {
    [0, 8, 16, 24].iter().fold(0, |v, &s| v | (f(s).clamp(0, 255) as u32) << s)
}

fn predict(p: &mut [u32], w: usize, bits: u32, map: &[u32]) {
    let across = blocks(w, bits);
    p[0] = add(p[0], 0xFF00_0000);
    for i in 1..w.min(p.len()) {
        p[i] = add(p[i], p[i - 1]);
    }
    for i in w..p.len() {
        let x = i % w;
        if x == 0 {
            p[i] = add(p[i], p[i - w]);
            continue;
        }
        let (left, top, right, corner) = (p[i - 1], p[i - w], p[i - w + 1], p[i - w - 1]); // ขอบขวาสุด: right = จุดแรกของแถวนี้ (ตามมาตรฐาน)
        let c = |v: u32, s: u32| (v >> s & 255) as i32;
        let guess = match map[(i / w >> bits) * across + (x >> bits)] >> 8 & 15 {
            1 => left,
            2 => top,
            3 => right,
            4 => corner,
            5 => average(average(left, right), top),
            6 => average(left, corner),
            7 => average(left, top),
            8 => average(corner, top),
            9 => average(top, right),
            10 => average(average(left, corner), average(top, right)),
            11 => {
                let far = |v: u32| [0, 8, 16, 24].iter().map(|&s| (c(v, s) - c(corner, s)).abs()).sum::<i32>();
                if far(top) < far(left) { left } else { top }
            }
            12 => channels(|s| c(left, s) + c(top, s) - c(corner, s)),
            13 => {
                let a = average(left, top);
                channels(|s| c(a, s) + (c(a, s) - c(corner, s)) / 2)
            }
            _ => 0xFF00_0000,
        };
        p[i] = add(p[i], guess);
    }
}
