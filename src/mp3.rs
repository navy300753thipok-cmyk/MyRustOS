// mp3.rs — ถอดเพลง MP3 (MPEG-1/2/2.5 Layer III) เขียนเองจากมาตรฐาน ISO 11172-3 และ 13818-3 ไม่พึ่งเคอร์เนล
//
// แนวคิด: MP3 ทิ้งเสียงที่หูไม่ได้ยิน แล้วเก็บที่เหลือเป็น "ความถี่" ไม่ใช่คลื่น ถอดกลับจึงมีหลายขั้น:
//   1) เฟรมละ 1152 จุด มีหัว 4 ไบต์ + ข้อมูลประกอบ ("side info") ข้อมูลจริงอาจเริ่มในเฟรมก่อนหน้า (bit reservoir)
//   2) Huffman: ได้เลขจำนวนเต็ม 576 ค่าต่อครึ่งเฟรมต่อข้าง
//   3) ขยายกลับ: เครื่องหมาย * |v|^(4/3) * ตัวคูณของย่านความถี่ (scalefactor)
//   4) สเตอริโอ: เก็บเป็น กลาง/ผลต่าง เพราะสองข้างมักคล้ายกัน
//   5) IMDCT: ความถี่ → คลื่นของ 32 ย่าน (หน้าต่างทับกันครึ่งหนึ่ง ต้องจำครึ่งหลังไว้บวกกับรอบหน้า)
//   6) synthesis filterbank: รวม 32 ย่านเป็นคลื่นเดียว
// ไฟล์มาจากที่ไหนก็ได้: อ่านเกิน = ได้ศูนย์ ค่าผิดปกติ = เฟรมนั้นเงียบ ไม่มีทางทำ OS พัง

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

mod tables {
    include!("mp3_tables.rs");
}
use tables::*;

// ขอบของย่านความถี่ (long, short) เรียง 44.1 48 32 | 22.05 24 16 | 11.025 12 8 kHz
const L22: [u16; 23] = [0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 116, 140, 168, 200, 238, 284, 336, 396, 464, 522, 576];
const S16: [u16; 14] = [0, 4, 8, 12, 18, 26, 36, 48, 62, 80, 104, 134, 174, 192];
const BANDS: [([u16; 23], [u16; 14]); 9] = [
    ([0, 4, 8, 12, 16, 20, 24, 30, 36, 44, 52, 62, 74, 90, 110, 134, 162, 196, 238, 288, 342, 418, 576], [0, 4, 8, 12, 16, 22, 30, 40, 52, 66, 84, 106, 136, 192]),
    ([0, 4, 8, 12, 16, 20, 24, 30, 36, 42, 50, 60, 72, 88, 106, 128, 156, 190, 230, 276, 330, 384, 576], [0, 4, 8, 12, 16, 22, 28, 38, 50, 64, 80, 100, 126, 192]),
    ([0, 4, 8, 12, 16, 20, 24, 30, 36, 44, 54, 66, 82, 102, 126, 156, 194, 240, 296, 364, 448, 550, 576], [0, 4, 8, 12, 16, 22, 30, 42, 58, 78, 104, 138, 180, 192]),
    (L22, [0, 4, 8, 12, 18, 24, 32, 42, 56, 74, 100, 132, 174, 192]),
    ([0, 6, 12, 18, 24, 30, 36, 44, 54, 66, 80, 96, 114, 136, 162, 194, 232, 278, 332, 394, 464, 540, 576], [0, 4, 8, 12, 18, 26, 36, 48, 62, 80, 104, 136, 180, 192]),
    (L22, S16),
    (L22, S16),
    (L22, S16),
    ([0, 12, 24, 36, 48, 60, 72, 88, 108, 132, 160, 192, 232, 280, 336, 400, 476, 566, 568, 570, 572, 574, 576], [0, 8, 16, 24, 36, 52, 72, 96, 124, 160, 162, 164, 166, 192]),
];
const PRETAB: [u8; 22] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0];
const LINBITS: [u8; 32] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 6, 8, 10, 13, 4, 5, 6, 7, 8, 9, 11, 13];
// MPEG-2: scalefactor แบ่งเป็นสี่กลุ่ม แต่ละกลุ่มมีกี่ตัว [แบบ][long, short, mixed]
const GROUPS: [[[u8; 4]; 3]; 6] = [
    [[6, 5, 5, 5], [9, 9, 9, 9], [6, 9, 9, 9]],
    [[6, 5, 7, 3], [9, 9, 12, 6], [6, 9, 12, 6]],
    [[11, 10, 0, 0], [18, 18, 0, 0], [15, 18, 0, 0]],
    [[7, 7, 7, 0], [12, 12, 12, 0], [6, 15, 12, 0]],
    [[6, 6, 6, 3], [12, 9, 9, 6], [6, 12, 9, 6]],
    [[8, 8, 5, 0], [15, 12, 9, 0], [6, 18, 9, 0]],
];

