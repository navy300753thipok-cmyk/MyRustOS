// aac.rs — ถอดรหัสเสียง AAC-LC (เสียงในไฟล์ .m4a / .mp4 และวิดีโอบนเว็บ) เขียนเองตาม ISO/IEC 14496-3 ไม่พึ่งเคอร์เนล
//
// แนวคิด:
// - เสียง 1024 จุดกลายเป็น "ความแรงของความถี่ 1024 ช่อง" (MDCT) หูคนไม่ได้ยินรายละเอียดทุกช่องเท่ากัน จึงเก็บแบบปัดเศษ
//   ช่องไหนปัดหยาบแค่ไหนบอกด้วย scalefactor แล้วบีบตัวเลขด้วย Huffman
// - เสียงกระแทก (กลอง) ใช้ช่วงสั้น 8 ช่วง ช่วงละ 128 จุดแทน จะได้ไม่มีเสียงแตกนำหน้า
// - เครื่องมือเสริม: M/S (เก็บผลบวก/ผลต่างของซ้ายขวา), intensity (ย่านสูงใช้ข้างเดียว), PNS (ย่านที่เป็นเสียงซ่า = สุ่มเอา),
//   TNS (จัดรูปความดังภายในช่วง) | SBR/PS ของ HE-AAC ยังไม่ทำ: เล่นได้แต่ย่านสูงหาย
// - ไฟล์มาจากที่ไหนก็ได้: อ่านเกินท้าย = ได้ศูนย์ ค่าผิดกติกา = เฟรมนั้นเงียบ ไม่มีทางทำโปรแกรมพัง

use crate::aac_tables::{BANDS, BOOKS, FACTORS};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

const PI: f64 = core::f64::consts::PI;
pub const RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];

fn sin(x: f64) -> f64 {
    // ลดให้อยู่ใน -PI/2..PI/2 แล้วใช้อนุกรม
    let turns = x / PI;
    let n = if turns >= 0.0 { (turns + 0.5) as i64 } else { (turns - 0.5) as i64 };
    let r = x - n as f64 * PI;
    let (mut term, mut sum) = (r, r);
    for i in 1..12 {
        term *= -r * r / ((2 * i) * (2 * i + 1)) as f64;
        sum += term;
    }
    if n % 2 == 0 { sum } else { -sum }
}
fn cos(x: f64) -> f64 {
    sin(x + PI / 2.0)
}
fn sqrt(x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut y = f64::from_bits((x.to_bits() >> 1) + (1023 << 51));
    for _ in 0..5 {
        y = (y + x / y) / 2.0;
    }
    y
}
// 2^(n/4)
fn quarter_power(n: i32) -> f32 {
    const PART: [f64; 4] = [1.0, 1.189207115002721, core::f64::consts::SQRT_2, 1.681792830507429];
    let whole = n.div_euclid(4).clamp(-120, 120);
    (f64::from_bits(((1023 + whole) as u64) << 52) * PART[n.rem_euclid(4) as usize]) as f32
}

// ---------- บิต ----------

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    #[inline]
    fn peek(&self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let byte = self.at / 8;
        let word = match self.data.get(byte..byte + 8) {
            Some(b) => u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
            None => (0..8).fold(0, |v, i| v << 8 | *self.data.get(byte + i).unwrap_or(&0) as u64),
        };
        (word << (self.at % 8) >> (64 - n)) as u32
    }
    #[inline]
    fn get(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.at += n as usize;
        v
    }
    fn flag(&mut self) -> bool {
        self.get(1) == 1
    }
    fn over(&self) -> bool {
        self.at > self.data.len() * 8
    }
}

// ---------- Huffman: 9 บิตแรกเปิดตาราง ยาวกว่านั้นค้นแบบแบ่งครึ่ง (รหัสเรียงชิดซ้ายแล้วเปรียบเทียบเป็นตัวเลขได้) ----------

struct Book {
    fast: Box<[(u8, u16)]>,          // ความยาว 0 = ยาวกว่า 9 บิต
    long: Vec<(u32, u8, u16)>, // (รหัสชิดซ้าย 19 บิต, ความยาว, ลำดับ)
}

