// anim.rs — แอนิเมชันของหน้าต่าง: เปิด ปิด ย่อ คืนจากแถบ ขยาย
//
// แนวคิด:
// - ถ่ายภาพหน้าต่างไว้ใบเดียวตอนเริ่ม แล้วเลื่อน/ย่อ/ทำให้จาง "ภาพ" นั้น แอปจึงไม่ต้องวาดใหม่ทุกเฟรม
// - หน้าต่างจริงเปลี่ยนทันทีตั้งแต่เริ่ม (พิมพ์หรือคลิกได้เลย ไม่ต้องรอ) ภาพเป็นแค่ของที่ตาเห็น
// - จับเวลาทุกเฟรม: วาดไม่ทันสองครั้ง = เลิกทันทีและพักแอนิเมชันไว้ 30 วินาที เครื่องช้าต้องไม่ยิ่งช้า

use crate::gfx::Rect;
use alloc::vec::Vec;

const SLOW_US: u64 = 10_000; // หนึ่งเฟรม = 1/100 วินาที
const PAUSE: u64 = 30 * crate::pic::TIMER_HZ;

pub struct Anim {
    pub slot: Option<usize>, // หน้าต่างจริงที่ซ่อนไว้ระหว่างนี้ (ปิด/ย่อ = ไม่มี)
    pub picture: Vec<u32>,
    pub size: (usize, usize),
    pub rect: Rect, // กรอบของภาพตอนนี้ (คำนวณใน step ไม่ใช่ตอนวาด: หลายคอร์วาดพร้อมกันต้องเห็นค่าเดียวกัน)
    pub alpha: u32, // 0-256
    from: (Rect, u32),
    to: (Rect, u32),
    start: u64,
    length: u64,
    pub slow: u32,
}

impl Anim {
    pub fn new(slot: Option<usize>, picture: Vec<u32>, size: (usize, usize), from: (Rect, u32), to: (Rect, u32), length: u64) -> Anim {
        Anim { slot, picture, size, rect: from.0, alpha: from.1, from, to, start: crate::pic::ticks(), length, slow: 0 }
    }

    // ขยับไปตามเวลา คืน false = จบแล้ว
    pub fn step(&mut self, now: u64) -> bool {
        let passed = now.saturating_sub(self.start);
        if passed >= self.length || self.slow >= 2 {
            return false;
        }
        // ease-out: เร็วตอนต้น ค่อย ๆ หยุดตอนท้าย (1 - (1 - t)^3) ใช้เลขเต็ม 0-256 แทนทศนิยม
        let left = 256 - (passed * 256 / self.length) as i32;
        let t = 256 - left * left * left / 65536;
        let between = |a: i32, b: i32| a + (b - a) * t / 256;
        let (a, b) = (self.from.0, self.to.0);
        self.rect = Rect::new(between(a.x, b.x), between(a.y, b.y), between(a.w, b.w).max(1), between(a.h, b.h).max(1));
        self.alpha = between(self.from.1 as i32, self.to.1 as i32) as u32;
        true
    }
}

// กรอบเดิมย่อเหลือ 90% ตรงกลางที่เดิม
pub fn smaller(r: Rect) -> Rect {
    Rect::new(r.x + r.w / 20, r.y + r.h / 20, r.w - r.w / 10, r.h - r.h / 10)
}

// จับเวลาเป็นไมโครวินาทีด้วยตัวนับของ CPU (rdtsc) เทียบความเร็วกับ timer ตั้งแต่เปิดเครื่อง
pub struct Meter {
    first: (u64, u64), // (ตัวนับ CPU, tick)
    paused_until: u64,
    pub frames: u64,
    pub late: u64,
    pub worst: u64,
}

pub fn cycles() -> u64 {
    // SAFETY: CPU 64 บิตทุกตัวมีคำสั่งนี้ (desktop อยู่คอร์ 0 เสมอ ค่าจึงมาจากคอร์เดียวกัน)
    unsafe { core::arch::x86_64::_rdtsc() }
}

// รอบ CPU → ไมโครวินาที (วัดความเร็วนาฬิกาจากช่วงที่เปิดเครื่องมา ใช้ได้หลังบูตสักครู่)
pub fn micros(count: u64) -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    static FIRST: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    let (now, tick) = (cycles(), crate::pic::ticks());
    if FIRST[0].load(Ordering::Relaxed) == 0 {
        FIRST[1].store(tick, Ordering::Relaxed);
        FIRST[0].store(now, Ordering::Relaxed);
    }
    let ticks = tick - FIRST[1].load(Ordering::Relaxed);
    let per_tick = (now - FIRST[0].load(Ordering::Relaxed)) / ticks.max(1);
    if ticks == 0 || per_tick == 0 { 0 } else { (count as u128 * (1_000_000 / crate::pic::TIMER_HZ) as u128 / per_tick as u128) as u64 }
}

impl Meter {
    pub const fn new() -> Meter {
        Meter { first: (0, 0), paused_until: 0, frames: 0, late: 0, worst: 0 }
    }

    pub fn start(&mut self) {
        self.first = (cycles(), crate::pic::ticks());
    }

    pub fn allowed(&self) -> bool {
        crate::pic::ticks() >= self.paused_until
    }

    pub fn pause(&mut self) {
        self.paused_until = crate::pic::ticks() + PAUSE;
    }

    // วาดเฟรมที่มีของเคลื่อนไหวเสร็จ ใช้ไป used รอบ CPU คืน true = ช้าเกินไป
    pub fn frame(&mut self, used: u64) -> bool {
        let now = crate::pic::ticks();
        let per_tick = cycles().saturating_sub(self.first.0) / now.saturating_sub(self.first.1).max(1);
        let us = used * (1_000_000 / crate::pic::TIMER_HZ) / per_tick.max(1);
        self.frames += 1;
        self.worst = self.worst.max(us);
        if us > SLOW_US {
            self.late += 1;
        }
        us > SLOW_US
    }
}