const PI: f64 = core::f64::consts::PI;

// sin โดยไม่มี libm: ลดมุมให้เหลือ ±π/2 แล้วใช้อนุกรม
fn sin(x: f64) -> f64 {
    let turns = x / PI;
    let n = (turns + if turns < 0.0 { -0.5 } else { 0.5 }) as i64;
    let r = x - n as f64 * PI;
    let (mut term, mut sum) = (r, r);
    for k in 1..12 {
        term *= -r * r / ((2 * k) * (2 * k + 1)) as f64;
        sum += term;
    }
    if n % 2 == 0 { sum } else { -sum }
}

fn cos(x: f64) -> f64 {
    sin(x + PI / 2.0)
}

fn sqrt(x: f64) -> f64 {
    let mut y = if x > 1.0 { x } else { 1.0 };
    for _ in 0..60 {
        y = (y + x / y) / 2.0;
    }
    y
}

// ---------- หัวเฟรม ----------

#[derive(Clone, Copy)]
pub struct Header {
    pub rate: u32,
    pub channels: usize,
    band: usize,  // แถวใน BANDS
    old: bool,    // MPEG-1 (ไม่ใช่ = ครึ่งเฟรมเดียว 576 จุด)
    crc: bool,
    mode_ext: u8, // บิต 0 intensity, บิต 1 กลาง/ผลต่าง (เฉพาะ joint stereo)
    pub size: usize, // ทั้งเฟรมกี่ไบต์
}

impl Header {
    pub fn read(b: &[u8]) -> Option<Header> {
        if b.len() < 4 || b[0] != 0xFF || b[1] & 0xE0 != 0xE0 || b[1] >> 1 & 3 != 1 {
            return None; // ไม่ใช่ Layer III
        }
        let version = b[1] >> 3 & 3; // 3 = MPEG-1, 2 = MPEG-2, 0 = 2.5
        let (rate, kbps) = ((b[2] >> 2 & 3) as usize, (b[2] >> 4) as usize);
        if version == 1 || rate == 3 || kbps == 0 || kbps == 15 || b[3] & 3 == 2 {
            return None;
        }
        let old = version == 3;
        let kbps = if old { [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320][kbps] } else { [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160][kbps] };
        let family = match version { 3 => 0, 2 => 1, _ => 2 };
        let hz = [44100, 48000, 32000][rate] >> family;
        let size = (if old { 144_000 } else { 72_000 }) * kbps as usize / hz as usize + (b[2] >> 1 & 1) as usize;
        let mode = b[3] >> 6;
        Some(Header { rate: hz, channels: if mode == 3 { 1 } else { 2 }, band: family * 3 + rate, old, crc: b[1] & 1 == 0, mode_ext: if mode == 1 { b[3] >> 4 & 3 } else { 0 }, size })
    }

    pub fn samples(&self) -> usize {
        if self.old { 1152 } else { 576 }
    }

    fn side_size(&self) -> usize {
        match (self.old, self.channels) {
            (true, 2) => 32,
            (true, _) | (false, 2) => 17,
            _ => 9,
        }
    }
}

// ---------- อ่านบิต ----------

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn get(&mut self, n: u32) -> u32 {
        let mut v = 0u64;
        let byte = self.at / 8;
        for i in 0..5 {
            v = v << 8 | self.data.get(byte + i).copied().unwrap_or(0) as u64;
        }
        let out = v >> (40 - (self.at % 8) as u32 - n) & ((1 << n) - 1);
        self.at += n as usize;
        out as u32
    }

    fn bit(&mut self) -> usize {
        let v = self.data.get(self.at / 8).copied().unwrap_or(0) >> (7 - self.at % 8) & 1;
        self.at += 1;
        v as usize
    }
}

// ---------- ค่าที่คำนวณครั้งเดียว ----------

struct Tables {
    trees: Vec<Vec<[u16; 2]>>, // ต้นไม้ Huffman: เดินทีละบิต ค่า >= 0x8000 = เจอแล้ว
    power: Vec<f32>,           // |v|^(4/3)
    long: [[f32; 18]; 36],
    short: [[f32; 6]; 12],
    windows: [[f32; 36]; 4],
    short_window: [f32; 12],
    wave: [[f32; 32]; 64],
    shape: [f32; 512],
    alias: [(f32, f32); 8],
}

