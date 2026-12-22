// image.rs — ถอดรหัสรูปภาพ PNG, JPEG (baseline + progressive), BMP เป็นพิกเซล
//
// แนวคิด:
// - ไฟล์รูปบีบอัดข้อมูลไว้ ต้อง "ถอด" ออกมาเป็นตารางพิกเซลก่อนวาดได้ งานนี้กิน CPU จึงทำในงานเบื้องหลังเสมอ
//   (กฎของ OS เรา: desktop ห้ามสะดุด)
// - PNG = ข้อมูลพิกเซลบีบอัดด้วย DEFLATE (แบบเดียวกับ zip) + "ตัวกรอง" ต่อแถว (เก็บผลต่างจากพิกเซลข้าง ๆ)
//   DEFLATE ใช้รหัส Huffman (ตัวที่เจอบ่อยได้รหัสสั้น) + LZ77 (ข้อมูลซ้ำ = "ย้อนไป N ไบต์ ก๊อปมา M ไบต์")
// - JPEG = ตัดรูปเป็นบล็อก 8x8 แปลงเป็นความถี่ (DCT) ปัดค่าความถี่สูงทิ้ง (ตาคนไม่ค่อยเห็น) แล้วบีบด้วย Huffman
//   ตอนถอดต้องทำกลับ: Huffman → คูณตารางปัด → IDCT → แปลงสี YCbCr เป็น RGB
//   แบบ progressive ส่งรูปหยาบก่อนแล้วค่อยเติมรายละเอียดทีละรอบ (scan) จึงต้องเก็บค่าความถี่ทั้งรูปไว้ก่อน
// - พิกเซลเก็บเป็น u32 แบบ 0x00RRGGBB รูปโปร่งใสผสมกับพื้นขาวไว้เลย (หน้าเว็บพื้นขาว)

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>, // แถวต่อแถว 0x00RRGGBB
}

const MAX_PIXELS: usize = 4096 * 4096 / 4; // 4 ล้านพิกเซล (16 MB) ใหญ่กว่านี้ไม่รับ กัน heap หมด

type Result<T> = core::result::Result<T, &'static str>;

// ดูจากไบต์แรก ๆ ("magic number") ว่าเป็นไฟล์ชนิดไหน ไม่เชื่อนามสกุลไฟล์
pub fn decode(data: &[u8]) -> Result<Image> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(data)
    } else if data.starts_with(&[0xFF, 0xD8]) {
        Jpeg::decode(data)
    } else if data.starts_with(b"BM") {
        bmp(data)
    } else if data.starts_with(b"GIF8") {
        Err("GIF pictures are not supported yet")
    } else if data.starts_with(b"<svg") || data.starts_with(b"<?xml") {
        Err("SVG pictures are not supported")
    } else {
        Err("not a PNG, JPEG or BMP picture")
    }
}

// ขนาดรูปจากส่วนหัวอย่างเดียว ไม่ถอดทั้งรูป (เร็ว): โปรแกรม user ถามก่อนเพื่อจองที่ใส่พิกเซล
pub fn dimensions(data: &[u8]) -> Option<(usize, usize)> {
    let be16 = |i: usize| Some(u16::from_be_bytes([*data.get(i)?, *data.get(i + 1)?]) as usize);
    let be32 = |i: usize| Some(u32::from_be_bytes(data.get(i..i + 4)?.try_into().ok()?) as usize);
    let le32 = |i: usize| Some(i32::from_le_bytes(data.get(i..i + 4)?.try_into().ok()?));
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((be32(16)?, be32(20)?)); // ก้อน IHDR มาก่อนเสมอ
    }
    if data.starts_with(b"BM") {
        return Some((le32(18)?.unsigned_abs() as usize, le32(22)?.unsigned_abs() as usize));
    }
    if data.starts_with(&[0xFF, 0xD8]) {
        // เดินตาม marker ของ JPEG ไปจนเจอ SOF (C0-CF ยกเว้น C4 C8 CC) ที่บอกขนาด
        let mut i = 2;
        while i + 4 <= data.len() {
            if data[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = data[i + 1];
            if marker == 0xFF || marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
                i += if marker == 0xFF { 1 } else { 2 };
                continue;
            }
            if (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker) {
                return Some((be16(i + 7)?, be16(i + 5)?));
            }
            i += 2 + be16(i + 2)?;
        }
    }
    None
}

pub fn is_image_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".bmp"].iter().any(|e| lower.ends_with(e))
}

fn check_size(w: usize, h: usize) -> Result<()> {
    if w == 0 || h == 0 {
        return Err("picture has no pixels");
    }
    if w > 16384 || h > 16384 || w * h > MAX_PIXELS {
        return Err("picture is too big (more than 4 million pixels)");
    }
    Ok(())
}

// ย่อรูปให้ไม่เกิน max_w x max_h (คงสัดส่วน) แบบเฉลี่ยสีทุกพิกเซลที่รวมเป็นจุดเดียว (ภาพเนียนกว่าหยิบจุดเดียว)
pub fn shrink(image: Image, max_w: usize, max_h: usize) -> Image {
    if image.width <= max_w && image.height <= max_h {
        return image;
    }
    // คิดเป็นเศษส่วนด้วยจำนวนเต็ม: scale = min(max_w/w, max_h/h)
    let (w, h) = if image.width * max_h > image.height * max_w {
        (max_w, (image.height * max_w / image.width).max(1))
    } else {
        ((image.width * max_h / image.height).max(1), max_h)
    };
    let mut pixels = vec![0u32; w * h];
    for y in 0..h {
        let y0 = y * image.height / h;
        let y1 = ((y + 1) * image.height / h).max(y0 + 1);
        for x in 0..w {
            let x0 = x * image.width / w;
            let x1 = ((x + 1) * image.width / w).max(x0 + 1);
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for sy in y0..y1 {
                for &p in &image.pixels[sy * image.width + x0..sy * image.width + x1] {
                    r += p >> 16 & 0xFF;
                    g += p >> 8 & 0xFF;
                    b += p & 0xFF;
                    n += 1;
                }
            }
            pixels[y * w + x] = (r / n) << 16 | (g / n) << 8 | (b / n);
        }
    }
    Image { width: w, height: h, pixels }
}

