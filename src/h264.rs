// h264.rs — ถอดรหัสวิดีโอ H.264 / AVC (ภาพใน .mp4 และเว็บส่วนใหญ่) เขียนเองตาม ITU-T H.264 ไม่พึ่งเคอร์เนล
//
// แนวคิด:
// - ภาพแบ่งเป็นช่อง 16x16 (macroblock) แต่ละช่อง "เดา" ก่อน: จากขอบของช่องข้าง ๆ (ภาพ I) หรือจากภาพก่อน/หลังที่
//   เลื่อนตำแหน่งไป (motion vector, ภาพ P/B) แล้วเก็บเฉพาะส่วนที่เดาผิด เป็นความถี่ (DCT จำนวนเต็ม) ที่ปัดเศษแล้ว
// - ตัวเลขทั้งหมดบีบด้วย CAVLC (ตาราง) หรือ CABAC (เลขฐานเศษส่วนที่ปรับความน่าจะเป็นตามของที่เพิ่งเห็น)
// - วาดครบทั้งภาพแล้วลบรอยต่อระหว่างบล็อก (deblocking) ภาพนั้นถึงจะใช้เป็นต้นแบบของภาพถัดไปได้
// - ผลลัพธ์ต้องตรงกับมาตรฐานทุกบิต ไม่งั้นความผิดสะสมไปเรื่อย ๆ จนถึง keyframe ถัดไป
// - หลายคอร์: Decoder อ่านแค่หัวของภาพ (เร็วมาก) แล้วคืน Job ให้คนเรียกเอาไปทำที่ไหนก็ได้ หลายภาพทำพร้อมกันได้
//   ภาพที่ยืมจากภาพก่อนหน้ารอแค่ "แถวที่จะใช้" ไม่ต้องรอทั้งภาพ (Picture.rows บอกว่าเสร็จถึงแถวไหน)
//   ต้องเริ่ม Job ตามลำดับที่ได้มา: ภาพที่เก่าสุดไม่รอใคร จึงเดินหน้าเสมอ ไม่มีทางรอกันเป็นวง
// - ไฟล์มาจากที่ไหนก็ได้: ค่าผิดกติกา = ทิ้งส่วนนั้นของภาพ ที่ว่างใช้ภาพก่อนแทน
//
// ทำได้: Constrained Baseline, Main, High แบบ 8 บิต 4:2:0 ภาพเต็มเฟรม | ไม่ทำ: interlaced, 10 บิต, 4:4:4, FMO/ASO

use crate::h264_simd as simd;
use crate::h264_tables::*;
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use alloc::vec;
use alloc::vec::Vec;

const ZIGZAG: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const ZIGZAG8: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52,
    45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];
const MAP8: [u8; 63] = [
    0, 1, 2, 3, 4, 5, 5, 4, 4, 3, 3, 4, 4, 4, 5, 5, 4, 4, 4, 4, 3, 3, 6, 7, 7, 7, 8, 9, 10, 9, 8, 7, 7, 6, 11, 12, 13, 11, 6, 7, 8, 9, 14, 10, 9, 8, 6, 11, 12, 13, 11, 6, 9, 14, 10, 9, 11, 12, 13, 11,
    14, 10, 12,
];
const LAST8: [u8; 63] = [
    0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7, 8, 8, 8,
];
// บล็อก 4x4 ลำดับที่ i (แบบ Z) อยู่ช่องไหน
const X4: [usize; 16] = [0, 1, 0, 1, 2, 3, 2, 3, 0, 1, 0, 1, 2, 3, 2, 3];
const Y4: [usize; 16] = [0, 0, 1, 1, 0, 0, 1, 1, 2, 2, 3, 3, 2, 2, 3, 3];
const Z4: [u8; 16] = [0, 1, 4, 5, 2, 3, 6, 7, 8, 9, 12, 13, 10, 11, 14, 15]; // กลับกัน: ช่อง y*4+x → ลำดับ

// ---------- บิต ----------

#[derive(Clone, Copy)]
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    #[inline]
    fn peek(&self, n: u32) -> u32 {
        debug_assert!(n > 0 && n <= 32);
        let byte = self.at / 8;
        let word = match self.data.get(byte..byte + 8) {
            Some(b) => u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
            None => (0..8).fold(0, |v, i| v << 8 | *self.data.get(byte + i).unwrap_or(&0) as u64),
        };
        (word << (self.at % 8) >> (64 - n)) as u32
    }
    #[inline]
    fn get(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let v = self.peek(n);
        self.at += n as usize;
        v
    }
    #[inline]
    fn flag(&mut self) -> bool {
        self.get(1) == 1
    }
    #[inline]
    fn ue(&mut self) -> u32 {
        let zeros = self.peek(32).leading_zeros();
        if zeros >= 32 {
            self.at += 64;
            return u32::MAX;
        }
        self.at += zeros as usize;
        (self.get(zeros + 1) as u64 - 1) as u32
    }
    #[inline]
    fn se(&mut self) -> i32 {
        let v = self.ue();
        let half = (v / 2 + v % 2) as i32;
        if v % 2 == 1 { half } else { -half }
    }
    fn over(&self) -> bool {
        self.at > self.data.len() * 8
    }
    // ยังมีข้อมูลก่อนบิตปิดท้าย (1 แล้วตามด้วย 0) ไหม
    fn more(&self) -> bool {
        let Some(last) = self.data.iter().rposition(|&b| b != 0) else { return false };
        self.at < last * 8 + 7 - self.data[last].trailing_zeros() as usize
    }
}

// ---------- ตารางรหัส CAVLC: 8 บิตแรกเปิดตาราง ที่เหลือค้น ----------

struct Vlc {
    fast: [(u8, u8); 256],
    long: Vec<(u16, u8, u8)>, // (รหัสชิดซ้าย 16 บิต, ความยาว, ค่า)
}

impl Vlc {
    fn new(codes: &[(u8, u16, u8)]) -> Vlc {
        let mut v = Vlc { fast: [(0, 0); 256], long: Vec::new() };
        for &(len, code, value) in codes {
            if len <= 8 {
                let from = (code as usize) << (8 - len);
                v.fast[from..from + (1 << (8 - len))].fill((len, value));
            } else {
                v.long.push((code << (16 - len), len, value));
            }
        }
        v.long.sort_unstable();
        v
    }
    #[inline]
    fn read(&self, b: &mut Bits) -> u32 {
        let word = b.peek(16) as u16;
        let (len, value) = self.fast[(word >> 8) as usize];
        if len > 0 {
            b.at += len as usize;
            return value as u32;
        }
        match self.long.partition_point(|c| c.0 <= word).checked_sub(1) {
            Some(i) => {
                b.at += self.long[i].1 as usize;
                self.long[i].2 as u32
            }
            None => {
                b.at += 1 << 30; // ไม่มีรหัสนี้: ถือว่าอ่านเกินท้าย
                0
            }
        }
    }
}

struct Tables {
    token: [Vlc; 5],
    zeros: [Vlc; 15],
    zeros_dc: [Vlc; 3],
    runs: [Vlc; 7],
}

// ---------- CABAC ----------

struct Cabac<'a> {
    data: &'a [u8],
    next: usize, // ไบต์ถัดไปที่จะเติม
    range: u32,
    value: u64,
    spare: u32, // จำนวนบิตที่เติมล่วงหน้าไว้ใน value
    state: [(u8, u8); 460], // (ความมั่นใจ, ค่าที่น่าจะเป็น)
}

impl<'a> Cabac<'a> {
    fn start(&mut self, data: &'a [u8], at: usize) {
        (self.data, self.next, self.range, self.value, self.spare) = (data, at, 510, 0, 0);
        for _ in 0..5 {
            self.value = self.value << 8 | self.byte();
        }
        self.spare = 40 - 9;
    }
    #[inline]
    fn byte(&mut self) -> u64 {
        self.next += 1;
        self.data.get(self.next - 1).copied().unwrap_or(0) as u64
    }
    #[inline]
    fn fill(&mut self) {
        if self.spare < 16 {
            self.value = match self.data.get(self.next..self.next + 4) {
                Some(b) => {
                    self.next += 4;
                    self.value << 32 | u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64
                }
                None => (0..4).fold(self.value, |v, _| v << 8 | self.byte()),
            };
            self.spare += 32;
        }
    }
    fn over(&self) -> bool {
        self.next > self.data.len() + 16
    }
    #[inline]
    fn bit(&mut self, ctx: usize) -> bool {
        self.fill();
        let (state, likely) = self.state[ctx];
        let small = RANGE_LPS[state as usize & 63][(self.range >> 6 & 3) as usize] as u32;
        let big = self.range - small;
        let line = (big as u64) << self.spare;
        let (range, bit) = if self.value < line {
            self.state[ctx].0 = NEXT_STATE[state as usize & 63].1;
            (big, likely)
        } else {
            self.value -= line;
            self.state[ctx] = (NEXT_STATE[state as usize & 63].0, if state == 0 { likely ^ 1 } else { likely });
            (small, likely ^ 1)
        };
        let shift = range.leading_zeros() - 23;
        self.range = range << shift;
        self.spare -= shift;
        bit == 1
    }
    #[inline]
    fn n(&mut self, ctx: usize) -> u32 {
        self.bit(ctx) as u32
    }
    #[inline]
    fn plain(&mut self) -> bool {
        self.fill();
        self.spare -= 1;
        let line = (self.range as u64) << self.spare;
        if self.value >= line {
            self.value -= line;
            return true;
        }
        false
    }
    fn end(&mut self) -> bool {
        self.fill();
        self.range -= 2;
        if self.value >= (self.range as u64) << self.spare {
            return true;
        }
        if self.range < 256 {
            self.range <<= 1;
            self.spare -= 1;
        }
        false
    }
}

// ---------- หัว: SPS, PPS ----------

struct Sps {
    frame_num_bits: u32,
    poc_type: u32,
    poc_bits: u32,
    poc_zero: bool,
    poc_non_ref: i32,
    poc_top_bottom: i32,
    poc_cycle: Vec<i32>,
    refs: usize,
    gaps: bool,
    w: usize, // จำนวน macroblock
    h: usize,
    frames_only: bool,
    mbaff: bool,
    direct8: bool,
    crop: [usize; 4], // ซ้าย ขวา บน ล่าง (พิกเซล)
    scale4: [[u8; 16]; 6],
    scale8: [[u8; 64]; 2],
}

struct Pps {
    sps: usize,
    cabac: bool,
    poc_present: bool,
    refs: [u32; 2],
    weighted: bool,
    bi_mode: u32,
    qp: i32,
    chroma: [i32; 2],
    deblock_present: bool,
    constrained: bool,
    redundant: bool,
    t8: bool,
    level4: Box<[[[i32; 16]; 52]; 6]>, // ตัวคูณกลับ (ยังไม่เลื่อนบิต) ตาม qp
    level8: Box<[[[i32; 64]; 52]; 2]>,
}

fn scaling_list<const N: usize>(b: &mut Bits, scan: &[u8; N], usual: &[u8; N], before: &[u8; N]) -> [u8; N] {
    if !b.flag() {
        return *before;
    }
    let (mut last, mut next) = (8i32, 8i32);
    let mut out = [0; N];
    for i in 0..N {
        if next != 0 {
            next = (last + b.se() % 256 + 256) % 256;
            if i == 0 && next == 0 {
                return *usual;
            }
        }
        if next != 0 {
            last = next;
        }
        out[scan[i] as usize] = last as u8;
    }
    out
}

fn read_scaling(b: &mut Bits, lists8: usize, base4: [&[u8; 16]; 2], base8: [&[u8; 64]; 2]) -> ([[u8; 16]; 6], [[u8; 64]; 2]) {
    let (mut four, mut eight) = ([[16; 16]; 6], [[16; 64]; 2]);
    for i in 0..6 {
        let before = if i % 3 == 0 { *base4[i / 3] } else { four[i - 1] };
        four[i] = scaling_list(b, &ZIGZAG, if i < 3 { &SCALE4_INTRA } else { &SCALE4_INTER }, &before);
    }
    for i in 0..2 {
        eight[i] = if i < lists8 { scaling_list(b, &ZIGZAG8, if i == 0 { &SCALE8_INTRA } else { &SCALE8_INTER }, base8[i]) } else { *base8[i] };
    }
    (four, eight)
}

fn read_sps(data: &[u8]) -> Option<(usize, Sps)> {
    let mut b = Bits { data, at: 0 };
    let profile = b.get(8);
    b.get(16);
    let id = b.ue() as usize;
    let mut s = Sps {
        frame_num_bits: 0, poc_type: 0, poc_bits: 0, poc_zero: false, poc_non_ref: 0, poc_top_bottom: 0, poc_cycle: Vec::new(), refs: 0, gaps: false, w: 0, h: 0, frames_only: true, mbaff: false,
        direct8: false, crop: [0; 4], scale4: [[16; 16]; 6], scale8: [[16; 64]; 2],
    };
    if matches!(profile, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134) {
        if b.ue() != 1 || b.ue() != 0 || b.ue() != 0 {
            return None; // ไม่ใช่ 4:2:0 8 บิต
        }
        b.flag();
        if b.flag() {
            (s.scale4, s.scale8) = read_scaling(&mut b, 2, [&SCALE4_INTRA, &SCALE4_INTER], [&SCALE8_INTRA, &SCALE8_INTER]);
        }
    }
    s.frame_num_bits = b.ue().checked_add(4).filter(|n| *n <= 16)?;
    s.poc_type = b.ue();
    match s.poc_type {
        0 => s.poc_bits = b.ue().checked_add(4).filter(|n| *n <= 16)?,
        1 => {
            s.poc_zero = b.flag();
            s.poc_non_ref = b.se();
            s.poc_top_bottom = b.se();
            let n = b.ue();
            if n > 255 {
                return None;
            }
            s.poc_cycle = (0..n).map(|_| b.se()).collect();
        }
        2 => {}
        _ => return None,
    }
    s.refs = b.ue() as usize;
    s.gaps = b.flag();
    s.w = (b.ue() as usize).checked_add(1)?;
    s.h = (b.ue() as usize).checked_add(1)?;
    s.frames_only = b.flag();
    if !s.frames_only {
        s.mbaff = b.flag();
        s.h = s.h.checked_mul(2)?;
    }
    s.direct8 = b.flag();
    if b.flag() {
        let unit = if s.frames_only { 2 } else { 4 };
        for (i, c) in s.crop.iter_mut().enumerate() {
            *c = (b.ue() as usize).checked_mul(if i < 2 { 2 } else { unit })?;
        }
    }
    let fits = |a: usize, b: usize, all: usize| a.checked_add(b).is_some_and(|n| n < all);
    let good = id < 32 && s.refs <= 16 && s.w <= 512 && s.h <= 512 && s.w * s.h <= 36864 && fits(s.crop[0], s.crop[1], s.w * 16) && fits(s.crop[2], s.crop[3], s.h * 16);
    (good && !b.over()).then_some((id, s))
}