impl Book {
    fn new(codes: impl Iterator<Item = (u8, u32)>) -> Book {
        let mut book = Book { fast: vec![(0, 0); 512].into(), long: Vec::new() };
        for (i, (len, code)) in codes.enumerate() {
            if len <= 9 {
                let from = (code as usize) << (9 - len);
                book.fast[from..from + (1 << (9 - len))].fill((len, i as u16));
            } else {
                book.long.push((code << (19 - len), len, i as u16));
            }
        }
        book.long.sort_unstable();
        book
    }
    #[inline]
    fn read(&self, bits: &mut Bits) -> usize {
        let word = bits.peek(19);
        let (len, value) = self.fast[(word >> 10) as usize];
        if len > 0 {
            bits.at += len as usize;
            return value as usize;
        }
        let i = self.long.partition_point(|&(code, _, _)| code <= word);
        let (_, len, value) = self.long[i.saturating_sub(1)];
        bits.at += len as usize;
        value as usize
    }
}

// ---------- MDCT กลับ ----------

struct Mdct {
    n: usize, // ความยาวช่วง 2048 หรือ 256
    turn: Vec<(f32, f32)>,
    roots: Vec<(f32, f32)>,
    order: Vec<u16>,
}

impl Mdct {
    fn new(n: usize) -> Mdct {
        let q = n / 4;
        let bits = q.trailing_zeros();
        let scale = sqrt(2.0 / n as f64);
        Mdct {
            n,
            turn: (0..q).map(|k| 2.0 * PI * (k as f64 + 0.125) / n as f64).map(|a| ((cos(a) * scale) as f32, (sin(a) * scale) as f32)).collect(),
            roots: (0..q / 2).map(|k| 2.0 * PI * k as f64 / q as f64).map(|a| (cos(a) as f32, sin(a) as f32)).collect(),
            order: (0..q).map(|k| (k as u32).reverse_bits() as usize >> (32 - bits)).map(|k| k as u16).collect(),
        }
    }

    // x = n/2 ความถี่ → out = n จุด (ยังไม่คูณหน้าต่าง)
    fn run(&self, x: &[f32], out: &mut [f32]) {
        let (n2, n4, n8) = (self.n / 2, self.n / 4, self.n / 8);
        let mut z = [(0f32, 0f32); 512];
        let z = &mut z[..n4];
        for k in 0..n4 {
            let (c, s) = self.turn[k];
            let (a, b) = (x[2 * k], x[n2 - 1 - 2 * k]);
            z[self.order[k] as usize] = (b * c - a * s, a * c + b * s);
        }
        let mut half = 1;
        while half < n4 {
            let step = n4 / 2 / half;
            for group in z.chunks_exact_mut(half * 2) {
                let (low, high) = group.split_at_mut(half);
                for (k, (a, b)) in low.iter_mut().zip(high.iter_mut()).enumerate() {
                    let (c, s) = self.roots[k * step];
                    let t = (b.0 * c - b.1 * s, b.1 * c + b.0 * s);
                    *b = (a.0 - t.0, a.1 - t.1);
                    *a = (a.0 + t.0, a.1 + t.1);
                }
            }
            half *= 2;
        }
        for (v, &(c, s)) in z.iter_mut().zip(&self.turn) {
            *v = (v.0 * c - v.1 * s, v.1 * c + v.0 * s);
        }
        for k in 0..n8 {
            out[2 * k] = z[n8 + k].1;
            out[2 * k + 1] = -z[n8 - 1 - k].0;
            out[n4 + 2 * k] = z[k].0;
            out[n4 + 2 * k + 1] = -z[n4 - 1 - k].1;
            out[n2 + 2 * k] = z[n8 + k].0;
            out[n2 + 2 * k + 1] = -z[n8 - 1 - k].1;
            out[n2 + n4 + 2 * k] = -z[k].1;
            out[n2 + n4 + 2 * k + 1] = z[n4 - 1 - k].0;
        }
    }
}