fn tree(codes: &[u16], lengths: &[u8]) -> Vec<[u16; 2]> {
    let mut nodes = vec![[0u16; 2]];
    for (value, (&code, &n)) in codes.iter().zip(lengths).enumerate() {
        let mut at = 0;
        for k in (0..n).rev() {
            let bit = (code as u32 >> k & 1) as usize; // รหัสยาวได้ถึง 19 บิต (บิตบนเป็นศูนย์)
            if k == 0 {
                nodes[at][bit] = 0x8000 | value as u16;
            } else {
                if nodes[at][bit] == 0 {
                    nodes[at][bit] = nodes.len() as u16;
                    nodes.push([0; 2]);
                }
                at = nodes[at][bit] as usize;
            }
        }
    }
    nodes
}

impl Tables {
    fn new() -> Box<Tables> {
        let mut t = Box::new(Tables {
            trees: HUFFMAN.iter().map(|(codes, lengths)| tree(codes, lengths)).collect(),
            power: Vec::with_capacity(8207),
            long: [[0.0; 18]; 36],
            short: [[0.0; 6]; 12],
            windows: [[0.0; 36]; 4],
            short_window: [0.0; 12],
            wave: [[0.0; 32]; 64],
            shape: [0.0; 512],
            alias: [(0.0, 0.0); 8],
        });
        let mut root = 1.0f64; // รากที่สามของ v (เริ่มจากของตัวก่อนหน้า วนไม่กี่รอบก็พอ)
        for v in 0..8207 {
            let x = v as f64;
            for _ in 0..if v < 4 { 40 } else { 4 } {
                root = (2.0 * root + x.max(1e-30) / (root * root)) / 3.0;
            }
            t.power.push(if v == 0 { 0.0 } else { (x * root) as f32 });
            if v == 0 {
                root = 1.0;
            }
        }
        for (i, row) in t.long.iter_mut().enumerate() {
            for (k, c) in row.iter_mut().enumerate() {
                *c = cos(PI / 72.0 * ((2 * i + 19) * (2 * k + 1)) as f64) as f32;
            }
        }
        for (i, row) in t.short.iter_mut().enumerate() {
            for (k, c) in row.iter_mut().enumerate() {
                *c = cos(PI / 24.0 * ((2 * i + 7) * (2 * k + 1)) as f64) as f32;
            }
        }
        for i in 0..36 {
            let (wide, i6) = (sin(PI / 36.0 * (i as f64 + 0.5)) as f32, i as f64);
            t.windows[0][i] = wide;
            t.windows[1][i] = match i { 0..=17 => wide, 18..=23 => 1.0, 24..=29 => sin(PI / 12.0 * (i6 - 17.5)) as f32, _ => 0.0 };
            t.windows[3][i] = match i { 0..=5 => 0.0, 6..=11 => sin(PI / 12.0 * (i6 - 5.5)) as f32, 12..=17 => 1.0, _ => wide };
        }
        for i in 0..12 {
            t.short_window[i] = sin(PI / 12.0 * (i as f64 + 0.5)) as f32;
        }
        for (i, row) in t.wave.iter_mut().enumerate() {
            for (k, c) in row.iter_mut().enumerate() {
                *c = cos(PI / 64.0 * ((16 + i) * (2 * k + 1)) as f64) as f32;
            }
        }
        for i in 0..512 {
            let v = WINDOW[if i <= 256 { i } else { 512 - i }] as f32 / 65536.0;
            t.shape[i] = if i / 64 % 2 == 1 { -v } else { v };
        }
        for (a, c) in t.alias.iter_mut().zip([-0.6f64, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037]) {
            let s = 1.0 / sqrt(1.0 + c * c);
            *a = (s as f32, (c * s) as f32);
        }
        t
    }
}

// 2^(n/4)
fn quarter_power(n: i32) -> f32 {
    const PART: [f32; 4] = [1.0, 1.189_207_1, 1.414_213_5, 1.681_792_8];
    let whole = n.div_euclid(4);
    if whole < -126 {
        return 0.0;
    }
    PART[n.rem_euclid(4) as usize] * f32::from_bits(((whole.min(127) + 127) as u32) << 23)
}

// ---------- ถอด ----------

#[derive(Clone, Copy, Default)]
struct Granule {
    bits: usize,
    big: usize,
    gain: i32,
    compress: u32,
    block: usize, // 0 ยาว, 1 เริ่มสั้น, 2 สั้น, 3 กลับมายาว
    mixed: bool,
    tables: [usize; 3],
    sub_gain: [i32; 3],
    region: [usize; 2], // ขอบของสองช่วงแรก
    preflag: bool,
    coarse: bool,
    ones: usize, // ตารางของช่วงท้าย (ค่า 0/1)
}

pub struct Decoder {
    t: Box<Tables>,
    held: Vec<u8>, // bit reservoir
    overlap: Box<[[f32; 576]; 2]>,
    past: Box<[[f32; 1024]; 2]>, // 16 รอบล่าสุดของ filterbank
    turn: usize,
}