// ผสมสีกับพื้นขาวตามความทึบ a (0 = ใส, 255 = ทึบ)
fn on_white(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let mix = |c: u8| -> u32 { (c as u32 * a as u32 + 255 * (255 - a as u32)) / 255 };
    mix(r) << 16 | mix(g) << 8 | mix(b)
}

// ======================= DEFLATE (zlib) =======================

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buffer: u32,
    count: u32,
}

impl<'a> Bits<'a> {
    // ดึง n บิต (บิตต่ำก่อน ตามแบบของ DEFLATE)
    fn take(&mut self, n: u32) -> Result<u32> {
        while self.count < n {
            let byte = *self.data.get(self.pos).ok_or("compressed data ends too early")?;
            self.pos += 1;
            self.buffer |= (byte as u32) << self.count;
            self.count += 8;
        }
        let value = self.buffer & ((1u64 << n) - 1) as u32;
        self.buffer = if n == 32 { 0 } else { self.buffer >> n };
        self.count -= n;
        Ok(value)
    }
}

// ตาราง Huffman แบบ "canonical": รู้แค่ความยาวรหัสของแต่ละสัญลักษณ์ก็สร้างรหัสได้ครบ
struct Huffman {
    count: [u16; 16],   // มีรหัสยาว n บิตกี่ตัว
    symbol: Vec<u16>,   // สัญลักษณ์เรียงตามรหัส
}

impl Huffman {
    fn new(lengths: &[u8]) -> Huffman {
        let mut count = [0u16; 16];
        for &l in lengths {
            count[l as usize] += 1;
        }
        count[0] = 0;
        let mut offsets = [0u16; 16];
        for l in 1..15 {
            offsets[l + 1] = offsets[l] + count[l];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbol[offsets[l as usize] as usize] = s as u16;
                offsets[l as usize] += 1;
            }
        }
        Huffman { count, symbol }
    }

    // อ่านทีละบิตจนได้รหัสที่ตรง (แบบเดียวกับ puff.c ของ zlib)
    fn decode(&self, bits: &mut Bits) -> Result<u16> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= bits.take(1)? as i32;
            let count = self.count[len] as i32;
            if code - count < first {
                return self.symbol.get((index + code - first) as usize).copied().ok_or("bad Huffman code");
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("bad Huffman code")
    }
}

const LENGTH_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LENGTH_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

// zlib = หัว 2 ไบต์ + DEFLATE + checksum (ไม่ตรวจ checksum) limit = ขนาดผลลัพธ์สูงสุดที่ยอม
pub fn inflate_zlib(data: &[u8], limit: usize) -> Result<Vec<u8>> {
    if data.len() < 2 || data[0] & 0x0F != 8 {
        return Err("not zlib data");
    }
    let mut bits = Bits { data, pos: 2, buffer: 0, count: 0 };
    let mut out: Vec<u8> = Vec::new();
    loop {
        let last = bits.take(1)?;
        match bits.take(2)? {
            0 => {
                // บล็อกที่ไม่บีบอัด: ข้ามไปขอบไบต์ แล้วก๊อปตรง ๆ
                bits.buffer = 0;
                bits.count = 0;
                let p = bits.pos;
                if p + 4 > data.len() {
                    return Err("compressed data ends too early");
                }
                let len = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
                let block = data.get(p + 4..p + 4 + len).ok_or("compressed data ends too early")?;
                out.extend_from_slice(block);
                bits.pos = p + 4 + len;
            }
            1 => {
                // ตาราง Huffman ตายตัวตามมาตรฐาน
                let mut lengths = [0u8; 288];
                lengths[..144].fill(8);
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                lengths[280..].fill(8);
                let literal = Huffman::new(&lengths);
                let distance = Huffman::new(&[5u8; 30]);
                inflate_block(&mut bits, &mut out, &literal, &distance, limit)?;
            }
            2 => {
                // ตารางอยู่ในไฟล์ (บีบตารางด้วย Huffman อีกชั้น)
                let nlen = bits.take(5)? as usize + 257;
                let ndist = bits.take(5)? as usize + 1;
                let ncode = bits.take(4)? as usize + 4;
                const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                let mut code_lengths = [0u8; 19];
                for &i in ORDER.iter().take(ncode) {
                    code_lengths[i] = bits.take(3)? as u8;
                }
                let code = Huffman::new(&code_lengths);
                let mut lengths = vec![0u8; nlen + ndist];
                let mut i = 0;
                while i < nlen + ndist {
                    let sym = code.decode(&mut bits)?;
                    let (value, repeat) = match sym {
                        0..=15 => (sym as u8, 1),
                        16 => (*lengths.get(i.wrapping_sub(1)).ok_or("bad table")?, 3 + bits.take(2)? as usize),
                        17 => (0, 3 + bits.take(3)? as usize),
                        _ => (0, 11 + bits.take(7)? as usize),
                    };
                    if i + repeat > lengths.len() {
                        return Err("bad table");
                    }
                    lengths[i..i + repeat].fill(value);
                    i += repeat;
                }
                let literal = Huffman::new(&lengths[..nlen]);
                let distance = Huffman::new(&lengths[nlen..]);
                inflate_block(&mut bits, &mut out, &literal, &distance, limit)?;
            }
            _ => return Err("bad block type"),
        }
        if out.len() > limit {
            return Err("picture data is bigger than expected");
        }
        if last == 1 {
            return Ok(out);
        }
    }
}