// ครึ่งซ้ายของหน้าต่าง: [sine, Kaiser-Bessel]
fn windows(half: usize, alpha: f64) -> [Vec<f32>; 2] {
    let sine = (0..half).map(|i| sin(PI * (i as f64 + 0.5) / (2 * half) as f64) as f32).collect();
    let bessel = |x: f64| {
        let (mut term, mut sum) = (1.0, 1.0);
        for i in 1..60 {
            term *= (x / 2.0 / i as f64) * (x / 2.0 / i as f64);
            sum += term;
        }
        sum
    };
    let shape: Vec<f64> = (0..=half).map(|i| 2.0 * i as f64 / half as f64 - 1.0).map(|t| bessel(PI * alpha * sqrt(1.0 - t * t))).collect();
    let total: f64 = shape.iter().sum();
    let mut sum = 0.0;
    let kaiser = shape[..half]
        .iter()
        .map(|v| {
            sum += v;
            sqrt(sum / total) as f32
        })
        .collect();
    [sine, kaiser]
}

// ---------- หัว ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub rate: u32,
    pub channels: usize,
    band: usize,
}

impl Config {
    fn new(index: usize, rate: u32, channels: usize) -> Option<Config> {
        const LOWEST: [u32; 12] = [92017, 75132, 55426, 46009, 37566, 27713, 23004, 18783, 13856, 11502, 9391, 0];
        let rate = if index == 15 { rate } else { *RATES.get(index)? };
        let band = if index < 12 { index } else { LOWEST.iter().position(|&l| rate >= l)? };
        ((1..=8).contains(&channels) && (7000..=96000).contains(&rate)).then_some(Config { rate, channels, band })
    }

    // AudioSpecificConfig จากกล่อง esds ของ MP4
    pub fn read(data: &[u8]) -> Option<Config> {
        let mut b = Bits { data, at: 0 };
        let kind = |b: &mut Bits| match b.get(5) {
            31 => 32 + b.get(6),
            k => k,
        };
        let rate = |b: &mut Bits| match b.get(4) as usize {
            15 => (15, b.get(24)),
            i => (i, 0),
        };
        let mut object = kind(&mut b);
        let (index, hz) = rate(&mut b);
        let channels = b.get(4);
        if object == 5 || object == 29 {
            rate(&mut b); // ความถี่หลังเติมย่านสูง (SBR) ซึ่งเรายังไม่ทำ
            object = kind(&mut b);
        }
        // 2 = LC (1, 4 = Main, LTP: ใช้ได้เมื่อไม่มีเครื่องมือพิเศษของมัน ซึ่ง decode จะรู้เอง)
        if !matches!(object, 1 | 2 | 4) || b.get(1) == 1 || b.over() {
            return None; // เฟรม 960 จุด (วิทยุดิจิทัล) ไม่รองรับ
        }
        Config::new(index, hz, match channels { 7 => 8, 0 => 2, c => c as usize })
    }
}

// หัวของเฟรมแบบ ADTS (ไฟล์ .aac): (config, ขนาดหัว, ขนาดทั้งเฟรม)
pub fn adts(b: &[u8]) -> Option<(Config, usize, usize)> {
    if b.len() < 7 || b[0] != 0xFF || b[1] & 0xF6 != 0xF0 {
        return None;
    }
    let channels = ((b[2] & 1) << 2 | b[3] >> 6) as usize;
    let size = (b[3] as usize & 3) << 11 | (b[4] as usize) << 3 | b[5] as usize >> 5;
    let head = if b[1] & 1 == 0 { 9 } else { 7 };
    let config = Config::new((b[2] >> 2 & 15) as usize, 0, match channels { 7 => 8, 0 => 2, c => c })?;
    (size > head && b[6] & 3 == 0).then_some((config, head, size))
}

// ---------- หนึ่งช่องเสียง ----------

const ZERO: u8 = 0;
const NOISE: u8 = 13;
const OUT_OF_PHASE: u8 = 14; // intensity กลับขั้ว
const IN_PHASE: u8 = 15;

#[derive(Clone, Copy, Default)]
struct Info {
    sequence: u32, // 0 ยาว 1 ยาวก่อนสั้น 2 สั้นแปดช่วง 3 ยาวหลังสั้น
    shape: usize,
    max_band: usize,
    groups: usize,
    group: [u8; 8], // กลุ่มละกี่ช่วง
}

