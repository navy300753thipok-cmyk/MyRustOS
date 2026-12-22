// css.rs — CSS แบบพื้นฐาน: อ่านกฎจาก <style> และ style="..." แล้วบอกว่าแท็กหนึ่ง ๆ ควรหน้าตาแบบไหน
//
// แนวคิด:
// - CSS = รายการ "กฎ": ตัวเลือก (selector) { คุณสมบัติ: ค่า; ... } เช่น  .note b { color: red }
//   แปลว่า แท็ก <b> ที่อยู่ข้างในอะไรสักอย่างที่มี class="note" ให้เป็นสีแดง
// - หลายกฎชนกัน: กฎที่ "เจาะจงกว่า" ชนะ (id > class > ชื่อแท็ก) เท่ากันแล้วตัวที่เขียนทีหลังชนะ
//   style="..." ในแท็กเองชนะทุกกฎ
// - เรารองรับแค่ส่วนที่จัดหน้าแบบบรรทัดของเราแสดงได้: สีตัวอักษร สีพื้น ตัวหนา ตัวเอียง จัดกลาง ซ่อน
//   ไม่รองรับ: ตำแหน่ง/ขนาดกล่อง, ฟอนต์, @media, ตัวเลือกพี่น้อง (+ ~), :hover ฯลฯ (ข้ามกฎพวกนั้นไปเลย)

use crate::gfx::Rgb;
use alloc::string::String;
use alloc::vec::Vec;

// ผลของ CSS ต่อแท็กหนึ่ง (None = ไม่ได้กำหนด ใช้ของเดิม)
#[derive(Clone, Copy, Default)]
pub struct Decl {
    pub color: Option<Rgb>,
    pub background: Option<Rgb>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub hidden: Option<bool>,
    pub center: Option<bool>,
}

impl Decl {
    // ค่าที่ other กำหนดทับค่าของเรา
    pub fn merge(&mut self, other: &Decl) {
        self.color = other.color.or(self.color);
        self.background = other.background.or(self.background);
        self.bold = other.bold.or(self.bold);
        self.italic = other.italic.or(self.italic);
        self.hidden = other.hidden.or(self.hidden);
        self.center = other.center.or(self.center);
    }
}

// ตัวเลือกหนึ่งท่อน เช่น div.note#top (ไม่มีช่องว่าง)
#[derive(Default)]
struct Compound {
    tag: Option<String>,
    classes: Vec<String>,
    id: Option<String>,
}

impl Compound {
    fn matches(&self, e: &Element) -> bool {
        self.tag.as_ref().map_or(true, |t| *t == e.tag)
            && self.id.as_ref().map_or(true, |id| Some(id.as_str()) == e.id)
            && self.classes.iter().all(|c| e.classes.split_ascii_whitespace().any(|x| x == c))
    }
}

struct Rule {
    parts: Vec<Compound>, // ตัวสุดท้าย = แท็กเอง ตัวก่อนหน้า = บรรพบุรุษ (อยู่ข้างนอก)
    specificity: u32,
    decl: Decl,
}

// แท็กหนึ่งตัว (ใช้ตอนเทียบกับตัวเลือก)
pub struct Element<'a> {
    pub tag: &'a str,
    pub classes: &'a str,
    pub id: Option<&'a str>,
}

#[derive(Default)]
pub struct Sheet {
    rules: Vec<Rule>,
}

