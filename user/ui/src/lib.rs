// ui — ชุดเครื่องมือสำหรับแอปที่มีหน้าต่าง (รันใน ring 3 แยกจากเคอร์เนล)
//
// แนวคิด:
// - โค้ดวาดรูป (gfx.rs) และฟอนต์ใช้ไฟล์เดียวกับเคอร์เนล: #[path] บอก Rust ว่าโมดูลนี้อยู่ที่ไฟล์ไหน
//   แอปจึงหน้าตาเหมือนตอนที่ยังอยู่ในเคอร์เนลทุกจุด แต่ทำงานในหน่วยความจำของตัวเอง พังก็ไม่กระทบระบบ
// - แอปวาดลงบัฟเฟอร์ของตัวเอง แล้วส่งทั้งภาพให้เคอร์เนลด้วย system call present
// - run() = "event loop": รอเหตุการณ์ → ส่งให้แอป → วาดใหม่ถ้าจำเป็น วนไปจนผู้ใช้ปิดหน้าต่าง
#![no_std]
extern crate alloc;

#[path = "../../../src/font.rs"]
pub mod font;
#[path = "../../../src/font_thai.rs"]
pub mod font_thai;
#[allow(dead_code)]
#[path = "../../../src/gfx.rs"]
pub mod gfx;
#[allow(dead_code)]
#[path = "../../../src/theme.rs"]
pub mod theme; // สีชุดเดียวกับแอปในเคอร์เนล
// ฟอนต์เรียบยังมีเฉพาะในเคอร์เนล (ข้อมูล 200 KB ต่อแอปใหญ่เกินไป): ในแอป gfx.rs จึงใช้ฟอนต์พิกเซลเสมอ
#[allow(dead_code)]
mod smooth {
    pub enum Face {
        Text,
        Bold,
        Big,
    }
    pub fn on() -> bool {
        false
    }
    pub fn draw(_: &mut crate::gfx::Canvas, _: i32, _: i32, _: &str, _: crate::gfx::Rgb, _: Face) -> i32 {
        0
    }
    pub fn width(_: &str, _: Face) -> i32 {
        0
    }
}
mod memory;
pub mod rtc;

pub mod keyboard {
    // แป้นที่แอปได้รับ (ชื่อเดียวกับ Key ของเคอร์เนล)
    #[derive(Clone, Copy, PartialEq, Debug)]
    pub enum Key {
        Char(char),
        Up,
        Down,
        Left,
        Right,
        Home,
        End,
        Delete,
        PageUp,
        PageDown,
        Escape,
        Ctrl(char),
    }
}

// นาฬิกานับ 100 ครั้งต่อวินาที (เท่ากับ tick ของเคอร์เนล)
pub mod pic {
    pub fn ticks() -> u64 {
        rt::uptime_ms() / 10
    }
}

use gfx::{Canvas, PixelFormat};
use keyboard::Key;

// trait = ข้อตกลงว่าแอปทุกตัวต้องมีฟังก์ชันเหล่านี้ run() จึงใช้ได้กับทุกแอป
pub trait App {
    fn key(&mut self, key: Key);
    fn click(&mut self, x: i32, y: i32);
    fn update(&mut self, now: u64) -> bool; // เรียกเป็นระยะ คืน true = ต้องวาดใหม่
    fn draw(&self, c: &mut Canvas);
    // สองอันนี้มีตัวเดิมให้แล้ว (ไม่ทำอะไร) แอปที่ไม่ใช้จึงไม่ต้องเขียน คืน true = ต้องวาดใหม่
    fn hover(&mut self, _x: i32, _y: i32) -> bool {
        false
    }
    fn wheel(&mut self, _lines: i32) -> bool {
        false
    }
}

// ตรงกับ Event ใน src/usergfx.rs ทุกไบต์
#[repr(C)]
#[derive(Default)]
struct Event {
    kind: u32,
    x: i32,
    y: i32,
    button: i32,
    key: u32,
    mods: u32,
    w: i32,
    h: i32,
}

const CREATE: u64 = 18;
const PRESENT: u64 = 19;
const NEXT_EVENT: u64 = 20;
const FIXED_SIZE: u64 = 1 << 32; // ผู้ใช้ปรับขนาดหน้าต่างนี้ไม่ได้

fn to_key(e: &Event) -> Option<Key> {
    if e.mods & 1 != 0 {
        return char::from_u32(e.key).map(Key::Ctrl);
    }
    Some(match e.key {
        13 => Key::Char('\n'),
        27 => Key::Escape,
        127 => Key::Delete,
        0x1001 => Key::Left,
        0x1002 => Key::Right,
        0x1003 => Key::Up,
        0x1004 => Key::Down,
        0x1005 => Key::Home,
        0x1006 => Key::End,
        0x1007 => Key::PageUp,
        0x1008 => Key::PageDown,
        c => Key::Char(char::from_u32(c)?),
    })
}

// เปิดหน้าต่างขนาดตายตัวแล้วรันแอปจนผู้ใช้ปิด (A: App = ชนิดอะไรก็ได้ที่ทำตามข้อตกลง App)
pub fn run<A: App>(title: &str, w: i32, h: i32, mut app: A) -> i32 {
    let id = rt::syscall(CREATE, w as u64, h as u64, title.as_ptr() as u64, title.len() as u64 | FIXED_SIZE);
    if id < 0 {
        rt::println!("cannot open a window (error {})", -id);
        return 1;
    }
    let mut pixels = alloc::vec![0u32; (w * h) as usize];
    let format = PixelFormat { red_shift: 16, green_shift: 8, blue_shift: 0 };
    let mut changed = true;
    loop {
        if changed {
            app.draw(&mut Canvas::new(&mut pixels, w as usize, h as usize, w as usize, format));
            rt::syscall(PRESENT, id as u64, pixels.as_ptr() as u64, 0, w as u64 | (h as u64) << 32);
        }
        let mut event = Event::default();
        let got = rt::syscall(NEXT_EVENT, id as u64, &mut event as *mut Event as u64, 40, 0);
        if got < 0 {
            return 0; // หน้าต่างหายไปแล้ว
        }
        changed = false;
        if got > 0 {
            match event.kind {
                1 => changed = app.hover(event.x, event.y),
                4 => changed = app.wheel(event.button),
                2 if event.button == 1 => {
                    app.click(event.x, event.y);
                    changed = true;
                }
                5 => {
                    if let Some(key) = to_key(&event) {
                        app.key(key);
                        changed = true;
                    }
                }
                7 => return 0, // ผู้ใช้กด ✕
                _ => {}
            }
        }
        changed |= app.update(pic::ticks());
    }
}