type Spectrum = [f32; 576];

impl Decoder {
    pub fn new() -> Decoder {
        Decoder { t: Tables::new(), held: Vec::new(), overlap: Box::new([[0.0; 576]; 2]), past: Box::new([[0.0; 1024]; 2]), turn: 0 }
    }

    pub fn reset(&mut self) {
        self.held.clear();
        *self.overlap = [[0.0; 576]; 2];
        *self.past = [[0.0; 1024]; 2];
    }

    // frame = ทั้งเฟรมรวมหัว ต่อท้าย out เป็นสเตอริโอเสมอ
    pub fn frame(&mut self, h: &Header, frame: &[u8], out: &mut Vec<i16>) {
        let from = 4 + if h.crc { 2 } else { 0 };
        let halves = if h.old { 2 } else { 1 };
        let Some(side) = frame.get(from..from + h.side_size()) else {
            out.resize(out.len() + h.samples() * 2, 0);
            return;
        };
        let mut s = Bits { data: side, at: 0 };
        let back = s.get(if h.old { 9 } else { 8 }) as usize;
        s.get(match (h.old, h.channels) { (true, 1) => 5, (true, _) => 3, (false, 1) => 1, _ => 2 });
        let mut share = [[false; 4]; 2];
        if h.old {
            for c in share.iter_mut().take(h.channels) {
                c.iter_mut().for_each(|x| *x = s.bit() == 1);
            }
        }
        let mut granules = [[Granule::default(); 2]; 2];
        for half in granules.iter_mut().take(halves) {
            for g in half.iter_mut().take(h.channels) {
                *g = read_granule(&mut s, h);
            }
        }
        // ข้อมูลจริง = ที่ค้างจากเฟรมก่อน `back` ไบต์ + ส่วนที่เหลือของเฟรมนี้
        let fresh = &frame[from + h.side_size()..];
        let enough = back <= self.held.len();
        let mut main = Vec::from(&self.held[self.held.len().saturating_sub(back)..]);
        main.extend_from_slice(fresh);
        self.held.extend_from_slice(fresh);
        let extra = self.held.len().saturating_sub(4096);
        self.held.drain(..extra);

        let mut bits = Bits { data: &main, at: 0 };
        let mut factors = [[0u8; 39]; 2];
        for (index, half) in granules.iter().enumerate().take(halves) {
            let mut x: Box<[Spectrum; 2]> = Box::new([[0.0; 576]; 2]);
            let mut last = [0usize; 2]; // หลังจากนี้เป็นศูนย์หมด
            let mut limits = [[0u8; 39]; 2]; // ตำแหน่ง intensity ที่แปลว่า "ไม่ใช้"
            if enough {
                for c in 0..h.channels {
                    let g = &half[c];
                    let end = bits.at + g.bits;
                    read_factors(&mut bits, h, g, c, index, &share[c], &mut factors[c], &mut limits[c]);
                    last[c] = self.spectrum(&mut bits, end, h, g, &factors[c], &mut x[c]);
                    bits.at = end;
                }
                if h.channels == 2 && h.mode_ext != 0 {
                    stereo(h, &half[1], &mut x, last[1], &factors[1], &limits[1]);
                }
            }
            let mut wave = [[0f32; 576]; 2];
            for c in 0..h.channels {
                self.synthesize(&half[c], c, &mut x[c], h, &mut wave[c]);
            }
            self.turn = (self.turn + 18) % 16;
            let right = h.channels - 1;
            for i in 0..576 {
                for c in [0, right] {
                    let v = wave[c][i] * 32768.0;
                    out.push((v + if v < 0.0 { -0.5 } else { 0.5 }) as i16); // as = เกินช่วงแล้วชนเพดานเอง
                }
            }
        }
    }