impl Sheet {
    // อ่านข้อความ CSS ทั้งก้อน (เนื้อหาใน <style>)
    pub fn parse(&mut self, text: &str) {
        let text = strip_comments(text);
        let mut rest = text.as_str();
        while let Some(open) = rest.find('{') {
            let selectors = rest[..open].trim();
            if selectors.starts_with('@') {
                // @media @font-face @keyframes ฯลฯ: ข้ามทั้งบล็อก (นับวงเล็บปีกกาซ้อน)
                let mut depth = 0;
                let mut end = rest.len();
                for (i, c) in rest[open..].char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                end = open + i + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                rest = &rest[end..];
                continue;
            }
            let Some(close) = rest[open..].find('}') else { break };
            let decl = parse_declarations(&rest[open + 1..open + close]);
            for selector in selectors.split(',') {
                if let Some(parts) = parse_selector(selector.trim()) {
                    if self.rules.len() < 4000 {
                        let specificity = parts.iter().map(|p| p.id.is_some() as u32 * 100 + p.classes.len() as u32 * 10 + p.tag.is_some() as u32).sum();
                        self.rules.push(Rule { parts, specificity, decl });
                    }
                }
            }
            rest = &rest[open + close + 1..];
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    // แท็กนี้ (element) ที่อยู่ข้างใน ancestors (ตัวนอกสุดก่อน) ได้ผล CSS อะไร
    pub fn compute(&self, element: &Element, ancestors: &[Element]) -> Decl {
        let mut matched: Vec<(u32, usize)> = Vec::new();
        for (order, rule) in self.rules.iter().enumerate() {
            let Some((last, outer)) = rule.parts.split_last() else { continue };
            if !last.matches(element) {
                continue;
            }
            // บรรพบุรุษ: ไล่จากตัวใกล้สุดออกไป หาให้เจอครบตามลำดับ
            let mut want = outer.iter().rev();
            let mut next = want.next();
            for a in ancestors.iter().rev() {
                match next {
                    Some(p) if p.matches(a) => next = want.next(),
                    _ => {}
                }
                if next.is_none() {
                    break;
                }
            }
            if next.is_none() {
                matched.push((rule.specificity, order));
            }
        }
        matched.sort(); // เจาะจงน้อยก่อน ตัวที่มาทีหลังทับตัวก่อน
        let mut decl = Decl::default();
        for (_, order) in matched {
            decl.merge(&self.rules[order].decl);
        }
        decl
    }
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = rest[start + 2..].find("*/").map_or("", |e| &rest[start + 2 + e + 2..]);
    }
    out.push_str(rest);
    out
}

// "div.note > b" → [div.note, b]  (> ถือว่าเหมือนช่องว่าง) คืน None ถ้ามีของที่เราไม่รองรับ
fn parse_selector(selector: &str) -> Option<Vec<Compound>> {
    if selector.is_empty() || selector.contains(|c| matches!(c, ':' | '[' | '+' | '~')) {
        return None;
    }
    let mut parts = Vec::new();
    for word in selector.replace('>', " ").split_ascii_whitespace() {
        let mut compound = Compound::default();
        let mut current = String::new();
        let mut kind = 't'; // t = ชื่อแท็ก, . = class, # = id
        let flush = |kind: char, current: &mut String, compound: &mut Compound| {
            if current.is_empty() {
                return;
            }
            let value = core::mem::take(current);
            match kind {
                '.' => compound.classes.push(value),
                '#' => compound.id = Some(value),
                _ if value != "*" => compound.tag = Some(value.to_ascii_lowercase()),
                _ => {}
            }
        };
        for c in word.chars() {
            if c == '.' || c == '#' {
                flush(kind, &mut current, &mut compound);
                kind = c;
            } else {
                current.push(c);
            }
        }
        flush(kind, &mut current, &mut compound);
        parts.push(compound);
    }
    if parts.is_empty() || parts.len() > 8 { None } else { Some(parts) }
}

// "color: red; font-weight: bold" → Decl
pub fn parse_declarations(text: &str) -> Decl {
    let mut decl = Decl::default();
    for item in text.split(';') {
        let Some((key, value)) = item.split_once(':') else { continue };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().trim_end_matches("!important").trim().to_ascii_lowercase();
        match key.as_str() {
            "color" => decl.color = parse_color(&value).or(decl.color),
            "background-color" => decl.background = parse_color(&value).or(decl.background),
            // background: แบบย่อ หยิบคำที่เป็นสีมาใช้ (ถ้ามี url(...) = รูปพื้นหลัง เราวาดไม่ได้ ข้าม)
            "background" if !value.contains("url(") && !value.contains("gradient") => {
                decl.background = value.split_ascii_whitespace().find_map(parse_color).or(decl.background)
            }
            "font-weight" => decl.bold = Some(value == "bold" || value == "bolder" || value.parse::<u32>().map_or(false, |w| w >= 600)),
            "font-style" => decl.italic = Some(value == "italic" || value == "oblique"),
            "display" => decl.hidden = Some(value == "none"),
            "visibility" => decl.hidden = Some(value == "hidden" || value == "collapse"),
            "text-align" => decl.center = Some(value == "center"),
            _ => {}
        }
    }
    decl
}

// สี: #rgb #rrggbb rgb(r, g, b) rgba(...) หรือชื่อสีที่ใช้บ่อย  (โปร่งใส = None)
pub fn parse_color(value: &str) -> Option<Rgb> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        let digit = |i: usize| u8::from_str_radix(hex.get(i..i + 1)?, 16).ok();
        let pair = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        return match hex.len() {
            3 | 4 => Some(Rgb(digit(0)? * 17, digit(1)? * 17, digit(2)? * 17)),
            6 | 8 => Some(Rgb(pair(0)?, pair(2)?, pair(4)?)),
            _ => None,
        };
    }
    if let Some(inside) = value.strip_prefix("rgba(").or_else(|| value.strip_prefix("rgb(")) {
        let inside = inside.trim_end_matches(')');
        let mut numbers = inside.split(|c: char| c == ',' || c == ' ' || c == '/').filter(|s| !s.is_empty());
        let mut channel = || -> Option<u8> {
            let s = numbers.next()?;
            Some(match s.strip_suffix('%') {
                Some(p) => (p.parse::<f32>().ok()?.clamp(0.0, 100.0) * 2.55) as u8,
                None => s.parse::<f32>().ok()?.clamp(0.0, 255.0) as u8,
            })
        };
        let color = Rgb(channel()?, channel()?, channel()?);
        // alpha = 0 = ใส ไม่นับเป็นสี
        if let Some(alpha) = numbers.next().and_then(|a| a.parse::<f32>().ok()) {
            if alpha < 0.1 {
                return None;
            }
        }
        return Some(color);
    }
    Some(match value {
        "black" => Rgb(0, 0, 0),
        "white" => Rgb(255, 255, 255),
        "red" => Rgb(255, 0, 0),
        "green" => Rgb(0, 128, 0),
        "blue" => Rgb(0, 0, 255),
        "yellow" => Rgb(255, 255, 0),
        "orange" => Rgb(255, 165, 0),
        "purple" => Rgb(128, 0, 128),
        "gray" | "grey" => Rgb(128, 128, 128),
        "silver" => Rgb(192, 192, 192),
        "maroon" => Rgb(128, 0, 0),
        "navy" => Rgb(0, 0, 128),
        "teal" => Rgb(0, 128, 128),
        "olive" => Rgb(128, 128, 0),
        "lime" => Rgb(0, 255, 0),
        "aqua" | "cyan" => Rgb(0, 255, 255),
        "fuchsia" | "magenta" => Rgb(255, 0, 255),
        "brown" => Rgb(165, 42, 42),
        "pink" => Rgb(255, 192, 203),
        "darkred" => Rgb(139, 0, 0),
        "darkgreen" => Rgb(0, 100, 0),
        "darkblue" => Rgb(0, 0, 139),
        "darkgray" | "darkgrey" => Rgb(169, 169, 169),
        "lightgray" | "lightgrey" => Rgb(211, 211, 211),
        "lightblue" => Rgb(173, 216, 230),
        "lightyellow" => Rgb(255, 255, 224),
        "gold" => Rgb(255, 215, 0),
        "crimson" => Rgb(220, 20, 60),
        "steelblue" => Rgb(70, 130, 180),
        "whitesmoke" => Rgb(245, 245, 245),
        "beige" => Rgb(245, 245, 220),
        _ => return None, // transparent, inherit, ชื่ออื่น ๆ
    })
}

// สีสองสีต่างกันพอให้อ่านออกไหม (ตัวหนังสือขาวบนพื้นขาว = อ่านไม่ได้ ใช้สีปกติแทน)
pub fn readable(fg: Rgb, bg: Rgb) -> bool {
    let light = |c: Rgb| (c.0 as i32 * 299 + c.1 as i32 * 587 + c.2 as i32 * 114) / 1000;
    (light(fg) - light(bg)).abs() >= 70
}