fn inflate_block(bits: &mut Bits, out: &mut Vec<u8>, literal: &Huffman, distance: &Huffman, limit: usize) -> Result<()> {
    loop {
        let sym = literal.decode(bits)? as usize;
        if sym < 256 {
            out.push(sym as u8);
        } else if sym == 256 {
            return Ok(());
        } else {
            // "ย้อนไป dist ไบต์ ก๊อปมา len ไบต์" (ก๊อปทับตัวเองได้ เช่น ย้อน 1 ก๊อป 10 = ซ้ำตัวเดียว 10 ครั้ง)
            let i = sym - 257;
            if i >= 29 {
                return Err("bad length code");
            }
            let len = LENGTH_BASE[i] as usize + bits.take(LENGTH_EXTRA[i] as u32)? as usize;
            let d = distance.decode(bits)? as usize;
            if d >= 30 {
                return Err("bad distance code");
            }
            let dist = DIST_BASE[d] as usize + bits.take(DIST_EXTRA[d] as u32)? as usize;
            if dist > out.len() {
                return Err("bad distance");
            }
            let start = out.len() - dist;
            for k in 0..len {
                let b = out[start + k];
                out.push(b);
            }
            if out.len() > limit {
                return Err("picture data is bigger than expected");
            }
        }
    }
}

// ======================= PNG =======================

