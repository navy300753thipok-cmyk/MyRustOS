// sound.rs — เสียง beep และโน้ต: ออกการ์ดเสียงถ้ามี (audio.rs) ไม่มีก็ใช้ PC speaker (ลำโพงเล็กบนเมนบอร์ด มีมาตั้งแต่ IBM PC ปี 1981)
//
// แนวคิด:
// - ชิปนับเวลา PIT มี 3 ช่อง: ช่อง 0 = timer interrupt ของเรา (pic.rs), ช่อง 2 = ต่อกับลำโพง
//   ตั้งช่อง 2 ให้สร้างคลื่นสี่เหลี่ยม (square wave) ความถี่ f: ตัวหาร = 1193182 / f
//   แล้วเปิดบิต 0 (ปล่อยสัญญาณ PIT เข้าลำโพง) และบิต 1 (เปิดลำโพง) ของพอร์ต 0x61
// - เสียงเป็นแบบ "ดังจนกว่าจะสั่งหยุด" เราจึงจำเวลาที่ต้องหยุดไว้ แล้วให้ desktop เรียก tick() เป็นระยะ
//   (ไม่รอในฟังก์ชัน = ไม่ทำให้หน้าจอค้าง)
// - เครื่องรุ่นใหม่หลายเครื่องไม่มีลำโพงนี้แล้ว หรือส่งเสียงออกลำโพงหลักแทน
//   QEMU จำลองให้ได้ด้วย -audiodev ... -machine pcspk-audiodev=...

use crate::port::{inb, outb};
use crate::spin::SpinLock;
use alloc::string::String;
use alloc::vec::Vec;

const PIT_HZ: u32 = 1_193_182; // ความถี่นาฬิกาของชิป PIT

// เวลา (tick) ที่ต้องปิดเสียง 0 = ไม่มีเสียงค้าง
static STOP_AT: SpinLock<u64> = SpinLock::new(0);

fn tone_on(hz: u32) {
    let divisor = (PIT_HZ / hz.clamp(20, 20_000)) as u16;
    // 0xB6 = ช่อง 2, ส่งตัวหารแบบไบต์ต่ำแล้วไบต์สูง, โหมด 3 (square wave)
    outb(0x43, 0xB6);
    outb(0x42, divisor as u8);
    outb(0x42, (divisor >> 8) as u8);
    let gate = inb(0x61);
    if gate & 3 != 3 {
        outb(0x61, gate | 3);
    }
}

fn tone_off() {
    outb(0x61, inb(0x61) & !3);
}

// ดังความถี่ hz นาน ms มิลลิวินาที (กลับทันที ไม่รอ)
pub fn beep(hz: u32, ms: u64) {
    if crate::audio::ready() && crate::audio::play_once("Beep", &tone(hz, ms, false)) {
        return;
    }
    let mut stop = STOP_AT.lock();
    tone_on(hz);
    *stop = crate::pic::ticks() + (ms * crate::pic::TIMER_HZ / 1000).max(1);
}

// คลื่นเสียงสำหรับการ์ดเสียง 48 kHz ช่องเดียว bell = ค่อย ๆ เบาลงแบบเคาะระฆัง
fn tone(hz: u32, ms: u64, bell: bool) -> Vec<i16> {
    let rate = crate::audio::RATE as u64;
    let n = (rate * ms / 1000) as usize;
    let step = 2.0 * core::f64::consts::PI * hz as f64 / rate as f64;
    let mut fade = 1.0;
    (0..n)
        .map(|i| {
            // ขึ้นและลงนุ่ม ๆ 5 ms หัวท้าย ไม่งั้นได้ยินเสียง "แป๊ก"
            let edge = (i.min(n - 1 - i) as f64 / 240.0).min(1.0);
            if bell {
                fade *= 0.99992;
            }
            let t = i as f64 * step;
            let wave = if bell { crate::audio::sin(t) * 0.8 + crate::audio::sin(t * 2.0) * 0.2 } else { crate::audio::sin(t) };
            (wave * edge * fade * 14000.0) as i16
        })
        .collect()
}