fn read_pps(data: &[u8], sets: &[Option<Arc<Sps>>]) -> Option<(usize, Pps)> {
    let mut b = Bits { data, at: 0 };
    let id = b.ue() as usize;
    let sps = b.ue() as usize;
    let s = sets.get(sps)?.as_ref()?;
    let cabac = b.flag();
    let poc_present = b.flag();
    if b.ue() != 0 {
        return None; // FMO
    }
    let refs = [b.ue().checked_add(1)?, b.ue().checked_add(1)?];
    let weighted = b.flag();
    let bi_mode = b.get(2);
    let qp = 26 + b.se();
    b.se();
    let c = b.se();
    let mut p = Pps {
        sps, cabac, poc_present, refs, weighted, bi_mode, qp, chroma: [c, c], deblock_present: b.flag(), constrained: b.flag(), redundant: b.flag(), t8: false,
        level4: Box::new([[[0; 16]; 52]; 6]), level8: Box::new([[[0; 64]; 52]; 2]),
    };
    let (mut four, mut eight) = (s.scale4, s.scale8);
    if b.more() {
        p.t8 = b.flag();
        if b.flag() {
            (four, eight) = read_scaling(&mut b, if p.t8 { 2 } else { 0 }, [&s.scale4[0], &s.scale4[3]], [&s.scale8[0], &s.scale8[1]]);
        }
        p.chroma[1] = b.se();
    }
    if id > 255 || b.over() || refs.iter().any(|&r| r > 32) || !(0..=51).contains(&qp) || p.chroma.iter().any(|c| !(-12..=12).contains(c)) {
        return None;
    }
    const V4: [[i32; 3]; 6] = [[10, 16, 13], [11, 18, 14], [13, 20, 16], [14, 23, 18], [16, 25, 20], [18, 29, 23]];
    const V8: [[i32; 6]; 6] = [[20, 18, 32, 19, 25, 24], [22, 19, 35, 21, 28, 26], [26, 23, 42, 24, 33, 31], [28, 25, 45, 26, 35, 33], [32, 28, 51, 30, 40, 38], [36, 32, 58, 34, 46, 43]];
    for qp in 0..52 {
        for i in 0..16 {
            let kind = match (i % 4 % 2, i / 4 % 2) { (0, 0) => 0, (1, 1) => 1, _ => 2 };
            for list in 0..6 {
                p.level4[list][qp][i] = four[list][i] as i32 * V4[qp % 6][kind];
            }
        }
        for i in 0..64 {
            let (x, y) = (i % 8, i / 8);
            let kind = match (x % 4, y % 4) {
                (0, 0) => 0,
                (1 | 3, 1 | 3) => 1,
                (2, 2) => 2,
                (0, 1 | 3) | (1 | 3, 0) => 3,
                (0, 2) | (2, 0) => 4,
                _ => 5,
            };
            for list in 0..2 {
                p.level8[list][qp][i] = eight[list][i] as i32 * V8[qp % 6][kind];
            }
        }
    }
    Some((id, p))
}

// ---------- ภาพ ----------

type Mv = [i16; 2];

pub struct Picture {
    pub w: usize, // พิกเซลที่เก็บ (หาร 16 ลงตัว) = ความยาวแถวของ y; ของสีครึ่งหนึ่ง
    pub h: usize,
    pub crop: [usize; 4], // ซ้าย ขวา บน ล่าง
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    rows: AtomicUsize, // แถวของ y ที่เสร็จแล้ว ไม่มีใครแก้อีก (DONE = ทั้งภาพ)
    id: i32,
    poc: i32,
    mv: [Vec<Mv>; 2],  // ต่อบล็อก 4x4
    refi: [Vec<i8>; 2], // ต่อบล็อก 8x8: ลำดับในรายการ (-1 ไม่ใช้)
    refp: [Vec<i32>; 2], // ต่อบล็อก 8x8: id ของภาพ
}

const DONE: usize = usize::MAX;

impl Picture {
    // ถอดเสร็จทั้งภาพแล้ว เอาไปแสดงได้
    pub fn done(&self) -> bool {
        self.rows.load(Ordering::Acquire) == DONE
    }

    // รอจนแถวที่ต่ำกว่า need เสร็จ false = คนเรียกให้เลิกรอ
    #[inline]
    fn wait(&self, need: usize, pause: Pause) -> bool {
        let mut turn = 0;
        while self.rows.load(Ordering::Acquire) < need {
            if !pause(turn) {
                return false;
            }
            turn += 1;
        }
        true
    }

    fn new(w: usize, h: usize) -> Picture {
        Picture {
            w: w * 16, h: h * 16, crop: [0; 4], y: vec![0; w * h * 256], u: vec![128; w * h * 64], v: vec![128; w * h * 64], rows: AtomicUsize::new(DONE), id: 0, poc: 0,
            mv: [vec![[0; 2]; w * h * 16], vec![[0; 2]; w * h * 16]], refi: [vec![-1; w * h * 4], vec![-1; w * h * 4]], refp: [vec![-1; w * h * 4], vec![-1; w * h * 4]],
        }
    }
    // ขนาดที่ควรแสดง
    pub fn size(&self) -> (usize, usize) {
        (self.w - self.crop[0] - self.crop[1], self.h - self.crop[2] - self.crop[3])
    }
}

#[derive(Clone)]
struct Kept {
    pic: Arc<Picture>,
    num: i32,          // frame_num
    long: Option<u32>, // เลขระยะยาว
}

