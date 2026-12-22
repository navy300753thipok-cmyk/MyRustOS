// html.rs — อ่าน HTML แล้วจัดหน้า (layout) เป็นบรรทัดพร้อมวาด
//
// แนวคิด:
// - HTML = ข้อความที่มี "แท็ก" ครอบ เช่น <h1>หัวข้อ</h1> <p>ย่อหน้า <a href="/x">ลิงก์</a></p>
//   browser จริงสร้างต้นไม้ (DOM) + คิด CSS + จัดหน้าแบบซับซ้อน ของเราทำแบบง่ายที่สุดที่ยังอ่านรู้เรื่อง:
//   อ่านจากซ้ายไปขวาครั้งเดียว (single pass) จำสถานะตัวหนา/ลิงก์/หัวข้อปัจจุบันไว้
//   แล้วเอาคำไปวางทีละคำ ล้นความกว้างก็ขึ้นบรรทัดใหม่ (word wrap)
// - tokenizer = ตัวหั่นข้อความเป็นชิ้น: แท็กเปิด, แท็กปิด, ข้อความ, คอมเมนต์
// - "entity" = วิธีเขียนตัวอักษรพิเศษ เช่น &amp; = &   &lt; = <   &#169; = ©
// - แท็ก <script> <style> ข้ามทั้งก้อน (เราไม่มี JavaScript และ CSS)
// - ฟอนต์เรามี CP437 256 ตัว + ภาษาไทย ตัวอักษรนอกนั้นแปลงเป็นตัวใกล้เคียง หรือ ?
// - ภาษาไทยไม่เว้นวรรคระหว่างคำ: ประโยคยาวที่ล้นบรรทัดจึงตัดตามช่องที่เหลือ (ยังไม่มีพจนานุกรมตัดคำ)
//   สระบน/ล่าง วรรณยุกต์ ไม่กินช่อง (gfx::cells นับเฉพาะตัวที่กินช่อง)
//
// ผลลัพธ์: Page = รายการบรรทัด แต่ละบรรทัดมีหลาย Span (ข้อความช่วงที่รูปแบบเดียวกัน)
// ตำแหน่งนับเป็น "ช่องตัวอักษร" (col) เพราะฟอนต์กว้างเท่ากันทุกตัว (monospace)

use crate::gfx::{cells, split_at_cells, Glyph};
use crate::http::Url;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

// รูปในหน้าเว็บกินพื้นที่เป็นบรรทัด สูงบรรทัดละ IMAGE_ROW พิกเซล (ต้องเท่ากับ LINE_HEIGHT ของ browser.rs)
pub const IMAGE_ROW: usize = 18;

// ชิ้นหนึ่งของรูปที่อยู่ในบรรทัดนี้: บรรทัดแรกของรูปคือ row 0 (รูปสูง 90 พิกเซล = 5 บรรทัด)
#[derive(Clone)]
pub struct LineImage {
    pub picture: Arc<crate::image::Image>, // Arc: ทุกบรรทัดของรูปใช้รูปเดียวกัน ไม่ก๊อป
    pub row: usize,
    pub col: usize,    // เยื้องจากซ้ายกี่ช่อง
    pub width: usize,  // ขนาดที่แสดง (พิกเซล)
    pub height: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub bold: bool,
    pub heading: u8, // 0 = ไม่ใช่หัวข้อ, 1-6 = <h1>-<h6>
    pub link: Option<u32>,
    pub code: bool,
    pub italic: bool,
    pub dim: bool,
    pub color: Option<crate::gfx::Rgb>,      // สีตัวอักษรจาก CSS (None = สีปกติของชนิดข้อความ)
    pub background: Option<crate::gfx::Rgb>, // สีพื้นหลังข้อความจาก CSS
}

pub struct Span {
    pub col: usize,    // เริ่มที่ช่องที่เท่าไร
    pub text: Vec<Glyph>, // รหัสฟอนต์ (ไม่ใช่ UTF-8) ดู gfx::Glyph
    pub style: Style,
}

pub struct Line {
    pub spans: Vec<Span>,
    pub scale: i32,  // 2 = ตัวใหญ่ (หัวข้อ h1)
    pub rule: bool,  // เส้นคั่น <hr>
    pub image: Option<LineImage>, // บรรทัดนี้เป็นส่วนหนึ่งของรูป
    centered: bool, // จัดกลางไหม (จำตอนวางคำแรก: กว่าจะขึ้นบรรทัดใหม่ แท็กที่สั่งจัดกลางอาจปิดไปแล้ว)
}

pub struct Page {
    pub title: String,
    pub lines: Vec<Line>,
    pub links: Vec<Option<String>>, // ลิงก์หมายเลข i ไปที่ไหน (แปลงเป็นที่อยู่เต็มแล้ว)
    pub images: Vec<String>, // รูปที่หน้านี้อยากได้แต่ยังไม่ได้โหลด (browser ไปโหลดให้แล้วจัดหน้าใหม่)
    pub background: Option<crate::gfx::Rgb>, // สีพื้นของทั้งหน้า (CSS ของ <body>)
}

impl Line {
    fn new() -> Line {
        Line { spans: Vec::new(), scale: 1, rule: false, image: None, centered: false }
    }