#[derive(Clone, Copy, Default)]
struct Filter {
    window: u8,
    from: u16, // ช่องความถี่
    to: u16,
    order: u8,
    down: bool,
    k: [f32; 20],
}

struct Channel {
    info: Info,
    book: [[u8; 64]; 8],
    factor: [[i16; 64]; 8],
    filters: Vec<Filter>,
    x: Box<[f32; 1024]>,
}

#[derive(Clone)]
struct Tail {
    overlap: Box<[f32; 1024]>,
    shape: usize,
}

pub struct Decoder {
    config: Config,
    books: Vec<Book>,
    factors: Book,
    power: Vec<f32>, // n^(4/3)
    long: Mdct,
    short: Mdct,
    long_window: [Vec<f32>; 2],
    short_window: [Vec<f32>; 2],
    tails: Vec<Tail>,
    seed: u32,
}

impl Decoder {
    pub fn new(config: Config) -> Decoder {
        let cube = |n: usize| {
            // n^(4/3) = n * รากที่สามของ n (Newton)
            let n = n as f64;
            let mut y = if n > 512.0 { 14.0 } else { 4.0 };
            for _ in 0..40 {
                y = (2.0 * y + n / (y * y)) / 3.0;
            }
            (n * y) as f32
        };
        Decoder {
            config,
            books: BOOKS.iter().map(|b| Book::new(b.iter().map(|&(l, c)| (l, c as u32)))).collect(),
            factors: Book::new(FACTORS.iter().copied()),
            power: (0..8206).map(cube).collect(),
            long: Mdct::new(2048),
            short: Mdct::new(256),
            long_window: windows(1024, 4.0),
            short_window: windows(128, 6.0),
            tails: vec![Tail { overlap: Box::new([0.0; 1024]), shape: 0 }; 8],
            seed: 1,
        }
    }

    pub fn reset(&mut self) {
        for t in &mut self.tails {
            t.overlap.fill(0.0);
            t.shape = 0;
        }
    }

    // หนึ่งเฟรม → ต่อท้าย out 1024 เฟรม สเตอริโอ 16 บิตเสมอ (false = เฟรมเสีย ใส่ความเงียบให้)
    pub fn frame(&mut self, data: &[u8], out: &mut Vec<i16>) -> bool {
        let mut waves: Vec<[f32; 1024]> = Vec::new();
        let good = self.elements(data, &mut waves).is_some();
        let base = out.len();
        out.resize(base + 2048, 0);
        if !good || waves.is_empty() {
            return false;
        }
        // ผสมทุกช่องลงสองข้าง ตามลำดับช่องของแต่ละแบบ
        const C: (f32, f32) = (0.7071, 0.7071);
        const L: (f32, f32) = (1.0, 0.0);
        const R: (f32, f32) = (0.0, 1.0);
        const LS: (f32, f32) = (0.7071, 0.0);
        const RS: (f32, f32) = (0.0, 0.7071);
        const BASS: (f32, f32) = (0.5, 0.5);
        let map: &[(f32, f32)] = match waves.len() {
            1 => &[(1.0, 1.0)],
            2 => &[L, R],
            3 => &[C, L, R],
            4 => &[C, L, R, (0.5, 0.5)],
            5 => &[C, L, R, LS, RS],
            6 => &[C, L, R, LS, RS, BASS],
            _ => &[C, L, R, LS, RS, LS, RS, BASS],
        };
        let louder = |v: f32| (if v >= 0.0 { v + 0.5 } else { v - 0.5 }).clamp(-32768.0, 32767.0) as i16;
        for (i, pair) in out[base..].chunks_exact_mut(2).enumerate() {
            let (mut l, mut r) = (0.0, 0.0);
            for (w, m) in waves.iter().zip(map) {
                l += w[i] * m.0;
                r += w[i] * m.1;
            }
            (pair[0], pair[1]) = (louder(l), louder(r));
        }
        true
    }