// desktop เรียกทุกรอบ: ถึงเวลาแล้วปิดเสียง
pub fn tick(now: u64) {
    if let Some(mut stop) = STOP_AT.try_lock() {
        if *stop != 0 && now >= *stop {
            tone_off();
            *stop = 0;
        }
    }
}

// ---------- เล่นโน้ต ----------

// ความถี่ของโน้ตในอ็อกเทฟที่ 4 (A4 = 440 Hz มาตรฐานสากล) คูณ 100 เพื่อไม่ต้องใช้ทศนิยม
const OCTAVE4: [(char, u32); 7] = [('C', 26163), ('D', 29366), ('E', 32963), ('F', 34923), ('G', 39200), ('A', 44000), ('B', 49388)];

// "C#5:2" → (ความถี่ Hz หรือ 0 = เงียบ, จำนวนจังหวะ)
fn parse_note(token: &str) -> Option<(u32, u32)> {
    let (name, beats) = match token.split_once(':') {
        Some((n, b)) => (n, b.parse::<u32>().ok()?.clamp(1, 16)),
        None => (token, 1),
    };
    if name == "-" || name == "." {
        return Some((0, beats));
    }
    let mut chars = name.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let mut hz100 = OCTAVE4.iter().find(|(c, _)| *c == letter)?.1;
    let mut octave = 4i32;
    for c in chars {
        match c {
            '#' => hz100 = hz100 * 1059 / 1000, // ครึ่งเสียง = คูณราก 12 ของ 2 (≈ 1.0595)
            'b' => hz100 = hz100 * 1000 / 1059,
            '0'..='8' => octave = c as i32 - '0' as i32,
            _ => return None,
        }
    }
    // อ็อกเทฟสูงขึ้นหนึ่ง = ความถี่สองเท่า
    let hz = if octave >= 4 { hz100 << (octave - 4) } else { hz100 >> (4 - octave) };
    Some((hz / 100, beats))
}

pub fn parse_melody(text: &str) -> Result<Vec<(u32, u32)>, String> {
    text.split_whitespace().map(|t| parse_note(t).ok_or_else(|| alloc::format!("bad note '{}' (use e.g. C D# E5 G:2 -)", t))).collect()
}

// ทำนองตัวอย่างของเราเอง (ไล่บันไดเสียงขึ้นลงแบบระฆัง)
pub const DEMO: &str = "C5 E5 G5 C6:2 - G5 E5 C5:2 - C5 D5 E5 F5 G5:3";

// เล่นทำนอง (เรียกจากงานเบื้องหลัง: หลับระหว่างโน้ต CPU ว่างให้งานอื่น) หนึ่งจังหวะ = beat_ms
pub fn play(notes: &[(u32, u32)], beat_ms: u64) -> String {
    if let Some(stream) = crate::audio::open("Melody", crate::audio::RATE, 1, 0) {
        for (i, &(hz, beats)) in notes.iter().enumerate() {
            let ms = beat_ms * beats as u64;
            let samples = if hz > 0 { tone(hz, ms, true) } else { alloc::vec![0; (crate::audio::RATE as u64 * ms / 1000) as usize] };
            if !crate::audio::write_all(stream, &samples) {
                crate::audio::close(stream);
                return alloc::format!("stopped after {} notes", i);
            }
        }
        crate::audio::finish(stream);
        while crate::audio::exists(stream) && !crate::tasks::should_stop() {
            crate::tasks::sleep(5);
        }
        crate::audio::close(stream);
        return alloc::format!("played {} notes", notes.len());
    }
    for (i, &(hz, beats)) in notes.iter().enumerate() {
        if crate::tasks::should_stop() {
            tone_off();
            return alloc::format!("stopped after {} notes", i);
        }
        let ms = beat_ms * beats as u64;
        if hz > 0 {
            beep(hz, ms * 9 / 10); // เว้นช่วงสั้น ๆ ระหว่างโน้ตจะได้ไม่ติดกันเป็นเสียงยาว
        }
        crate::tasks::sleep((ms * crate::pic::TIMER_HZ / 1000).max(1));
    }
    alloc::format!("played {} notes", notes.len())
}