    // Huffman + ขยายกลับ + เรียงช่วงสั้นใหม่ คืนตำแหน่งหลังค่าสุดท้ายที่ไม่ใช่ศูนย์
    fn spectrum(&self, bits: &mut Bits, end: usize, h: &Header, g: &Granule, factors: &[u8; 39], x: &mut Spectrum) -> usize {
        let mut v = [0i32; 576];
        let mut at = 0;
        let big = (g.big * 2).min(576);
        while at < big && bits.at < end {
            let table = g.tables[if at < g.region[0] { 0 } else if at < g.region[1] { 1 } else { 2 }];
            let tree = match table {
                0 => {
                    at += 2;
                    continue;
                }
                1..=3 => table - 1,
                5..=13 => table - 2,
                15 => 12,
                16..=23 => 13,
                24.. => 14,
                _ => return 0, // 4 กับ 14 ไม่มีจริง
            };
            let Some(pair) = self.walk(tree, bits) else { return 0 };
            let side = SIDES[tree] as usize;
            for mut n in [pair / side, pair % side] {
                if n == 15 && LINBITS[table] > 0 {
                    n += bits.get(LINBITS[table] as u32) as usize;
                }
                if n > 0 {
                    v[at] = if bits.bit() == 1 { -(n as i32) } else { n as i32 };
                }
                at += 1;
            }
        }
        while at + 4 <= 576 && bits.at < end {
            let four = if g.ones == 0 { self.walk(15, bits).unwrap_or(0) } else { 15 - bits.get(4) as usize };
            let mut group = [0i32; 4];
            for (k, n) in group.iter_mut().enumerate() {
                if four >> (3 - k) & 1 == 1 {
                    *n = if bits.bit() == 1 { -1 } else { 1 };
                }
            }
            if bits.at > end {
                break; // เลยท้าย: กลุ่มนี้เป็นเศษ ไม่ใช่ข้อมูล
            }
            v[at..at + 4].copy_from_slice(&group);
            at += 4;
        }

        let (long, short) = &BANDS[h.band];
        let step = if g.coarse { 4 } else { 2 }; // scalefactor หนึ่งขั้น = กี่ส่วนสี่ของกำลังสอง
        let value = |n: i32, gain: f32| if n < 0 { -self.t.power[(-n) as usize] * gain } else { self.t.power[n as usize] * gain };
        let (mut f, mut at) = (0, 0);
        let split = if g.block == 2 { if g.mixed { if h.old { 8 } else { 6 } } else { 0 } } else { 22 };
        for b in 0..split {
            let factor = if b < 21 { factors[f] as i32 } else { 0 } + if g.preflag { PRETAB[b] as i32 } else { 0 };
            let gain = quarter_power(g.gain - 210 - step * factor);
            for i in long[b] as usize..long[b + 1] as usize {
                x[i] = value(v[i], gain);
            }
            at = long[b + 1] as usize;
            f += 1;
        }
        if g.block == 2 {
            for b in if g.mixed { 3 } else { 0 }..13 {
                let width = (short[b + 1] - short[b]) as usize;
                for w in 0..3 {
                    let factor = if b < 12 { factors[f + w] as i32 } else { 0 };
                    let gain = quarter_power(g.gain - 210 - 8 * g.sub_gain[w] - step * factor);
                    for i in 0..width {
                        // ในไฟล์: หน้าต่างละชุด → เรียงใหม่ให้สามหน้าต่างสลับกัน
                        x[at + i * 3 + w] = value(v[at + w * width + i], gain);
                    }
                }
                at += width * 3;
                f += 3;
            }
        }
        x.iter().rposition(|&n| n != 0.0).map_or(0, |i| i + 1)
    }

    fn walk(&self, tree: usize, bits: &mut Bits) -> Option<usize> {
        let nodes = &self.t.trees[tree];
        let mut at = 0u16;
        for _ in 0..20 {
            at = nodes[at as usize][bits.bit()];
            if at >= 0x8000 {
                return Some((at & 0x7FFF) as usize);
            }
            if at == 0 {
                break;
            }
        }
        None
    }

    fn synthesize(&mut self, g: &Granule, c: usize, x: &mut Spectrum, h: &Header, out: &mut [f32; 576]) {
        let t = &self.t;
        let long_bands = match (g.block, g.mixed) {
            (2, false) => 0,
            (2, true) => if h.band == 8 { 4 } else { 2 },
            _ => 32,
        };
        // ลดการรั่วระหว่างย่านที่ติดกัน (เฉพาะช่วงยาว)
        for band in 1..long_bands {
            for (i, &(cs, ca)) in t.alias.iter().enumerate() {
                let (a, b) = (x[band * 18 - 1 - i], x[band * 18 + i]);
                x[band * 18 - 1 - i] = a * cs - b * ca;
                x[band * 18 + i] = b * cs + a * ca;
            }
        }
        let mut lines = [[0f32; 32]; 18];
        for band in 0..32 {
            let input = &x[band * 18..band * 18 + 18];
            let mut wave = [0f32; 36];
            if input.iter().any(|&v| v != 0.0) {
                if band < long_bands {
                    let window = &t.windows[if g.block == 2 { 0 } else { g.block }];
                    for i in 0..36 {
                        wave[i] = t.long[i].iter().zip(input).map(|(a, b)| a * b).sum::<f32>() * window[i];
                    }
                } else {
                    for w in 0..3 {
                        for i in 0..12 {
                            let v: f32 = (0..6).map(|k| t.short[i][k] * input[k * 3 + w]).sum();
                            wave[6 + w * 6 + i] += v * t.short_window[i];
                        }
                    }
                }
            }
            let keep = &mut self.overlap[c][band * 18..band * 18 + 18];
            for i in 0..18 {
                let v = wave[i] + keep[i];
                keep[i] = wave[i + 18];
                lines[i][band] = if band % 2 == 1 && i % 2 == 1 { -v } else { v }; // ย่านคี่กลับหัว
            }
        }
        // รวม 32 ย่าน: รอบละ 32 จุด ใช้ผลของ 16 รอบล่าสุด
        let past = &mut self.past[c];
        for (n, line) in lines.iter().enumerate() {
            let turn = (self.turn + n) % 16;
            for i in 0..64 {
                past[turn * 64 + i] = t.wave[i].iter().zip(line).map(|(a, b)| a * b).sum();
            }
            for j in 0..32 {
                let mut sum = 0.0;
                for m in 0..16 {
                    let i = 32 * m + j;
                    sum += t.shape[i] * past[(turn + 16 - m) % 16 * 64 + i % 64];
                }
                out[n * 32 + j] = sum;
            }
        }
    }
}