    fn elements(&mut self, data: &[u8], waves: &mut Vec<[f32; 1024]>) -> Option<()> {
        let mut b = Bits { data, at: 0 };
        loop {
            if b.over() || waves.len() > 8 {
                return None;
            }
            match b.get(3) {
                0 | 3 => {
                    b.get(4);
                    let mut c = Channel::new();
                    self.channel(&mut b, &mut c, None)?;
                    self.noise(&mut c, None);
                    self.finish(c, waves);
                }
                1 => {
                    b.get(4);
                    let (mut l, mut r) = (Channel::new(), Channel::new());
                    let mut same = [[false; 64]; 8];
                    let mut mask = 0;
                    let common = b.flag();
                    if common {
                        l.info = self.info(&mut b)?;
                        r.info = l.info;
                        mask = b.get(2);
                        if mask == 3 {
                            return None;
                        }
                        for row in &mut same[..l.info.groups] {
                            for s in &mut row[..l.info.max_band] {
                                *s = if mask == 1 { b.flag() } else { mask == 2 };
                            }
                        }
                    }
                    let info = common.then_some(l.info);
                    self.channel(&mut b, &mut l, info)?;
                    self.channel(&mut b, &mut r, info)?;
                    self.noise(&mut l, None);
                    // PNS สองข้างที่สัมพันธ์กัน = เสียงสุ่มชุดเดียวกัน
                    self.noise(&mut r, if common { Some((&l, &same)) } else { None });
                    if common {
                        self.stereo(&mut l, &mut r, &same, mask);
                    }
                    self.finish(l, waves);
                    self.finish(r, waves);
                }
                2 => return None, // coupling channel: แทบไม่มีใครใช้
                4 => {
                    b.get(4);
                    let align = b.flag();
                    let mut n = b.get(8);
                    if n == 255 {
                        n += b.get(8);
                    }
                    if align {
                        b.at = b.at.next_multiple_of(8);
                    }
                    b.at += n as usize * 8;
                }
                5 => skip_program_config(&mut b),
                6 => {
                    let mut n = b.get(4);
                    if n == 15 {
                        n = n + b.get(8) - 1;
                    }
                    b.at += n as usize * 8; // ในนี้มี SBR ของ HE-AAC
                }
                _ => return Some(()),
            }
        }
    }

    fn info(&self, b: &mut Bits) -> Option<Info> {
        b.get(1);
        let mut i = Info { sequence: b.get(2), shape: b.get(1) as usize, groups: 1, group: [1; 8], ..Info::default() };
        let bands = &BANDS[self.config.band];
        if i.sequence == 2 {
            i.max_band = b.get(4) as usize;
            let joins = b.get(7);
            for w in 0..7 {
                if joins >> (6 - w) & 1 == 1 {
                    i.group[i.groups - 1] += 1;
                } else {
                    i.groups += 1;
                }
            }
            (i.max_band < bands.1.len()).then_some(i)
        } else {
            i.max_band = b.get(6) as usize;
            // บิตต่อไป = ใช้การเดาจากเฟรมก่อน (AAC Main) ซึ่ง LC ไม่มี
            (!b.flag() && i.max_band < bands.0.len()).then_some(i)
        }
    }