fn png(data: &[u8]) -> Result<Image> {
    let mut pos = 8;
    let (mut width, mut height, mut depth, mut color, mut interlace) = (0usize, 0usize, 0u8, 0u8, 0u8);
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut alpha: Vec<u8> = Vec::new(); // tRNS ของภาพแบบ palette
    let mut key: Option<[u16; 3]> = None; // tRNS ของภาพเทา/RGB: สีนี้ = ใส
    let mut compressed: Vec<u8> = Vec::new();
    while pos + 8 <= data.len() {
        let len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let kind = &data[pos + 4..pos + 8];
        let body = data.get(pos + 8..pos + 8 + len).ok_or("PNG file is cut short")?;
        match kind {
            b"IHDR" if len >= 13 => {
                width = u32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize;
                height = u32::from_be_bytes([body[4], body[5], body[6], body[7]]) as usize;
                depth = body[8];
                color = body[9];
                interlace = body[12];
                check_size(width, height)?;
            }
            b"PLTE" => palette = body.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
            b"tRNS" => match color {
                3 => alpha = body.to_vec(),
                0 if len >= 2 => key = Some([u16::from_be_bytes([body[0], body[1]]); 3]),
                2 if len >= 6 => {
                    key = Some([
                        u16::from_be_bytes([body[0], body[1]]),
                        u16::from_be_bytes([body[2], body[3]]),
                        u16::from_be_bytes([body[4], body[5]]),
                    ])
                }
                _ => {}
            },
            b"IDAT" => compressed.extend_from_slice(body),
            b"IEND" => break,
            _ => {} // chunk อื่น (ข้อความ, gamma ฯลฯ) ข้าม
        }
        pos += 12 + len;
    }
    if width == 0 {
        return Err("PNG has no header");
    }
    let channels = match color {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return Err("unknown PNG color type"),
    };
    if ![1, 2, 4, 8, 16].contains(&depth) {
        return Err("unknown PNG bit depth");
    }
    let bits_per_pixel = channels * depth as usize;
    let filter_step = (bits_per_pixel / 8).max(1); // ตัวกรองเทียบกับพิกเซลทางซ้ายที่ห่างกี่ไบต์
    let row_bytes = |w: usize| (w * bits_per_pixel + 7) / 8;

    // Adam7 (interlace): รูปถูกแบ่งเป็น 7 รอบ แต่ละรอบเก็บจุดห่าง ๆ (x0, y0, dx, dy)
    let passes: &[(usize, usize, usize, usize)] = if interlace == 1 {
        &[(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]
    } else {
        &[(0, 0, 1, 1)]
    };
    let mut expected = 0;
    for &(x0, y0, dx, dy) in passes {
        let (pw, ph) = ((width + dx - 1 - x0) / dx, (height + dy - 1 - y0) / dy);
        if width > x0 && height > y0 {
            expected += ph * (1 + row_bytes(pw));
        }
    }
    let raw = inflate_zlib(&compressed, expected + 1024)?;
    drop(compressed);

    let max = ((1u32 << depth) - 1) as u32;
    let mut pixels = vec![0u32; width * height];
    let mut at = 0;
    for &(x0, y0, dx, dy) in passes {
        if width <= x0 || height <= y0 {
            continue;
        }
        let (pw, ph) = ((width + dx - 1 - x0) / dx, (height + dy - 1 - y0) / dy);
        let rb = row_bytes(pw);
        let mut previous = vec![0u8; rb];
        let mut row = vec![0u8; rb];
        for py in 0..ph {
            let filter = *raw.get(at).ok_or("PNG data is cut short")?;
            let line = raw.get(at + 1..at + 1 + rb).ok_or("PNG data is cut short")?;
            at += 1 + rb;
            // ถอดตัวกรอง: แต่ละไบต์ถูกเก็บเป็นผลต่างจาก ซ้าย (a), บน (b), ซ้ายบน (c)
            for i in 0..rb {
                let a = if i >= filter_step { row[i - filter_step] } else { 0 };
                let b = previous[i];
                let c = if i >= filter_step { previous[i - filter_step] } else { 0 };
                let x = line[i];
                row[i] = match filter {
                    0 => x,
                    1 => x.wrapping_add(a),
                    2 => x.wrapping_add(b),
                    3 => x.wrapping_add(((a as u16 + b as u16) / 2) as u8),
                    4 => x.wrapping_add(paeth(a, b, c)),
                    _ => return Err("bad PNG filter"),
                };
            }
            // อ่านค่าสีตัวที่ n ในแถว (ความลึก 1/2/4 บิตอัดหลายจุดในไบต์เดียว, 16 บิตเก็บเป็นคู่ไบต์)
            let sample = |n: usize| -> u32 {
                match depth {
                    8 => row[n] as u32,
                    16 => u16::from_be_bytes([row[2 * n], row[2 * n + 1]]) as u32,
                    d => {
                        let bit = n * d as usize;
                        (row[bit / 8] >> (8 - d as usize - bit % 8)) as u32 & max
                    }
                }
            };
            let to8 = |v: u32| -> u8 { (v * 255 / max) as u8 };
            let y = y0 + py * dy;
            for px in 0..pw {
                let x = x0 + px * dx;
                let s = px * channels;
                let value = match color {
                    0 => {
                        let v = sample(s);
                        let a = if key.map_or(false, |k| k[0] as u32 == v) { 0 } else { 255 };
                        let g = to8(v);
                        on_white(g, g, g, a)
                    }
                    2 => {
                        let (r, g, b) = (sample(s), sample(s + 1), sample(s + 2));
                        let a = if key.map_or(false, |k| k[0] as u32 == r && k[1] as u32 == g && k[2] as u32 == b) { 0 } else { 255 };
                        on_white(to8(r), to8(g), to8(b), a)
                    }
                    3 => {
                        let i = sample(s) as usize;
                        let [r, g, b] = palette.get(i).copied().unwrap_or([0, 0, 0]);
                        on_white(r, g, b, alpha.get(i).copied().unwrap_or(255))
                    }
                    4 => {
                        let g = to8(sample(s));
                        on_white(g, g, g, to8(sample(s + 1)))
                    }
                    _ => on_white(to8(sample(s)), to8(sample(s + 1)), to8(sample(s + 2)), to8(sample(s + 3))),
                };
                pixels[y * width + x] = value;
            }
            core::mem::swap(&mut previous, &mut row);
        }
    }
    Ok(Image { width, height, pixels })
}

// ตัวทำนายของ Paeth: เลือกเพื่อนบ้าน (ซ้าย บน ซ้ายบน) ที่ใกล้ค่า a + b - c ที่สุด
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i16 + b as i16 - c as i16;
    let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

// ======================= BMP =======================

fn bmp(data: &[u8]) -> Result<Image> {
    let u32_at = |i: usize| -> Result<u32> { data.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or("BMP is cut short") };
    let offset = u32_at(10)? as usize;
    let width = u32_at(18)? as i32;
    let height = u32_at(22)? as i32;
    let bpp = data.get(28).copied().unwrap_or(0);
    let compression = u32_at(30)?;
    if !(bpp == 24 || bpp == 32) || !(compression == 0 || compression == 3 && bpp == 32) {
        return Err("only 24 and 32 bit BMP pictures are supported");
    }
    let (w, h) = (width.unsigned_abs() as usize, height.unsigned_abs() as usize);
    check_size(w, h)?;
    let step = bpp as usize / 8;
    let stride = (w * step + 3) & !3; // แต่ละแถวปัดให้หาร 4 ลงตัว
    let mut pixels = vec![0u32; w * h];
    for y in 0..h {
        let src_row = if height > 0 { h - 1 - y } else { y }; // ความสูงเป็นบวก = เก็บแถวล่างสุดก่อน
        let row = data.get(offset + src_row * stride..offset + src_row * stride + w * step).ok_or("BMP is cut short")?;
        for x in 0..w {
            let p = &row[x * step..];
            pixels[y * w + x] = (p[2] as u32) << 16 | (p[1] as u32) << 8 | p[0] as u32;
        }
    }
    Ok(Image { width: w, height: h, pixels })
}

// ======================= JPEG =======================

// ลำดับซิกแซก: ค่าตัวที่ k ในไฟล์ อยู่ช่องไหนของบล็อก 8x8 (ไล่จากความถี่ต่ำไปสูง)
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36,
    29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

// COS[x * 8 + u] = C(u) * cos((2x + 1) u π / 16) / 2  (core ไม่มี cos ให้ จึงคำนวณไว้ล่วงหน้าด้วย Python)
const COS: [f32; 64] = [
    0.353553391, 0.490392640, 0.461939766, 0.415734806, 0.353553391, 0.277785117, 0.191341716, 0.097545161, 0.353553391, 0.415734806, 0.191341716,
    -0.097545161, -0.353553391, -0.490392640, -0.461939766, -0.277785117, 0.353553391, 0.277785117, -0.191341716, -0.490392640, -0.353553391,
    0.097545161, 0.461939766, 0.415734806, 0.353553391, 0.097545161, -0.461939766, -0.277785117, 0.353553391, 0.415734806, -0.191341716,
    -0.490392640, 0.353553391, -0.097545161, -0.461939766, 0.277785117, 0.353553391, -0.415734806, -0.191341716, 0.490392640, 0.353553391,
    -0.277785117, -0.191341716, 0.490392640, -0.353553391, -0.097545161, 0.461939766, -0.415734806, 0.353553391, -0.415734806, 0.191341716,
    0.097545161, -0.353553391, 0.490392640, -0.461939766, 0.277785117, 0.353553391, -0.490392640, 0.461939766, -0.415734806, 0.353553391,
    -0.277785117, 0.191341716, -0.097545161,
];

#[derive(Clone)]
struct Table {
    max_code: [i32; 18], // รหัสยาว l บิตที่มากสุด (-1 = ไม่มี)
    min_code: [i32; 17],
    first: [usize; 17], // รหัสยาว l บิตตัวแรกอยู่ช่องไหนใน values
    values: Vec<u8>,
}

impl Table {
    fn new(counts: &[u8], values: &[u8]) -> Table {
        let mut t = Table { max_code: [-1; 18], min_code: [0; 17], first: [0; 17], values: values.to_vec() };
        let (mut code, mut k) = (0i32, 0usize);
        for l in 1..=16 {
            let n = counts[l - 1] as usize;
            t.first[l] = k;
            t.min_code[l] = code;
            code += n as i32;
            k += n;
            t.max_code[l] = if n > 0 { code - 1 } else { -1 };
            code <<= 1;
        }
        t.max_code[17] = i32::MAX;
        t
    }
}

struct Component {
    id: u8,
    h: usize, // ตัวคูณการสุ่ม (sampling): Y มัก 2x2, Cb Cr 1x1 = สีละเอียดครึ่งหนึ่ง (ตาคนไวต่อความสว่างมากกว่าสี)
    v: usize,
    quant: usize,
    blocks_w: usize, // จำนวนบล็อกที่เก็บ (ปัดขึ้นเต็ม MCU)
    blocks_h: usize,
    coefs: Vec<i16>, // ค่าความถี่ของทุกบล็อก เรียงตามซิกแซก (64 ค่าต่อบล็อก)
    dc_table: usize,
    ac_table: usize,
    pred: i32, // ค่า DC ก่อนหน้า (DC เก็บเป็นผลต่างจากบล็อกก่อน)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    buffer: u32,
    count: u32,
    hit_marker: bool,
}

impl<'a> Reader<'a> {
    // ข้อมูล JPEG อ่านบิตสูงก่อน และไบต์ 0xFF ในข้อมูลเขียนเป็น FF 00 (FF ตามด้วยอย่างอื่น = marker = จบข้อมูล)
    fn bit(&mut self) -> u32 {
        if self.count == 0 {
            let mut byte = 0;
            if !self.hit_marker && self.pos < self.data.len() {
                byte = self.data[self.pos];
                if byte == 0xFF {
                    let next = self.data.get(self.pos + 1).copied().unwrap_or(0xD9);
                    if next == 0 {
                        self.pos += 2;
                    } else {
                        self.hit_marker = true;
                        byte = 0;
                    }
                } else {
                    self.pos += 1;
                }
            }
            self.buffer = byte as u32;
            self.count = 8;
        }
        self.count -= 1;
        (self.buffer >> self.count) & 1
    }

    fn bits(&mut self, n: u32) -> i32 {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit() as i32;
        }
        v
    }

    // ค่าที่มี s บิต: บิตแรกเป็น 0 = ค่าลบ (เช่น s = 3: 000-011 = -7..-4, 100-111 = 4..7)
    fn signed(&mut self, s: u32) -> i32 {
        if s == 0 {
            return 0;
        }
        let v = self.bits(s);
        if v < 1 << (s - 1) { v - (1 << s) + 1 } else { v }
    }

    fn decode(&mut self, t: &Table) -> Result<u8> {
        let mut code = 0i32;
        for l in 1..=16 {
            code = (code << 1) | self.bit() as i32;
            if code <= t.max_code[l] {
                return t.values.get(t.first[l] + (code - t.min_code[l]) as usize).copied().ok_or("bad JPEG Huffman code");
            }
        }
        Err("bad JPEG Huffman code")
    }

    // marker RSTn (ทุก N บล็อก): ทิ้งบิตที่ค้าง แล้วข้าม marker ไป
    fn restart(&mut self) {
        self.count = 0;
        self.hit_marker = false;
        while self.pos + 1 < self.data.len() {
            if self.data[self.pos] == 0xFF && (0xD0..=0xD7).contains(&self.data[self.pos + 1]) {
                self.pos += 2;
                return;
            }
            self.pos += 1;
        }
    }
}

