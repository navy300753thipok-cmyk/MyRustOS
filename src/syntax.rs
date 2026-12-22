// syntax.rs — แยกโค้ดหนึ่งบรรทัดเป็นชิ้น ๆ (คำสั่ง ข้อความ ตัวเลข คอมเมนต์ ...) ให้ Text Editor ใส่สี
//
// แนวคิด:
// - ขั้นแรกของทุกตัวแปลภาษาคือ "lexer": อ่านตัวอักษรทีละตัวแล้วตัดเป็นชิ้น (token) ไฟล์นี้คือ lexer แบบย่อ
//   ไม่ต้องเข้าใจโปรแกรม แค่รู้ว่าชิ้นนี้เป็นชนิดไหน
// - บางชิ้นยาวข้ามบรรทัด (""" ของ Python, /* ของ C) จึงต้องส่ง "สถานะ" จากท้ายบรรทัดหนึ่งไปต้นบรรทัดถัดไป
//   Editor จำสถานะต้นบรรทัดไว้ทุกบรรทัด วาดกลางไฟล์ได้เลยโดยไม่ต้องอ่านจากต้นไฟล์ใหม่

use crate::gfx::Rgb;
use crate::theme::{Tone, TEXT};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Plain,
    Keyword,
    Builtin,
    Text,
    Number,
    Comment,
    Name, // ชื่อที่ถูกเรียกหรือเพิ่งประกาศ: print(...), def hello
    Mark, // @decorator, #[attribute], $ตัวแปร, #include
}

impl Kind {
    pub fn color(self) -> Rgb {
        match self {
            Kind::Plain => TEXT,
            Kind::Keyword => Tone(Rgb(198, 146, 255), Rgb(150, 40, 180)),
            Kind::Builtin => Tone(Rgb(92, 204, 214), Rgb(0, 116, 140)),
            Kind::Text => Tone(Rgb(152, 208, 122), Rgb(40, 124, 40)),
            Kind::Number => Tone(Rgb(240, 176, 104), Rgb(176, 88, 0)),
            Kind::Comment => Tone(Rgb(142, 148, 162), Rgb(110, 116, 128)),
            Kind::Name => Tone(Rgb(112, 178, 255), Rgb(20, 92, 200)),
            Kind::Mark => Tone(Rgb(236, 210, 110), Rgb(140, 106, 0)),
        }
        .now()
    }
}

// สถานะที่ต้นบรรทัด: 0 = ปกติ, 1 = ใน /* */ (Rust ซ้อนกันได้: จำนวนชั้น), TRIPLE + ตัวคำพูด = ใน """ หรือ '''
pub type State = u8;
const TRIPLE: u8 = 0x80;

#[derive(Clone, Copy, PartialEq)]
pub enum Language {
    Python,
    Rust,
    C,
    Script, // JavaScript, JSON
    Shell,
    Lua,
}

// ดูจากนามสกุล ไม่มีก็ดูบรรทัดแรก (#!/bin/sh) None = ข้อความธรรมดา ไม่ใส่สี
pub fn language(name: &str, first: &str) -> Option<Language> {
    let base = crate::fs::base_name(name).to_lowercase();
    Some(match base.rsplit_once('.').map(|(_, e)| e) {
        Some("py" | "pyw") => Language::Python,
        Some("rs") => Language::Rust,
        Some("c" | "h" | "cpp" | "hpp" | "cc") => Language::C,
        Some("js" | "ts" | "json" | "mjs") => Language::Script,
        Some("sh") => Language::Shell,
        Some("lua") => Language::Lua,
        _ if first.starts_with("#!") && first.contains("python") => Language::Python,
        _ if first.starts_with("#!") && first.ends_with("sh") => Language::Shell,
        _ => return None,
    })
}