    fn channel(&mut self, b: &mut Bits, c: &mut Channel, info: Option<Info>) -> Option<()> {
        let gain = b.get(8) as i32;
        c.info = match info {
            Some(i) => i,
            None => self.info(b)?,
        };
        let i = c.info;
        let short = i.sequence == 2;
        let (long_bands, short_bands) = BANDS[self.config.band];
        let bands = if short { short_bands } else { long_bands };
        // ย่านไหนใช้ตาราง Huffman ชุดไหน
        let width = if short { 3 } else { 5 };
        for g in 0..i.groups {
            let mut k = 0;
            while k < i.max_band {
                let book = b.get(4) as u8;
                let mut n = 0;
                loop {
                    let v = b.get(width) as usize;
                    n += v;
                    if v != (1 << width) - 1 {
                        break;
                    }
                    if b.over() {
                        return None;
                    }
                }
                if book == 12 || n == 0 || k + n > i.max_band {
                    return None;
                }
                c.book[g][k..k + n].fill(book);
                k += n;
            }
        }
        let (mut level, mut noise, mut side, mut first) = (gain, gain - 90, 0, true);
        for g in 0..i.groups {
            for k in 0..i.max_band {
                let book = c.book[g][k];
                let step = |b: &mut Bits| self.factors.read(b) as i32 - 60;
                c.factor[g][k] = match book {
                    ZERO => 0,
                    NOISE => {
                        noise += if core::mem::take(&mut first) { b.get(9) as i32 - 256 } else { step(b) };
                        noise
                    }
                    OUT_OF_PHASE | IN_PHASE => {
                        side += step(b);
                        side
                    }
                    _ => {
                        level += step(b);
                        if !(0..=255).contains(&level) {
                            return None;
                        }
                        level
                    }
                }
                .clamp(-1000, 1000) as i16;
            }
        }
        // pulse: บางช่องที่แรงผิดปกติเก็บแยก จะได้ใช้ตารางเล็ก
        let mut pulses = [(0usize, 0i32); 4];
        let mut pulse_count = 0;
        if b.flag() {
            if short {
                return None;
            }
            pulse_count = b.get(2) as usize + 1;
            let mut at = *bands.get(b.get(6) as usize)? as usize;
            for p in &mut pulses[..pulse_count] {
                at += b.get(5) as usize;
                *p = (at, b.get(4) as i32);
            }
            if at >= 1024 {
                return None;
            }
        }
        if b.flag() {
            self.read_filters(b, c, bands);
        }
        if b.flag() {
            return None; // gain control (โปรไฟล์ SSR)
        }
        // ตัวเลขของแต่ละช่องความถี่
        let mut base = 0;
        let mut q = [0i32; 1024];
        for g in 0..i.groups {
            let windows = i.group[g] as usize;
            for k in 0..i.max_band {
                let (from, to) = (bands[k] as usize, bands[k + 1] as usize);
                let book = c.book[g][k];
                if book == ZERO || book >= NOISE {
                    continue;
                }
                for w in 0..windows {
                    self.numbers(b, book as usize, &mut q[base + w * 128 + from..base + w * 128 + to]);
                }
                if b.over() {
                    return None;
                }
            }
            base += windows * 128;
        }
        for &(at, more) in &pulses[..pulse_count] {
            q[at] += if q[at] > 0 { more } else { -more };
        }
        let mut base = 0;
        for g in 0..i.groups {
            let windows = i.group[g] as usize;
            for k in 0..i.max_band {
                if c.book[g][k] == ZERO || c.book[g][k] >= NOISE {
                    continue;
                }
                let scale = quarter_power(c.factor[g][k] as i32 - 100);
                for w in 0..windows {
                    for n in base + w * 128 + bands[k] as usize..base + w * 128 + bands[k + 1] as usize {
                        let v = self.power[(q[n].unsigned_abs() as usize).min(8205)] * scale;
                        c.x[n] = if q[n] < 0 { -v } else { v };
                    }
                }
            }
            base += windows * 128;
        }
        // pulse ในย่านที่ว่างอยู่ไม่มีผล (ตามมาตรฐานไม่ควรเกิด)
        Some(())
    }

    fn numbers(&self, b: &mut Bits, book: usize, out: &mut [i32]) {
        let table = &self.books[book - 1];
        let sign = |b: &mut Bits, v: usize| if v != 0 && b.flag() { -(v as i32) } else { v as i32 };
        if book <= 4 {
            for q in out.chunks_exact_mut(4) {
                let v = table.read(b);
                let digits = [v / 27, v / 9 % 3, v / 3 % 3, v % 3];
                for (o, d) in q.iter_mut().zip(digits) {
                    *o = if book <= 2 { d as i32 - 1 } else { sign(b, d) };
                }
            }
            return;
        }
        let base = [9, 9, 8, 8, 13, 13, 17][book - 5];
        for q in out.chunks_exact_mut(2) {
            let v = table.read(b);
            let (x, y) = (v / base, v % base);
            if book <= 6 {
                (q[0], q[1]) = (x as i32 - 4, y as i32 - 4);
                continue;
            }
            q[0] = sign(b, x);
            q[1] = sign(b, y);
            if book == 11 {
                for o in q {
                    if o.abs() == 16 {
                        let mut n = 4;
                        while n < 13 && b.flag() {
                            n += 1;
                        }
                        let big = (1 << n) + b.get(n) as i32;
                        *o = if *o < 0 { -big } else { big };
                    }
                }
            }
        }
    }