fn read_granule(s: &mut Bits, h: &Header) -> Granule {
    let (long, short) = &BANDS[h.band];
    let mut g = Granule { bits: s.get(12) as usize, big: s.get(9) as usize, gain: s.get(8) as i32, compress: s.get(if h.old { 4 } else { 9 }), ..Granule::default() };
    if s.bit() == 1 {
        g.block = s.get(2) as usize;
        g.mixed = s.bit() == 1 && g.block == 2;
        g.tables = [s.get(5) as usize, s.get(5) as usize, 0];
        g.sub_gain = [s.get(3) as i32, s.get(3) as i32, s.get(3) as i32];
        g.region = [if g.block == 2 && !g.mixed { short[3] as usize * 3 } else { long[8] as usize }, 576];
    } else {
        g.tables = [s.get(5) as usize, s.get(5) as usize, s.get(5) as usize];
        let (a, b) = (s.get(4) as usize, s.get(3) as usize);
        g.region = [long[(a + 1).min(22)] as usize, long[(a + b + 2).min(22)] as usize];
    }
    g.preflag = h.old && s.bit() == 1;
    g.coarse = s.bit() == 1;
    g.ones = s.bit();
    if !h.old {
        g.preflag = g.compress >= 500;
    }
    g
}

fn read_factors(bits: &mut Bits, h: &Header, g: &Granule, c: usize, half: usize, share: &[bool; 4], out: &mut [u8; 39], limit: &mut [u8; 39]) {
    if h.old {
        const FIRST: [u32; 16] = [0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4];
        const SECOND: [u32; 16] = [0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3];
        let (a, b) = (FIRST[g.compress as usize], SECOND[g.compress as usize]);
        limit.fill(7);
        if g.block == 2 {
            let first = if g.mixed { 8 + 9 } else { 18 };
            let count = first + 18;
            for (i, f) in out.iter_mut().enumerate() {
                *f = if i < first { bits.get(a) as u8 } else if i < count { bits.get(b) as u8 } else { 0 };
            }
        } else {
            for (group, range) in [0..6, 6..11, 11..16, 16..21].into_iter().enumerate() {
                if half == 1 && share[group] {
                    continue; // ใช้ชุดเดียวกับครึ่งแรก
                }
                for f in &mut out[range] {
                    *f = bits.get(if group < 2 { a } else { b }) as u8;
                }
            }
            out[21..].fill(0);
        }
        return;
    }
    let (kind, sizes) = if h.mode_ext & 1 != 0 && c == 1 {
        let s = g.compress >> 1;
        match s {
            0..=179 => (3, [s / 36, s % 36 / 6, s % 36 % 6, 0]),
            180..=243 => (4, [(s - 180) >> 4 & 3, (s - 180) >> 2 & 3, (s - 180) & 3, 0]),
            _ => (5, [(s - 244) / 3, (s - 244) % 3, 0, 0]),
        }
    } else {
        let s = g.compress;
        match s {
            0..=399 => (0, [(s >> 4) / 5, (s >> 4) % 5, s >> 2 & 3, s & 3]),
            400..=499 => (1, [((s - 400) >> 2) / 5, ((s - 400) >> 2) % 5, (s - 400) & 3, 0]),
            _ => (2, [(s - 500) / 3, (s - 500) % 3, 0, 0]),
        }
    };
    let groups = &GROUPS[kind][if g.block != 2 { 0 } else if g.mixed { 2 } else { 1 }];
    let mut at = 0;
    out.fill(0);
    for (&count, &size) in groups.iter().zip(&sizes) {
        for _ in 0..count {
            out[at] = bits.get(size) as u8;
            limit[at] = ((1u32 << size) - 1) as u8;
            at += 1;
        }
    }
}