const PYTHON: &str = " False None True and as assert async await break class continue def del elif else except finally for from global if import in is lambda match case nonlocal not or pass raise return try while with yield ";
const PYTHON_BUILTIN: &str = " abs all any ascii bin bool bytearray bytes callable chr classmethod complex dict dir divmod enumerate eval exec filter float format frozenset getattr hasattr hash help hex id input int isinstance issubclass iter len list map max min next object oct open ord pow print property range repr reversed round self set setattr slice sorted staticmethod str sum super tuple type vars zip Exception ValueError TypeError KeyError IndexError OSError RuntimeError ";
const RUST: &str = " as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while ";
const RUST_BUILTIN: &str = " bool char str u8 u16 u32 u64 u128 usize i8 i16 i32 i64 i128 isize f32 f64 String Vec Option Some None Result Ok Err Box Arc Rc ";
const C: &str = " auto break case const continue default do else enum extern for goto if inline register return sizeof static struct switch typedef union volatile while class namespace new delete public private protected template this using virtual true false NULL nullptr ";
const C_BUILTIN: &str = " bool char double float int long short signed unsigned void size_t ssize_t uint8_t uint16_t uint32_t uint64_t int8_t int16_t int32_t int64_t ";
const SCRIPT: &str = " async await break case catch class const continue default delete do else export extends false finally for from function if import in instanceof let new null of return static super switch this throw true try typeof undefined var void while yield ";
const SCRIPT_BUILTIN: &str = " Array Boolean Date Error JSON Map Math Number Object Promise RegExp Set String console document window ";
const SHELL: &str = " if then else elif fi for while until do done case esac in function return break continue exit local export set unset shift ";
const SHELL_BUILTIN: &str = " echo cd read printf test ls cat grep sed awk cp mv rm mkdir curl python3 pip sudo ";
const LUA: &str = " and break do else elseif end false for function goto if in local nil not or repeat return then true until while ";
const LUA_BUILTIN: &str = " print pairs ipairs type tostring tonumber require string table math io os error pcall self ";

impl Language {
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Language::Python => (PYTHON, PYTHON_BUILTIN),
            Language::Rust => (RUST, RUST_BUILTIN),
            Language::C => (C, C_BUILTIN),
            Language::Script => (SCRIPT, SCRIPT_BUILTIN),
            Language::Shell => (SHELL, SHELL_BUILTIN),
            Language::Lua => (LUA, LUA_BUILTIN),
        }
    }

    fn line_comment(self) -> &'static str {
        match self {
            Language::Python | Language::Shell => "#",
            Language::Lua => "--",
            _ => "//",
        }
    }

    fn block_comments(self) -> bool {
        matches!(self, Language::Rust | Language::C | Language::Script)
    }
}

// " word " อยู่ในรายการไหม (รายการคั่นด้วยช่องว่าง)
fn listed(list: &str, word: &str) -> bool {
    list.match_indices(word).any(|(i, _)| i > 0 && list.as_bytes()[i - 1] == b' ' && list.as_bytes().get(i + word.len()) == Some(&b' '))
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80 // ไบต์ของตัวไทย: รวมเป็นคำเดียว ไม่ตัดกลางตัว
}