    fn is_empty(&self) -> bool {
        self.spans.is_empty() && !self.rule && self.image.is_none()
    }
}

// ---------- ตัวจัดหน้า ----------

struct Layout {
    cols: usize,
    lines: Vec<Line>,
    line: Line,
    col: usize,
    indent: usize,
    space: bool,     // มีช่องว่างค้างก่อนคำถัดไป
    break_wanted: u8, // 1 = ขึ้นบรรทัดใหม่, 2 = เว้นบรรทัด (ย่อหน้าใหม่)
    after_marker: bool, // เพิ่งวางจุดหน้ารายการ (•) ไม่ให้ <div>/<p> ข้างในดันข้อความลงบรรทัดใหม่
    center: u32,        // อยู่ในบล็อกที่จัดกลาง (text-align: center) กี่ชั้น
}

impl Layout {
    fn new(cols: usize) -> Layout {
        Layout { cols, lines: Vec::new(), line: Line::new(), col: 0, indent: 0, space: false, break_wanted: 0, after_marker: false, center: 0 }
    }

    // ขอให้ขึ้นบรรทัดใหม่ก่อนเนื้อหาถัดไป (ยังไม่ทำทันที: ป้องกันบรรทัดว่างซ้อนกันหลายบรรทัด)
    fn block(&mut self, kind: u8) {
        if self.after_marker {
            return;
        }
        self.break_wanted = self.break_wanted.max(kind);
        self.space = false;
    }

    fn push_line(&mut self) {
        let mut line = core::mem::replace(&mut self.line, Line::new());
        // จัดกลาง: เลื่อนทุก span ไปทางขวาครึ่งหนึ่งของที่ว่าง
        if line.centered {
            let scale = |s: &Span| if s.style.heading == 1 { line.scale as usize } else { 1 };
            let width = line.spans.iter().map(|s| s.col + cells(&s.text) * scale(s)).max().unwrap_or(0);
            let shift = self.cols.saturating_sub(width) / 2;
            for span in line.spans.iter_mut() {
                span.col += shift;
            }
        }
        self.lines.push(line);
        self.col = self.indent;
    }

    fn apply_break(&mut self) {
        if self.break_wanted == 0 {
            return;
        }
        if !self.line.is_empty() {
            self.push_line();
        }
        if self.break_wanted == 2 && self.lines.last().map_or(false, |l| !l.is_empty()) {
            self.lines.push(Line::new()); // บรรทัดว่างคั่นย่อหน้า
        }
        self.break_wanted = 0;
        self.col = self.indent;
    }

    // <br>: ขึ้นบรรทัดใหม่ทันที (บรรทัดว่างก็นับ)
    fn hard_break(&mut self) {
        self.apply_break();
        self.push_line();
        self.space = false;
    }

    fn rule(&mut self) {
        self.block(1);
        self.apply_break();
        self.line.rule = true;
        self.push_line();
        self.block(1);
    }

    // รูป: ขึ้นบรรทัดใหม่ แล้วจองบรรทัดว่างให้สูงพอรูป (รูปอยู่บรรทัดของตัวเอง ไม่ไหลข้างข้อความ)
    fn image(&mut self, picture: Arc<crate::image::Image>, width: usize, height: usize) {
        self.after_marker = false;
        self.block(1);
        self.apply_break();
        if !self.line.is_empty() {
            self.push_line();
        }
        let rows = (height + IMAGE_ROW - 1) / IMAGE_ROW;
        for row in 0..rows {
            let mut line = Line::new();
            // จัดกลาง: เยื้องให้รูปอยู่กลางหน้า
            let col = if self.center > 0 { (self.cols * crate::font::GLYPH_WIDTH).saturating_sub(width) / 2 / crate::font::GLYPH_WIDTH } else { self.indent };
            line.image = Some(LineImage { picture: picture.clone(), row, col, width, height });
            self.lines.push(line);
        }
        self.col = self.indent;
        self.block(1);
    }

    // วางหนึ่งคำ (ไม่มีช่องว่างข้างใน)
    fn word(&mut self, word: &[Glyph], style: Style) {
        if word.is_empty() {
            return;
        }
        self.after_marker = false;
        self.apply_break();
        let scale = if style.heading == 1 { 2 } else { 1 };
        let at_start = self.col <= self.indent && self.line.spans.is_empty();
        let gap = if self.space && !at_start { scale } else { 0 };
        let width = cells(word) * scale;
        // ล้นความกว้าง → ขึ้นบรรทัดใหม่ก่อน (ถ้าบรรทัดยังไม่ว่าง)
        if !at_start && self.col + gap + width > self.cols {
            // ภาษาไทยเขียนติดกันทั้งประโยค: เติมช่องที่เหลือของบรรทัดนี้ก่อน แทนการย้ายทั้งก้อนลงไป
            let room = self.cols.saturating_sub(self.col + gap) / scale;
            if room >= 6 && word.iter().any(|&g| g >= 0x100) {
                let cut = split_at_cells(word, room);
                let col = self.col + gap;
                self.put(col, &word[..cut], style, scale, gap > 0);
                self.push_line();
                return self.word_on_new_line(&word[cut..], style, scale);
            }
            self.push_line();
            return self.word_on_new_line(word, style, scale);
        }
        let col = self.col + gap;
        self.put(col, word, style, scale, gap > 0);
        self.space = false;
    }