fn stereo(h: &Header, right: &Granule, x: &mut [Spectrum; 2], last: usize, factors: &[u8; 39], limits: &[u8; 39]) {
    let middle = h.mode_ext & 2 != 0;
    let (l, r) = x.split_at_mut(1);
    let (l, r) = (&mut l[0], &mut r[0]);
    // ช่วงสั้น: แต่ละหน้าต่างว่างตั้งแต่ตรงไหนไม่เท่ากัน (จุดเรียงสลับกันทีละสามหน้าต่าง)
    let start = if right.block == 2 && right.mixed { 36 } else { 0 };
    let ends: [usize; 3] = core::array::from_fn(|w| (start..last).rev().find(|&i| (i - start) % 3 == w && r[i] != 0.0).map_or(0, |i| i + 1));
    let mut mix = |i: usize, how: Option<(f32, f32)>| match how {
        Some((a, b)) => (l[i], r[i]) = (l[i] * a, l[i] * b),
        None if middle => (l[i], r[i]) = ((l[i] + r[i]) * core::f32::consts::FRAC_1_SQRT_2, (l[i] - r[i]) * core::f32::consts::FRAC_1_SQRT_2),
        None => {}
    };
    if h.mode_ext & 1 == 0 {
        (0..576).for_each(|i| mix(i, None));
        return;
    }
    // intensity: ย่านสูงที่ข้างขวาว่าง = ใช้ของข้างซ้าย แค่แบ่งความดังสองข้างไม่เท่ากัน
    let ratio = |f: usize| -> Option<(f32, f32)> {
        let p = factors[f];
        if p >= limits[f] && (h.old || limits[f] > 0) {
            return None;
        }
        if h.old {
            let angle = p as f64 * PI / 12.0;
            let (s, c) = (sin(angle), cos(angle));
            return Some(((s / (s + c)) as f32, (c / (s + c)) as f32));
        }
        let quiet = quarter_power(-(p.div_ceil(2) as i32) * if right.compress & 1 != 0 { 2 } else { 1 });
        Some(if p % 2 == 1 { (quiet, 1.0) } else { (1.0, quiet) })
    };
    let (long, short) = &BANDS[h.band];
    let (mut f, mut at) = (0, 0);
    let split = if right.block == 2 { if right.mixed { if h.old { 8 } else { 6 } } else { 0 } } else { 22 };
    for b in 0..split {
        let end = long[b + 1] as usize;
        let how = if at >= last { ratio(if b == 21 { 20 } else { f }) } else { None };
        (at..end).for_each(|i| mix(i, how));
        at = end;
        f += 1;
    }
    if right.block == 2 {
        for b in if right.mixed { 3 } else { 0 }..13 {
            let width = (short[b + 1] - short[b]) as usize;
            for w in 0..3 {
                let how = if at >= ends[w] { ratio(if b == 12 { f + w - 3 } else { f + w }) } else { None };
                (0..width).for_each(|i| mix(at + i * 3 + w, how));
            }
            at += width * 3;
            f += 3;
        }
    }
}

// ---------- ทั้งไฟล์ ----------

pub struct Info {
    pub header: Header,
    pub frames: Vec<u32>, // ตำแหน่งไบต์ของทุกเฟรม (ไว้เลื่อนเพลง)
    pub skip: usize,      // จุดที่ตัวเข้ารหัสเติมไว้ข้างหน้า
    pub total: u64,       // จำนวนจุดต่อข้าง
    pub title: String,
    pub artist: String,
}

fn size7(b: &[u8]) -> usize {
    b.iter().fold(0, |n, &x| n << 7 | (x & 0x7F) as usize)
}