    fn read_filters(&self, b: &mut Bits, c: &mut Channel, bands: &[u16]) {
        const MOST_LONG: [usize; 12] = [31, 31, 34, 40, 42, 51, 46, 46, 42, 42, 42, 39];
        const MOST_SHORT: [usize; 12] = [9, 9, 10, 14, 14, 14, 14, 14, 14, 14, 14, 14];
        let short = c.info.sequence == 2;
        let most = if short { MOST_SHORT } else { MOST_LONG }[self.config.band].min(c.info.max_band);
        for window in 0..if short { 8 } else { 1 } {
            let count = b.get(if short { 1 } else { 2 });
            if count == 0 {
                continue;
            }
            let fine = b.get(1);
            let mut top = bands.len() - 1;
            for _ in 0..count {
                let length = b.get(if short { 4 } else { 6 }) as usize;
                let order = b.get(if short { 3 } else { 5 }) as usize;
                let bottom = top.saturating_sub(length);
                if order > 0 {
                    let mut f = Filter { window, from: bands[bottom.min(most)], to: bands[top.min(most)], order: order.min(20) as u8, down: b.flag(), ..Filter::default() };
                    let width = 3 + fine - b.get(1);
                    for i in 0..order {
                        let v = b.get(width) as i32;
                        let v = if v >> (width - 1) == 1 { v - (1 << width) } else { v };
                        let steps = (1 << (2 + fine)) as f64 + if v >= 0 { -0.5 } else { 0.5 };
                        if i < 20 {
                            f.k[i] = sin(v as f64 * PI / 2.0 / steps) as f32;
                        }
                    }
                    c.filters.push(f);
                }
                top = bottom;
            }
        }
    }

    // PNS: ย่านที่เป็นแค่เสียงซ่า เก็บแค่ความแรง ที่เหลือสุ่ม
    fn noise(&mut self, c: &mut Channel, twin: Option<(&Channel, &[[bool; 64]; 8])>) {
        let bands = if c.info.sequence == 2 { BANDS[self.config.band].1 } else { BANDS[self.config.band].0 };
        let mut base = 0;
        for g in 0..c.info.groups {
            for k in 0..c.info.max_band {
                if c.book[g][k] != NOISE {
                    continue;
                }
                let level = quarter_power(c.factor[g][k] as i32);
                for w in 0..c.info.group[g] as usize {
                    let range = base + w * 128 + bands[k] as usize..base + w * 128 + bands[k + 1] as usize;
                    let twin = twin.filter(|(l, same)| same[g][k] && l.book[g][k] == NOISE);
                    if let Some((l, _)) = twin {
                        let ratio = level / quarter_power(l.factor[g][k] as i32);
                        for n in range {
                            c.x[n] = l.x[n] * ratio;
                        }
                        continue;
                    }
                    let mut energy = 0.0;
                    for v in &mut c.x[range.clone()] {
                        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        *v = (self.seed as i32 >> 16) as f32;
                        energy += *v * *v;
                    }
                    let scale = level / sqrt(energy.max(1.0) as f64) as f32;
                    c.x[range].iter_mut().for_each(|v| *v *= scale);
                }
            }
            base += c.info.group[g] as usize * 128;
        }
    }

