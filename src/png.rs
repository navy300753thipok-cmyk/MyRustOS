// png.rs — เขียนไฟล์ PNG (ถ่ายภาพหน้าจอ) ฝั่งอ่านอยู่ใน image.rs
//
// แนวคิด:
// - PNG = หัวไฟล์ + ก้อนข้อมูลบีบอัด แบบไม่เสียรายละเอียด สองขั้น:
//   1) filter: แทนที่จะเก็บสีตรง ๆ เก็บ "ต่างจากจุดซ้ายหรือจุดบนเท่าไร" ภาพทั่วไปจะได้เลขใกล้ 0 เต็มไปหมด
//   2) DEFLATE (แบบเดียวกับ zip): ท่อนที่เคยเจอแล้วเขียนแค่ "ย้อนไปกี่ไบต์ ยาวเท่าไร" (LZ77)
//      แล้วเขียนตัวที่เจอบ่อยด้วยบิตน้อย ตัวที่เจอน้อยด้วยบิตมาก (Huffman)
// - ไม่พึ่งเคอร์เนล ทำในงานเบื้องหลังเสมอ (ทั้งจอใช้ราวครึ่งวินาที)

use alloc::vec;
use alloc::vec::Vec;

const WINDOW: usize = 32768;
const MAX_MATCH: usize = 258;
const BLOCK: usize = 1 << 16; // กี่ตัวต่อหนึ่งก้อน (แต่ละก้อนมีตาราง Huffman ของตัวเอง)

// ความยาว 3-258 และระยะ 1-32768 แบ่งเป็นช่วง: (ค่าเริ่มของช่วง, จำนวนบิตที่บอกตำแหน่งในช่วง)
pub const LENGTHS: [(u16, u8); 29] = [
    (3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 0), (11, 1), (13, 1), (15, 1), (17, 1), (19, 2), (23, 2), (27, 2), (31, 2),
    (35, 3), (43, 3), (51, 3), (59, 3), (67, 4), (83, 4), (99, 4), (115, 4), (131, 5), (163, 5), (195, 5), (227, 5), (258, 0),
];
pub const DISTANCES: [(u16, u8); 30] = [
    (1, 0), (2, 0), (3, 0), (4, 0), (5, 1), (7, 1), (9, 2), (13, 2), (17, 3), (25, 3), (33, 4), (49, 4), (65, 5), (97, 5), (129, 6), (193, 6),
    (257, 7), (385, 7), (513, 8), (769, 8), (1025, 9), (1537, 9), (2049, 10), (3073, 10), (4097, 11), (6145, 11), (8193, 12), (12289, 12), (16385, 13), (24577, 13),
];

#[derive(Default)]
pub struct Bits {
    pub out: Vec<u8>,
    hold: u64,
    count: u32,
}

impl Bits {
    fn put(&mut self, value: u32, bits: u32) {
        self.hold |= (value as u64) << self.count;
        self.count += bits;
        while self.count >= 8 {
            self.out.push(self.hold as u8);
            self.hold >>= 8;
            self.count -= 8;
        }
    }

    // เติมให้เต็มไบต์สุดท้าย
    pub fn finish(&mut self) {
        if self.count > 0 {
            self.put(0, 8 - self.count);
        }
    }
}

// ความยาวรหัสของแต่ละตัวจากความถี่ (ไม่เกิน 15 บิตตามที่ DEFLATE กำหนด)
fn code_lengths(counts: &[u32]) -> Vec<u8> {
    let mut counts = counts.to_vec();
    // ต้องมีอย่างน้อยสองตัว ไม่งั้นรหัสยาว 0 บิต
    for i in 0..2 {
        if counts.iter().filter(|&&c| c > 0).count() < 2 && counts[i] == 0 {
            counts[i] = 1;
        }
    }
    loop {
        // รวมสองกองที่เบาสุดซ้ำ ๆ จนเหลือกองเดียว: (น้ำหนัก, หมายเลข) หมายเลข >= จำนวนตัว = กองที่รวมแล้ว
        let mut heap: alloc::collections::BinaryHeap<core::cmp::Reverse<(u32, usize)>> = counts.iter().enumerate().filter(|(_, &c)| c > 0).map(|(i, &c)| core::cmp::Reverse((c, i))).collect();
        let mut parent = vec![usize::MAX; counts.len() * 2];
        let mut next = counts.len();
        while heap.len() > 1 {
            let (Some(a), Some(b)) = (heap.pop(), heap.pop()) else { break };
            (parent[a.0 .1], parent[b.0 .1]) = (next, next);
            heap.push(core::cmp::Reverse((a.0 .0 + b.0 .0, next)));
            next += 1;
        }
        let depth = |mut i: usize| {
            let mut n = 0u8;
            while parent[i] != usize::MAX {
                i = parent[i];
                n += 1;
            }
            n
        };
        let lengths: Vec<u8> = (0..counts.len()).map(|i| if counts[i] > 0 { depth(i) } else { 0 }).collect();
        if lengths.iter().all(|&l| l <= 15) {
            return lengths;
        }
        counts.iter_mut().filter(|c| **c > 0).for_each(|c| *c = *c / 2 + 1); // ลึกไป: ทำความถี่ให้ใกล้กันขึ้นแล้วลองใหม่
    }
}