    // คำที่เป็น ASCII ล้วน (ข้อความคงที่ในโค้ด เช่น "[ ]") แปลงเป็น glyph ก่อน
    fn word_ascii(&mut self, word: &[u8], style: Style) {
        let glyphs: Vec<Glyph> = word.iter().map(|&b| b as Glyph).collect();
        self.word(&glyphs, style);
    }

    fn word_on_new_line(&mut self, word: &[Glyph], style: Style, scale: usize) {
        // คำยาวกว่าทั้งบรรทัด (เช่น URL ยาว ๆ หรือประโยคไทย) → หั่นเป็นท่อน
        let room = ((self.cols.saturating_sub(self.indent)) / scale).max(1);
        let mut rest = word;
        while cells(rest) > room {
            let cut = split_at_cells(rest, room);
            let col = self.col;
            self.put(col, &rest[..cut], style, scale, false);
            self.push_line();
            rest = &rest[cut..];
        }
        let col = self.col;
        self.put(col, rest, style, scale, false);
        self.space = false;
    }

    // ใส่ข้อความลงบรรทัด: ต่อท้าย Span เดิมถ้ารูปแบบเหมือนกันและติดกัน ไม่งั้นสร้าง Span ใหม่
    fn put(&mut self, col: usize, text: &[Glyph], style: Style, scale: usize, with_space: bool) {
        if self.line.spans.is_empty() {
            self.line.centered = self.center > 0;
        }
        self.line.scale = self.line.scale.max(scale as i32);
        let joined = match self.line.spans.last_mut() {
            Some(last) if last.style == style => {
                let end = last.col + cells(&last.text) * scale;
                if with_space && end + scale == col {
                    last.text.push(b' ' as Glyph);
                    last.text.extend_from_slice(text);
                    true
                } else if end == col {
                    last.text.extend_from_slice(text);
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if !joined {
            self.line.spans.push(Span { col, text: Vec::from(text), style });
        }
        self.col = col + cells(text) * scale;
    }

    // ข้อความธรรมดา: ยุบช่องว่าง/ขึ้นบรรทัดหลายตัวเหลือช่องเดียว (กฎของ HTML)
    fn text(&mut self, text: &str, style: Style) {
        let mut word: Vec<Glyph> = Vec::new();
        if self.after_marker && !text.trim().is_empty() {
            self.after_marker = false;
        }
        for c in text.chars() {
            if c.is_whitespace() && c != '\u{a0}' {
                if !word.is_empty() {
                    self.word(&word, style);
                    word.clear();
                }
                self.space = true;
            } else {
                font_bytes(c, &mut word);
            }
        }
        if !word.is_empty() {
            self.word(&word, style);
        }
    }

    // ข้อความใน <pre>: เก็บช่องว่างและการขึ้นบรรทัดตามต้นฉบับ (เช่นโค้ด, ศิลปะตัวอักษร)
    fn preformatted(&mut self, text: &str, style: Style) {
        self.apply_break();
        let mut bytes: Vec<Glyph> = Vec::new();
        for c in text.chars() {
            match c {
                '\n' => {
                    self.pre_flush(&mut bytes, style);
                    self.push_line();
                }
                '\r' => {}
                '\t' => bytes.extend_from_slice(&[b' ' as Glyph; 4]),
                c => font_bytes(c, &mut bytes),
            }
        }
        self.pre_flush(&mut bytes, style);
    }

    fn pre_flush(&mut self, bytes: &mut Vec<Glyph>, style: Style) {
        let mut rest: &[Glyph] = bytes;
        while !rest.is_empty() {
            let room = self.cols.saturating_sub(self.col).max(1);
            let n = split_at_cells(rest, room);
            let col = self.col;
            self.put(col, &rest[..n], style, 1, false);
            rest = &rest[n..];
            if !rest.is_empty() {
                self.push_line();
            }
        }
        bytes.clear();
    }

    fn finish(mut self) -> Vec<Line> {
        if !self.line.is_empty() {
            self.push_line();
        }
        // ตัดบรรทัดว่างท้ายหน้า
        while self.lines.last().map_or(false, |l| l.is_empty()) {
            self.lines.pop();
        }
        self.lines
    }
}

// ---------- แปลงตัวอักษร ----------

// ตัวอักษร Unicode → รหัสในฟอนต์ของเรา: ASCII, ไทย, CP437 (ตัวที่ไม่มีใช้ตัวใกล้เคียง)
pub fn font_bytes(c: char, out: &mut Vec<Glyph>) {
    if (c as u32) >= 0x20 && (c as u32) < 0x7F {
        out.push(c as Glyph);
        return;
    }
    if (0xE01..=0xE5B).contains(&(c as u32)) {
        out.push(crate::gfx::to_glyph(c));
        return;
    }
    // ข้อความคงที่หลายตัว (เช่น … → ...) แปลงเป็น glyph ทีละไบต์
    let push_str = |out: &mut Vec<Glyph>, text: &[u8]| out.extend(text.iter().map(|&b| b as Glyph));
    let byte: u8 = match c {
        '\u{a0}' => b' ',
        '\u{ad}' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{200e}' | '\u{200f}' | '\u{feff}' => return, // ตัวที่มองไม่เห็น
        'Ç' => 0x80, 'ü' => 0x81, 'é' => 0x82, 'â' => 0x83, 'ä' => 0x84, 'à' => 0x85, 'å' => 0x86, 'ç' => 0x87,
        'ê' => 0x88, 'ë' => 0x89, 'è' => 0x8A, 'ï' => 0x8B, 'î' => 0x8C, 'ì' => 0x8D, 'Ä' => 0x8E, 'Å' => 0x8F,
        'É' => 0x90, 'æ' => 0x91, 'Æ' => 0x92, 'ô' => 0x93, 'ö' => 0x94, 'ò' => 0x95, 'û' => 0x96, 'ù' => 0x97,
        'ÿ' => 0x98, 'Ö' => 0x99, 'Ü' => 0x9A, '¢' => 0x9B, '£' => 0x9C, '¥' => 0x9D, 'á' => 0xA0, 'í' => 0xA1,
        'ó' => 0xA2, 'ú' => 0xA3, 'ñ' => 0xA4, 'Ñ' => 0xA5, 'ª' => 0xA6, 'º' => 0xA7, '¿' => 0xA8, '½' => 0xAB,
        '¼' => 0xAC, '¡' => 0xAD, '«' => 0xAE, '»' => 0xAF, 'ß' => 0xE1, 'µ' => 0xE6, '±' => 0xF1, '÷' => 0xF6,
        '°' => 0xF8, '·' => 0xFA, '²' => 0xFD, '•' => 0x07, '§' => 0x15, '¶' => 0x14, '√' => 0xFB, '∞' => 0xEC,
        'π' => 0xE3, 'Σ' => 0xE4, 'σ' => 0xE5, 'Ω' => 0xEA, 'δ' => 0xEB, 'α' => 0xE0, '≈' => 0xF7, '≤' => 0xF3,
        '≥' => 0xF2, '≡' => 0xF0, '▲' => 0x1E, '▼' => 0x1F, '►' | '▶' => 0x10, '◄' | '◀' => 0x11, '↑' => 0x18,
        '↓' => 0x19, '→' => 0x1A, '←' => 0x1B, '♥' => 0x03, '♦' => 0x04, '♣' => 0x05, '♠' => 0x06, '☺' => 0x01,
        '“' | '”' | '„' | '″' => b'"',
        '‘' | '’' | '‚' | '′' | '`' => b'\'',
        '–' | '—' | '‒' | '−' | '―' | '‐' | '‑' => b'-',
        '×' => b'x',
        '…' => {
            push_str(out, b"...");
            return;
        }
        '©' => {
            push_str(out, b"(c)");
            return;
        }
        '®' => {
            push_str(out, b"(R)");
            return;
        }
        '™' => {
            push_str(out, b"TM");
            return;
        }
        '€' => {
            push_str(out, b"EUR");
            return;
        }
        // ตัวอักษรละตินมีเครื่องหมายอื่น ๆ: ตัดเครื่องหมายทิ้งเหลือตัวหลัก (ช่วงยอดนิยมเท่านั้น)
        'À'..='Å' | 'Ā' | 'Ă' | 'Ą' => b'A',
        'ā' | 'ă' | 'ą' | 'ã' => b'a',
        'È'..='Ë' | 'Ē' | 'Ě' | 'Ę' => b'E',
        'ē' | 'ě' | 'ę' => b'e',
        'Ì'..='Ï' => b'I',
        'Ò'..='Ö' | 'Ø' | 'Ő' => b'O',
        'õ' | 'ø' | 'ő' | 'ō' => b'o',
        'Ù'..='Ü' | 'Ů' | 'Ű' => b'U',
        'ů' | 'ű' | 'ū' => b'u',
        'Ý' | 'Ÿ' => b'Y',
        'ý' => b'y',
        'Č' | 'Ć' => b'C',
        'č' | 'ć' => b'c',
        'Š' | 'Ś' => b'S',
        'š' | 'ś' | 'ş' => b's',
        'Ž' | 'Ź' | 'Ż' => b'Z',
        'ž' | 'ź' | 'ż' => b'z',
        'Ł' => b'L',
        'ł' => b'l',
        'ń' | 'ň' => b'n',
        'ř' => b'r',
        'đ' | 'ď' => b'd',
        'ğ' => b'g',
        'ı' => b'i',
        _ => b'?', // อักษรที่ฟอนต์ไม่มี (เช่นจีน ญี่ปุ่น) แสดงเป็น ?
    };
    out.push(byte as Glyph);
}

// แปลง entity: &amp; → &, &#169; → ©, &#x2014; → —
fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return String::from(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        // หา ; ภายใน 10 ตัว
        let end = rest[1..].find(|c: char| c == ';' || c == '&' || c.is_whitespace() || c == '<').map(|i| i + 1);
        let decoded = end.filter(|&e| e <= 10 && rest.as_bytes().get(e) == Some(&b';')).and_then(|e| {
            let name = &rest[1..e];
            entity(name).map(|c| (c, e + 1))
        });
        match decoded {
            Some((c, used)) => {
                out.push(c);
                rest = &rest[used..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = if let Some(hex) = number.strip_prefix('x').or_else(|| number.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            number.parse::<u32>().ok()?
        };
        return char::from_u32(code);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "bull" => '•',
        "middot" => '·',
        "laquo" => '«',
        "raquo" => '»',
        "rarr" => '→',
        "larr" => '←',
        "uarr" => '↑',
        "darr" => '↓',
        "times" => '×',
        "divide" => '÷',
        "deg" => '°',
        "plusmn" => '±',
        "para" => '¶',
        "sect" => '§',
        "euro" => '€',
        "pound" => '£',
        "yen" => '¥',
        "cent" => '¢',
        "eacute" => 'é',
        "egrave" => 'è',
        "aacute" => 'á',
        "agrave" => 'à',
        "auml" => 'ä',
        "ouml" => 'ö',
        "uuml" => 'ü',
        "szlig" => 'ß',
        "ntilde" => 'ñ',
        "ccedil" => 'ç',
        "shy" => '\u{ad}',
        "zwj" | "zwnj" => '\u{200b}',
        "thinsp" | "ensp" | "emsp" => ' ',
        _ => return None,
    })
}

// ---------- tokenizer + กฎของแท็ก ----------

// อ่านค่า attribute ชื่อ name จากข้อความในแท็ก เช่น a href="/x" class=big
fn attribute(tag: &str, name: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut i = 0;
    // ข้ามชื่อแท็ก
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' && bytes[i] != b'/' {
            i += 1;
        }
        let key = &tag[start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = "";
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                let vstart = i + 1;
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                value = &tag[vstart..i.min(tag.len())];
                i += 1;
            } else {
                let vstart = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                value = &tag[vstart..i];
            }
        }
        if key.eq_ignore_ascii_case(name) {
            return Some(decode_entities(value));
        }
        if start == i {
            i += 1; // กันวนไม่รู้จบเมื่อเจอตัวแปลก ๆ
        }
    }
    None
}

// หาตำแหน่ง '>' ที่ปิดแท็ก (ข้าม > ที่อยู่ในเครื่องหมายคำพูด)
fn tag_end(html: &str, from: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = from;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => {
                // เครื่องหมายคำพูดนับเฉพาะตอนเป็นค่า attribute (หลัง =)
                if i > 0 && (bytes[i - 1] == b'=' || bytes[i - 1].is_ascii_whitespace() && i > 1 && bytes[i - 2] == b'=') {
                    quote = Some(b);
                }
            }
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

// หาแท็กปิด </name> (ไม่สนตัวพิมพ์เล็ก/ใหญ่) ใช้ข้ามเนื้อหาของ <script> <style> ทั้งก้อน
fn find_close(html: &str, from: usize, name: &str) -> usize {
    let bytes = html.as_bytes();
    let mut i = from;
    while let Some(lt) = html[i..].find("</") {
        let at = i + lt;
        let after = at + 2;
        if after + name.len() <= bytes.len() && html[after..after + name.len()].eq_ignore_ascii_case(name) {
            return at;
        }
        i = at + 2;
    }
    html.len()
}

// HTML → Page  base = ที่อยู่ของหน้านี้ (ใช้แปลงลิงก์แบบย่อเป็นแบบเต็ม)
pub fn layout_html(html: &str, base: Option<&Url>, cols: usize) -> Page {
    let mut layout = Layout::new(cols);
    let mut title = String::new();
    let mut links: Vec<Option<String>> = Vec::new();
    let mut style = Style::default();
    let mut bold = 0u32;
    let mut italic = 0u32;
    let mut code = 0u32;
    let mut pre = 0u32;
    let mut quote = 0usize;
    let mut lists: Vec<Option<u32>> = Vec::new(); // None = <ul>, Some(n) = <ol> นับถึง n
    let mut images: Vec<String> = Vec::new();
    // CSS: อ่าน <style> ทุกก้อนก่อน (กฎใน <head> ใช้กับทั้งหน้า)
    let mut sheet = crate::css::Sheet::default();
    let mut search = 0;
    while let Some(at) = find_ignore_case(html, search, "<style") {
        let Some(open_end) = html[at..].find('>').map(|e| at + e + 1) else { break };
        let close = find_close(html, open_end, "style");
        sheet.parse(&html[open_end..close]);
        search = close + 1;
    }
    let mut stack: Vec<Frame> = Vec::new(); // แท็กที่เปิดอยู่ (ตัวนอกสุดก่อน) ไว้คืนค่า CSS ตอนแท็กปิด
    let mut page_background = None;
    let mut i = 0;

    while i < html.len() {
        let Some(lt) = html[i..].find('<') else {
            emit_text(&mut layout, &html[i..], style, pre > 0);
            break;
        };
        if lt > 0 {
            emit_text(&mut layout, &html[i..i + lt], style, pre > 0);
        }
        let start = i + lt;
        let rest = &html[start..];
        // คอมเมนต์ <!-- ... -->
        if rest.starts_with("<!--") {
            i = rest[4..].find("-->").map_or(html.len(), |e| start + 4 + e + 3);
            continue;
        }
        let next = rest.as_bytes().get(1).copied().unwrap_or(0);
        if !(next.is_ascii_alphabetic() || next == b'/' || next == b'!' || next == b'?') {
            emit_text(&mut layout, "<", style, pre > 0); // '<' ธรรมดา ไม่ใช่แท็ก
            i = start + 1;
            continue;
        }
        let Some(end) = tag_end(html, start + 1) else { break };
        let inside = &html[start + 1..end];
        i = end + 1;
        if next == b'!' || next == b'?' {
            continue; // <!DOCTYPE ...> หรือ <?xml ...?>
        }
        let closing = inside.starts_with('/');
        let body = inside.trim_start_matches('/');
        let name_end = body.find(|c: char| c.is_whitespace() || c == '/' || c == '>').unwrap_or(body.len());
        let name = body[..name_end].to_ascii_lowercase();
        let name = name.as_str();

        // ---- CSS ของแท็กนี้ ----
        let void = VOID_TAGS.contains(&name) || inside.ends_with('/');
        if !closing && !SKIPPED_TAGS.contains(&name) {
            let mut decl = crate::css::Decl::default();
            // แอตทริบิวต์แบบเก่า (ก่อนมี CSS): <center>, align="center", <font color>, bgcolor
            if name == "center" || attribute(body, "align").map_or(false, |a| a.eq_ignore_ascii_case("center")) {
                decl.center = Some(true);
            }
            if name == "font" {
                decl.color = attribute(body, "color").and_then(|c| crate::css::parse_color(&c));
            }
            if let Some(bg) = attribute(body, "bgcolor").and_then(|c| crate::css::parse_color(&c)) {
                decl.background = Some(bg);
            }
            let classes = attribute(body, "class").unwrap_or_default();
            let id = attribute(body, "id");
            if !sheet.is_empty() {
                let element = crate::css::Element { tag: name, classes: &classes, id: id.as_deref() };
                let ancestors: Vec<crate::css::Element> =
                    stack.iter().map(|f| crate::css::Element { tag: &f.tag, classes: &f.classes, id: f.id.as_deref() }).collect();
                decl.merge(&sheet.compute(&element, &ancestors));
            }
            if let Some(inline) = attribute(body, "style") {
                decl.merge(&crate::css::parse_declarations(&inline));
            }
            if decl.hidden == Some(true) {
                // display: none = ไม่แสดงทั้งแท็กและทุกอย่างข้างใน
                if !void {
                    i = skip_element(html, i, name);
                }
                continue;
            }
            if name == "body" || name == "html" {
                page_background = decl.background.or(page_background);
                decl.background = None; // พื้นของทั้งหน้า ไม่ใช่พื้นหลังตัวอักษร
            }
            if !void && stack.len() < 256 {
                let mut frame = Frame { tag: String::from(name), classes, id, color: style.color, background: style.background, bold: false, italic: false, center: false };
                if decl.color.is_some() {
                    style.color = decl.color;
                }
                if decl.background.is_some() {
                    style.background = decl.background;
                }
                if decl.bold == Some(true) {
                    bold += 1;
                    frame.bold = true;
                }
                if decl.italic == Some(true) {
                    italic += 1;
                    frame.italic = true;
                }
                if decl.center == Some(true) {
                    layout.block(1);
                    layout.center += 1;
                    frame.center = true;
                }
                stack.push(frame);
            }
        } else if closing {
            // แท็กปิด: คืนค่าของทุกแท็กที่เปิดค้างอยู่ข้างในด้วย (เช่น <p> ที่ลืมปิด)
            if let Some(at) = stack.iter().rposition(|f| f.tag == name) {
                while stack.len() > at {
                    let frame = stack.pop().unwrap();
                    style.color = frame.color;
                    style.background = frame.background;
                    if frame.bold {
                        bold = bold.saturating_sub(1);
                    }
                    if frame.italic {
                        italic = italic.saturating_sub(1);
                    }
                    if frame.center {
                        layout.block(1);
                        layout.center = layout.center.saturating_sub(1);
                    }
                }
            }
        }

        if !closing {
            match name {
                // เนื้อหาที่ไม่ต้องแสดง: ข้ามไปถึงแท็กปิดเลย
                "script" | "style" | "svg" | "template" | "select" | "math" | "noembed" | "object" => {
                    let close = find_close(html, i, name);
                    i = html[close..].find('>').map_or(html.len(), |e| close + e + 1);
                }
                "title" => {
                    let close = find_close(html, i, "title");
                    if title.is_empty() {
                        title = decode_entities(html[i..close].trim());
                    }
                    i = html[close..].find('>').map_or(html.len(), |e| close + e + 1);
                }
                "textarea" => {
                    let close = find_close(html, i, "textarea");
                    i = html[close..].find('>').map_or(html.len(), |e| close + e + 1);
                    layout.word_ascii(b"[text box]", Style { dim: true, ..style });
                }
                "br" => layout.hard_break(),
                "hr" => layout.rule(),
                "p" | "pre" | "table" | "figure" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    layout.block(2);
                    match name {
                        "pre" => pre += 1,
                        "blockquote" => {
                            quote += 1;
                            layout.indent = lists.len() * 3 + quote * 4;
                        }
                        h if h.starts_with('h') => style.heading = h.as_bytes()[1] - b'0',
                        _ => {}
                    }
                }
                "div" | "section" | "article" | "header" | "footer" | "nav" | "main" | "aside" | "form" | "address"
                | "center" | "details" | "summary" | "fieldset" | "caption" | "dl" | "figcaption" | "tr" | "noscript"
                | "legend" | "label" | "option" => layout.block(1),
                "ul" | "ol" | "menu" => {
                    layout.block(if lists.is_empty() { 2 } else { 1 });
                    lists.push(if name == "ol" { Some(0) } else { None });
                    layout.indent = lists.len() * 3 + quote * 4;
                }
                "li" => {
                    layout.after_marker = false; // รายการก่อนหน้าว่างเปล่า
                    layout.block(1);
                    layout.apply_break();
                    let marker_style = Style { link: None, ..style };
                    match lists.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            let marker = alloc::format!("{}.", n);
                            layout.word_ascii(marker.as_bytes(), marker_style);
                        }
                        _ => layout.word(&[0x07], marker_style), // • (จุดกลมในฟอนต์ CP437)
                    }
                    layout.space = true;
                    layout.after_marker = true;
                }
                "dt" => {
                    layout.block(1);
                    bold += 1;
                }
                "dd" => {
                    layout.block(1);
                    layout.indent = lists.len() * 3 + quote * 4 + 4;
                }
                "td" | "th" => {
                    // ช่องในตาราง: เว้นห่างจากช่องก่อนหน้า (ไม่วาดเส้นตาราง)
                    if !layout.line.spans.is_empty() {
                        layout.word_ascii(b" ", Style::default());
                        layout.space = true;
                    }
                    if name == "th" {
                        bold += 1;
                    }
                }
                "a" => {
                    style.link = match attribute(body, "href") {
                        Some(href) => {
                            let target = match base {
                                Some(base) => base.join(&href),
                                None if href.starts_with("http://") || href.starts_with("https://") => Some(href),
                                None => None,
                            };
                            links.push(target);
                            Some(links.len() as u32 - 1)
                        }
                        None => None,
                    };
                }
                "b" | "strong" => bold += 1,
                "i" | "em" | "cite" | "var" => italic += 1,
                "code" | "tt" | "kbd" | "samp" => code += 1,
                "img" => {
                    // ที่อยู่ของรูป (แบบย่อ → เต็ม) ข้ามรูปที่ฝังในหน้า (data:) และ SVG (ยังวาดไม่ได้)
                    let url = attribute(body, "src").or_else(|| attribute(body, "data-src")).and_then(|src| match base {
                        Some(base) => base.join(src.trim()),
                        None if src.starts_with("http://") || src.starts_with("https://") => Some(src),
                        None => None,
                    });
                    let url = url.filter(|u| (u.starts_with("http://") || u.starts_with("https://")) && !u.to_ascii_lowercase().contains(".svg"));
                    // width/height ในแท็ก (ตัวเลขพิกเซล) ถ้ามี
                    let number = |name: &str| attribute(body, name).and_then(|v| v.trim().trim_end_matches("px").parse::<usize>().ok()).filter(|&n| n > 0);
                    let (want_w, want_h) = (number("width"), number("height"));
                    let tiny = want_w.map_or(false, |w| w < 8) || want_h.map_or(false, |h| h < 8); // จุดติดตามขนาด 1x1 ข้าม
                    let mut shown = false;
                    if let (Some(url), false) = (&url, tiny) {
                        match crate::image::cached(url) {
                            Some(Some(picture)) => {
                                let (pw, ph) = (picture.width.max(1), picture.height.max(1));
                                let (mut w, mut h) = match (want_w, want_h) {
                                    (Some(w), Some(h)) => (w, h),
                                    (Some(w), None) => (w, ph * w / pw),
                                    (None, Some(h)) => (pw * h / ph, h),
                                    (None, None) => (pw, ph),
                                };
                                // กว้างเกินหน้า: ย่อลงตามสัดส่วน
                                let room = cols.saturating_sub(layout.indent).max(10) * crate::font::GLYPH_WIDTH;
                                if w > room {
                                    h = h * room / w;
                                    w = room;
                                }
                                if w > 0 && h > 0 {
                                    layout.image(picture, w, h.min(2000));
                                    shown = true;
                                }
                            }
                            Some(None) => {} // เคยโหลดแล้วไม่ได้
                            None => {
                                if images.len() < 40 && !images.contains(url) {
                                    images.push(url.clone());
                                }
                            }
                        }
                    }
                    if !shown {
                        if let Some(alt) = attribute(body, "alt").filter(|a| !a.trim().is_empty()) {
                            let text = alloc::format!("[{}]", alt.trim());
                            layout.text(&text, Style { dim: true, ..style });
                        }
                    }
                }
                "input" => {
                    let kind = attribute(body, "type").unwrap_or_default().to_ascii_lowercase();
                    let value = attribute(body, "value").unwrap_or_default();
                    match kind.as_str() {
                        "hidden" => {}
                        "submit" | "button" | "reset" => {
                            let label = if value.is_empty() { String::from("Submit") } else { value };
                            layout.text(&alloc::format!("[{}]", label), Style { dim: true, ..style });
                        }
                        "checkbox" | "radio" => layout.word_ascii(b"[ ]", Style { dim: true, ..style }),
                        _ => layout.word_ascii(b"[__________]", Style { dim: true, ..style }),
                    }
                }
                "button" => {
                    layout.word_ascii(b"[", Style { dim: true, ..style });
                }
                _ => {}
            }
        } else {
            match name {
                "p" | "pre" | "table" | "figure" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    layout.block(2);
                    match name {
                        "pre" => pre = pre.saturating_sub(1),
                        "blockquote" => {
                            quote = quote.saturating_sub(1);
                            layout.indent = lists.len() * 3 + quote * 4;
                        }
                        h if h.starts_with('h') => style.heading = 0,
                        _ => {}
                    }
                }
                "div" | "section" | "article" | "header" | "footer" | "nav" | "main" | "aside" | "form" | "address"
                | "center" | "details" | "summary" | "fieldset" | "caption" | "dl" | "figcaption" | "tr" | "noscript"
                | "li" | "legend" | "option" => layout.block(1),
                "ul" | "ol" | "menu" => {
                    lists.pop();
                    layout.indent = lists.len() * 3 + quote * 4;
                    layout.block(if lists.is_empty() { 2 } else { 1 });
                }
                "dt" => {
                    bold = bold.saturating_sub(1);
                    layout.block(1);
                }
                "dd" => {
                    layout.indent = lists.len() * 3 + quote * 4;
                    layout.block(1);
                }
                "th" => bold = bold.saturating_sub(1),
                "a" => style.link = None,
                "b" | "strong" => bold = bold.saturating_sub(1),
                "i" | "em" | "cite" | "var" => italic = italic.saturating_sub(1),
                "code" | "tt" | "kbd" | "samp" => code = code.saturating_sub(1),
                "button" => {
                    let space = layout.space;
                    layout.space = false;
                    layout.word_ascii(b"]", Style { dim: true, ..style });
                    layout.space = space;
                }
                "body" | "html" => {}
                _ => {}
            }
        }
        style.bold = bold > 0 || style.heading > 0;
        style.italic = italic > 0;
        style.code = code > 0 || pre > 0;
    }

    let mut lines = layout.finish();
    if lines.is_empty() {
        lines.push(Line::new());
    }
    Page { title, lines, links, images, background: page_background }
}

