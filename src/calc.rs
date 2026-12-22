// calc.rs — เครื่องคิดเลข: ตัวคำนวณนิพจน์ (คำสั่ง calc ใน Terminal และแอป Calculator ใน user/calculator ใช้ไฟล์นี้ร่วมกัน)
//
// แนวคิด: คำนวณ "2+3*(4-1)" ให้ถูกลำดับ (คูณหารก่อนบวกลบ, ในวงเล็บก่อน)
// ใช้วิธี "recursive descent parser" = แบ่งไวยากรณ์เป็นชั้น แต่ละชั้นเป็นฟังก์ชันที่เรียกชั้นที่แน่นกว่า
//   expr   = term   (('+' | '-') term)*        ← บวกลบ (ผูกหลวมสุด ทำทีหลัง)
//   term   = factor (('*' | '/') factor)*      ← คูณหาร
//   factor = ('-' | '+') factor | number | '(' expr ')'   ← ตัวเลข, เครื่องหมายลบหน้าตัวเลข, วงเล็บ
// expr เรียก term, term เรียก factor, factor เจอวงเล็บก็เรียก expr ใหม่ (เรียกตัวเองวนกลับ = recursive)
// ผลคือคูณหารถูกคำนวณก่อนโดยอัตโนมัติ เพราะ term ทำงานเสร็จก่อนที่ expr จะเอาผลไปบวก

use alloc::string::String;

#[derive(Clone, Copy, Debug)]
pub enum CalcError {
    Syntax,       // เขียนไม่ถูก เช่น "2+*3"
    DivideByZero, // หารด้วยศูนย์
    TooBig,       // ผลใหญ่เกินกว่า f64 จะเก็บได้
}

impl CalcError {
    pub fn message(self) -> &'static str {
        match self {
            CalcError::Syntax => "Syntax error",
            CalcError::DivideByZero => "Cannot divide by zero",
            CalcError::TooBig => "Number too big",
        }
    }
}

// ตัวอ่านนิพจน์: ข้อความ (เป็นไบต์) + ตำแหน่งที่อ่านถึง
// <'a> = lifetime: Parser ยืมข้อความมา จึงอยู่ได้ไม่นานกว่าข้อความนั้น
struct Parser<'a> {
    text: &'a [u8],
    pos: usize,
}

type CalcResult = Result<f64, CalcError>;

impl<'a> Parser<'a> {
    // ดูตัวถัดไปโดยข้ามช่องว่าง (ยังไม่ขยับไปข้างหน้า)
    fn peek(&mut self) -> Option<u8> {
        while self.pos < self.text.len() && self.text[self.pos] == b' ' {
            self.pos += 1;
        }
        self.text.get(self.pos).copied()
    }

    fn expr(&mut self) -> CalcResult {
        let mut value = self.term()?;
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    value += self.term()?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    value -= self.term()?;
                }
                _ => return Ok(value),
            }
        }
    }

    fn term(&mut self) -> CalcResult {
        let mut value = self.factor()?;
        loop {
            match self.peek() {
                Some(b'*') | Some(b'x') => {
                    self.pos += 1;
                    value *= self.factor()?;
                }
                Some(b'/') => {
                    self.pos += 1;
                    let divisor = self.factor()?;
                    if divisor == 0.0 {
                        return Err(CalcError::DivideByZero);
                    }
                    value /= divisor;
                }
                _ => return Ok(value),
            }
        }
    }

    fn factor(&mut self) -> CalcResult {
        match self.peek() {
            Some(b'-') => {
                self.pos += 1;
                Ok(-self.factor()?)
            }
            Some(b'+') => {
                self.pos += 1;
                self.factor()
            }
            Some(b'(') => {
                self.pos += 1;
                let value = self.expr()?;
                match self.peek() {
                    Some(b')') => {
                        self.pos += 1;
                        Ok(value)
                    }
                    None => Ok(value), // ลืมปิดวงเล็บตอนท้าย ปิดให้เอง (แบบเครื่องคิดเลขทั่วไป)
                    _ => Err(CalcError::Syntax),
                }
            }
            Some(c) if c.is_ascii_digit() || c == b'.' => Ok(self.number()?),
            _ => Err(CalcError::Syntax),
        }
    }

    // อ่านตัวเลขเช่น 12.75 ทีละหลัก: ส่วนจำนวนเต็ม value*10 + หลักใหม่, ส่วนทศนิยมหารด้วย 10, 100, ...
    fn number(&mut self) -> CalcResult {
        let mut value = 0.0;
        let mut digits = 0;
        while let Some(&c) = self.text.get(self.pos) {
            if !c.is_ascii_digit() {
                break;
            }
            value = value * 10.0 + (c - b'0') as f64;
            digits += 1;
            self.pos += 1;
        }
        if self.text.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            let mut scale = 0.1;
            while let Some(&c) = self.text.get(self.pos) {
                if !c.is_ascii_digit() {
                    break;
                }
                value += (c - b'0') as f64 * scale;
                scale /= 10.0;
                digits += 1;
                self.pos += 1;
            }
        }
        if digits == 0 { Err(CalcError::Syntax) } else { Ok(value) } // "." เฉย ๆ ไม่ใช่ตัวเลข
    }
}

// คำนวณข้อความทั้งก้อน เช่น evaluate("2+3*4") = Ok(14.0)
pub fn evaluate(text: &str) -> CalcResult {
    let mut parser = Parser { text: text.as_bytes(), pos: 0 };
    let value = parser.expr()?;
    if parser.peek().is_some() {
        return Err(CalcError::Syntax); // อ่านไม่หมด แปลว่ามีอะไรเกินมา เช่น "2 3"
    }
    if !value.is_finite() {
        return Err(CalcError::TooBig); // is_finite = ไม่ใช่อนันต์และไม่ใช่ NaN
    }
    Ok(value)
}

// แสดงตัวเลขให้อ่านง่าย: 14 (ไม่ใช่ 14.0), 0.3 (ไม่ใช่ 0.30000000000000004), 1.5e20
pub fn format_number(value: f64) -> String {
    if value == 0.0 {
        return String::from("0"); // รวม -0 ด้วย
    }
    let magnitude = if value < 0.0 { -value } else { value };
    if magnitude < 1e15 && value == (value as i64) as f64 {
        return alloc::format!("{}", value as i64); // เป็นจำนวนเต็ม แสดงแบบไม่มีจุด
    }
    if magnitude >= 1e15 || magnitude < 1e-9 {
        // ใหญ่หรือเล็กมาก: ใช้รูปแบบวิทยาศาสตร์ เช่น 1.5e20 แล้วตัดศูนย์ท้ายส่วนหน้า e ออก
        let text = alloc::format!("{:.9e}", value);
        if let Some((mantissa, exponent)) = text.split_once('e') {
            let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
            return alloc::format!("{}e{}", mantissa, exponent);
        }
        return text;
    }
    // ทศนิยม 10 ตำแหน่งแล้วตัดศูนย์ท้าย: ซ่อนความคลาดเคลื่อนเล็ก ๆ ของเลขทศนิยมฐานสองในคอมพิวเตอร์
    let text = alloc::format!("{:.10}", value);
    String::from(text.trim_end_matches('0').trim_end_matches('.'))
}