#[derive(Clone)]
struct Ref {
    pic: Arc<Picture>,
    long: bool,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Kind {
    #[default]
    Inter,
    I4,
    I8,
    I16,
    Pcm,
}

// สิ่งที่ช่องข้าง ๆ ต้องรู้เกี่ยวกับ macroblock นี้
#[derive(Clone, Copy, Default)]
struct Mb {
    slice: u32, // 0 = ยังไม่ถอด
    kind: Kind,
    skip: bool,
    direct: bool, // B_Direct_16x16 หรือ B_Skip
    t8: bool,
    whole: bool, // ทั้งช่องเลื่อนเท่ากัน
    qp: i8,
    qpc: [i8; 2],
    cbp: u8,       // บิต 0-3 luma, 4-5 สี
    dc: u8,        // CABAC: DC ของ luma, cb, cr มีค่าไหม
    chroma_mode: u8,
    direct8: u8,   // บล็อก 8x8 ไหนเป็น direct
    nnz: [u8; 24], // จำนวนค่าในบล็อก 4x4 (y*4+x; cb 16.., cr 20..)
    modes: [i8; 16],
    mvd: [[[u8; 2]; 16]; 2],
}

struct Weights {
    log: [u32; 2], // luma, สี
    w: [[[(i32, i32); 3]; 32]; 2], // (น้ำหนัก, บวกเพิ่ม)
}

struct Slice {
    number: u32,
    b: bool,
    intra: bool,
    refs: [Vec<Ref>; 2],
    weights: Option<Box<Weights>>,
    spatial: bool,
    // deblocking
    filter: u32,
    alpha: i32,
    beta: i32,
}

struct Head {
    first: usize,
    frame_num: i32,
    idr: bool,
    idr_id: u32,
    ref_idc: u32,
    poc_low: i32,
    poc_delta: [i32; 3],
    pps: usize,
}

// ระหว่างรอแถวของภาพอื่น: ทำอะไรดี (รอมากี่รอบแล้ว) คืน false = ไม่ต้องรอแล้ว เลิกถอด
pub type Pause<'a> = &'a dyn Fn(u32) -> bool;

// หนึ่ง slice ที่อ่านหัวแล้ว เหลือถอดเนื้อ
struct Part {
    data: Vec<u8>,
    at: usize, // บิตแรกของเนื้อ
    first: usize,
    init: usize,
    qp: i32,
    count: [u32; 2],
    implicit: Vec<i32>,
    scale: Vec<Option<i32>>,
    slice: Slice,
    sps: Arc<Sps>,
    pps: Arc<Pps>,
}

// เนื้อของหนึ่งภาพที่รอถอด
pub struct Job {
    pic: Arc<Picture>,
    parts: Vec<Part>,
    from: Option<Arc<Picture>>, // ใช้อุดส่วนที่หาย
    tables: Arc<Tables>,
    broken: Arc<AtomicU32>,
    w: usize,
    h: usize,
}

struct Current {
    pic: Picture,
    slices: Vec<Part>,
    head: Head,
    w: usize,
    h: usize,
    marks: Vec<(u32, u32, u32)>, // MMCO
    long_idr: bool,
    tops: [i32; 2],
}

pub struct Decoder {
    tables: Arc<Tables>,
    sps: Vec<Option<Arc<Sps>>>,
    pps: Vec<Option<Arc<Pps>>>,
    length_size: usize,
    kept: Vec<Kept>,
    pool: Vec<Arc<Picture>>,
    jobs: Vec<Job>,
    now: Option<Current>,
    next_id: i32,
    // ความจำของ POC
    before_poc: (i32, i32), // (msb, lsb) ของภาพอ้างอิงก่อนหน้า
    before_num: i32,
    before_offset: i32,
    before_ref_num: i32,
    reset5: bool,
    pub skip_unused: bool, // เครื่องตามไม่ทัน: ทิ้งภาพที่ไม่มีใครอ้างถึง
    broken: Arc<AtomicU32>, // ส่วนของภาพที่ถอดไม่ได้
}

fn unescape(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

impl Decoder {
    // config = เนื้อในกล่อง avcC
    pub fn new(config: &[u8]) -> Option<Decoder> {
        let mut d = Decoder {
            tables: Arc::new(Tables {
                token: core::array::from_fn(|i| Vlc::new(TOKENS[i])),
                zeros: core::array::from_fn(|i| Vlc::new(ZEROS[i])),
                zeros_dc: core::array::from_fn(|i| Vlc::new(ZEROS_DC[i])),
                runs: core::array::from_fn(|i| Vlc::new(RUNS[i])),
            }),
            sps: vec![None; 32],
            pps: vec![None; 256],
            length_size: (*config.get(4)? & 3) as usize + 1,
            kept: Vec::new(),
            pool: Vec::new(),
            jobs: Vec::new(),
            now: None,
            next_id: 1,
            before_poc: (0, 0),
            before_num: 0,
            before_offset: 0,
            before_ref_num: 0,
            reset5: false,
            skip_unused: false,
            broken: Arc::new(AtomicU32::new(0)),
        };
        let mut at = 5;
        for mask in [31, 255] {
            let count = *config.get(at)? & mask;
            at += 1;
            for _ in 0..count {
                let n = (*config.get(at)? as usize) << 8 | *config.get(at + 1)? as usize;
                d.nal(config.get(at + 2..at + 2 + n)?);
                at += 2 + n;
            }
        }
        d.sps.iter().any(|s| s.is_some()).then_some(d)
    }

    pub fn size(&self) -> Option<(usize, usize)> {
        let s = self.sps.iter().flatten().next()?;
        Some((s.w * 16 - s.crop[0] - s.crop[1], s.h * 16 - s.crop[2] - s.crop[3]))
    }

    // ก่อนกระโดดไป keyframe อื่น
    pub fn reset(&mut self) {
        self.now = None;
        self.kept.clear();
    }

    #[allow(dead_code)] // tools/mediatest
    pub fn broken(&self) -> u32 {
        self.broken.load(Ordering::Relaxed)
    }

    // หนึ่ง sample ของ MP4 = หนึ่งภาพ ภาพที่ได้ยังไม่มีเนื้อจนกว่างานใน jobs จะเสร็จ (Picture::done)
    pub fn decode(&mut self, sample: &[u8], jobs: &mut Vec<Job>) -> Option<Arc<Picture>> {
        let mut at = 0;
        while let Some(head) = sample.get(at..at + self.length_size) {
            let n = head.iter().fold(0usize, |v, &b| v << 8 | b as usize);
            at += self.length_size;
            let end = at.saturating_add(n).min(sample.len());
            self.nal(&sample[at..end]);
            at = end;
        }
        let pic = self.finish();
        jobs.append(&mut self.jobs);
        pic
    }

    fn nal(&mut self, nal: &[u8]) {
        let Some(&head) = nal.first() else { return };
        let (ref_idc, kind) = ((head >> 5 & 3) as u32, head & 31);
        match kind {
            1 | 5 => {
                if ref_idc == 0 && self.skip_unused {
                    return;
                }
                if self.slice(unescape(&nal[1..]), ref_idc, kind == 5).is_none() {
                    self.broken.fetch_add(1, Ordering::Relaxed);
                }
            }
            7 => {
                if let Some((id, s)) = read_sps(&unescape(&nal[1..])) {
                    self.sps[id] = Some(Arc::new(s));
                }
            }
            8 => {
                if let Some((id, p)) = read_pps(&unescape(&nal[1..]), &self.sps) {
                    self.pps[id] = Some(Arc::new(p));
                }
            }
            _ => {}
        }
    }

    fn fresh(&mut self, w: usize, h: usize) -> Picture {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        // ภาพเก่าที่ไม่มีใครถือแล้ว = ใช้หน่วยความจำเดิม
        let mut p = None;
        while let Some(i) = self.pool.iter().position(|p| Arc::strong_count(p) == 1) {
            if let Ok(old) = Arc::try_unwrap(self.pool.swap_remove(i)) {
                if old.w == w * 16 && old.h == h * 16 {
                    p = Some(old);
                    break;
                }
            }
        }
        let mut p = p.unwrap_or_else(|| Picture::new(w, h));
        p.id = self.next_id;
        p.rows = AtomicUsize::new(0);
        p
    }

    fn slice(&mut self, data: Vec<u8>, ref_idc: u32, idr: bool) -> Option<()> {
        let mut b = Bits { data: &data, at: 0 };
        let first = b.ue() as usize;
        let kind = b.ue() % 5;
        let pps_id = b.ue() as usize;
        let pps = self.pps.get(pps_id)?.clone()?;
        let sps = self.sps[pps.sps].clone()?;
        if kind > 2 {
            return None; // SP/SI
        }
        let frame_num = b.get(sps.frame_num_bits) as i32;
        if !sps.frames_only && b.flag() || sps.mbaff {
            return None; // interlaced
        }
        let mut head = Head { first, frame_num, idr, idr_id: 0, ref_idc, poc_low: 0, poc_delta: [0; 3], pps: pps_id };
        if idr {
            head.idr_id = b.ue();
        }
        if sps.poc_type == 0 {
            head.poc_low = b.get(sps.poc_bits) as i32;
            if pps.poc_present {
                head.poc_delta[0] = b.se();
            }
        } else if sps.poc_type == 1 && !sps.poc_zero {
            head.poc_delta[1] = b.se();
            if pps.poc_present {
                head.poc_delta[2] = b.se();
            }
        }
        if pps.redundant && b.ue() > 0 {
            return Some(()); // สำเนาสำรอง
        }
        if first >= sps.w * sps.h {
            return None;
        }
        // ภาพใหม่ไหม
        let same = self.now.as_ref().is_some_and(|n| {
            let o = &n.head;
            o.frame_num == frame_num && o.pps == pps_id && (o.ref_idc == 0) == (ref_idc == 0) && o.idr == idr && o.idr_id == head.idr_id && o.poc_low == head.poc_low && o.poc_delta == head.poc_delta && first != o.first
        });
        if !same {
            self.finish();
            self.begin(head, &sps)?;
        }
        let max_num = 1 << sps.frame_num_bits;

        let is_b = kind == 1;
        let spatial = is_b && b.flag();
        let mut count = pps.refs;
        if kind != 2 && b.flag() {
            count[0] = b.ue().checked_add(1)?;
            if is_b {
                count[1] = b.ue().checked_add(1)?;
            }
        }
        if count.iter().any(|&c| c > 32) {
            return None;
        }
        let mut refs = [Vec::new(), Vec::new()];
        if kind != 2 {
            refs = self.lists(is_b, frame_num, max_num);
            for (l, list) in refs.iter_mut().enumerate().take(1 + is_b as usize) {
                let count = count[l] as usize;
                list.truncate(count);
                if b.flag() {
                    self.reorder(&mut b, list, count, frame_num, max_num)?;
                }
                let spare = list.first().cloned().or_else(|| self.kept.last().map(|k| Ref { pic: k.pic.clone(), long: false }))?;
                list.resize(count, spare);
            }
        }
        let mut weights = None;
        if (pps.weighted && kind == 0) || (pps.bi_mode == 1 && is_b) {
            let mut w = Weights { log: [b.ue(), b.ue()], w: [[[(0, 0); 3]; 32]; 2] };
            if w.log.iter().any(|&l| l > 7) {
                return None;
            }
            for l in 0..1 + is_b as usize {
                for r in 0..count[l] as usize {
                    let usual = |c: usize| (1 << w.log[c.min(1)], 0);
                    let mut one = [usual(0), usual(1), usual(2)];
                    if b.flag() {
                        one[0] = (b.se(), b.se());
                    }
                    if b.flag() {
                        one[1] = (b.se(), b.se());
                        one[2] = (b.se(), b.se());
                    }
                    if one.iter().any(|o| !(-128..=128).contains(&o.0) || !(-128..=127).contains(&o.1)) {
                        return None;
                    }
                    w.w[l][r] = one;
                }
            }
            weights = Some(Box::new(w));
        }
        let mut marks = Vec::new();
        let mut long_idr = false;
        if ref_idc != 0 {
            if idr {
                b.flag();
                long_idr = b.flag();
            } else if b.flag() {
                for _ in 0..66 {
                    let op = b.ue();
                    let one = if matches!(op, 1..=4 | 6) { b.ue() } else { 0 };
                    let two = if op == 3 { b.ue() } else { 0 };
                    if op == 0 {
                        break;
                    }
                    marks.push((op, one, two));
                }
            } else {
                marks.push((0, 0, 0)); // แบบเลื่อนหน้าต่าง
            }
        }
        let init = if pps.cabac && kind != 2 { b.ue() as usize + 1 } else { 0 };
        let qp = pps.qp + b.se().clamp(-100, 100);
        let (mut filter, mut alpha, mut beta) = (0, 0, 0);
        if pps.deblock_present {
            filter = b.ue();
            if filter != 1 {
                alpha = b.se().checked_mul(2)?;
                beta = b.se().checked_mul(2)?;
            }
        }
        if b.over() || init > 3 || !(0..=51).contains(&qp) || filter > 2 || alpha.abs() > 12 || beta.abs() > 12 {
            return None;
        }
        // implicit weights ต้องใช้ POC ของภาพนี้ จึงคิดตอนนี้
        let now = self.now.as_mut()?;
        if is_b && pps.bi_mode == 2 {
            weights = None;
        }
        let number = now.slices.len() as u32 + 1;
        if now.marks.is_empty() {
            now.marks = marks;
            now.long_idr = long_idr;
        }
        let poc = now.pic.poc;
        let mut implicit = Vec::new();
        let mut scale = Vec::new();
        if is_b {
            for r0 in &refs[0] {
                for r1 in &refs[1] {
                    let s = distance_scale(poc, &r0.pic, &r1.pic);
                    let w1 = match s {
                        Some(s) if !r0.long && !r1.long && (-64..=128).contains(&(s >> 2)) => s >> 2,
                        _ => 32,
                    };
                    implicit.push(w1);
                }
                scale.push(if r0.long { None } else { distance_scale(poc, &r0.pic, &refs[1][0].pic) });
            }
        }
        let slice = Slice { number, b: is_b, intra: kind == 2, refs, weights, spatial, filter, alpha, beta };
        let implicit = if pps.bi_mode == 2 { implicit } else { Vec::new() };
        let at = b.at;
        now.slices.push(Part { data, at, first, init, qp, count, implicit, scale, slice, sps, pps });
        Some(())
    }

    fn begin(&mut self, head: Head, sps: &Arc<Sps>) -> Option<()> {
        let max_num = 1 << sps.frame_num_bits;
        if self.kept.first().is_some_and(|k| k.pic.w != sps.w * 16 || k.pic.h != sps.h * 16) {
            self.kept.clear();
        }
        if head.idr {
            self.before_poc = (0, 0);
            self.before_ref_num = 0;
        } else if head.frame_num != self.before_ref_num && head.frame_num != (self.before_ref_num + 1) % max_num && !self.kept.is_empty() {
            // เลขภาพกระโดด: ใส่ภาพล่าสุดแทนภาพที่หาย
            let mut num = (self.before_ref_num + 1) % max_num;
            let mut steps = 0;
            while num != head.frame_num && steps < 32 {
                let last = self.kept.iter().max_by_key(|k| k.pic.poc)?.pic.clone();
                self.slide(sps.refs, num, max_num);
                self.kept.push(Kept { pic: last, num, long: None });
                self.before_ref_num = num;
                num = (num + 1) % max_num;
                steps += 1;
            }
        }
        // ลำดับการแสดง (POC)
        let after5 = core::mem::take(&mut self.reset5);
        let offset = if head.idr {
            0
        } else if after5 {
            0
        } else if self.before_num > head.frame_num {
            self.before_offset.wrapping_add(max_num)
        } else {
            self.before_offset
        };
        let (top, bottom);
        match sps.poc_type {
            0 => {
                let max = 1 << sps.poc_bits;
                let (msb, lsb) = self.before_poc;
                let high = if head.poc_low < lsb && lsb - head.poc_low >= max / 2 {
                    msb.wrapping_add(max)
                } else if head.poc_low > lsb && head.poc_low - lsb > max / 2 {
                    msb.wrapping_sub(max)
                } else {
                    msb
                };
                top = high.wrapping_add(head.poc_low);
                bottom = top.wrapping_add(head.poc_delta[0]);
                if head.ref_idc != 0 {
                    self.before_poc = (high, head.poc_low);
                }
            }
            1 => {
                let n = sps.poc_cycle.len() as i32;
                let mut abs = if n != 0 { offset.wrapping_add(head.frame_num) } else { 0 };
                if head.ref_idc == 0 && abs > 0 {
                    abs -= 1;
                }
                let mut expected = 0i32;
                if abs > 0 {
                    let sum = sps.poc_cycle.iter().fold(0i32, |s, &v| s.wrapping_add(v));
                    expected = ((abs - 1) / n).wrapping_mul(sum);
                    for v in &sps.poc_cycle[..=((abs - 1) % n) as usize] {
                        expected = expected.wrapping_add(*v);
                    }
                }
                if head.ref_idc == 0 {
                    expected = expected.wrapping_add(sps.poc_non_ref);
                }
                top = expected.wrapping_add(head.poc_delta[1]);
                bottom = top.wrapping_add(sps.poc_top_bottom).wrapping_add(head.poc_delta[2]);
            }
            _ => {
                let v = offset.wrapping_add(head.frame_num).wrapping_mul(2);
                top = if head.idr { 0 } else if head.ref_idc == 0 { v.wrapping_sub(1) } else { v };
                bottom = top;
            }
        }
        self.before_num = head.frame_num;
        self.before_offset = offset;
        let mut pic = self.fresh(sps.w, sps.h);
        pic.poc = top.min(bottom);
        pic.crop = sps.crop;
        self.now = Some(Current { pic, slices: Vec::new(), head, w: sps.w, h: sps.h, marks: Vec::new(), long_idr: false, tops: [top, bottom] });
        Some(())
    }

    // เลขภาพที่เทียบกับภาพปัจจุบัน
    fn pic_num(k: &Kept, frame_num: i32, max_num: i32) -> i32 {
        if k.num > frame_num { k.num - max_num } else { k.num }
    }

    fn lists(&self, is_b: bool, frame_num: i32, max_num: i32) -> [Vec<Ref>; 2] {
        let mut short: Vec<&Kept> = self.kept.iter().filter(|k| k.long.is_none()).collect();
        let mut long: Vec<&Kept> = self.kept.iter().filter(|k| k.long.is_some()).collect();
        long.sort_by_key(|k| k.long);
        let refs = |a: &[&Kept], b: &[&Kept]| -> Vec<Ref> { a.iter().chain(b).chain(&long).map(|k| Ref { pic: k.pic.clone(), long: k.long.is_some() }).collect() };
        if !is_b {
            short.sort_by_key(|k| -Self::pic_num(k, frame_num, max_num));
            return [refs(&short, &[]), Vec::new()];
        }
        let poc = self.now.as_ref().map_or(0, |n| n.pic.poc);
        let (mut past, mut future): (Vec<&Kept>, Vec<&Kept>) = short.into_iter().partition(|k| k.pic.poc < poc);
        past.sort_by_key(|k| core::cmp::Reverse(k.pic.poc));
        future.sort_by_key(|k| k.pic.poc);
        let (a, mut b) = (refs(&past, &future), refs(&future, &past));
        if b.len() > 1 && a.iter().zip(&b).all(|(x, y)| Arc::ptr_eq(&x.pic, &y.pic)) {
            b.swap(0, 1);
        }
        [a, b]
    }

    fn reorder(&self, b: &mut Bits, list: &mut Vec<Ref>, count: usize, frame_num: i32, max_num: i32) -> Option<()> {
        let mut guess = frame_num;
        for at in 0..=count {
            let op = b.ue();
            if op == 3 {
                return Some(());
            }
            let v = b.ue();
            if at == count || op > 2 || v > 1 << 20 {
                return None;
            }
            let found = if op == 2 {
                self.kept.iter().find(|k| k.long == Some(v))
            } else {
                let step = v as i32 + 1;
                guess = (if op == 0 { guess - step } else { guess + step }).rem_euclid(max_num);
                let wanted = if guess > frame_num { guess - max_num } else { guess };
                self.kept.iter().find(|k| k.long.is_none() && Self::pic_num(k, frame_num, max_num) == wanted)
            };
            // หาไม่เจอ (ภาพหาย): ใช้ภาพล่าสุดแทน
            let k = found.or(self.kept.last())?;
            let r = Ref { pic: k.pic.clone(), long: k.long.is_some() };
            let from = list.iter().skip(at).position(|o| Arc::ptr_eq(&o.pic, &r.pic) && o.long == r.long).map(|i| i + at);
            if let Some(i) = from {
                list.remove(i);
            }
            list.insert(at.min(list.len()), r);
            list.truncate(count);
        }
        None
    }

    fn slide(&mut self, most: usize, frame_num: i32, max_num: i32) {
        while self.kept.len() >= most.max(1) {
            let oldest = (0..self.kept.len()).filter(|&i| self.kept[i].long.is_none()).min_by_key(|&i| Self::pic_num(&self.kept[i], frame_num, max_num));
            self.kept.remove(oldest.unwrap_or(0));
        }
    }

    // หัวของภาพครบแล้ว: เก็บเป็นต้นแบบ และส่งเนื้อไปให้ถอด (ภาพถัดไปอ้างถึงได้เลย เดี๋ยวคนถอดรอกันเอง)
    fn finish(&mut self) -> Option<Arc<Picture>> {
        let now = self.now.take()?;
        let sps = self.pps[now.head.pps].as_ref().and_then(|p| self.sps[p.sps].clone())?;
        let from = self.kept.iter().max_by_key(|k| (k.pic.poc <= now.pic.poc, k.pic.poc)).map(|k| k.pic.clone());
        let max_num = 1 << sps.frame_num_bits;
        let (num, head) = (now.head.frame_num, &now.head);
        let mut long = None;
        let mut pic = now.pic;
        if head.ref_idc != 0 {
            self.before_ref_num = num;
            if head.idr {
                self.kept.clear();
                long = now.long_idr.then_some(0);
            }
            for &(op, one, two) in &now.marks {
                let target = num.wrapping_sub(one as i32).wrapping_sub(1);
                let short = |k: &Kept| k.long.is_none() && Self::pic_num(k, num, max_num) == target;
                match op {
                    0 => self.slide(sps.refs, num, max_num),
                    1 => self.kept.retain(|k| !short(k)),
                    2 => self.kept.retain(|k| k.long != Some(one)),
                    3 => {
                        self.kept.retain(|k| k.long != Some(two));
                        if let Some(k) = self.kept.iter_mut().find(|k| k.long.is_none() && Self::pic_num(k, num, max_num) == target) {
                            k.long = Some(two);
                        }
                    }
                    4 => self.kept.retain(|k| k.long.is_none_or(|l| l < one)),
                    5 => {
                        self.kept.clear();
                        self.reset5 = true;
                    }
                    6 => {
                        self.kept.retain(|k| k.long != Some(one));
                        long = Some(one);
                    }
                    _ => {}
                }
            }
            if self.reset5 {
                let low = now.tops[0].min(now.tops[1]);
                pic.poc = pic.poc.wrapping_sub(low);
                self.before_poc = (0, now.tops[0].wrapping_sub(low));
                self.before_num = 0;
                self.before_ref_num = 0;
                self.before_offset = 0;
            }
        }
        let keep = head.ref_idc != 0;
        let num = if self.reset5 { 0 } else { num };
        let pic = Arc::new(pic);
        self.jobs.push(Job { pic: pic.clone(), parts: now.slices, from, tables: self.tables.clone(), broken: self.broken.clone(), w: now.w, h: now.h });
        if keep {
            while self.kept.len() >= sps.refs.max(1) {
                self.slide(sps.refs, num, max_num); // ตัวเข้ารหัสไม่ยอมลบเอง
            }
            self.kept.push(Kept { pic: pic.clone(), num, long });
        }
        if self.pool.len() < 40 {
            self.pool.push(pic.clone());
        }
        Some(pic)
    }
}

// ---------- ถอดเนื้อของหนึ่งภาพ ----------

// ความจำชั่วคราว ใช้ซ้ำระหว่างภาพได้
#[derive(Default)]
pub struct Scratch(Vec<Mb>);

impl Job {
    pub fn run(self, scratch: &mut Scratch, pause: Pause) {
        let (mw, total) = (self.w, self.w * self.h);
        let mbs = &mut scratch.0;
        mbs.clear();
        mbs.resize(total, Mb::default());
        // SAFETY: Job ของภาพหนึ่งมีอันเดียว จึงมีคนเขียนคนเดียว คนอื่นที่ถือภาพนี้อ่านเฉพาะแถวที่ประกาศใน rows แล้ว
        // ซึ่งตั้งแต่นั้นเราไม่เขียนอีก (ตัว struct เองไม่มีใครแก้ แก้แค่เนื้อใน Vec)
        let pic = unsafe { &mut *(Arc::as_ptr(&self.pic) as *mut Picture) };
        // slice เรียงจากบนลงล่างตามปกติ: ลบรอยต่อและประกาศแถวที่เสร็จไปพร้อมกันได้ ไม่เรียง: ทำตอนจบทีเดียว
        let ordered = self.parts.windows(2).all(|p| p[0].first < p[1].first);
        let (mut pos, mut ready) = (0, 0);
        for (i, part) in self.parts.iter().enumerate() {
            let mut end = total;
            if ordered {
                self.conceal(pic, mbs, pos..part.first, pause);
                pos = part.first;
                end = self.parts.get(i + 1).map_or(total, |p| p.first);
            }
            let mut w = Worker {
                t: &self.tables,
                sps: &part.sps,
                pps: &part.pps,
                mw,
                pic: &mut *pic,
                mbs: &mut mbs[..],
                s: &part.slice,
                parts: if ordered { &self.parts } else { &[] },
                pos,
                ready,
                pause,
                lost: false,
                bits: Bits { data: &part.data, at: part.at },
                cabac: Cabac { data: &part.data, next: 0, range: 510, value: 0, spare: 0, state: [(0, 0); 460] },
                x: 0,
                y: 0,
                at: 0,
                near: [false; 4],
                m: Mb::default(),
                qp: part.qp,
                last_delta: false,
                count: part.count,
                coef: [0; 384],
                implicit: &part.implicit,
                scale: &part.scale,
                fast: simd::ON.load(Ordering::Relaxed),
            };
            let done = w.run(part.first, end, part.init);
            (pos, ready) = (w.pos, w.ready);
            if done.is_none() {
                self.broken.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.conceal(pic, mbs, if ordered { pos } else { 0 }..total, pause);
        for y in ready..self.h {
            deblock(pic, mbs, &self.parts, mw, y);
        }
        // drop(self) ประกาศว่าเสร็จ
    }

    // ช่องที่ไม่มีข้อมูล: ใช้ภาพก่อนหน้าแทน
    fn conceal(&self, pic: &mut Picture, mbs: &[Mb], range: core::ops::Range<usize>, pause: Pause) {
        for i in range.filter(|&i| mbs[i].slice == 0) {
            let (x, y) = (i % self.w, i / self.w);
            let from = self.from.as_ref().filter(|f| f.wait(if y + 1 == self.h { DONE } else { y * 16 + 16 }, pause));
            for (size, plane) in [(16, 0), (8, 1), (8, 2)] {
                let stride = self.w * size;
                for row in 0..size {
                    let p = (y * size + row) * stride + x * size;
                    let to = match plane { 0 => &mut pic.y, 1 => &mut pic.u, _ => &mut pic.v };
                    match from {
                        Some(f) => to[p..p + size].copy_from_slice(&match plane { 0 => &f.y, 1 => &f.u, _ => &f.v }[p..p + size]),
                        None => to[p..p + size].fill(128),
                    }
                }
            }
            for l in 0..2 {
                for k in 0..4 {
                    let p = (y * 2 + k / 2) * self.w * 2 + x * 2 + k % 2;
                    (pic.refi[l][p], pic.refp[l][p]) = (-1, -1);
                }
            }
        }
    }
}

// ถอดเสร็จ หรือถูกทิ้งโดยไม่ได้ถอด (ปิดวิดีโอ): ต้องไม่มีใครรอภาพนี้ค้างตลอดไป
impl Drop for Job {
    fn drop(&mut self) {
        self.pic.rows.store(DONE, Ordering::Release);
    }
}

fn distance_scale(poc: i32, p0: &Picture, p1: &Picture) -> Option<i32> {
    let tb = poc.wrapping_sub(p0.poc).clamp(-128, 127);
    let td = p1.poc.wrapping_sub(p0.poc).clamp(-128, 127);
    if td == 0 {
        return None;
    }
    let tx = (16384 + (td / 2).abs()) / td;
    Some(((tb * tx + 32) >> 6).clamp(-1024, 1023))
}

// ---------- ถอดทีละ macroblock ----------

const L0: u8 = 1;
const L1: u8 = 2;
const BI: u8 = 3;
// ชนิดของ B: (รูปแบบ 0 = 16x16, 1 = 16x8, 2 = 8x16, รายการของส่วนแรก, ส่วนสอง)
const B_TYPES: [(u8, u8, u8); 21] = [
    (0, L0, 0), (0, L1, 0), (0, BI, 0), (1, L0, L0), (2, L0, L0), (1, L1, L1), (2, L1, L1), (1, L0, L1), (2, L0, L1), (1, L1, L0), (2, L1, L0), (1, L0, BI), (2, L0, BI), (1, L1, BI), (2, L1, BI),
    (1, BI, L0), (2, BI, L0), (1, BI, L1), (2, BI, L1), (1, BI, BI), (2, BI, BI),
];
// ส่วนย่อยของ 8x8: (รูปแบบ 0 = 8x8, 1 = 8x4, 2 = 4x8, 3 = 4x4, รายการ)
const B_SUBS: [(u8, u8); 13] = [(4, BI), (0, L0), (0, L1), (0, BI), (1, L0), (2, L0), (1, L1), (2, L1), (1, BI), (2, BI), (3, L0), (3, L1), (3, BI)];

struct Worker<'a> {
    t: &'a Tables,
    sps: &'a Sps,
    pps: &'a Pps,
    mw: usize,
    pic: &'a mut Picture,
    mbs: &'a mut [Mb],
    s: &'a Slice,
    parts: &'a [Part], // ว่าง = ยังลบรอยต่อระหว่างถอดไม่ได้
    pos: usize,   // ถอดแล้วทุกช่องก่อนถึงช่องนี้
    ready: usize, // ลบรอยต่อแล้วกี่แถว (แถวละ 16)
    pause: Pause<'a>,
    lost: bool,   // เลิกรอภาพต้นแบบ
    bits: Bits<'a>,
    cabac: Cabac<'a>,
    x: usize,
    y: usize,
    at: usize,
    near: [bool; 4], // ช่องข้าง ๆ ใน slice เดียวกัน: ซ้าย บน บนขวา บนซ้าย
    m: Mb,
    qp: i32,
    last_delta: bool,
    count: [u32; 2],
    coef: [i32; 384],
    implicit: &'a [i32],
    scale: &'a [Option<i32>],
    fast: bool, // ใช้ AVX2
}

impl Worker<'_> {
    fn run(&mut self, first: usize, total: usize, init: usize) -> Option<()> {
        if self.pps.cabac {
            let at = self.bits.at.div_ceil(8);
            let data = self.bits.data;
            self.cabac.start(data, at);
            for (s, c) in self.cabac.state.iter_mut().zip(&CONTEXTS) {
                let (m, n) = c[init];
                let v = (((m as i32 * self.qp) >> 4) + n as i32).clamp(1, 126);
                *s = if v <= 63 { (63 - v as u8, 0) } else { (v as u8 - 64, 1) };
            }
        }
        let mut at = first;
        let mut run = None; // CAVLC: จำนวนช่องที่ข้าม
        loop {
            if at >= total {
                return None;
            }
            self.enter(at);
            let skip = if self.s.intra {
                false
            } else if self.pps.cabac {
                let i = (self.near[0] && !self.mbs[at - 1].skip) as usize + (self.near[1] && !self.mbs[at - self.mw].skip) as usize;
                self.cabac.bit(if self.s.b { 24 } else { 11 } + i)
            } else {
                let left = match run {
                    Some(n) => n,
                    None => self.bits.ue(),
                };
                run = if left > 0 { Some(left - 1) } else { None };
                left > 0
            };
            if skip {
                self.m.skip = true;
                self.last_delta = false;
                self.set_qp();
                if self.s.b {
                    self.m.direct = true;
                    self.m.direct8 = 15;
                    self.direct(15);
                } else {
                    self.skip_motion();
                    self.m.whole = true;
                }
                self.predict_inter();
            } else {
                self.macroblock()?;
            }
            if self.lost {
                return None;
            }
            self.mbs[at] = self.m;
            at += 1;
            self.pos = at;
            if at % self.mw == 0 && !self.parts.is_empty() {
                self.settle();
            }
            let done = if self.pps.cabac {
                if self.cabac.over() {
                    return None;
                }
                self.cabac.end()
            } else {
                if self.bits.over() {
                    return None;
                }
                !matches!(run, Some(n) if n > 0) && !self.bits.more()
            };
            if done {
                return Some(());
            }
        }
    }

    // ลบรอยต่อของแถวที่ไม่มีใครต้องใช้แบบเดิมแล้ว: ช่องในแถวถัดไปเดาจากจุดที่ยังไม่ลบ จึงตามหลังหนึ่งแถว
    // แถวถัดไปยังแก้ 3 จุดล่างของแถวนี้ได้อีก จึงประกาศน้อยกว่าที่ลบไป 4 จุด
    fn settle(&mut self) {
        while (self.ready + 2) * self.mw <= self.pos {
            deblock(self.pic, self.mbs, self.parts, self.mw, self.ready);
            self.ready += 1;
            self.pic.rows.store(self.ready * 16 - 4, Ordering::Release);
        }
    }

    fn enter(&mut self, at: usize) {
        (self.x, self.y, self.at) = (at % self.mw, at / self.mw, at);
        let me = self.s.number;
        let here = |i: usize| self.mbs[i].slice == me;
        let up = self.y > 0;
        self.near = [
            self.x > 0 && here(at - 1),
            up && here(at - self.mw),
            up && self.x + 1 < self.mw && here(at + 1 - self.mw),
            up && self.x > 0 && here(at - 1 - self.mw),
        ];
        self.m = Mb { slice: me, modes: [2; 16], ..Mb::default() };
        self.fill_refs(-1);
    }

    fn fill_refs(&mut self, r: i8) {
        let (w4, w2) = (self.mw * 4, self.mw * 2);
        for l in 0..2 {
            for y in 0..4 {
                let p = (self.y * 4 + y) * w4 + self.x * 4;
                self.pic.mv[l][p..p + 4].fill([0; 2]);
            }
            for y in 0..2 {
                let p = (self.y * 2 + y) * w2 + self.x * 2;
                self.pic.refi[l][p..p + 2].fill(r);
                self.pic.refp[l][p..p + 2].fill(-1);
            }
        }
    }

    fn chroma_qp(&self, qp: i32, c: usize) -> i32 {
        CHROMA_QP[(qp + self.pps.chroma[c]).clamp(0, 51) as usize] as i32
    }
    fn set_qp(&mut self) {
        self.m.qp = self.qp as i8;
        self.m.qpc = [self.chroma_qp(self.qp, 0) as i8, self.chroma_qp(self.qp, 1) as i8];
    }

    // ---------- ชนิดของช่อง ----------

    fn intra_type(&mut self, base: usize, in_i: bool) -> u32 {
        let c = &mut self.cabac;
        let mut s = base;
        if in_i {
            let other = |m: &Mb| !matches!(m.kind, Kind::I4 | Kind::I8);
            let i = (self.near[0] && other(&self.mbs[self.at - 1])) as usize + (self.near[1] && other(&self.mbs[self.at - self.mw])) as usize;
            if !c.bit(s + i) {
                return 0;
            }
            s += 2;
        } else if !c.bit(s) {
            return 0;
        }
        if c.end() {
            return 25;
        }
        let i = in_i as usize;
        let mut t = 1 + 12 * c.n(s + 1);
        if c.bit(s + 2) {
            t += 4 + 4 * c.n(s + 2 + i);
        }
        t += 2 * c.n(s + 3 + i);
        t + c.n(s + 3 + 2 * i)
    }

    // (เป็น intra ไหม, เลขชนิดในตารางของตัวเอง)
    fn mb_type(&mut self) -> (bool, u32) {
        if !self.pps.cabac {
            let t = self.bits.ue();
            let inter = if self.s.intra { 0 } else if self.s.b { 23 } else { 5 };
            return if t < inter { (false, t) } else { (true, t - inter) };
        }
        if self.s.intra {
            return (true, self.intra_type(3, true));
        }
        if !self.s.b {
            let c = &mut self.cabac;
            if c.bit(14) {
                return (true, self.intra_type(17, false));
            }
            return (false, if !c.bit(15) { 3 * c.n(16) } else { 2 - c.n(17) });
        }
        let i = (self.near[0] && !self.mbs[self.at - 1].direct) as usize + (self.near[1] && !self.mbs[self.at - self.mw].direct) as usize;
        let c = &mut self.cabac;
        if !c.bit(27 + i) {
            return (false, 0);
        }
        if !c.bit(30) {
            return (false, 1 + c.n(32));
        }
        let mut v = c.n(31) << 3;
        v |= c.n(32) << 2;
        v |= c.n(32) << 1;
        v |= c.n(32);
        match v {
            0..=7 => (false, v + 3),
            13 => (true, self.intra_type(32, false)),
            14 => (false, 11),
            15 => (false, 22),
            _ => (false, (v << 1 | c.n(32)) - 4),
        }
    }

    fn sub_type(&mut self) -> Option<(u8, u8)> {
        let c = &mut self.cabac;
        let v = match (self.pps.cabac, self.s.b) {
            (false, _) => self.bits.ue(),
            (true, false) => {
                if c.bit(21) {
                    0
                } else if !c.bit(22) {
                    1
                } else if c.bit(23) {
                    2
                } else {
                    3
                }
            }
            (true, true) => {
                if !c.bit(36) {
                    0
                } else if !c.bit(37) {
                    1 + c.n(39)
                } else {
                    let mut t = 3;
                    let mut whole = None;
                    if c.bit(38) {
                        if c.bit(39) {
                            whole = Some(11 + c.n(39));
                        } else {
                            t += 4;
                        }
                    }
                    match whole {
                        Some(t) => t,
                        None => {
                            t += 2 * c.n(39);
                            t + c.n(39)
                        }
                    }
                }
            }
        };
        if self.s.b { B_SUBS.get(v as usize).copied() } else { (v < 4).then_some((v as u8, L0)) }
    }

    fn macroblock(&mut self) -> Option<()> {
        let (intra, t) = self.mb_type();
        if intra {
            return self.intra_mb(t);
        }
        let mut small = false; // มีส่วนเล็กกว่า 8x8 (ใช้ transform 8x8 ไม่ได้)
        let direct16 = self.s.b && t == 0;
        if direct16 {
            self.m.direct = true;
            self.m.direct8 = 15;
            self.direct(15);
            small = !self.sps.direct8;
        } else if t == if self.s.b { 22 } else { 3 } || (!self.s.b && t == 4) {
            let mut subs = [(0u8, 0u8); 4];
            for s in &mut subs {
                *s = self.sub_type()?;
                small |= match s.0 {
                    0 => false,
                    4 => !self.sps.direct8,
                    _ => true,
                };
            }
            let direct = (0..4).filter(|&i| subs[i].0 == 4).fold(0, |v, i| v | 1 << i);
            self.m.direct8 = direct;
            if direct != 0 {
                self.direct(direct);
            }
            for l in 0..2 {
                for (i, s) in subs.iter().enumerate() {
                    if s.0 != 4 {
                        let r = if s.1 >> l & 1 == 0 { -1 } else if !self.s.b && t == 4 { 0 } else { self.ref_index(l, i % 2 * 2, i / 2 * 2)? };
                        self.set_ref(l, i % 2, i / 2, 1, 1, r);
                    }
                }
            }
            for l in 0..2 {
                for (i, s) in subs.iter().enumerate() {
                    if s.0 == 4 || s.1 >> l & 1 == 0 {
                        continue;
                    }
                    let (x, y) = (i % 2 * 2, i / 2 * 2);
                    let (w, h) = [(2, 2), (2, 1), (1, 2), (1, 1)][s.0 as usize];
                    for py in (0..2).step_by(h) {
                        for px in (0..2).step_by(w) {
                            self.vector(l, x + px, y + py, w, h, 0);
                        }
                    }
                }
            }
        } else {
            let (shape, a, b) = if self.s.b { *B_TYPES.get(t as usize - 1)? } else { (t as u8, L0, L0) };
            let (w, h) = [(4, 4), (4, 2), (2, 4)][shape as usize];
            let parts = [(0, 0, a), (if shape == 2 { 2 } else { 0 }, if shape == 1 { 2 } else { 0 }, b)];
            let parts = &parts[..if shape == 0 { 1 } else { 2 }];
            self.m.whole = shape == 0;
            for l in 0..2 {
                for &(x, y, lists) in parts {
                    let r = if lists >> l & 1 == 0 { -1 } else { self.ref_index(l, x, y)? };
                    self.set_ref(l, x / 2, y / 2, w / 2, h / 2, r);
                }
            }
            for l in 0..2 {
                for &(x, y, lists) in parts {
                    if lists >> l & 1 == 1 {
                        self.vector(l, x, y, w, h, shape);
                    }
                }
            }
        }
        self.predict_inter();
        let cbp = self.coded_pattern(false)?;
        self.m.cbp = cbp;
        if cbp & 15 != 0 && self.pps.t8 && !small {
            self.m.t8 = self.transform_flag();
        }
        if cbp != 0 {
            self.qp_delta()?;
            self.set_qp();
            self.residual(false)?;
            self.add_luma();
            self.add_chroma();
        } else {
            self.last_delta = false;
            self.set_qp();
        }
        Some(())
    }

    fn transform_flag(&mut self) -> bool {
        if !self.pps.cabac {
            return self.bits.flag();
        }
        let i = (self.near[0] && self.mbs[self.at - 1].t8) as usize + (self.near[1] && self.mbs[self.at - self.mw].t8) as usize;
        self.cabac.bit(399 + i)
    }

    fn coded_pattern(&mut self, intra: bool) -> Option<u8> {
        if !self.pps.cabac {
            let v = self.bits.ue() as usize;
            return if intra { CBP_INTRA.get(v) } else { CBP_INTER.get(v) }.copied();
        }
        let left = if self.near[0] { self.mbs[self.at - 1].cbp } else { 15 };
        let up = if self.near[1] { self.mbs[self.at - self.mw].cbp } else { 15 };
        let c = &mut self.cabac;
        let mut v = 0u8;
        for i in 0..4 {
            let a = if i % 2 == 1 { v >> (i - 1) } else { left >> (i + 1) } & 1;
            let b = if i >= 2 { v >> (i - 2) } else { up >> (i + 2) } & 1;
            v |= (c.bit(73 + (a == 0) as usize + 2 * (b == 0) as usize) as u8) << i;
        }
        let (a, b) = (if self.near[0] { left >> 4 } else { 0 }, if self.near[1] { up >> 4 } else { 0 });
        if c.bit(77 + (a != 0) as usize + 2 * (b != 0) as usize) {
            v |= 16 << c.n(81 + (a == 2) as usize + 2 * (b == 2) as usize);
        }
        Some(v)
    }

    fn qp_delta(&mut self) -> Option<()> {
        let d = if self.pps.cabac {
            let mut ctx = self.last_delta as usize;
            let mut v = 0i32;
            while self.cabac.bit(60 + ctx) {
                ctx = 2 + (ctx >> 1);
                v += 1;
                if v > 104 {
                    return None;
                }
            }
            if v % 2 == 1 { (v + 1) / 2 } else { -(v / 2) }
        } else {
            self.bits.se()
        };
        if !(-26..=25).contains(&d) {
            return None;
        }
        self.last_delta = d != 0;
        self.qp = (self.qp + d + 52) % 52;
        Some(())
    }

    // ---------- motion vector ----------

    fn ref_index(&mut self, l: usize, x: usize, y: usize) -> Option<i8> {
        let count = self.count[l];
        if count == 1 {
            return Some(0);
        }
        if !self.pps.cabac {
            let v = if count == 2 { 1 - self.bits.get(1) } else { self.bits.ue() };
            return (v < count).then_some(v as i8);
        }
        let big = |s: &Self, dx: i32, dy: i32| {
            let (bx, by) = (x as i32 + dx, y as i32 + dy);
            let m = if bx < 0 {
                if !s.near[0] {
                    return false;
                }
                &s.mbs[s.at - 1]
            } else if by < 0 {
                if !s.near[1] {
                    return false;
                }
                &s.mbs[s.at - s.mw]
            } else {
                &s.m
            };
            let k = ((by & 3) / 2 * 2 + (bx & 3) / 2) as u8;
            m.direct8 >> k & 1 == 0 && s.pic.refi[l][((s.y * 2) as i32 + (by >> 1)) as usize * s.mw * 2 + ((s.x * 2) as i32 + (bx >> 1)) as usize] > 0
        };
        let mut ctx = big(self, -1, 0) as usize + 2 * big(self, 0, -1) as usize;
        let mut v = 0;
        while self.cabac.bit(54 + ctx) {
            v += 1;
            ctx = (ctx >> 2) + 4;
            if v >= count {
                return None;
            }
        }
        Some(v as i8)
    }

    fn set_ref(&mut self, l: usize, x: usize, y: usize, w: usize, h: usize, r: i8) {
        let id = if r < 0 { -1 } else { self.s.refs[l][r as usize].pic.id };
        for row in y..y + h {
            let p = (self.y * 2 + row) * self.mw * 2 + self.x * 2 + x;
            self.pic.refi[l][p..p + w].fill(r);
            self.pic.refp[l][p..p + w].fill(id);
        }
    }

    fn set_mv(&mut self, l: usize, x: usize, y: usize, w: usize, h: usize, mv: Mv) {
        for row in y..y + h {
            let p = (self.y * 4 + row) * self.mw * 4 + self.x * 4 + x;
            self.pic.mv[l][p..p + w].fill(mv);
        }
    }

    // (ลำดับภาพ, mv) ของบล็อกที่ (x, y) เทียบกับช่องนี้: -2 = ไม่มี, -1 = ไม่ใช้รายการนี้
    fn neighbor(&self, l: usize, x: i32, y: i32, me: u8) -> (i32, Mv) {
        let there = match (x < 0, y < 0) {
            (true, true) => self.near[3],
            (true, false) => self.near[0],
            (false, true) => if x < 4 { self.near[1] } else { self.near[2] },
            (false, false) => x < 4 && Z4[(y * 4 + x) as usize] < me,
        };
        if !there {
            return (-2, [0; 2]);
        }
        let (px, py) = ((self.x as i32 * 4 + x) as usize, (self.y as i32 * 4 + y) as usize);
        (self.pic.refi[l][py / 2 * self.mw * 2 + px / 2] as i32, self.pic.mv[l][py * self.mw * 4 + px])
    }

    fn guess(&self, l: usize, x: usize, y: usize, w: usize, r: i32, shape: u8) -> Mv {
        let me = Z4[y * 4 + x];
        let (x, y) = (x as i32, y as i32);
        let a = self.neighbor(l, x - 1, y, me);
        let b = self.neighbor(l, x, y - 1, me);
        let mut c = self.neighbor(l, x + w as i32, y - 1, me);
        if c.0 == -2 {
            c = self.neighbor(l, x - 1, y - 1, me);
        }
        match (shape, x, y) {
            (1, _, 0) if b.0 == r => return b.1,
            (1, _, 2) if a.0 == r => return a.1,
            (2, 0, _) if a.0 == r => return a.1,
            (2, 2, _) if c.0 == r => return c.1,
            _ => {}
        }
        if b.0 == -2 && c.0 == -2 && a.0 != -2 {
            return a.1;
        }
        match ((a.0 == r) as u8, (b.0 == r) as u8, (c.0 == r) as u8) {
            (1, 0, 0) => a.1,
            (0, 1, 0) => b.1,
            (0, 0, 1) => c.1,
            _ => core::array::from_fn(|i| {
                let (p, q, s) = (a.1[i], b.1[i], c.1[i]);
                p.max(q).min(p.min(q).max(s))
            }),
        }
    }

    fn vector(&mut self, l: usize, x: usize, y: usize, w: usize, h: usize, shape: u8) {
        let r = self.pic.refi[l][(self.y * 2 + y / 2) * self.mw * 2 + self.x * 2 + x / 2] as i32;
        let guess = self.guess(l, x, y, w, r, shape);
        let d = if self.pps.cabac {
            let zero = [0u8; 2];
            let a = if x > 0 { self.m.mvd[l][y * 4 + x - 1] } else if self.near[0] { self.mbs[self.at - 1].mvd[l][y * 4 + 3] } else { zero };
            let b = if y > 0 { self.m.mvd[l][y * 4 + x - 4] } else if self.near[1] { self.mbs[self.at - self.mw].mvd[l][12 + x] } else { zero };
            let d = [self.difference(40, a[0] as u32 + b[0] as u32), self.difference(47, a[1] as u32 + b[1] as u32)];
            let small = [d[0].unsigned_abs().min(127) as u8, d[1].unsigned_abs().min(127) as u8];
            for row in y..y + h {
                self.m.mvd[l][row * 4 + x..row * 4 + x + w].fill(small);
            }
            d
        } else {
            [self.bits.se(), self.bits.se()]
        };
        let mv = [(guess[0] as i32).wrapping_add(d[0]) as i16, (guess[1] as i32).wrapping_add(d[1]) as i16];
        self.set_mv(l, x, y, w, h, mv);
    }

    fn difference(&mut self, base: usize, sum: u32) -> i32 {
        let c = &mut self.cabac;
        if !c.bit(base + (sum > 2) as usize + (sum > 32) as usize) {
            return 0;
        }
        let (mut v, mut ctx) = (1i32, 3);
        while v < 9 && c.bit(base + ctx) {
            ctx = (ctx + 1).min(6);
            v += 1;
        }
        if v == 9 {
            let mut k = 3;
            while k < 16 && c.plain() {
                v += 1 << k;
                k += 1;
            }
            while k > 0 {
                k -= 1;
                v += (c.plain() as i32) << k;
            }
        }
        if c.plain() { -v } else { v }
    }

    fn skip_motion(&mut self) {
        let a = self.neighbor(0, -1, 0, 0);
        let b = self.neighbor(0, 0, -1, 0);
        let still = |n: (i32, Mv)| n.0 == -2 || (n.0 == 0 && n.1 == [0; 2]);
        let mv = if still(a) || still(b) { [0; 2] } else { self.guess(0, 0, 0, 4, 0, 0) };
        self.set_ref(0, 0, 0, 2, 2, 0);
        self.set_mv(0, 0, 0, 4, 4, mv);
    }

    // B direct: ไม่มี motion vector ในไฟล์ คิดเอาจากช่องข้าง ๆ (spatial) หรือจากภาพที่จะแสดงถัดไป (temporal)
    fn direct(&mut self, mask: u8) {
        let s = self.s;
        let col_pic = &s.refs[1][0].pic;
        // ใช้การเลื่อนของช่องเดียวกันในภาพนั้น: แถวนั้นต้องถอดแล้ว
        if !col_pic.wait(if (self.y + 2) * 16 >= self.pic.h { DONE } else { self.y * 16 + 12 }, self.pause) {
            self.lost = true;
            return;
        }
        let col_long = self.s.refs[1][0].long;
        let whole = self.sps.direct8;
        // ช่องเดียวกันในภาพนั้น: (ลำดับภาพที่มันอ้าง, id, mv)
        let (mx, my, mw) = (self.x, self.y, self.mw);
        let col = |x: usize, y: usize| {
            let (x, y) = if whole { (x / 2 * 3, y / 2 * 3) } else { (x, y) };
            let (p2, p4) = ((my * 2 + y / 2) * mw * 2 + mx * 2 + x / 2, (my * 4 + y) * mw * 4 + mx * 4 + x);
            let l = if col_pic.refi[0][p2] >= 0 { 0 } else { 1 };
            (col_pic.refi[l][p2], col_pic.refp[l][p2], col_pic.mv[l][p4])
        };
        if self.s.spatial {
            let mut refs = [-1i32; 2];
            let mut mvs = [[0i16; 2]; 2];
            for l in 0..2 {
                let a = self.neighbor(l, -1, 0, 0).0;
                let b = self.neighbor(l, 0, -1, 0).0;
                let mut c = self.neighbor(l, 4, -1, 0).0;
                if c == -2 {
                    c = self.neighbor(l, -1, -1, 0).0;
                }
                refs[l] = [a, b, c].into_iter().filter(|&r| r >= 0).min().unwrap_or(-1);
                if refs[l] >= 0 {
                    mvs[l] = self.guess(l, 0, 0, 4, refs[l], 0);
                }
            }
            let nothing = refs == [-1, -1];
            if nothing {
                refs = [0, 0];
            }
            for i in (0..4).filter(|i| mask >> i & 1 == 1) {
                for l in 0..2 {
                    self.set_ref(l, i % 2, i / 2, 1, 1, refs[l] as i8);
                }
                for k in 0..4 {
                    let (x, y) = (i % 2 * 2 + k % 2, i / 2 * 2 + k / 2);
                    let (r, _, mv) = col(x, y);
                    let still = !col_long && r == 0 && (-1..=1).contains(&mv[0]) && (-1..=1).contains(&mv[1]);
                    for l in 0..2 {
                        let zero = nothing || refs[l] < 0 || (refs[l] == 0 && still);
                        self.set_mv(l, x, y, 1, 1, if zero { [0; 2] } else { mvs[l] });
                    }
                }
            }
            return;
        }
        for i in (0..4).filter(|i| mask >> i & 1 == 1) {
            let (r, id, _) = col(i % 2 * 2, i / 2 * 2);
            let r0 = if r < 0 { 0 } else { self.s.refs[0].iter().position(|p| p.pic.id == id).unwrap_or(0) };
            self.set_ref(0, i % 2, i / 2, 1, 1, r0 as i8);
            self.set_ref(1, i % 2, i / 2, 1, 1, 0);
            for k in 0..4 {
                let (x, y) = (i % 2 * 2 + k % 2, i / 2 * 2 + k / 2);
                let (r, _, mv) = col(x, y);
                let mv = if r < 0 { [0; 2] } else { mv };
                let (a, b) = match self.scale[r0] {
                    Some(s) => {
                        let a: Mv = core::array::from_fn(|i| ((s * mv[i] as i32 + 128) >> 8) as i16);
                        (a, [a[0].wrapping_sub(mv[0]), a[1].wrapping_sub(mv[1])])
                    }
                    None => (mv, [0; 2]),
                };
                self.set_mv(0, x, y, 1, 1, a);
                self.set_mv(1, x, y, 1, 1, b);
            }
        }
    }

    // ---------- วาดจากภาพอื่น ----------

    fn predict_inter(&mut self) {
        // ส่วนที่เลื่อนเท่ากันวาดรวดเดียว
        let (w4, w2) = (self.mw * 4, self.mw * 2);
        let (p4, p2) = (self.y * 4 * w4 + self.x * 4, self.y * 2 * w2 + self.x * 2);
        let motion = |s: &Self, x: usize, y: usize| {
            let (a, b) = (p2 + y / 2 * w2 + x / 2, p4 + y * w4 + x);
            ([s.pic.refi[0][a], s.pic.refi[1][a]], [s.pic.mv[0][b], s.pic.mv[1][b]])
        };
        let same = |s: &Self, x: usize, y: usize, n: usize| {
            let first = motion(s, x, y);
            (0..n * n).all(|i| motion(s, x + i % n, y + i / n) == first)
        };
        if self.m.whole || same(self, 0, 0, 4) {
            self.m.whole = true;
            let (r, mv) = motion(self, 0, 0);
            self.block(0, 0, 16, r, mv);
            return;
        }
        for i in 0..4 {
            let (x, y) = (i % 2 * 2, i / 2 * 2);
            if same(self, x, y, 2) {
                let (r, mv) = motion(self, x, y);
                self.block(x * 4, y * 4, 8, r, mv);
            } else {
                for k in 0..4 {
                    let (x, y) = (x + k % 2, y + k / 2);
                    let (r, mv) = motion(self, x, y);
                    self.block(x * 4, y * 4, 4, r, mv);
                }
            }
        }
    }

    fn block(&mut self, x: usize, y: usize, n: usize, r: [i8; 2], mv: [Mv; 2]) {
        let (px, py) = (self.x * 16 + x, self.y * 16 + y);
        let s = self.s;
        let pic = |l: usize| &*s.refs[l][r[l] as usize].pic;
        let mut two = [0u8; 256];
        for l in (0..2).filter(|&l| r[l] >= 0) {
            // แถวล่างสุดที่ตัวกรอง 6 จุดอ่าน (เกินขอบล่าง = ใช้แถวสุดท้าย)
            let need = (py as i32 + (mv[l][1] as i32 >> 2) + n as i32 + 3).clamp(1, self.pic.h as i32) as usize;
            if !pic(l).wait(need, self.pause) {
                self.lost = true;
                return;
            }
        }
        let fast = self.fast;
        for plane in 0..3 {
            let (n, px, py) = if plane == 0 { (n, px, py) } else { (n / 2, px / 2, py / 2) };
            let (to, stride) = match plane {
                0 => (&mut self.pic.y, self.pic.w),
                1 => (&mut self.pic.u, self.pic.w / 2),
                _ => (&mut self.pic.v, self.pic.w / 2),
            };
            let one = &mut to[py * stride + px..];
            let fetch = |l: usize, out: &mut [u8], os: usize| {
                let p = pic(l);
                match plane {
                    0 => luma(&p.y, p.w, p.h, px as i32 * 4 + mv[l][0] as i32, py as i32 * 4 + mv[l][1] as i32, n, out, os, fast),
                    1 => chroma(&p.u, p.w / 2, p.h / 2, px as i32 * 8 + mv[l][0] as i32, py as i32 * 8 + mv[l][1] as i32, n, out, os, fast),
                    _ => chroma(&p.v, p.w / 2, p.h / 2, px as i32 * 8 + mv[l][0] as i32, py as i32 * 8 + mv[l][1] as i32, n, out, os, fast),
                }
            };
            let both = r[0] >= 0 && r[1] >= 0;
            let list = if r[0] >= 0 { 0 } else { 1 };
            fetch(list, one, stride);
            if both {
                fetch(1, &mut two, n);
                let implicit = self.implicit.get(r[0] as usize * s.refs[1].len() + r[1] as usize).filter(|&&w| w != 32);
                if let Some(e) = &s.weights {
                    let (a, b) = (e.w[0][r[0] as usize][plane], e.w[1][r[1] as usize][plane]);
                    mix(one, stride, &two, n, a.0, b.0, e.log[plane.min(1)], (a.1 + b.1 + 1) >> 1);
                } else if let Some(&w) = implicit {
                    mix(one, stride, &two, n, 64 - w, w, 5, 0);
                } else {
                    average(one, stride, &two, n, fast);
                }
            } else if let Some(e) = &s.weights {
                let (w, o) = e.w[list][r[list] as usize][plane];
                let log = e.log[plane.min(1)];
                if (w, o) != (1 << log, 0) {
                    let round = if log > 0 { 1 << (log - 1) } else { 0 };
                    for row in one.chunks_mut(stride).take(n) {
                        for a in &mut row[..n] {
                            *a = (((*a as i32 * w + round) >> log) + o).clamp(0, 255) as u8;
                        }
                    }
                }
            }
        }
    }

    // ---------- ช่องที่เดาจากในภาพเดียวกัน ----------

    fn intra_mb(&mut self, t: u32) -> Option<()> {
        match t {
            0 => {
                self.m.kind = Kind::I4;
                if self.pps.t8 && self.transform_flag() {
                    self.m.kind = Kind::I8;
                    self.m.t8 = true;
                }
                let step = if self.m.t8 { 4 } else { 1 };
                for i in (0..16).step_by(step) {
                    let (x, y) = (X4[i], Y4[i]);
                    let mode = |m: &Mb, k: usize| if matches!(m.kind, Kind::I4 | Kind::I8) { m.modes[k] } else { 2 };
                    let a = if x > 0 { self.m.modes[y * 4 + x - 1] } else if self.near[0] { mode(&self.mbs[self.at - 1], y * 4 + 3) } else { -1 };
                    let b = if y > 0 { self.m.modes[y * 4 + x - 4] } else if self.near[1] { mode(&self.mbs[self.at - self.mw], 12 + x) } else { -1 };
                    // constrained_intra_pred: ช่องข้าง ๆ ที่เป็น inter = ไม่มี → DC เหมือนกัน
                    let guess = if a < 0 || b < 0 { 2 } else { a.min(b) };
                    let (same, other) = if self.pps.cabac {
                        let c = &mut self.cabac;
                        if c.bit(68) { (true, 0) } else { (false, c.n(69) | c.n(69) << 1 | c.n(69) << 2) }
                    } else if self.bits.flag() {
                        (true, 0)
                    } else {
                        (false, self.bits.get(3))
                    };
                    let mode = if same { guess } else { other as i8 + (other as i8 >= guess) as i8 };
                    if step == 4 {
                        for k in 0..4 {
                            self.m.modes[(y + k / 2) * 4 + x + k % 2] = mode;
                        }
                    } else {
                        self.m.modes[y * 4 + x] = mode;
                    }
                }
                self.chroma_mode()?;
                self.m.cbp = self.coded_pattern(true)?;
                if self.m.cbp != 0 {
                    self.qp_delta()?;
                } else {
                    self.last_delta = false;
                }
                self.set_qp();
                self.residual(false)?;
                self.draw_small()?;
            }
            1..=24 => {
                self.m.kind = Kind::I16;
                let mode = (t - 1) % 4;
                self.chroma_mode()?;
                self.m.cbp = ((t - 1) / 4 % 3) as u8 * 16 + if t > 12 { 15 } else { 0 };
                self.qp_delta()?;
                self.set_qp();
                self.residual(true)?;
                self.draw_16(mode)?;
                self.add_luma();
            }
            25 => return self.raw(),
            _ => return None,
        }
        self.draw_chroma()?;
        self.add_chroma();
        Some(())
    }

    fn chroma_mode(&mut self) -> Option<()> {
        let v = if self.pps.cabac {
            let i = (self.near[0] && self.mbs[self.at - 1].chroma_mode != 0) as usize + (self.near[1] && self.mbs[self.at - self.mw].chroma_mode != 0) as usize;
            let c = &mut self.cabac;
            if !c.bit(64 + i) {
                0
            } else if !c.bit(67) {
                1
            } else {
                2 + c.n(67)
            }
        } else {
            self.bits.ue()
        };
        self.m.chroma_mode = v.min(4) as u8;
        (v < 4).then_some(())
    }

    fn raw(&mut self) -> Option<()> {
        self.m.kind = Kind::Pcm;
        self.m.cbp = 0x2F;
        self.m.dc = 7;
        self.m.nnz = [16; 24];
        let data = self.bits.data;
        let at = if self.pps.cabac { self.cabac.next - self.cabac.spare as usize / 8 } else { self.bits.at.div_ceil(8) };
        let from = data.get(at..at + 384)?;
        let stride = self.pic.w;
        for y in 0..16 {
            let p = (self.y * 16 + y) * stride + self.x * 16;
            self.pic.y[p..p + 16].copy_from_slice(&from[y * 16..y * 16 + 16]);
        }
        for y in 0..8 {
            let p = (self.y * 8 + y) * stride / 2 + self.x * 8;
            self.pic.u[p..p + 8].copy_from_slice(&from[256 + y * 8..264 + y * 8]);
            self.pic.v[p..p + 8].copy_from_slice(&from[320 + y * 8..328 + y * 8]);
        }
        if self.pps.cabac {
            self.cabac.start(data, at + 384);
        } else {
            self.bits.at = (at + 384) * 8;
        }
        self.last_delta = false;
        self.m.qp = 0;
        self.m.qpc = [self.chroma_qp(0, 0) as i8, self.chroma_qp(0, 1) as i8];
        Some(())
    }

    // ช่องข้าง ๆ ใช้เดาได้ไหม (constrained: ห้ามใช้ช่องที่มาจากภาพอื่น)
    fn usable(&self) -> [bool; 4] {
        let at = [self.at.wrapping_sub(1), self.at.wrapping_sub(self.mw), (self.at + 1).wrapping_sub(self.mw), self.at.wrapping_sub(self.mw + 1)];
        core::array::from_fn(|i| self.near[i] && !(self.pps.constrained && self.mbs[at[i]].kind == Kind::Inter))
    }

    fn draw_small(&mut self) -> Option<()> {
        let near = self.usable();
        let stride = self.pic.w;
        let base = self.y * 16 * stride + self.x * 16;
        let t8 = self.m.t8;
        let size = if t8 { 8 } else { 4 };
        for i in (0..16).step_by(if t8 { 4 } else { 1 }) {
            let (x, y) = (X4[i] * 4, Y4[i] * 4);
            let (left, up) = (x > 0 || near[0], y > 0 || near[1]);
            let corner = match (x > 0, y > 0) { (true, true) => true, (true, false) => near[1], (false, true) => near[0], _ => near[3] };
            let units = size / 4;
            let right = if y == 0 {
                if x + size < 16 { near[1] } else { near[2] }
            } else {
                x + size < 16 && Z4[(y / 4 - 1) * 4 + x / 4 + units] < Z4[y / 4 * 4 + x / 4]
            };
            let p = base + y * stride + x;
            // e[..] = ขอบเรียงจากล่างซ้ายขึ้นไปมุมแล้วไปทางขวา: ซ้าย size, มุม, บน 2*size
            let mut e = [128u8; 25];
            if left {
                for k in 0..size {
                    e[size - 1 - k] = self.pic.y[p + k * stride - 1];
                }
            }
            if corner {
                e[size] = self.pic.y[p - stride - 1];
            }
            if up {
                e[size + 1..size * 2 + 1].copy_from_slice(&self.pic.y[p - stride..p - stride + size]);
                if right {
                    e[size * 2 + 1..size * 3 + 1].copy_from_slice(&self.pic.y[p - stride + size..p - stride + size * 2]);
                } else {
                    let last = e[size * 2];
                    e[size * 2 + 1..size * 3 + 1].fill(last);
                }
            }
            if t8 {
                smooth_edge(&mut e, left, up, corner);
            }
            let mode = self.m.modes[y + x / 4];
            directional(&mut self.pic.y, p, stride, size, mode, &e, left, up, corner)?;
            if t8 {
                if self.m.cbp >> (i / 4) & 1 == 1 {
                    add8(&mut self.coef[i * 16..i * 16 + 64], &mut self.pic.y, p, stride);
                }
            } else if self.m.nnz[y + x / 4] > 0 {
                add4(&mut self.coef[i * 16..i * 16 + 16], &mut self.pic.y, p, stride);
            }
        }
        Some(())
    }

    fn draw_16(&mut self, mode: u32) -> Option<()> {
        let near = self.usable();
        let stride = self.pic.w;
        square(&mut self.pic.y, self.y * 16 * stride + self.x * 16, stride, 16, mode, near)
    }

    fn draw_chroma(&mut self) -> Option<()> {
        let near = self.usable();
        let stride = self.pic.w / 2;
        let at = self.y * 8 * stride + self.x * 8;
        for plane in [&mut self.pic.u, &mut self.pic.v] {
            chroma_square(plane, at, stride, self.m.chroma_mode, near)?;
        }
        Some(())
    }

    fn add_luma(&mut self) {
        let stride = self.pic.w;
        let base = self.y * 16 * stride + self.x * 16;
        if self.m.t8 {
            for i in 0..4 {
                if self.m.cbp >> i & 1 == 1 {
                    add8(&mut self.coef[i * 64..i * 64 + 64], &mut self.pic.y, base + i / 2 * 8 * stride + i % 2 * 8, stride);
                }
            }
            return;
        }
        for i in 0..16 {
            if self.m.nnz[Y4[i] * 4 + X4[i]] > 0 || self.coef[i * 16] != 0 {
                add4(&mut self.coef[i * 16..i * 16 + 16], &mut self.pic.y, base + Y4[i] * 4 * stride + X4[i] * 4, stride);
            }
        }
    }

    fn add_chroma(&mut self) {
        if self.m.cbp >> 4 == 0 {
            return;
        }
        let stride = self.pic.w / 2;
        let base = self.y * 8 * stride + self.x * 8;
        for i in 0..8 {
            let c = &mut self.coef[256 + i * 16..272 + i * 16];
            if self.m.nnz[16 + i] > 0 || c[0] != 0 {
                add4(c, if i < 4 { &mut self.pic.u } else { &mut self.pic.v }, base + i % 4 / 2 * 4 * stride + i % 2 * 4, stride);
            }
        }
    }

    // ---------- ส่วนที่เดาผิด ----------

    fn residual(&mut self, sixteen: bool) -> Option<()> {
        let pps = self.pps;
        let intra = self.m.kind != Kind::Inter;
        let cbp = self.m.cbp;
        let qp = self.m.qp as usize;
        let levels = &pps.level4[if intra { 0 } else { 3 }][qp];
        if sixteen {
            let mut dc = [0i32; 16];
            if self.coded(0, 0, 0) {
                let n = self.list(0, 0, 16, &mut dc);
                self.m.dc |= (n > 0) as u8;
                if n > 0 {
                    let c: [i32; 16] = core::array::from_fn(|i| dc[Z4_INVERSE_ZIGZAG[i] as usize]);
                    let f = hadamard(c);
                    let (scale, shift) = (levels[0], qp as i32 / 6);
                    for i in 0..16 {
                        let v = f[Y4[i] * 4 + X4[i]].wrapping_mul(scale);
                        self.coef[i * 16] = if shift >= 6 { v << (shift - 6) } else { v.wrapping_add(1 << (5 - shift)) >> (6 - shift) };
                    }
                }
            }
        }
        for i8 in 0..4 {
            if cbp >> i8 & 1 == 0 {
                continue;
            }
            if self.m.t8 {
                let levels = &pps.level8[if intra { 0 } else { 1 }][qp];
                let (x, y) = (i8 % 2 * 2, i8 / 2 * 2);
                let mut c = [0i32; 64];
                let mut counts = [0u8; 4];
                if pps.cabac {
                    counts = [self.list(5, 0, 64, &mut c) as u8; 4];
                } else {
                    for k in 0..4 {
                        let mut part = [0i32; 16];
                        let near = self.around(0, x + k % 2, y + k / 2);
                        let n = self.list(2, near, 16, &mut part) as u8;
                        counts[k] = n;
                        self.m.nnz[(y + k / 2) * 4 + x + k % 2] = n;
                        (0..16).for_each(|j| c[j * 4 + k] = part[j]);
                    }
                }
                for k in 0..4 {
                    self.m.nnz[(y + k / 2) * 4 + x + k % 2] = counts[k];
                }
                let shift = qp as i32 / 6;
                for (i, &v) in c.iter().enumerate().filter(|v| *v.1 != 0) {
                    let to = ZIGZAG8[i] as usize;
                    let v = v.wrapping_mul(levels[to]);
                    self.coef[i8 * 64 + to] = if shift >= 6 { v << (shift - 6) } else { v.wrapping_add(1 << (5 - shift)) >> (6 - shift) };
                }
                continue;
            }
            for i in i8 * 4..i8 * 4 + 4 {
                let (x, y) = (X4[i], Y4[i]);
                let n = self.four(if sixteen { 1 } else { 2 }, 0, x, y, i * 16, levels, qp);
                self.m.nnz[y * 4 + x] = n;
            }
        }
        if cbp >> 4 == 0 {
            return Some(());
        }
        for c in 0..2 {
            let qp = self.m.qpc[c] as usize;
            let levels = &pps.level4[if intra { 1 } else { 4 } + c][qp];
            if self.coded(3, c + 1, 0) {
                let mut d = [0i32; 4];
                if self.list(3, 0, 4, &mut d) > 0 {
                    self.m.dc |= 2 << c;
                    let f = [d[0] + d[1] + d[2] + d[3], d[0] - d[1] + d[2] - d[3], d[0] + d[1] - d[2] - d[3], d[0] - d[1] - d[2] + d[3]];
                    for i in 0..4 {
                        self.coef[256 + c * 64 + i * 16] = (f[i].wrapping_mul(levels[0]) << (qp / 6)) >> 5;
                    }
                }
            }
        }
        if cbp >> 4 == 2 {
            for c in 0..2 {
                let qp = self.m.qpc[c] as usize;
                let levels = &pps.level4[if intra { 1 } else { 4 } + c][qp];
                for i in 0..4 {
                    let n = self.four(4, c + 1, i % 2, i / 2, 256 + c * 64 + i * 16, levels, qp);
                    self.m.nnz[16 + c * 4 + i] = n;
                }
            }
        }
        (!self.bits.over()).then_some(())
    }

    // บล็อก 4x4 หนึ่งบล็อก → coef[at..] ที่คูณกลับแล้ว
    fn four(&mut self, cat: usize, plane: usize, x: usize, y: usize, at: usize, levels: &[i32; 16], qp: usize) -> u8 {
        if self.pps.cabac && !self.coded(cat, plane, y * 4 + x) {
            return 0;
        }
        let near = if self.pps.cabac { 0 } else { self.around(plane, x, y) };
        let skip = (cat != 2) as usize; // DC เก็บแยก
        let mut c = [0i32; 16];
        let n = self.list(cat, near, 16 - skip, &mut c);
        let shift = qp as i32 / 6;
        if n > 0 {
            for (i, &v) in c[..16 - skip].iter().enumerate().filter(|v| *v.1 != 0) {
                let to = ZIGZAG[i + skip] as usize;
                let v = v.wrapping_mul(levels[to]);
                self.coef[at + to] = if shift >= 4 { v << (shift - 4) } else { v.wrapping_add(1 << (3 - shift)) >> (4 - shift) };
            }
        }
        n as u8
    }

    // CAVLC: คาดจำนวนจากบล็อกซ้ายและบน
    fn around(&self, plane: usize, x: usize, y: usize) -> usize {
        let (base, w) = if plane == 0 { (0, 4) } else { (12 + plane * 4, 2) };
        let a = if x > 0 { Some(self.m.nnz[base + y * w + x - 1]) } else if self.near[0] { Some(self.mbs[self.at - 1].nnz[base + y * w + w - 1]) } else { None };
        let b = if y > 0 { Some(self.m.nnz[base + (y - 1) * w + x]) } else if self.near[1] { Some(self.mbs[self.at - self.mw].nnz[base + (w - 1) * w + x]) } else { None };
        match (a, b) {
            (Some(a), Some(b)) => (a as usize + b as usize + 1) / 2,
            (Some(a), None) | (None, Some(a)) => a as usize,
            _ => 0,
        }
    }

    // coded_block_flag ของ CABAC (CAVLC บอกในจำนวนอยู่แล้ว)
    fn coded(&mut self, cat: usize, plane: usize, k: usize) -> bool {
        if !self.pps.cabac {
            return true;
        }
        let intra = self.m.kind != Kind::Inter;
        let (a, b) = if cat == 0 || cat == 3 {
            let one = |there: bool, at: usize| if there { self.mbs[at].dc >> plane & 1 == 1 } else { intra };
            (one(self.near[0], self.at.wrapping_sub(1)), one(self.near[1], self.at.wrapping_sub(self.mw)))
        } else {
            let (base, w) = if plane == 0 { (0, 4) } else { (12 + plane * 4, 2) };
            let (x, y) = (k % 4, k / 4);
            let one = |inside: bool, there: bool, at: usize, i: usize| if inside { self.m.nnz[base + i] > 0 } else if there { self.mbs[at].nnz[base + i] > 0 } else { intra };
            (
                one(x > 0, self.near[0], self.at.wrapping_sub(1), if x > 0 { y * w + x - 1 } else { y * w + w - 1 }),
                one(y > 0, self.near[1], self.at.wrapping_sub(self.mw), if y > 0 { (y - 1) * w + x } else { (w - 1) * w + x }),
            )
        };
        self.cabac.bit(85 + cat * 4 + a as usize + 2 * b as usize)
    }

    // ค่าในบล็อกเรียงตามลำดับ zigzag คืนจำนวนที่ไม่ใช่ศูนย์
    fn list(&mut self, cat: usize, near: usize, most: usize, out: &mut [i32]) -> usize {
        if !self.pps.cabac {
            let near = if cat == 0 { self.around(0, 0, 0) } else { near };
            return self.list_vlc(cat, near, most, out);
        }
        const MAP: [usize; 6] = [105, 120, 134, 149, 152, 402];
        const LAST: [usize; 6] = [166, 181, 195, 210, 213, 417];
        const LEVEL: [usize; 6] = [227, 237, 247, 257, 266, 426];
        let c = &mut self.cabac;
        let mut at = [0u8; 64];
        let mut n = 0;
        let mut i = 0;
        while i < most - 1 {
            let (m, l) = if cat == 5 { (MAP8[i] as usize, LAST8[i] as usize) } else { (i, i) };
            if c.bit(MAP[cat] + m) {
                at[n] = i as u8;
                n += 1;
                if c.bit(LAST[cat] + l) {
                    break;
                }
            }
            i += 1;
        }
        if i == most - 1 {
            at[n] = i as u8;
            n += 1;
        }
        let (mut ones, mut more) = (0, 0);
        let widest = if cat == 3 { 3 } else { 4 };
        for &p in at[..n].iter().rev() {
            let first = if more > 0 { 0 } else { (1 + ones).min(4) };
            let mut v = 1i32;
            if c.bit(LEVEL[cat] + first) {
                let ctx = LEVEL[cat] + 5 + more.min(widest);
                v = 2;
                while v < 15 && c.bit(ctx) {
                    v += 1;
                }
                if v == 15 {
                    let mut k = 0;
                    while k < 20 && c.plain() {
                        v += 1 << k;
                        k += 1;
                    }
                    while k > 0 {
                        k -= 1;
                        v += (c.plain() as i32) << k;
                    }
                }
                more += 1;
            } else {
                ones += 1;
            }
            out[p as usize] = if c.plain() { -v } else { v };
        }
        n
    }

    fn list_vlc(&mut self, cat: usize, near: usize, most: usize, out: &mut [i32]) -> usize {
        let b = &mut self.bits;
        let table = if cat == 3 { 4 } else { match near { 0 | 1 => 0, 2 | 3 => 1, 4..=7 => 2, _ => 3 } };
        let token = self.t.token[table].read(b) as usize;
        let (total, ones) = (token / 4, token % 4);
        if total == 0 || total > most {
            if total > most {
                b.at += 1 << 30;
            }
            return 0;
        }
        let mut levels = [0i32; 16];
        let mut length = (total > 10 && ones < 3) as u32;
        for i in 0..total {
            if i < ones {
                levels[i] = 1 - 2 * b.get(1) as i32;
                continue;
            }
            let prefix = b.peek(32).leading_zeros();
            if prefix > 25 {
                b.at += 1 << 30;
                return 0;
            }
            b.at += prefix as usize + 1;
            let size = if prefix == 14 && length == 0 { 4 } else if prefix >= 15 { prefix - 3 } else { length };
            let mut code = ((prefix.min(15) << length) + b.get(size)) as i32;
            if prefix >= 15 && length == 0 {
                code += 15;
            }
            if prefix >= 16 {
                code += (1 << (prefix - 3)) - 4096;
            }
            if i == ones && ones < 3 {
                code += 2;
            }
            levels[i] = if code % 2 == 0 { (code + 2) >> 1 } else { (-code - 1) >> 1 };
            if length == 0 {
                length = 1;
            }
            if levels[i].abs() > 3 << (length - 1) && length < 6 {
                length += 1;
            }
        }
        let mut zeros = 0;
        if total < most {
            zeros = if cat == 3 { self.t.zeros_dc[total - 1].read(b) } else { self.t.zeros[total - 1].read(b) } as usize;
        }
        let mut at = zeros + total;
        if at > most {
            b.at += 1 << 30;
            return 0;
        }
        for (i, level) in levels[..total].iter().enumerate() {
            at -= 1;
            out[at] = *level;
            if zeros > 0 && i + 1 < total {
                let mut run = if zeros <= 6 || b.peek(3) != 0 {
                    self.t.runs[zeros.min(7) - 1].read(b) as usize
                } else {
                    let n = b.peek(16).leading_zeros() as usize - 16;
                    b.at += n + 1;
                    n + 4
                };
                if run > zeros {
                    b.at += 1 << 30;
                    run = zeros;
                }
                zeros -= run;
                at -= run;
            }
        }
        total
    }
}

// ลำดับ zigzag ของ DC: ช่อง y*4+x มาจากลำดับที่เท่าไร
const Z4_INVERSE_ZIGZAG: [u8; 16] = [0, 1, 5, 6, 2, 4, 7, 12, 3, 8, 11, 13, 9, 10, 14, 15];

fn hadamard(c: [i32; 16]) -> [i32; 16] {
    let mut t = [0i32; 16];
    let four = |a: i32, b: i32, c: i32, d: i32| [a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d];
    for y in 0..4 {
        t[y * 4..y * 4 + 4].copy_from_slice(&four(c[y * 4], c[y * 4 + 1], c[y * 4 + 2], c[y * 4 + 3]));
    }
    let mut o = [0i32; 16];
    for x in 0..4 {
        for (y, v) in four(t[x], t[4 + x], t[8 + x], t[12 + x]).into_iter().enumerate() {
            o[y * 4 + x] = v;
        }
    }
    o
}

#[inline]
fn clip(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

// DCT กลับแล้วบวกลงภาพ (ล้าง c ให้ด้วย)
fn add4(c: &mut [i32], to: &mut [u8], at: usize, stride: usize) {
    let c: &mut [i32; 16] = c.try_into().unwrap();
    let four = |a: i32, b: i32, c: i32, d: i32| {
        let (e0, e1, e2, e3) = (a.wrapping_add(c), a.wrapping_sub(c), (b >> 1).wrapping_sub(d), b.wrapping_add(d >> 1));
        [e0.wrapping_add(e3), e1.wrapping_add(e2), e1.wrapping_sub(e2), e0.wrapping_sub(e3)]
    };
    let mut t = [0i32; 16];
    for y in 0..4 {
        t[y * 4..y * 4 + 4].copy_from_slice(&four(c[y * 4], c[y * 4 + 1], c[y * 4 + 2], c[y * 4 + 3]));
    }
    for x in 0..4 {
        let v = four(t[x], t[4 + x], t[8 + x], t[12 + x]);
        for y in 0..4 {
            c[y * 4 + x] = v[y];
        }
    }
    for y in 0..4 {
        let row = &mut to[at + y * stride..at + y * stride + 4];
        for x in 0..4 {
            row[x] = clip(row[x] as i32 + (c[y * 4 + x].wrapping_add(32) >> 6));
        }
    }
    c.fill(0);
}

#[inline]
fn eight(w: [i32; 8]) -> [i32; 8] {
    let a = |x: i32, y: i32| x.wrapping_add(y);
    let s = |x: i32, y: i32| x.wrapping_sub(y);
    let e = [
        a(w[0], w[4]),
        s(s(s(w[5], w[3]), w[7]), w[7] >> 1),
        s(w[0], w[4]),
        s(s(a(w[1], w[7]), w[3]), w[3] >> 1),
        s(w[2] >> 1, w[6]),
        a(a(s(w[7], w[1]), w[5]), w[5] >> 1),
        a(w[2], w[6] >> 1),
        a(a(a(w[3], w[5]), w[1]), w[1] >> 1),
    ];
    let f = [a(e[0], e[6]), a(e[1], e[7] >> 2), a(e[2], e[4]), a(e[3], e[5] >> 2), s(e[2], e[4]), s(e[3] >> 2, e[5]), s(e[0], e[6]), s(e[7], e[1] >> 2)];
    [a(f[0], f[7]), a(f[2], f[5]), a(f[4], f[3]), a(f[6], f[1]), s(f[6], f[1]), s(f[4], f[3]), s(f[2], f[5]), s(f[0], f[7])]
}

fn add8(c: &mut [i32], to: &mut [u8], at: usize, stride: usize) {
    let c: &mut [i32; 64] = c.try_into().unwrap();
    for y in 0..8 {
        let r = eight(core::array::from_fn(|x| c[y * 8 + x]));
        c[y * 8..y * 8 + 8].copy_from_slice(&r);
    }
    for x in 0..8 {
        let r = eight(core::array::from_fn(|y| c[y * 8 + x]));
        for y in 0..8 {
            c[y * 8 + x] = r[y];
        }
    }
    for y in 0..8 {
        let row = &mut to[at + y * stride..at + y * stride + 8];
        for x in 0..8 {
            row[x] = clip(row[x] as i32 + (c[y * 8 + x].wrapping_add(32) >> 6));
        }
    }
    c.fill(0);
}

// ---------- เดาจากขอบ ----------

// 8x8: ขอบถูกเกลี่ยก่อนใช้
fn smooth_edge(e: &mut [u8; 25], left: bool, up: bool, corner: bool) {
    let o = *e;
    let three = |a: u8, b: u8, c: u8| ((a as u32 + 2 * b as u32 + c as u32 + 2) >> 2) as u8;
    if left {
        for i in 1..7 {
            e[i] = three(o[i - 1], o[i], o[i + 1]);
        }
        e[0] = three(o[0], o[0], o[1]);
        e[7] = if corner { three(o[6], o[7], o[8]) } else { three(o[7], o[7], o[6]) };
    }
    if corner {
        e[8] = match (left, up) {
            (true, true) => three(o[7], o[8], o[9]),
            (true, false) => three(o[8], o[8], o[7]),
            (false, true) => three(o[8], o[8], o[9]),
            _ => o[8],
        };
    }
    if up {
        e[9] = if corner { three(o[8], o[9], o[10]) } else { three(o[9], o[9], o[10]) };
        for i in 10..24 {
            e[i] = three(o[i - 1], o[i], o[i + 1]);
        }
        e[24] = three(o[23], o[24], o[24]);
    }
}

fn directional(to: &mut [u8], at: usize, stride: usize, n: usize, mode: i8, e: &[u8; 25], left: bool, up: bool, corner: bool) -> Option<()> {
    let good = match mode {
        0 | 3 | 7 => up,
        1 | 8 => left,
        2 => true,
        _ => left && up && corner,
    };
    if !good {
        return None;
    }
    let g = |i: i32| e[i as usize] as u32; // มุมอยู่ที่ n
    let c = n as i32;
    let two = |i: i32| ((g(i) + g(i + 1) + 1) >> 1) as u8;
    let three = |i: i32| ((g(i - 1) + 2 * g(i) + g(i + 1) + 2) >> 2) as u8; // กลางอยู่ที่ i
    let dc = {
        let sum = |r: core::ops::Range<usize>| e[r].iter().map(|&v| v as u32).sum::<u32>();
        let (l, u) = (sum(0..n), sum(n + 1..2 * n + 1));
        let n = n as u32;
        match (left, up) {
            (true, true) => (l + u + n) / (2 * n),
            (true, false) => (l + n / 2) / n,
            (false, true) => (u + n / 2) / n,
            _ => 128,
        }
    } as u8;
    for y in 0..c {
        let row = &mut to[at + y as usize * stride..at + y as usize * stride + n];
        for x in 0..c {
            row[x as usize] = match mode {
                0 => e[(c + 1 + x) as usize],
                1 => e[(c - 1 - y) as usize],
                2 => dc,
                3 => {
                    if x + y == 2 * c - 2 {
                        ((g(3 * c - 1) + 3 * g(3 * c) + 2) >> 2) as u8
                    } else {
                        three(c + 2 + x + y)
                    }
                }
                4 => three(c + x - y),
                5 => {
                    let z = 2 * x - y;
                    if z >= 0 {
                        let i = c + x - (y >> 1);
                        if z % 2 == 0 { two(i) } else { three(i) }
                    } else if z == -1 {
                        three(c)
                    } else {
                        three(c + 1 + 2 * x - y)
                    }
                }
                6 => {
                    let z = 2 * y - x;
                    if z >= 0 {
                        let i = c - (y - (x >> 1));
                        if z % 2 == 0 { two(i - 1) } else { three(i) }
                    } else if z == -1 {
                        three(c)
                    } else {
                        three(c - 1 + x - 2 * y)
                    }
                }
                7 => {
                    let i = c + 1 + x + (y >> 1);
                    if y % 2 == 0 { two(i) } else { three(i + 1) }
                }
                _ => {
                    let z = x + 2 * y;
                    let last = 2 * c - 3;
                    let i = c - 1 - (y + (x >> 1)); // จุดซ้ายแถวที่ y + x/2
                    if z > last {
                        e[0]
                    } else if z == last {
                        ((g(1) + 3 * g(0) + 2) >> 2) as u8
                    } else if z % 2 == 0 {
                        two(i - 1)
                    } else {
                        three(i - 1)
                    }
                }
            };
        }
    }
    Some(())
}

// 16x16: 0 ตั้ง 1 นอน 2 เฉลี่ย 3 ระนาบ
fn square(to: &mut [u8], at: usize, stride: usize, n: usize, mode: u32, near: [bool; 4]) -> Option<()> {
    let [left, up, _, corner] = near;
    match mode {
        0 if up => (0..n).for_each(|y| to.copy_within(at - stride..at - stride + n, at + y * stride)),
        1 if left => (0..n).for_each(|y| {
            let v = to[at + y * stride - 1];
            to[at + y * stride..at + y * stride + n].fill(v);
        }),
        2 => {
            let u: u32 = if up { to[at - stride..at - stride + n].iter().map(|&v| v as u32).sum() } else { 0 };
            let l: u32 = if left { (0..n).map(|y| to[at + y * stride - 1] as u32).sum() } else { 0 };
            let v = match (left, up) { (true, true) => (l + u + 16) >> 5, (false, false) => 128, _ => (l + u + 8) >> 4 };
            (0..n).for_each(|y| to[at + y * stride..at + y * stride + n].fill(v as u8));
        }
        3 if left && up && corner => plane(to, at, stride, n),
        _ => return None,
    }
    Some(())
}

fn plane(to: &mut [u8], at: usize, stride: usize, n: usize) {
    let half = n as i32 / 2;
    let up = |x: i32| to[(at as i32 - stride as i32 + x) as usize] as i32;
    let left = |y: i32| to[(at as i32 + y * stride as i32 - 1) as usize] as i32;
    let h: i32 = (1..=half).map(|i| i * (up(half - 1 + i) - up(half - 1 - i))).sum();
    let v: i32 = (1..=half).map(|i| i * (left(half - 1 + i) - left(half - 1 - i))).sum();
    let (b, c) = if n == 16 { ((5 * h + 32) >> 6, (5 * v + 32) >> 6) } else { ((34 * h + 32) >> 6, (34 * v + 32) >> 6) };
    let a = 16 * (left(n as i32 - 1) + up(n as i32 - 1));
    for y in 0..n {
        for x in 0..n {
            to[at + y * stride + x] = clip((a + b * (x as i32 - half + 1) + c * (y as i32 - half + 1) + 16) >> 5);
        }
    }
}

fn chroma_square(to: &mut [u8], at: usize, stride: usize, mode: u8, near: [bool; 4]) -> Option<()> {
    let [left, up, _, corner] = near;
    match mode {
        0 => {
            for i in 0..4 {
                let (x, y) = (i % 2 * 4, i / 2 * 4);
                let u: u32 = if up { to[at - stride + x..at - stride + x + 4].iter().map(|&v| v as u32).sum() } else { 0 };
                let l: u32 = if left { (0..4).map(|k| to[at + (y + k) * stride - 1] as u32).sum() } else { 0 };
                // มุมบนขวาชอบขอบบน มุมล่างซ้ายชอบขอบซ้าย
                let v = match (left, up, i) {
                    (false, false, _) => 128,
                    (true, true, 0 | 3) => (l + u + 4) >> 3,
                    (_, true, 1) => (u + 2) >> 2,
                    (true, _, 2) => (l + 2) >> 2,
                    (true, false, _) => (l + 2) >> 2,
                    _ => (u + 2) >> 2,
                };
                (0..4).for_each(|k| to[at + (y + k) * stride + x..at + (y + k) * stride + x + 4].fill(v as u8));
            }
        }
        1 if left => (0..8).for_each(|y| {
            let v = to[at + y * stride - 1];
            to[at + y * stride..at + y * stride + 8].fill(v);
        }),
        2 if up => (0..8).for_each(|y| to.copy_within(at - stride..at - stride + 8, at + y * stride)),
        3 if left && up && corner => plane(to, at, stride, 8),
        _ => return None,
    }
    Some(())
}

// ---------- ดึงภาพที่เลื่อนแล้ว ----------

// ชิ้น w x h ที่ (x, y) ของภาพ นอกขอบ = จุดริมสุด
#[inline]
fn window<'a>(from: &'a [u8], stride: usize, rows: usize, x: i32, y: i32, w: usize, h: usize, room: &'a mut [u8; 21 * 24]) -> (&'a [u8], usize) {
    if x >= 0 && y >= 0 && x as usize + w <= stride && y as usize + h <= rows {
        return (&from[y as usize * stride + x as usize..], stride);
    }
    for j in 0..h {
        let row = &from[(y.saturating_add(j as i32)).clamp(0, rows as i32 - 1) as usize * stride..][..stride];
        for i in 0..w {
            room[j * 24 + i] = row[(x + i as i32).clamp(0, stride as i32 - 1) as usize];
        }
    }
    (&room[..], 24)
}

// ตำแหน่งละเอียด 1/4 จุด: ครึ่งจุดใช้ตัวกรอง 6 จุด (1 -5 20 20 -5 1) เศษหนึ่งส่วนสี่ = เฉลี่ยสองค่าข้าง ๆ
fn luma(from: &[u8], stride: usize, rows: usize, x: i32, y: i32, n: usize, out: &mut [u8], os: usize, fast: bool) {
    let (fx, fy) = ((x & 3) as usize, (y & 3) as usize);
    let mut room = [0u8; 21 * 24];
    let (p, s) = window(from, stride, rows, (x >> 2) - 2, (y >> 2) - 2, n + 5, n + 5, &mut room);
    let whole = |dx: usize, dy: usize, out: &mut [u8], os: usize| {
        for j in 0..n {
            out[j * os..j * os + n].copy_from_slice(&p[(j + 2 + dy) * s + 2 + dx..][..n]);
        }
    };
    if fx == 0 && fy == 0 {
        whole(0, 0, out, os);
        return;
    }
    let six = |a: i32, b: i32, c: i32, d: i32, e: i32, f: i32| a - 5 * b + 20 * c + 20 * d - 5 * e + f;
    let across = |dy: usize, out: &mut [u8], os: usize| {
        if fast {
            // SAFETY: ON เป็นจริงเมื่อ CPU มี AVX2
            return unsafe { simd::across(p, s, dy, n, out, os) };
        }
        for j in 0..n {
            let r = &p[(j + 2 + dy) * s..][..n + 5];
            for (o, r) in out[j * os..j * os + n].iter_mut().zip(r.windows(6)) {
                *o = clip((six(r[0] as i32, r[1] as i32, r[2] as i32, r[3] as i32, r[4] as i32, r[5] as i32) + 16) >> 5);
            }
        }
    };
    let down = |dx: usize, out: &mut [u8], os: usize| {
        if fast {
            // SAFETY: ON เป็นจริงเมื่อ CPU มี AVX2
            return unsafe { simd::down(p, s, dx, n, out, os) };
        }
        for j in 0..n {
            let r: [&[u8]; 6] = core::array::from_fn(|k| &p[(j + k) * s + 2 + dx..][..n]);
            for i in 0..n {
                out[j * os + i] = clip((six(r[0][i] as i32, r[1][i] as i32, r[2][i] as i32, r[3][i] as i32, r[4][i] as i32, r[5][i] as i32) + 16) >> 5);
            }
        }
    };
    let middle = |out: &mut [u8], os: usize| {
        if fast {
            return unsafe { simd::middle(p, s, n, out, os) };
        }
        let mut t = [0i16; 21 * 16];
        for j in 0..n + 5 {
            let r = &p[j * s..][..n + 5];
            for (o, r) in t[j * 16..j * 16 + n].iter_mut().zip(r.windows(6)) {
                *o = six(r[0] as i32, r[1] as i32, r[2] as i32, r[3] as i32, r[4] as i32, r[5] as i32) as i16;
            }
        }
        for j in 0..n {
            let r: [&[i16]; 6] = core::array::from_fn(|k| &t[(j + k) * 16..][..n]);
            for i in 0..n {
                out[j * os + i] = clip((six(r[0][i] as i32, r[1][i] as i32, r[2][i] as i32, r[3][i] as i32, r[4][i] as i32, r[5][i] as i32) + 512) >> 10);
            }
        }
    };
    let mut other = [0u8; 256];
    match (fx, fy) {
        (2, 0) => return across(0, out, os),
        (0, 2) => return down(0, out, os),
        (2, 2) => return middle(out, os),
        (_, 0) => {
            across(0, out, os);
            whole(fx / 3, 0, &mut other, n);
        }
        (0, _) => {
            down(0, out, os);
            whole(0, fy / 3, &mut other, n);
        }
        (2, _) => {
            middle(out, os);
            across(fy / 3, &mut other, n);
        }
        (_, 2) => {
            middle(out, os);
            down(fx / 3, &mut other, n);
        }
        _ => {
            across(fy / 3, out, os);
            down(fx / 3, &mut other, n);
        }
    }
    average(out, os, &other, n, fast);
}

fn chroma(from: &[u8], stride: usize, rows: usize, x: i32, y: i32, n: usize, out: &mut [u8], os: usize, fast: bool) {
    let (fx, fy) = ((x & 7) as u32, (y & 7) as u32);
    let mut room = [0u8; 21 * 24];
    let (p, s) = window(from, stride, rows, x >> 3, y >> 3, n + 1, n + 1, &mut room);
    if fast {
        return unsafe { simd::chroma(p, s, fx as i32, fy as i32, n, out, os) };
    }
    let (a, b, c, d) = ((8 - fx) * (8 - fy), fx * (8 - fy), (8 - fx) * fy, fx * fy);
    for j in 0..n {
        let (r, q) = (&p[j * s..][..n + 1], &p[(j + 1) * s..][..n + 1]);
        for i in 0..n {
            out[j * os + i] = ((a * r[i] as u32 + b * r[i + 1] as u32 + c * q[i] as u32 + d * q[i + 1] as u32 + 32) >> 6) as u8;
        }
    }
}

fn average(a: &mut [u8], sa: usize, b: &[u8; 256], n: usize, fast: bool) {
    if fast {
        return unsafe { simd::average(a, sa, b, n, n) };
    }
    for (a, b) in a.chunks_mut(sa).zip(b.chunks_exact(n)).take(n) {
        for (a, b) in a.iter_mut().zip(b) {
            *a = ((*a as u16 + *b as u16 + 1) >> 1) as u8;
        }
    }
}

fn mix(one: &mut [u8], stride: usize, two: &[u8; 256], n: usize, w0: i32, w1: i32, log: u32, add: i32) {
    for (a, b) in one.chunks_mut(stride).zip(two.chunks_exact(n)).take(n) {
        for (a, b) in a.iter_mut().zip(b) {
            *a = clip(((*a as i32 * w0 + *b as i32 * w1 + (1 << log)) >> (log + 1)) + add);
        }
    }
}

// ---------- ลบรอยต่อ ----------

// หนึ่งแถวของ macroblock (แก้ได้ถึง 3 จุดล่างของแถวบน)
fn deblock(pic: &mut Picture, mbs: &[Mb], parts: &[Part], mw: usize, y: usize) {
    let fast = simd::ON.load(Ordering::Relaxed);
    for at in y * mw..(y + 1) * mw {
        let m = &mbs[at];
        if m.slice == 0 {
            continue;
        }
        let s = &parts[m.slice as usize - 1].slice;
        if s.filter == 1 {
            continue;
        }
        let (x, y) = (at % mw, at / mw);
        for vertical in [true, false] {
            let (edge, other) = if vertical { (x > 0, at.wrapping_sub(1)) } else { (y > 0, at.wrapping_sub(mw)) };
            let outer = edge && mbs[other].slice != 0 && (s.filter == 0 || mbs[other].slice == m.slice);
            for e in 0..4 {
                // ทั้งช่องเลื่อนเท่ากันและไม่มีส่วนต่าง: ข้างในไม่มีรอยต่อ
                if (e == 0 && !outer) || (e % 2 == 1 && m.t8) || (e > 0 && m.whole && m.cbp & 15 == 0) {
                    continue;
                }
                let o = if e == 0 { &mbs[other] } else { m };
                let mut strength = [0u8; 4];
                if m.kind != Kind::Inter || o.kind != Kind::Inter {
                    strength = [if e == 0 { 4 } else { 3 }; 4];
                } else {
                    for k in 0..4 {
                        let (bx, by) = if vertical { (e, k) } else { (k, e) };
                        let (ox, oy) = if vertical { ((e + 3) % 4, k) } else { (k, (e + 3) % 4) };
                        let full = |m: &Mb, x: usize, y: usize| {
                            if m.t8 {
                                let p = y / 2 * 8 + x / 2 * 2;
                                m.nnz[p] | m.nnz[p + 1] | m.nnz[p + 4] | m.nnz[p + 5] != 0
                            } else {
                                m.nnz[y * 4 + x] != 0
                            }
                        };
                        strength[k] = if full(m, bx, by) || full(o, ox, oy) {
                            2
                        } else {
                            let p = ((y * 4 + by) * mw * 4) + x * 4 + bx;
                            let q = if vertical { p - 1 } else { p - mw * 4 };
                            moved(pic, mw, p, q) as u8
                        };
                    }
                    if strength == [0; 4] {
                        continue;
                    }
                }
                let limits = |a: i32, b: i32| {
                    let q = (a + b + 1) >> 1;
                    let i = (q + s.alpha).clamp(0, 51) as usize;
                    (ALPHA[i] as i32, BETA[(q + s.beta).clamp(0, 51) as usize] as i32, &TC0[i])
                };
                let (stride, half) = (pic.w, pic.w / 2);
                let base = y * 16 * stride + x * 16;
                let (at, along, over) = if vertical { (base + e * 4, stride, 1) } else { (base + e * 4 * stride, 1, stride) };
                let (a, b, tc) = limits(m.qp as i32, o.qp as i32);
                if a > 0 && b > 0 {
                    match (fast, vertical) {
                        (true, true) => unsafe { simd::luma_upright(&mut pic.y, at, stride, a, b, tc, &strength) },
                        (true, false) => unsafe { simd::luma_level(&mut pic.y, at, stride, a, b, tc, &strength) },
                        _ => filter_luma(&mut pic.y, at, along, over, a, b, tc, &strength),
                    }
                }
                if e % 2 == 0 {
                    let base = y * 8 * half + x * 8;
                    let (at, along, over) = if vertical { (base + e * 2, half, 1) } else { (base + e * 2 * half, 1, half) };
                    for (c, plane) in [&mut pic.u, &mut pic.v].into_iter().enumerate() {
                        let (a, b, tc) = limits(m.qpc[c] as i32, o.qpc[c] as i32);
                        if a > 0 && b > 0 {
                            match (fast, vertical) {
                                (true, true) => unsafe { simd::chroma_upright(plane, at, half, a, b, tc, &strength) },
                                (true, false) => unsafe { simd::chroma_level(plane, at, half, a, b, tc, &strength) },
                                _ => filter_chroma(plane, at, along, over, a, b, tc, &strength),
                            }
                        }
                    }
                }
            }
        }
    }
}

// สองบล็อกเลื่อนไม่เท่ากัน หรือมาจากคนละภาพไหม
#[inline]
fn moved(pic: &Picture, mw: usize, p: usize, q: usize) -> bool {
    let w4 = mw * 4;
    let refs = |i: usize| {
        let k = i / w4 / 2 * mw * 2 + i % w4 / 2;
        (pic.refp[0][k], pic.refp[1][k])
    };
    let far = |a: Mv, b: Mv| (a[0] as i32 - b[0] as i32).abs() >= 4 || (a[1] as i32 - b[1] as i32).abs() >= 4;
    let (a, b) = (refs(p), refs(q));
    let (mv0, mv1) = (&pic.mv[0], &pic.mv[1]);
    let straight = || (a.0 >= 0 && far(mv0[p], mv0[q])) || (a.1 >= 0 && far(mv1[p], mv1[q]));
    let crossed = || (a.0 >= 0 && far(mv0[p], mv1[q])) || (a.1 >= 0 && far(mv1[p], mv0[q]));
    if a == b {
        if a.0 == a.1 { straight() && crossed() } else { straight() }
    } else if a.0 == b.1 && a.1 == b.0 {
        crossed()
    } else {
        true
    }
}

fn filter_luma(d: &mut [u8], at: usize, along: usize, over: usize, alpha: i32, beta: i32, tc0: &[i8; 4], strength: &[u8; 4]) {
    for i in 0..16 {
        let s = strength[i / 4];
        if s == 0 {
            continue;
        }
        let q = at + i * along;
        let g = |k: i32| d[(q as i32 + k * over as i32) as usize] as i32;
        let (p0, p1, q0, q1) = (g(-1), g(-2), g(0), g(1));
        if (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
            continue;
        }
        let (p2, q2) = (g(-3), g(2));
        let (near_p, near_q) = ((p2 - p0).abs() < beta, (q2 - q0).abs() < beta);
        if s == 4 {
            let strong = (p0 - q0).abs() < (alpha >> 2) + 2;
            if near_p && strong {
                let p3 = g(-4);
                d[q - over] = ((p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3) as u8;
                d[q - 2 * over] = ((p2 + p1 + p0 + q0 + 2) >> 2) as u8;
                d[q - 3 * over] = ((2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3) as u8;
            } else {
                d[q - over] = ((2 * p1 + p0 + q1 + 2) >> 2) as u8;
            }
            if near_q && strong {
                let q3 = d[q + 3 * over] as i32;
                d[q] = ((p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3) as u8;
                d[q + over] = ((p0 + q0 + q1 + q2 + 2) >> 2) as u8;
                d[q + 2 * over] = ((2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3) as u8;
            } else {
                d[q] = ((2 * q1 + q0 + p1 + 2) >> 2) as u8;
            }
            continue;
        }
        let t = tc0[s as usize] as i32;
        let tc = t + near_p as i32 + near_q as i32;
        let delta = ((((q0 - p0) << 2) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
        d[q - over] = clip(p0 + delta);
        d[q] = clip(q0 - delta);
        if near_p {
            d[q - 2 * over] = (p1 + ((p2 + ((p0 + q0 + 1) >> 1) - (p1 << 1)) >> 1).clamp(-t, t)) as u8;
        }
        if near_q {
            d[q + over] = (q1 + ((q2 + ((p0 + q0 + 1) >> 1) - (q1 << 1)) >> 1).clamp(-t, t)) as u8;
        }
    }
}

fn filter_chroma(d: &mut [u8], at: usize, along: usize, over: usize, alpha: i32, beta: i32, tc0: &[i8; 4], strength: &[u8; 4]) {
    for i in 0..8 {
        let s = strength[i / 2];
        if s == 0 {
            continue;
        }
        let q = at + i * along;
        let (p0, p1, q0, q1) = (d[q - over] as i32, d[q - 2 * over] as i32, d[q] as i32, d[q + over] as i32);
        if (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
            continue;
        }
        if s == 4 {
            d[q - over] = ((2 * p1 + p0 + q1 + 2) >> 2) as u8;
            d[q] = ((2 * q1 + q0 + p1 + 2) >> 2) as u8;
        } else {
            let tc = tc0[s as usize] as i32 + 1;
            let delta = ((((q0 - p0) << 2) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
            d[q - over] = clip(p0 + delta);
            d[q] = clip(q0 - delta);
        }
    }
}