    fn stereo(&self, l: &mut Channel, r: &mut Channel, same: &[[bool; 64]; 8], mask: u32) {
        let bands = if l.info.sequence == 2 { BANDS[self.config.band].1 } else { BANDS[self.config.band].0 };
        let mut base = 0;
        for g in 0..l.info.groups {
            for k in 0..l.info.max_band {
                let book = r.book[g][k];
                let side = if book >= OUT_OF_PHASE {
                    let turned = (book == OUT_OF_PHASE) != (mask == 1 && same[g][k]);
                    Some(quarter_power(-(r.factor[g][k] as i32)) * if turned { -1.0 } else { 1.0 })
                } else {
                    None
                };
                if side.is_none() && (!same[g][k] || book == NOISE || l.book[g][k] == NOISE) {
                    continue;
                }
                for w in 0..l.info.group[g] as usize {
                    for n in base + w * 128 + bands[k] as usize..base + w * 128 + bands[k + 1] as usize {
                        match side {
                            Some(s) => r.x[n] = l.x[n] * s,
                            None => (l.x[n], r.x[n]) = (l.x[n] + r.x[n], l.x[n] - r.x[n]),
                        }
                    }
                }
            }
            base += l.info.group[g] as usize * 128;
        }
    }

    // TNS → MDCT กลับ → คูณหน้าต่าง → บวกทับกับหางของเฟรมก่อน
    fn finish(&mut self, mut c: Channel, waves: &mut Vec<[f32; 1024]>) {
        for f in &c.filters {
            let order = f.order as usize;
            let mut a = [0f32; 21];
            for m in 1..=order {
                let k = f.k[m - 1];
                let old = a;
                for i in 1..m {
                    a[i] = old[i] + k * old[m - i];
                }
                a[m] = k;
            }
            let base = f.window as usize * 128;
            let (from, to) = (base + f.from as usize, base + f.to as usize);
            for done in 0..to.saturating_sub(from) {
                let n = if f.down { to - 1 - done } else { from + done };
                let mut v = c.x[n];
                for i in 1..=order.min(done) {
                    v -= a[i] * c.x[if f.down { n + i } else { n - i }];
                }
                c.x[n] = v;
            }
        }
        let Some(tail) = self.tails.get_mut(waves.len()) else { return };
        let (shape, before) = (c.info.shape, tail.shape);
        let mut wave = [0f32; 1024];
        let mut y = [0f32; 2048];
        if c.info.sequence == 2 {
            let mut one = [0f32; 256];
            for w in 0..8 {
                self.short.run(&c.x[w * 128..w * 128 + 128], &mut one);
                let left = &self.short_window[if w == 0 { before } else { shape }];
                let right = &self.short_window[shape];
                let at = 448 + w * 128;
                for i in 0..128 {
                    y[at + i] += one[i] * left[i];
                    y[at + 128 + i] += one[128 + i] * right[127 - i];
                }
            }
        } else {
            self.long.run(&c.x[..], &mut y);
            if c.info.sequence == 3 {
                y[..448].fill(0.0);
                let w = &self.short_window[before];
                (0..128).for_each(|i| y[448 + i] *= w[i]);
            } else {
                let w = &self.long_window[before];
                (0..1024).for_each(|i| y[i] *= w[i]);
            }
            if c.info.sequence == 1 {
                let w = &self.short_window[shape];
                (0..128).for_each(|i| y[1472 + i] *= w[127 - i]);
                y[1600..].fill(0.0);
            } else {
                let w = &self.long_window[shape];
                (0..1024).for_each(|i| y[1024 + i] *= w[1023 - i]);
            }
        }
        for i in 0..1024 {
            wave[i] = y[i] + tail.overlap[i];
            tail.overlap[i] = y[1024 + i];
        }
        tail.shape = shape;
        waves.push(wave);
    }
}

impl Channel {
    fn new() -> Channel {
        Channel { info: Info::default(), book: [[0; 64]; 8], factor: [[0; 64]; 8], filters: Vec::new(), x: Box::new([0.0; 1024]) }
    }
}

fn skip_program_config(b: &mut Bits) {
    b.get(10);
    let counts = [b.get(4), b.get(4), b.get(4), b.get(2), b.get(3), b.get(4)];
    for more in [4, 4, 3] {
        if b.flag() {
            b.get(more);
        }
    }
    b.at += (counts[0] + counts[1] + counts[2] + counts[5]) as usize * 5 + (counts[3] + counts[4]) as usize * 4;
    b.at = b.at.next_multiple_of(8);
    let n = b.get(8) as usize;
    b.at += n * 8;
}