// ความยาว → ตัวรหัสจริง (กติกาของ DEFLATE: เรียงตามความยาวแล้วตามลำดับ เขียนบิตกลับหน้าหลัง)
fn codes(lengths: &[u8]) -> Vec<(u32, u32)> {
    let mut next = [0u32; 17];
    for n in 1..=15 {
        next[n + 1] = (next[n] + lengths.iter().filter(|&&l| l as usize == n).count() as u32) << 1;
    }
    lengths.iter().map(|&l| {
        if l == 0 {
            return (0, 0);
        }
        let code = next[l as usize];
        next[l as usize] += 1;
        (code.reverse_bits() >> (32 - l as u32), l as u32)
    }).collect()
}

// หนึ่งก้อน: symbols = (0, ไบต์) หรือ (ความยาว, ระยะ)
fn write_block(bits: &mut Bits, symbols: &[(u16, u16)], last: bool) {
    let class = |table: &[(u16, u8)], v: u16| table.partition_point(|t| t.0 <= v) - 1;
    let (mut literal, mut distance) = (vec![0u32; 286], vec![0u32; 30]);
    literal[256] = 1; // ตัวจบก้อน
    for &(length, value) in symbols {
        if length == 0 {
            literal[value as usize] += 1;
        } else {
            literal[257 + class(&LENGTHS, length)] += 1;
            distance[class(&DISTANCES, value)] += 1;
        }
    }
    let (literal, distance) = (code_lengths(&literal), code_lengths(&distance));
    bits.put(last as u32 | 2 << 1, 3); // แบบมีตารางของตัวเอง
    bits.put(286 - 257, 5);
    bits.put(30 - 1, 5);
    bits.put(19 - 4, 4);
    // ตารางความยาวรหัสเองก็เข้ารหัสอีกชั้น: ให้ค่า 0-15 ยาว 4 บิตเท่ากันหมด (ง่าย เสียแค่ร้อยกว่าไบต์ต่อก้อน)
    for symbol in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15] {
        bits.put(if symbol < 16 { 4 } else { 0 }, 3);
    }
    for &l in literal.iter().chain(&distance) {
        bits.put((l as u32).reverse_bits() >> 28, 4);
    }
    let (literal, distance) = (codes(&literal), codes(&distance));
    for &(length, value) in symbols {
        if length == 0 {
            let (code, n) = literal[value as usize];
            bits.put(code, n);
        } else {
            for (table, codes, base, v) in [(&LENGTHS[..], &literal, 257, length), (&DISTANCES[..], &distance, 0, value)] {
                let i = class(table, v);
                let (code, n) = codes[base + i];
                bits.put(code, n);
                bits.put((v - table[i].0) as u32, table[i].1 as u32);
            }
        }
    }
    let (code, n) = literal[256];
    bits.put(code, n);
}

// บีบทีละชิ้นได้ (ไฟล์ใหญ่กว่า RAM): จำ 32 KB ท้ายของชิ้นก่อนไว้ให้ชิ้นถัดไปย้อนไปอ้างถึง
pub struct Deflate {
    before: Vec<u8>,
}

impl Deflate {
    pub fn new() -> Deflate {
        Deflate { before: Vec::new() }
    }

    pub fn add(&mut self, piece: &[u8], last: bool, bits: &mut Bits) {
        let mut data = core::mem::take(&mut self.before);
        let start = data.len();
        data.extend_from_slice(piece);
        deflate(&data, start, last, bits);
        data.drain(..data.len().saturating_sub(WINDOW));
        self.before = data;
    }
}