struct Jpeg {
    width: usize,
    height: usize,
    progressive: bool,
    components: Vec<Component>,
    quant: [[u16; 64]; 4],
    dc: [Option<Table>; 4],
    ac: [Option<Table>; 4],
    restart: usize,
    adobe_rgb: bool,
    mcu_w: usize,
    mcu_h: usize,
    max_h: usize,
    max_v: usize,
}

impl Jpeg {
    fn decode(data: &[u8]) -> Result<Image> {
        let mut j = Jpeg {
            width: 0,
            height: 0,
            progressive: false,
            components: Vec::new(),
            quant: [[1; 64]; 4],
            dc: [None, None, None, None],
            ac: [None, None, None, None],
            restart: 0,
            adobe_rgb: false,
            mcu_w: 0,
            mcu_h: 0,
            max_h: 1,
            max_v: 1,
        };
        let mut pos = 2;
        loop {
            // หา marker ถัดไป (FF xx) ข้าม FF ที่เติมไว้
            while pos < data.len() && data[pos] != 0xFF {
                pos += 1;
            }
            while pos < data.len() && data[pos] == 0xFF {
                pos += 1;
            }
            let Some(&marker) = data.get(pos) else { break };
            pos += 1;
            if marker == 0xD9 {
                break; // EOI = จบรูป
            }
            if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
                continue; // marker ที่ไม่มีความยาวตามหลัง
            }
            let len = u16::from_be_bytes([*data.get(pos).ok_or("JPEG is cut short")?, *data.get(pos + 1).ok_or("JPEG is cut short")?]) as usize;
            let body = data.get(pos + 2..pos + len).ok_or("JPEG is cut short")?;
            pos += len;
            match marker {
                0xDB => j.read_quant(body)?,
                0xC4 => j.read_huffman(body)?,
                0xC0 | 0xC1 | 0xC2 => {
                    j.progressive = marker == 0xC2;
                    j.read_frame(body)?;
                }
                0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return Err("this kind of JPEG (lossless/arithmetic) is not supported"),
                0xDD if body.len() >= 2 => j.restart = u16::from_be_bytes([body[0], body[1]]) as usize,
                0xEE if body.starts_with(b"Adobe") && body.len() >= 12 => j.adobe_rgb = body[11] == 0,
                0xDA => pos = j.read_scan(body, data, pos)?,
                _ => {} // APPn, COM ฯลฯ ข้าม
            }
        }
        if j.components.is_empty() {
            return Err("JPEG has no picture data");
        }
        Ok(j.finish())
    }

    fn read_quant(&mut self, mut body: &[u8]) -> Result<()> {
        while !body.is_empty() {
            let precision = body[0] >> 4;
            let id = (body[0] & 3) as usize;
            let size = if precision == 0 { 64 } else { 128 };
            let values = body.get(1..1 + size).ok_or("bad JPEG quantization table")?;
            for k in 0..64 {
                self.quant[id][k] = if precision == 0 { values[k] as u16 } else { u16::from_be_bytes([values[2 * k], values[2 * k + 1]]) };
            }
            body = &body[1 + size..];
        }
        Ok(())
    }

    fn read_huffman(&mut self, mut body: &[u8]) -> Result<()> {
        while body.len() >= 17 {
            let class = body[0] >> 4;
            let id = (body[0] & 3) as usize;
            let counts = &body[1..17];
            let total: usize = counts.iter().map(|&c| c as usize).sum();
            let values = body.get(17..17 + total).ok_or("bad JPEG Huffman table")?;
            let table = Some(Table::new(counts, values));
            if class == 0 {
                self.dc[id] = table;
            } else {
                self.ac[id] = table;
            }
            body = &body[17 + total..];
        }
        Ok(())
    }

    fn read_frame(&mut self, body: &[u8]) -> Result<()> {
        if body.len() < 6 || body[0] != 8 {
            return Err("only 8-bit JPEG is supported");
        }
        self.height = u16::from_be_bytes([body[1], body[2]]) as usize;
        self.width = u16::from_be_bytes([body[3], body[4]]) as usize;
        check_size(self.width, self.height)?;
        let n = body[5] as usize;
        if n != 1 && n != 3 {
            return Err("only grayscale and color (YCbCr) JPEG are supported");
        }
        for i in 0..n {
            let c = body.get(6 + i * 3..9 + i * 3).ok_or("bad JPEG frame")?;
            let (h, v) = ((c[1] >> 4) as usize, (c[1] & 15) as usize);
            if !(1..=4).contains(&h) || !(1..=4).contains(&v) {
                return Err("bad JPEG sampling");
            }
            self.components.push(Component { id: c[0], h, v, quant: (c[2] & 3) as usize, blocks_w: 0, blocks_h: 0, coefs: Vec::new(), dc_table: 0, ac_table: 0, pred: 0 });
        }
        self.max_h = self.components.iter().map(|c| c.h).max().unwrap_or(1);
        self.max_v = self.components.iter().map(|c| c.v).max().unwrap_or(1);
        self.mcu_w = (self.width + 8 * self.max_h - 1) / (8 * self.max_h);
        self.mcu_h = (self.height + 8 * self.max_v - 1) / (8 * self.max_v);
        for c in self.components.iter_mut() {
            c.blocks_w = self.mcu_w * c.h;
            c.blocks_h = self.mcu_h * c.v;
            c.coefs = vec![0; c.blocks_w * c.blocks_h * 64];
        }
        Ok(())
    }

    // อ่านหัวของ scan แล้วถอดข้อมูลที่ตามมา คืนตำแหน่งหลังข้อมูล
    fn read_scan(&mut self, body: &[u8], data: &[u8], pos: usize) -> Result<usize> {
        let n = *body.first().ok_or("bad JPEG scan")? as usize;
        let mut chosen = Vec::new();
        for i in 0..n {
            let s = body.get(1 + i * 2..3 + i * 2).ok_or("bad JPEG scan")?;
            let index = self.components.iter().position(|c| c.id == s[0]).ok_or("bad JPEG scan")?;
            self.components[index].dc_table = (s[1] >> 4) as usize & 3;
            self.components[index].ac_table = (s[1] & 15) as usize & 3;
            chosen.push(index);
        }
        let tail = body.get(1 + n * 2..4 + n * 2).ok_or("bad JPEG scan")?;
        let (ss, se, ah, al) = (tail[0] as usize, (tail[1] as usize).min(63), tail[2] >> 4, tail[2] & 15);
        for c in self.components.iter_mut() {
            c.pred = 0;
        }
        let mut r = Reader { data, pos, buffer: 0, count: 0, hit_marker: false };
        let mut eobrun = 0u32;
        let mut done = 0usize; // นับหน่วยที่ถอดแล้ว (ใช้กับ restart)
        let interval = self.restart; // ก๊อปค่าออกมาก่อน closure จะได้ไม่ยืม self ทั้งตัว
        let check_restart = |r: &mut Reader, comps: &mut [Component], eobrun: &mut u32, done: &mut usize| {
            if interval > 0 && *done > 0 && *done % interval == 0 {
                r.restart();
                *eobrun = 0;
                for c in comps.iter_mut() {
                    c.pred = 0;
                }
            }
            *done += 1;
        };
        if chosen.len() == 1 {
            // scan ส่วนเดียว: ไล่ทุกบล็อกของส่วนนั้นตามขนาดจริง (ไม่เต็ม MCU)
            let ci = chosen[0];
            let (bw, bh) = {
                let c = &self.components[ci];
                ((self.width * c.h / self.max_h + 7) / 8, (self.height * c.v / self.max_v + 7) / 8)
            };
            for by in 0..bh {
                for bx in 0..bw {
                    check_restart(&mut r, &mut self.components, &mut eobrun, &mut done);
                    let block = by * self.components[ci].blocks_w + bx;
                    self.block(&mut r, ci, block, ss, se, ah, al, &mut eobrun)?;
                }
            }
        } else {
            for my in 0..self.mcu_h {
                for mx in 0..self.mcu_w {
                    check_restart(&mut r, &mut self.components, &mut eobrun, &mut done);
                    for &ci in &chosen {
                        let (h, v, bw) = (self.components[ci].h, self.components[ci].v, self.components[ci].blocks_w);
                        for y in 0..v {
                            for x in 0..h {
                                let block = (my * v + y) * bw + mx * h + x;
                                self.block(&mut r, ci, block, ss, se, ah, al, &mut eobrun)?;
                            }
                        }
                    }
                }
            }
        }
        Ok(r.pos)
    }

    #[allow(clippy::too_many_arguments)]
    fn block(&mut self, r: &mut Reader, ci: usize, block: usize, ss: usize, se: usize, ah: u8, al: u8, eobrun: &mut u32) -> Result<()> {
        let (dc_id, ac_id) = (self.components[ci].dc_table, self.components[ci].ac_table);
        let progressive = self.progressive;
        let c = &mut self.components[ci];
        let Some(coefs) = c.coefs.get_mut(block * 64..block * 64 + 64) else { return Ok(()) };
        if !progressive || ss == 0 && ah == 0 {
            // DC (ค่าเฉลี่ยของบล็อก) เก็บเป็นผลต่างจากบล็อกก่อน
            if !progressive || ss == 0 {
                let t = self.dc[dc_id].as_ref().ok_or("JPEG uses a missing Huffman table")?;
                let s = r.decode(t)? as u32;
                c.pred += r.signed(s.min(16));
                coefs[0] = (c.pred << al) as i16;
            }
            if progressive {
                return Ok(());
            }
            // AC ของ baseline: (จำนวนศูนย์ข้างหน้า, ขนาดค่า) จบด้วย EOB = ที่เหลือเป็นศูนย์หมด
            let t = self.ac[ac_id].as_ref().ok_or("JPEG uses a missing Huffman table")?;
            let mut k = 1;
            while k < 64 {
                let rs = r.decode(t)?;
                let (run, size) = ((rs >> 4) as usize, (rs & 15) as u32);
                if size == 0 {
                    if run == 15 {
                        k += 16;
                        continue;
                    }
                    break;
                }
                k += run;
                if k > 63 {
                    break;
                }
                coefs[k] = r.signed(size) as i16;
                k += 1;
            }
            return Ok(());
        }
        if ss == 0 {
            // DC รอบเติมรายละเอียด: ได้มาทีละบิต
            if r.bit() == 1 {
                coefs[0] |= 1 << al;
            }
            return Ok(());
        }
        let t = self.ac[ac_id].as_ref().ok_or("JPEG uses a missing Huffman table")?;
        if ah == 0 {
            // AC รอบแรก: เหมือน baseline แต่มี "EOB run" = บล็อกถัด ๆ ไปว่างหมดอีกกี่บล็อก
            if *eobrun > 0 {
                *eobrun -= 1;
                return Ok(());
            }
            let mut k = ss;
            while k <= se {
                let rs = r.decode(t)?;
                let (run, size) = ((rs >> 4) as u32, (rs & 15) as u32);
                if size == 0 {
                    if run < 15 {
                        *eobrun = (1 << run) - 1;
                        if run > 0 {
                            *eobrun += r.bits(run) as u32;
                        }
                        break;
                    }
                    k += 16;
                    continue;
                }
                k += run as usize;
                if k > 63 {
                    break;
                }
                coefs[k] = (r.signed(size) * (1 << al)) as i16;
                k += 1;
            }
            return Ok(());
        }
        // AC รอบเติมรายละเอียด (แบบเดียวกับ libjpeg: decode_mcu_AC_refine)
        let p1 = 1i16 << al;
        let m1 = -1i16 << al;
        let refine = |r: &mut Reader, z: &mut i16| {
            if r.bit() == 1 && (*z & p1) == 0 {
                *z += if *z >= 0 { p1 } else { m1 };
            }
        };
        let mut k = ss;
        if *eobrun == 0 {
            while k <= se {
                let rs = r.decode(t)?;
                let mut run = (rs >> 4) as i32;
                let size = rs & 15;
                let mut value = 0i16;
                if size != 0 {
                    value = if r.bit() == 1 { p1 } else { m1 };
                } else if run != 15 {
                    *eobrun = 1 << run;
                    if run > 0 {
                        *eobrun += r.bits(run as u32) as u32;
                    }
                    break;
                }
                loop {
                    if coefs[k] != 0 {
                        refine(r, &mut coefs[k]);
                    } else {
                        run -= 1;
                        if run < 0 {
                            break;
                        }
                    }
                    k += 1;
                    if k > se {
                        break;
                    }
                }
                if value != 0 && k <= 63 {
                    coefs[k] = value;
                }
                k += 1;
            }
        }
        if *eobrun > 0 {
            while k <= se {
                if coefs[k] != 0 {
                    refine(r, &mut coefs[k]);
                }
                k += 1;
            }
            *eobrun -= 1;
        }
        Ok(())
    }

    // ทุก scan เสร็จแล้ว: คูณตารางปัด + IDCT ทีละบล็อกเป็นภาพของแต่ละส่วน แล้วแปลงสีเป็น RGB
    fn finish(self) -> Image {
        let mut planes: Vec<(Vec<u8>, usize)> = Vec::new();
        for c in &self.components {
            let pw = c.blocks_w * 8;
            let mut plane = vec![0u8; pw * c.blocks_h * 8];
            let q = &self.quant[c.quant];
            let mut f = [0f32; 64];
            let mut tmp = [0f32; 64];
            for by in 0..c.blocks_h {
                for bx in 0..c.blocks_w {
                    let coefs = &c.coefs[(by * c.blocks_w + bx) * 64..][..64];
                    for k in 0..64 {
                        f[ZIGZAG[k]] = coefs[k] as f32 * q[k] as f32;
                    }
                    // IDCT แบบแยกสองทาง: แนวนอนก่อน (tmp) แล้วแนวตั้ง
                    for v in 0..8 {
                        for x in 0..8 {
                            let mut s = 0.0;
                            for u in 0..8 {
                                s += COS[x * 8 + u] * f[v * 8 + u];
                            }
                            tmp[v * 8 + x] = s;
                        }
                    }
                    for y in 0..8 {
                        for x in 0..8 {
                            let mut s = 0.0;
                            for v in 0..8 {
                                s += COS[y * 8 + v] * tmp[v * 8 + x];
                            }
                            let value = (s + 128.5) as i32;
                            plane[(by * 8 + y) * pw + bx * 8 + x] = value.clamp(0, 255) as u8;
                        }
                    }
                }
            }
            planes.push((plane, pw));
        }
        let (w, h) = (self.width, self.height);
        let mut pixels = vec![0u32; w * h];
        let sample = |i: usize, x: usize, y: usize| -> f32 {
            let c = &self.components[i];
            let (plane, pw) = &planes[i];
            plane[(y * c.v / self.max_v) * pw + x * c.h / self.max_h] as f32
        };
        for y in 0..h {
            for x in 0..w {
                pixels[y * w + x] = if self.components.len() == 1 {
                    let g = sample(0, x, y) as u32;
                    g << 16 | g << 8 | g
                } else if self.adobe_rgb {
                    (sample(0, x, y) as u32) << 16 | (sample(1, x, y) as u32) << 8 | sample(2, x, y) as u32
                } else {
                    // YCbCr → RGB (สูตรของ JFIF)
                    let (yy, cb, cr) = (sample(0, x, y), sample(1, x, y) - 128.0, sample(2, x, y) - 128.0);
                    let clamp = |v: f32| -> u32 { (v + 0.5).clamp(0.0, 255.0) as u32 };
                    clamp(yy + 1.402 * cr) << 16 | clamp(yy - 0.344136 * cb - 0.714136 * cr) << 8 | clamp(yy + 1.772 * cb)
                };
            }
        }
        Image { width: w, height: h, pixels }
    }
}

