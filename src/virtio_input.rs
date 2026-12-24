// virtio_input.rs — เมาส์ของเครื่องเสมือนที่บอก "ตำแหน่ง" แทน "ขยับไปเท่าไร"
//
// แนวคิด:
// - เมาส์ธรรมดาบอกแค่ว่าขยับไปกี่หน่วย (relative) เครื่องเสมือนจึงต้อง "จับ" เมาส์ไว้ในหน้าต่าง
//   และลูกศรของ OS ข้างในเดินไม่เท่ากับลูกศรของ Windows ข้างนอก
// - virtio-tablet บอกตำแหน่งเป็นสัดส่วนของจอ (absolute, 0-32767) เหมือนปากกาบนกระดานวาดรูป
//   ลูกศรข้างในกับข้างนอกจึงเป็นจุดเดียวกันเสมอ เลื่อนเข้าออกหน้าต่างได้เลย
// - เมื่อใช้คู่กับลูกศรของการ์ดจอ (virtio_gpu.rs) QEMU วาดลูกศรเองตามมือทันที ไม่ต้องรอ OS
// - อุปกรณ์ส่งเหตุการณ์มาเป็นชุด: "x = ...", "y = ...", "ปุ่มซ้ายกด" แล้วปิดท้ายด้วย SYN = จบชุด
//   เราวาง buffer ว่างไว้ล่วงหน้า อุปกรณ์เติมให้ เราอ่านแล้ววางคืน
//
// หลายจอ: มีแท็บเล็ตได้จอละตัว ตัวแรก (ตามลำดับบนบัส PCI) = จอหลัก

use crate::ahci::zeroed_box;
use crate::mouse::Buttons;
use crate::spin::SpinLock;
use crate::virtio::{Piece, Queue, Virtio, VENDOR};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

const DEVICE: u32 = 0x1052; // 0x1040 + ชนิด 18
const EVENTS: usize = 64;

const SYN: u16 = 0;
const KEY: u16 = 1;
const RELATIVE: u16 = 2;
const ABSOLUTE: u16 = 3;

#[repr(C)]
#[derive(Clone, Copy)]
struct Event {
    kind: u16,
    code: u16,
    value: i32,
}

struct Tablet {
    virtio: Virtio,
    queue: Queue,
    events: Box<[Event; EVENTS]>,
    owner: [u8; 64], // หัวโซ่ → buffer ใบไหน
    x: i32,
    y: i32,
    wheel: i32,
    changed: bool,
}

static TABLETS: SpinLock<Vec<Tablet>> = SpinLock::new(Vec::new());
static BUTTONS: SpinLock<Buttons> = SpinLock::new(Buttons { left: false, right: false, middle: false });
static FOUND: AtomicBool = AtomicBool::new(false);

impl Tablet {
    fn open(device: &crate::pci::Device) -> Option<Tablet> {
        let virtio = Virtio::open(device, 0)?;
        // ถามว่ารู้จักแกน x, y แบบตำแหน่งไหม (คีย์บอร์ดกับเมาส์ธรรมดาก็เป็น virtio-input เหมือนกัน เราไม่เอา)
        virtio.set_config8(0, 0x11); // ถามรายการเหตุการณ์
        virtio.set_config8(1, ABSOLUTE as u8);
        let absolute = virtio.config8(2) > 0 && virtio.config8(8) & 0b11 == 0b11;
        let queue = if absolute { virtio.queue(0) } else { None };
        let Some(queue) = queue else {
            virtio.reset();
            return None;
        };
        let mut t = Tablet { virtio, queue, events: zeroed_box(), owner: [0; 64], x: 0, y: 0, wheel: 0, changed: false };
        for i in 0..t.queue.size().min(EVENTS) {
            t.offer(i);
        }
        t.virtio.start();
        t.queue.ring();
        Some(t)
    }

    // วาง buffer ใบนี้ให้อุปกรณ์เติม
    fn offer(&mut self, i: usize) {
        let piece = Piece { address: &raw const self.events[i] as u64, length: 8, reply: true };
        if let Some(head) = self.queue.put(&[piece]) {
            self.owner[head as usize] = i as u8;
        }
    }
}

pub fn init() {
    let mut tablets = TABLETS.lock();
    for device in crate::pci::all() {
        if device.read32(0) == DEVICE << 16 | VENDOR as u32 {
            tablets.extend(Tablet::open(&device));
        }
    }
    if !tablets.is_empty() {
        FOUND.store(true, Ordering::Release);
        serial_println!("virtio-input: {} tablet(s)", tablets.len());
    }
}

pub fn found() -> bool {
    FOUND.load(Ordering::Acquire)
}

// รับเหตุการณ์ที่ค้างอยู่ เรียก act(จอ, x, y, ล้อ, ปุ่ม) ทีละชุด
// ชุดที่ขยับอย่างเดียวติดกันรวมเหลือตำแหน่งล่าสุด แต่การกดปุ่มต้องไม่หาย
pub fn poll(mut act: impl FnMut(usize, i32, i32, i32, Buttons)) {
    if !found() {
        return;
    }
    let mut tablets = TABLETS.lock();
    let mut buttons = BUTTONS.lock();
    for (monitor, t) in tablets.iter_mut().enumerate() {
        let mut taken = false;
        while let Some((head, _)) = t.queue.take() {
            taken = true;
            let i = t.owner[head as usize] as usize;
            let event = unsafe { core::ptr::read_volatile(&raw const t.events[i]) };
            t.offer(i);
            match (event.kind, event.code) {
                (ABSOLUTE, 0) => t.x = event.value.clamp(0, 32767),
                (ABSOLUTE, 1) => t.y = event.value.clamp(0, 32767),
                (RELATIVE, 8) => t.wheel -= event.value, // ของเรา: ลบ = หมุนขึ้น
                (KEY, 0x110..=0x112) => {
                    let mut new = *buttons;
                    match event.code {
                        0x110 => new.left = event.value != 0,
                        0x111 => new.right = event.value != 0,
                        _ => new.middle = event.value != 0,
                    }
                    if new != *buttons {
                        // เลื่อนไปถึงที่ก่อน แล้วค่อยกด
                        act(monitor, t.x, t.y, core::mem::take(&mut t.wheel), *buttons);
                        *buttons = new;
                        act(monitor, t.x, t.y, 0, new);
                    }
                }
                (SYN, _) => {}
                _ => continue,
            }
            t.changed = true;
        }
        if core::mem::take(&mut t.changed) {
            act(monitor, t.x, t.y, core::mem::take(&mut t.wheel), *buttons);
        }
        if taken {
            t.queue.ring(); // วาง buffer คืนแล้ว
        }
    }
}

// ตำแหน่งล่าสุดของแท็บเล็ตแต่ละตัว เป็นเปอร์เซ็นต์ของจอ สำหรับคำสั่ง gpu
pub fn places() -> Vec<(i32, i32)> {
    TABLETS.lock().iter().map(|t| (t.x * 100 / 32767, t.y * 100 / 32767)).collect()
}

// ส่งเครื่องต่อให้เคอร์เนลอื่น: อุปกรณ์ต้องเลิกเขียน RAM ของเรา (คอร์อื่นหยุดแล้ว)
pub fn let_go() {
    if let Some(tablets) = TABLETS.try_lock() {
        for t in tablets.iter() {
            t.virtio.reset();
        }
    }
}