// ตัดหนึ่งบรรทัด เรียก each(ต้น, ท้าย, ชนิด) ตามลำดับ คืนสถานะที่ต้นบรรทัดถัดไป
// ทุกจุดตัดอยู่ที่ตัว ASCII เสมอ จึงไม่ผ่ากลางตัว UTF-8
pub fn scan(language: Language, line: &str, state: State, mut each: impl FnMut(usize, usize, Kind)) -> State {
    let b = line.as_bytes();
    let at = |i: usize, what: &str| b.get(i..).is_some_and(|rest| rest.starts_with(what.as_bytes()));
    let mut state = state;
    let mut i = 0;
    let mut declares = false; // คำก่อนหน้าเป็น def / fn / class: คำถัดไปคือชื่อ
    while i < b.len() || state != 0 {
        let start = i;
        if state & TRIPLE != 0 {
            // ใน """ ... """: หาตัวปิด
            let quote = state & !TRIPLE;
            while i < b.len() && !(b[i] == quote && b.get(i + 1) == Some(&quote) && b.get(i + 2) == Some(&quote)) {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            let closed = i < b.len();
            i = if closed { i + 3 } else { b.len() };
            each(start, i, Kind::Text);
            if !closed {
                return state;
            }
            state = 0;
            continue;
        }
        if state > 0 {
            while i < b.len() && state > 0 {
                if at(i, "*/") {
                    state -= 1;
                    i += 2;
                } else if language == Language::Rust && at(i, "/*") && state < 100 {
                    state += 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            each(start, i, Kind::Comment);
            if state > 0 {
                return state;
            }
            continue;
        }
        let c = b[i];
        // # ใน shell เป็นคอมเมนต์เฉพาะเมื่ออยู่ต้นคำ ($# และ a#b ไม่ใช่)
        if at(i, language.line_comment()) && (language != Language::Shell || i == 0 || b[i - 1] == b' ') {
            each(i, b.len(), Kind::Comment);
            return 0;
        }
        if language.block_comments() && at(i, "/*") {
            state = 1;
            each(i, i + 2, Kind::Comment);
            i += 2;
            continue;
        }
        if language == Language::Python && (at(i, "\"\"\"") || at(i, "'''")) {
            each(i, i + 3, Kind::Text);
            i += 3;
            state = TRIPLE | c;
            continue;
        }
        // 'a ของ Rust = lifetime ไม่ใช่ข้อความ: ต้องมีตัวปิดในอีกหนึ่งตัวอักษร หรือเป็น '\n'
        let lifetime = language == Language::Rust && c == b'\'' && b.get(i + 1) != Some(&b'\\') && {
            let next = line[i + 1..].chars().next().map_or(0, |n| n.len_utf8());
            b.get(i + 1 + next) != Some(&b'\'')
        };
        if matches!(c, b'"' | b'\'') && !lifetime || c == b'`' && language == Language::Script {
            i += 1;
            while i < b.len() && b[i] != c {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            // \ ตัวท้ายบรรทัดหรือหน้าตัวไทยอาจพาเลย: ขยับให้ตรงขอบตัวอักษร
            i = (i + 1).min(b.len());
            while !line.is_char_boundary(i) {
                i += 1;
            }
            each(start, i, Kind::Text);
        } else if c.is_ascii_digit() {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.' && b.get(i + 1).is_some_and(|n| n.is_ascii_digit())) {
                i += 1;
            }
            each(start, i, Kind::Number);
        } else if is_word(c) {
            while i < b.len() && is_word(b[i]) {
                i += 1;
            }
            let word = &line[start..i];
            // f"..." r'...' b"..." : ตัวนำหน้าข้อความ
            if i - start <= 2 && matches!(b.get(i), Some(b'"' | b'\'')) && matches!(language, Language::Python | Language::Rust) && word.bytes().all(|p| b"fFrRbBuU".contains(&p)) {
                each(start, i, Kind::Text);
                continue;
            }
            let (keywords, builtins) = language.words();
            let member = start > 0 && b[start - 1] == b'.';
            let kind = if !member && listed(keywords, word) {
                Kind::Keyword
            } else if declares {
                Kind::Name
            } else if !member && listed(builtins, word) {
                Kind::Builtin
            } else if b.get(i) == Some(&b'(') || language == Language::Rust && b.get(i) == Some(&b'!') {
                Kind::Name
            } else {
                Kind::Plain
            };
            declares = kind == Kind::Keyword && matches!(word, "def" | "class" | "fn" | "struct" | "enum" | "trait" | "function");
            each(start, i, kind);
        } else {
            let mark = match language {
                Language::Python => c == b'@' && line[..i].trim().is_empty(),
                Language::Rust => c == b'#' && matches!(b.get(i + 1), Some(b'[' | b'!')),
                Language::C => c == b'#' && line[..i].trim().is_empty(),
                Language::Shell => c == b'$',
                _ => false,
            };
            i += 1;
            if mark {
                while i < b.len() && (is_word(b[i]) || matches!(b[i], b'.' | b'{' | b'}') && language != Language::Rust) {
                    i += 1;
                }
            }
            each(start, i, if mark { Kind::Mark } else { Kind::Plain });
        }
    }
    0
}