// ======================= ที่เก็บรูปของหน้าเว็บ =======================

// รูปที่โหลดมาแล้วจาก URL ไหน (None = โหลด/ถอดไม่ได้ ไม่ต้องลองซ้ำ) ใช้ร่วมทุกหน้าต่าง browser
static CACHE: crate::spin::SpinLock<Vec<(String, Option<Arc<Image>>)>> = crate::spin::SpinLock::new(Vec::new());
static GENERATION: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
const CACHE_PIXELS: usize = 6_000_000; // รวมไม่เกิน ~24 MB เกินแล้วทิ้งรูปเก่าสุด

// Some(Some(รูป)) = มีแล้ว, Some(None) = เคยลองแล้วไม่ได้, None = ยังไม่เคยโหลด
pub fn cached(url: &str) -> Option<Option<Arc<Image>>> {
    CACHE.lock().iter().find(|(u, _)| u == url).map(|(_, image)| image.clone())
}

pub fn remember(url: String, image: Option<Image>) {
    let mut cache = CACHE.lock();
    cache.retain(|(u, _)| *u != url);
    cache.push((url, image.map(Arc::new)));
    // เกินโควตา: ทิ้งตัวเก่าสุด (ตัวที่หน้าเว็บยังใช้อยู่ไม่หาย เพราะ Arc นับคนใช้)
    while cache.iter().map(|(_, i)| i.as_ref().map_or(0, |i| i.width * i.height)).sum::<usize>() > CACHE_PIXELS && cache.len() > 1 {
        cache.remove(0);
    }
    GENERATION.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

// เพิ่มขึ้นทุกครั้งที่มีรูปใหม่ (browser ดูค่านี้เพื่อรู้ว่าควรจัดหน้าใหม่)
pub fn generation() -> u32 {
    GENERATION.load(core::sync::atomic::Ordering::Relaxed)
}
