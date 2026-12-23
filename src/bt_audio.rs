// bt_audio.rs — ที่นัดพบของงาน "audio" (ผสมและเข้ารหัสเสียง) กับงาน "bluetooth" (ส่งออกอากาศ)
//
// แนวคิด: การ์ดเสียงในเครื่องมีนาฬิกาของมันคอยดูดเสียง หูฟังไร้สายไม่มีใครดูด เราต้องส่งไปตามเวลาจริงเอง
// เสียงออกเป็นก้อนเล็ก ๆ ทุก ~13 ms หูฟังเก็บสำรองไว้ราว 0.1-0.2 วินาที ช้าเป็นครั้งคราวจึงไม่ได้ยิน
// ถ้าอากาศแน่นจนส่งไม่ทัน ทิ้งของเก่าสุด (ได้ยินสะดุดหนึ่งที ดีกว่าเสียงช้าลงเรื่อย ๆ)

use crate::sbc::{Encoder, SAMPLES};
use crate::spin::SpinLock;
use crate::{audio, tasks};
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[derive(Clone)]
pub struct Sink {
    pub name: String,
    pub bitpool: usize,
    pub frames: usize, // เฟรม SBC ต่อหนึ่งก้อน
}

static SINK: SpinLock<Option<Sink>> = SpinLock::new(None);
static QUEUE: SpinLock<VecDeque<Vec<u8>>> = SpinLock::new(VecDeque::new());
pub static WANTED: AtomicBool = AtomicBool::new(false); // มีเสียงจะส่ง (งาน bluetooth สั่งหูฟังให้เริ่ม/พัก)
pub static PLAYING: AtomicBool = AtomicBool::new(false); // หูฟังพร้อมรับแล้ว
pub static LOST_AT: AtomicU64 = AtomicU64::new(0); // หูฟังหลุดเมื่อไร (tick): Music หยุดเพลงให้ ไม่ให้ดังออกลำโพงกลางห้อง
pub static DROPPED: AtomicU32 = AtomicU32::new(0);

const LEAD: u64 = 1920; // ส่งล่วงหน้า 40 ms ให้หูฟังมีของสำรอง
const MOST: usize = 24;

pub fn set_sink(sink: Option<Sink>) {
    PLAYING.store(false, Ordering::Release);
    QUEUE.lock().clear();
    *SINK.lock() = sink;
}

pub fn name() -> Option<String> {
    SINK.lock().as_ref().map(|s| s.name.clone())
}

pub fn connected() -> bool {
    SINK.lock().is_some()
}

// ก้อนถัดไปที่ส่งได้โดยใช้ที่พักของอะแดปเตอร์ไม่เกิน room ชิ้น ชิ้นละ piece ไบต์
pub fn next(room: usize, piece: usize) -> Option<Vec<u8>> {
    let mut q = QUEUE.lock();
    if (q.front()?.len() + 4).div_ceil(piece) > room { None } else { q.pop_front() }
}

pub fn clear() {
    QUEUE.lock().clear();
}

// งาน "audio": ผสมเสียงส่งให้หูฟังจนกว่าจะไม่ใช่ปลายทางอีก
pub fn play(chosen: impl Fn() -> bool) {
    let Some(sink) = SINK.lock().clone() else { return };
    let mut encoder = Encoder::new(sink.bitpool);
    let block = sink.frames * SAMPLES;
    let mut pcm = alloc::vec![[0i16; 2]; block];
    let (mut start, mut sent) = (None, 0u64);
    let (mut number, mut stamp) = (0u16, 0u32);
    let mut quiet_since = crate::pic::ticks();
    while chosen() {
        let now = crate::pic::ticks();
        if audio::active() {
            quiet_since = now;
        }
        // เงียบ 3 วินาที: พักหูฟัง ประหยัดแบตมัน
        let wanted = now - quiet_since < 300;
        WANTED.store(wanted, Ordering::Release);
        if !wanted || !PLAYING.load(Ordering::Acquire) {
            start = None;
            tasks::sleep(2);
            continue;
        }
        let from = *start.get_or_insert_with(|| {
            sent = 0;
            now
        });
        let due = (now - from) * (audio::RATE as u64 / crate::pic::TIMER_HZ) + LEAD;
        if due > sent + audio::RATE as u64 / 2 {
            sent = due - LEAD; // เครื่องยุ่งจนหลุดไปครึ่งวินาที: ข้ามไปเลย ไม่ไล่ตาม
            audio::LATE.fetch_add(1, Ordering::Relaxed);
        }
        while sent + block as u64 <= due {
            audio::mix(&mut pcm);
            // หัว RTP: รุ่น 2, ชนิด 96, ลำดับ, เวลา (นับเป็นจุดเสียง), เลขสาย แล้วจำนวนเฟรม
            let mut packet = Vec::with_capacity(13 + sink.frames * Encoder::size(sink.bitpool));
            packet.extend_from_slice(&[0x80, 0x60]);
            packet.extend_from_slice(&number.to_be_bytes());
            packet.extend_from_slice(&stamp.to_be_bytes());
            packet.extend_from_slice(&[0, 0, 0, 1, sink.frames as u8]);
            for part in pcm.chunks_exact(SAMPLES) {
                encoder.frame(part, &mut packet);
            }
            number = number.wrapping_add(1);
            stamp = stamp.wrapping_add(block as u32);
            sent += block as u64;
            let mut q = QUEUE.lock();
            if q.len() >= MOST {
                q.pop_front();
                let n = DROPPED.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    serial_println!("bluetooth: the air is too busy, {} packet(s) of sound lost", n);
                }
            }
            q.push_back(packet);
        }
        tasks::sleep(1);
    }
    WANTED.store(false, Ordering::Release);
}