// แท็กที่ไม่มีแท็กปิด
const VOID_TAGS: [&str; 14] = ["br", "hr", "img", "input", "meta", "link", "area", "base", "col", "embed", "param", "source", "track", "wbr"];
// แท็กที่ข้ามเนื้อหาทั้งก้อนอยู่แล้ว (ไม่ต้องคิด CSS และห้ามจำไว้ใน stack เพราะจะไม่เห็นแท็กปิด)
const SKIPPED_TAGS: [&str; 10] = ["script", "style", "svg", "template", "select", "math", "noembed", "object", "title", "textarea"];

// แท็กที่เปิดอยู่ + ค่าที่ต้องคืนตอนปิด
struct Frame {
    tag: String,
    classes: String,
    id: Option<String>,
    color: Option<crate::gfx::Rgb>,
    background: Option<crate::gfx::Rgb>,
    bold: bool,
    italic: bool,
    center: bool,
}

// หา needle แบบไม่สนตัวพิมพ์เล็กใหญ่ (needle ต้องเป็นตัวเล็ก ASCII)
fn find_ignore_case(html: &str, from: usize, needle: &str) -> Option<usize> {
    let bytes = html.as_bytes();
    let n = needle.as_bytes();
    (from..bytes.len().saturating_sub(n.len() - 1)).find(|&i| bytes[i..i + n.len()].eq_ignore_ascii_case(n))
}

