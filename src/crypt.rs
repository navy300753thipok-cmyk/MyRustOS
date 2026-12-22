// crypt.rs — เข้ารหัส/ถอดรหัสก้อนใหญ่โดยให้หลายคอร์ช่วยกัน (luks.rs เป็นคนคิดจริง)
//
// แนวคิด: AES ทำทีละ sector ไม่ขึ้นกัน จึงแบ่งก้อน 1 MB เป็นท่อน ๆ วางในกองกลาง คอร์ไหนว่างหยิบไปทำ
// (วิธีเดียวกับที่ framebuffer.rs แบ่งวาดจอ) CPU ที่มีคำสั่ง AES ในตัวเร็วอยู่แล้ว ที่ไม่มีจะได้ประโยชน์มาก

use crate::luks::{Xts, SECTOR};
use crate::spin::SpinLock;
use crate::tasks;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const PIECE: usize = 32 * 1024;
const WORTH: usize = 96 * 1024; // เล็กกว่านี้ทำคนเดียวเร็วกว่ารอปลุกคนอื่น

struct Work {
    xts: usize, // *const Xts: ผู้สั่งรอจนทุกท่อนเสร็จก่อนกลับ จึงยังอยู่เสมอ
    encrypt: bool,
    parts: Vec<(usize, usize, u64)>, // (ที่อยู่, ยาว, sector แรก)
}

static WORK: SpinLock<Option<Work>> = SpinLock::new(None);
static HAS_WORK: AtomicBool = AtomicBool::new(false);
static LEFT: AtomicUsize = AtomicUsize::new(0);
static TURN: SpinLock<()> = SpinLock::new(()); // ใช้คนช่วยได้ทีละคน คนอื่นที่มาพร้อมกันทำเอง
static HELPERS: SpinLock<Vec<u32>> = SpinLock::new(Vec::new());

fn start_helpers() {
    let mut list = HELPERS.lock();
    if !list.is_empty() {
        return;
    }
    let _root = tasks::AsUser::root();
    for _ in 1..tasks::cores().min(4) {
        let task = tasks::spawn("crypt", false, || loop {
            tasks::park(|| HAS_WORK.load(Ordering::Acquire));
            work();
        });
        list.extend(task);
    }
}

fn work() {
    loop {
        let next = {
            let mut guard = WORK.lock();
            let next = guard.as_mut().and_then(|w| w.parts.pop().map(|p| (w.xts, w.encrypt, p)));
            if next.is_none() {
                HAS_WORK.store(false, Ordering::Release);
            }
            next
        };
        let Some((xts, encrypt, (at, len, sector))) = next else { return };
        // SAFETY: run แบ่งช่วงนี้ให้เราคนเดียว และรอจน LEFT = 0 ก่อนคืน slice กับกุญแจ
        let (xts, data) = unsafe { (&*(xts as *const Xts), core::slice::from_raw_parts_mut(at as *mut u8, len)) };
        if encrypt { xts.encrypt(sector, data) } else { xts.decrypt(sector, data) }
        LEFT.fetch_sub(1, Ordering::Release);
    }
}

pub fn run(xts: &Xts, sector: u64, data: &mut [u8], encrypt: bool) {
    let turn = if data.len() >= WORTH && tasks::cores() > 1 { TURN.try_lock() } else { None };
    if turn.is_none() {
        if encrypt { xts.encrypt(sector, data) } else { xts.decrypt(sector, data) }
        return;
    }
    start_helpers();
    let parts: Vec<_> = data.chunks_mut(PIECE).enumerate().map(|(i, p)| (p.as_mut_ptr() as usize, p.len(), sector + (i * PIECE / SECTOR) as u64)).collect();
    LEFT.store(parts.len(), Ordering::Release);
    *WORK.lock() = Some(Work { xts: xts as *const Xts as usize, encrypt, parts });
    HAS_WORK.store(true, Ordering::Release);
    tasks::unpark(&HELPERS.lock());
    work(); // ทำเองด้วย: คนช่วยไม่ว่างเลยก็ยังเสร็จ
    while LEFT.load(Ordering::Acquire) > 0 {
        tasks::relax();
    }
    *WORK.lock() = None;
}