fn deflate(data: &[u8], start: usize, last: bool, bits: &mut Bits) {
    let mut seen = vec![u32::MAX; 1 << 15]; // ท่อน 4 ไบต์แบบนี้เจอล่าสุดที่ไหน
    let slot_of = |at: usize| (u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]).wrapping_mul(0x9E37_79B1) >> 17) as usize;
    for at in 0..start.min(data.len().saturating_sub(3)) {
        seen[slot_of(at)] = at as u32;
    }
    let mut symbols = Vec::with_capacity(BLOCK);
    let mut at = start;
    while at < data.len() {
        let mut found = None;
        if at + 4 <= data.len() {
            let before = core::mem::replace(&mut seen[slot_of(at)], at as u32) as usize;
            if before < at && at - before < WINDOW {
                let most = (data.len() - at).min(MAX_MATCH);
                let n = (0..most).take_while(|&i| data[before + i] == data[at + i]).count();
                if n >= 4 {
                    found = Some((n, at - before));
                }
            }
        }
        match found {
            Some((n, back)) => {
                symbols.push((n as u16, back as u16));
                at += n;
            }
            None => {
                symbols.push((0, data[at] as u16));
                at += 1;
            }
        }
        if symbols.len() == BLOCK {
            write_block(bits, &symbols, false);
            symbols.clear();
        }
    }
    if last || !symbols.is_empty() {
        write_block(bits, &symbols, last);
    }
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8], table: &[u32; 256]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let from = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let sum = !out[from..].iter().fold(!0u32, |c, &b| c >> 8 ^ table[(c as u8 ^ b) as usize]);
    out.extend_from_slice(&sum.to_be_bytes());
}

// rgb = สามไบต์ต่อจุด เรียงทีละแถวจากบนลงล่าง
pub fn encode(width: usize, height: usize, rgb: &[u8]) -> Vec<u8> {
    let row = width * 3;
    let mut filtered = Vec::with_capacity((row + 1) * height);
    let zero = vec![0u8; row];
    for y in 0..height {
        let line = &rgb[y * row..][..row];
        let above = if y > 0 { &rgb[(y - 1) * row..][..row] } else { &zero };
        // ลองเทียบกับจุดซ้าย (1) และจุดบน (2) แบบไหนได้เลขเล็กกว่าใช้แบบนั้น
        let left = |x: usize| line[x].wrapping_sub(if x >= 3 { line[x - 3] } else { 0 });
        let up = |x: usize| line[x].wrapping_sub(above[x]);
        let cost = |f: &dyn Fn(usize) -> u8| (0..row).map(|x| (f(x) as i8).unsigned_abs() as u32).sum::<u32>();
        if cost(&left) < cost(&up) {
            filtered.push(1);
            filtered.extend((0..row).map(left));
        } else {
            filtered.push(2);
            filtered.extend((0..row).map(up));
        }
    }
    let mut bits = Bits { out: vec![0x78, 0x01], hold: 0, count: 0 };
    deflate(&filtered, 0, true, &mut bits);
    bits.finish();
    // ตัวเลขตรวจของ zlib (Adler-32)
    let (mut a, mut b) = (1u32, 0u32);
    for part in filtered.chunks(5552) {
        for &x in part {
            a += x as u32;
            b += a;
        }
        (a, b) = (a % 65521, b % 65521);
    }
    bits.out.extend_from_slice(&(b << 16 | a).to_be_bytes());

    let table: [u32; 256] = core::array::from_fn(|i| (0..8).fold(i as u32, |c, _| c >> 1 ^ if c & 1 != 0 { 0xEDB8_8320 } else { 0 }));
    let mut out = Vec::from(*b"\x89PNG\r\n\x1a\n");
    let mut head = Vec::new();
    head.extend_from_slice(&(width as u32).to_be_bytes());
    head.extend_from_slice(&(height as u32).to_be_bytes());
    head.extend_from_slice(&[8, 2, 0, 0, 0]); // 8 บิตต่อสี, RGB
    chunk(&mut out, b"IHDR", &head, &table);
    chunk(&mut out, b"IDAT", &bits.out, &table);
    chunk(&mut out, b"IEND", &[], &table);
    out
}