pub fn scan(data: &[u8]) -> Option<Info> {
    let (mut title, mut artist) = (String::new(), String::new());
    let mut at = 0;
    while data.len() >= at + 10 && &data[at..at + 3] == b"ID3" {
        let size = size7(&data[at + 6..at + 10]);
        if let Some(tag) = data.get(at + 10..at + 10 + size) {
            read_id3(tag, data[at + 3], &mut title, &mut artist);
        }
        at += 10 + size + if data[at + 5] & 0x10 != 0 { 10 } else { 0 };
    }
    let mut end = data.len();
    if end >= 128 && &data[end - 128..end - 125] == b"TAG" {
        end -= 128;
        if title.is_empty() {
            title = plain(&data[end + 3..end + 33]);
            artist = plain(&data[end + 33..end + 63]);
        }
    }
    let same = |a: &Header, b: &Header| a.rate == b.rate && a.old == b.old;
    // เฟรมแรกต้องมีเฟรมที่เข้ากันต่อท้าย (ข้อมูลอื่นอาจบังเอิญเหมือนหัวเฟรม)
    let first = (at..end.min(at.saturating_add(1 << 20))).find(|&p| {
        let mut q = p;
        let Some(h) = Header::read(&data[p..end]) else { return false };
        for _ in 0..3 {
            match Header::read(&data[q.min(end)..end]) {
                Some(n) if same(&n, &h) => q += n.size,
                _ => return q == end && p != q,
            }
        }
        true
    })?;
    let header = Header::read(&data[first..end])?;
    let mut frames = Vec::new();
    let mut at = first;
    while at + 4 <= end {
        match Header::read(&data[at..end]) {
            Some(h) if same(&h, &header) => {
                if at + h.size > end {
                    break; // เฟรมสุดท้ายมาไม่ครบ
                }
                frames.push(at as u32);
                at += h.size;
            }
            _ => at += 1, // ขยะกลางไฟล์: หาเฟรมถัดไป
        }
    }
    let count = |frames: &[u32]| frames.len() as u64 * header.samples() as u64;
    let (mut skip, mut total) = (0, count(&frames));
    // เฟรมแรกอาจเป็นป้าย "Xing"/"Info" (ไม่ใช่เสียง) ของ LAME บอกด้วยว่าเติมจุดเปล่าไว้หน้า/หลังเท่าไร
    let tag = first + 4 + header.side_size();
    if data.get(tag..tag + 4).is_some_and(|t| t == b"Xing" || t == b"Info") {
        frames.remove(0);
        total = count(&frames);
        let flags = data.get(tag + 7).copied().unwrap_or(0);
        let lame = tag + 8 + [4, 4, 100, 4].iter().enumerate().filter(|(i, _)| flags >> i & 1 == 1).map(|(_, n)| n).sum::<usize>();
        if let Some(b) = data.get(lame + 21..lame + 24).filter(|_| data[lame].is_ascii_alphabetic()) {
            let (before, after) = ((b[0] as usize) << 4 | b[1] as usize >> 4, (b[1] as usize & 15) << 8 | b[2] as usize);
            skip = before + 529; // ตัวถอดเองก็หน่วงอีก 529 จุด
            total = total.saturating_sub((before + after) as u64);
        }
    }
    (!frames.is_empty()).then_some(Info { header, frames, skip, total, title, artist })
}

// ป้ายไม่ได้บอกภาษา: UTF-8 ถ้าอ่านได้ ไม่งั้นไทย (Windows-874) เพลงไทยเก่าส่วนมากเป็นแบบนี้ ไม่งั้น Latin-1
fn plain(b: &[u8]) -> String {
    let b = b.split(|&c| c == 0).next().unwrap_or(&[]);
    let text: String = match core::str::from_utf8(b) {
        Ok(s) => String::from(s),
        Err(_) => {
            let thai = b.iter().filter(|c| **c >= 0x80).count() > 2 && b.iter().all(|c| matches!(c, 0..=0x7F | 0xA1..=0xDA | 0xDF..=0xFB));
            b.iter().map(|&c| if thai && c >= 0x80 { char::from_u32(c as u32 - 0xA0 + 0x0E00).unwrap_or(' ') } else { c as char }).collect()
        }
    };
    text.trim().chars().filter(|c| !c.is_control()).take(80).collect()
}

fn read_id3(tag: &[u8], version: u8, title: &mut String, artist: &mut String) {
    let (id, head) = if version == 2 { (3, 6) } else { (4, 10) };
    let mut at = 0;
    while at + head < tag.len() && tag[at] != 0 {
        let size = match version {
            2 => tag[at + 3..at + 6].iter().fold(0, |n, &x| n << 8 | x as usize),
            3 => tag[at + 4..at + 8].iter().fold(0, |n, &x| n << 8 | x as usize),
            _ => size7(&tag[at + 4..at + 8]),
        };
        let Some(body) = tag.get(at + head..(at + head).saturating_add(size)) else { return };
        let to = match &tag[at..at + id] {
            b"TIT2" | b"TT2" => Some(&mut *title),
            b"TPE1" | b"TP1" => Some(&mut *artist),
            _ => None,
        };
        if let (Some(to), Some((&kind, text))) = (to, body.split_first()) {
            *to = if kind == 1 || kind == 2 {
                let big = kind == 2 && !text.starts_with(&[0xFF, 0xFE]) || text.starts_with(&[0xFE, 0xFF]);
                let units = text.chunks_exact(2).map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
                char::decode_utf16(units.skip_while(|&u| u == 0xFEFF).take_while(|&u| u != 0)).map(|c| c.unwrap_or('?')).filter(|c| !c.is_control()).take(80).collect()
            } else {
                plain(text)
            };
        }
        at += head + size;
    }
}