// ข้ามทั้งแท็ก name (นับแท็กชื่อเดียวกันที่ซ้อนข้างในด้วย) คืนตำแหน่งหลังแท็กปิดของมัน
fn skip_element(html: &str, from: usize, name: &str) -> usize {
    let bytes = html.as_bytes();
    let mut depth = 1;
    let mut i = from;
    while let Some(lt) = html[i..].find('<') {
        let at = i + lt;
        let after_name = |start: usize| -> bool {
            start + name.len() <= bytes.len()
                && bytes[start..start + name.len()].eq_ignore_ascii_case(name.as_bytes())
                && bytes.get(start + name.len()).map_or(true, |b| !b.is_ascii_alphanumeric())
        };
        if bytes.get(at + 1) == Some(&b'/') && after_name(at + 2) {
            depth -= 1;
            if depth == 0 {
                return html[at..].find('>').map_or(html.len(), |e| at + e + 1);
            }
        } else if after_name(at + 1) {
            let end = html[at..].find('>').map_or(html.len(), |e| at + e);
            if !html[at..end].ends_with('/') {
                depth += 1;
            }
        }
        i = at + 1;
    }
    html.len()
}

fn emit_text(layout: &mut Layout, raw: &str, style: Style, pre: bool) {
    let text = decode_entities(raw);
    if pre {
        layout.preformatted(&text, style);
    } else {
        layout.text(&text, style);
    }
}

// ไฟล์ข้อความธรรมดา (text/plain): แสดงตามต้นฉบับ
pub fn layout_text(text: &str, cols: usize) -> Page {
    let mut layout = Layout::new(cols);
    layout.preformatted(text, Style::default());
    let mut lines = layout.finish();
    if lines.is_empty() {
        lines.push(Line::new());
    }
    Page { title: String::new(), lines, links: Vec::new(), images: Vec::new(), background: None }
}
