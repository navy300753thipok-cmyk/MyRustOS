// linux_pty.rs — เทอร์มินัลเสมือน (pseudo-terminal: /dev/ptmx, /dev/pts/N) ส่วนหนึ่งของ linux.rs
//
// แนวคิด OS:
// - เทอร์มินัลไม่ใช่ท่อธรรมดา: เคอร์เนลอยู่ตรงกลางคอยแก้บรรทัดให้ (Backspace), ขึ้นตัวอักษรที่พิมพ์, แปลง Ctrl+C เป็น signal
//   ส่วนนี้เรียกว่า "line discipline"
// - เทอร์มินัลเสมือน = เทอร์มินัลที่ปลายจออยู่ในมือโปรแกรมอื่นแทนที่จะเป็นหน้าต่างจริง: tmux, ssh, script, apt เปิดมันแล้ว
//   ถือปลาย "master" (เป็นคนดูจอและคนพิมพ์) ให้โปรแกรมลูกใช้ปลาย "slave" ซึ่งดูเหมือนเทอร์มินัลทุกอย่าง

use super::socket::{HANG_UP, IN, OUT};
use super::*;
use alloc::collections::VecDeque;
use alloc::sync::Weak;

const EIO: i64 = 5;
const ROOM: usize = 65536;

pub struct Pty {
    pub number: u32,
    pub masters: AtomicU32,
    pub slaves: AtomicU32,
    pub arrived: AtomicU32,
    pub full: AtomicU32,
    owner: (u32, u32),
    inner: SpinLock<Inner>,
}

struct Inner {
    screen: VecDeque<u8>,   // ที่ลูกพิมพ์ออกมา รอ master อ่าน
    ready: VecDeque<u8>,    // ที่ลูกอ่านได้แล้ว
    ends: VecDeque<usize>,  // แบบทีละบรรทัด: แต่ละบรรทัดใน ready ยาวเท่าไร (0 = Ctrl+D ที่ต้นบรรทัด = จบ)
    line: Vec<u8>,          // บรรทัดที่กำลังพิมพ์
    settings: [u8; 36],
    size: [u8; 8],
    foreground: u32,
    session: u32,
    opened: bool, // เคยมีใครเปิดปลาย slave แล้ว
    locked: bool,
}

static ALL: SpinLock<Vec<Weak<Pty>>> = SpinLock::new(Vec::new());

fn list() -> Vec<Arc<Pty>> {
    let mut all = ALL.lock();
    all.retain(|p| p.strong_count() > 0);
    all.iter().filter_map(|p| p.upgrade()).filter(|p| p.masters.load(Ordering::SeqCst) > 0).collect()
}

pub fn numbers() -> Vec<u32> {
    list().iter().map(|p| p.number).collect()
}

pub fn find(number: u32) -> Option<Arc<Pty>> {
    list().into_iter().find(|p| p.number == number)
}

// เปิด /dev/ptmx
pub fn create(flags: u64) -> i64 {
    let used = numbers();
    let number = (0..).find(|n| !used.contains(n)).unwrap_or(0);
    let cred = tasks::cred();
    let pty = Arc::new(Pty {
        number,
        masters: AtomicU32::new(0),
        slaves: AtomicU32::new(0),
        arrived: AtomicU32::new(0),
        full: AtomicU32::new(0),
        owner: (cred.uid, cred.gid),
        inner: SpinLock::new(Inner { screen: VecDeque::new(), ready: VecDeque::new(), ends: VecDeque::new(), line: Vec::new(), settings: default_settings(), size: [24, 0, 80, 0, 0, 0, 0, 0], foreground: 0, session: 0, opened: false, locked: true }),
    });
    let fd = Fd::new(Object::Pty(pty.clone(), true), flags);
    ALL.lock().push(Arc::downgrade(&pty));
    install(fd, 0)
}

// เปิดปลาย slave: หัวหน้า session ที่ยังไม่มีเทอร์มินัล ได้อันนี้เป็นเทอร์มินัลประจำ (เว้นแต่ขอ O_NOCTTY)
pub fn open(pty: Arc<Pty>, flags: u64) -> i64 {
    let cred = tasks::cred();
    if !cred.is_root() && cred.uid != pty.owner.0 {
        return -EACCES;
    }
    if pty.inner.lock().locked {
        return -EIO;
    }
    pty.inner.lock().opened = true;
    if flags & 0x100 == 0 {
        adopt(&pty);
    }
    add_fd(Object::Pty(pty, false), flags, 0)
}

const EACCES: i64 = 13;

fn adopt(pty: &Arc<Pty>) {
    let taken = state(|s| {
        if s.session == s.pid && s.pty.is_none() {
            s.pty = Some(pty.clone());
            Some((s.group, s.session))
        } else {
            None
        }
    });
    if let Some((group, session)) = taken {
        let mut i = pty.inner.lock();
        (i.foreground, i.session) = (group, session);
    }
}

// ส่ง signal ให้ทั้งกลุ่มงาน
fn signal_group(group: u32, signal: u32) {
    if group == 0 {
        return;
    }
    let mut stop = Vec::new();
    for s in STATES.lock().iter_mut().filter(|s| s.group == group && s.ended.is_none()) {
        if post(s, signal, Sender::KERNEL) {
            stop.push(s.pid);
        }
    }
    for pid in stop {
        let _ = tasks::stop(pid);
    }
}

fn flag(settings: &[u8; 36], word: usize, bit: u32) -> bool {
    u32_at(settings, word * 4).unwrap_or(0) & bit != 0
}

impl Pty {
    // ตัวอักษรขึ้นจอ (ฝั่ง master เห็น) \n → \r\n ถ้าเปิด OPOST + ONLCR
    fn show(inner: &mut Inner, bytes: &[u8]) {
        let newline = flag(&inner.settings, 1, 1) && flag(&inner.settings, 1, 4);
        for &b in bytes {
            if b == b'\n' && newline {
                inner.screen.push_back(b'\r');
            }
            inner.screen.push_back(b);
        }
    }

    // master พิมพ์เข้ามา: ผ่าน line discipline
    fn typed(&self, bytes: &[u8]) {
        let mut signals = Vec::new();
        {
            let mut guard = self.inner.lock();
            let i = &mut *guard;
            let (canonical, echo, isig) = (flag(&i.settings, 3, 2), flag(&i.settings, 3, 8), flag(&i.settings, 3, 1));
            let key = |i: &Inner, n: usize| Some(i.settings[17 + n]).filter(|&k| k != 0);
            for &raw in bytes {
                let mut b = raw;
                if b == b'\r' {
                    if flag(&i.settings, 0, 0x80) {
                        continue; // IGNCR
                    }
                    if flag(&i.settings, 0, 0x100) {
                        b = b'\n'; // ICRNL
                    }
                } else if b == b'\n' && flag(&i.settings, 0, 0x40) {
                    b = b'\r';
                }
                if isig {
                    let signal = if Some(b) == key(i, 0) { 2 } else if Some(b) == key(i, 1) { 3 } else if Some(b) == key(i, 10) { 20 } else { 0 };
                    if signal != 0 {
                        if echo {
                            Pty::show(i, &[b'^', b ^ 0x40]);
                        }
                        i.line.clear();
                        i.ready.clear();
                        i.ends.clear();
                        signals.push((i.foreground, signal));
                        continue;
                    }
                }
                if !canonical {
                    i.ready.push_back(b);
                    if echo {
                        Pty::show(i, &[b]);
                    }
                    continue;
                }
                if Some(b) == key(i, 2) || Some(b) == key(i, 3) || Some(b) == key(i, 14) {
                    // ลบหนึ่งตัว / ทั้งบรรทัด / ทั้งคำ
                    let all = Some(b) == key(i, 3);
                    let word = Some(b) == key(i, 14);
                    let mut seen = false;
                    loop {
                        let Some(&last) = i.line.last() else { break };
                        if word && last == b' ' && seen {
                            break;
                        }
                        seen |= last != b' ';
                        while let Some(c) = i.line.pop() {
                            if c & 0xC0 != 0x80 {
                                break; // ทั้งตัวอักษรของ UTF-8
                            }
                        }
                        if echo {
                            Pty::show(i, b"\x08 \x08");
                        }
                        if !all && !word {
                            break;
                        }
                    }
                } else if Some(b) == key(i, 4) {
                    let line = core::mem::take(&mut i.line); // Ctrl+D: ส่งเท่าที่มี
                    i.ends.push_back(line.len());
                    i.ready.extend(line);
                } else {
                    i.line.push(b);
                    if echo {
                        if b < 32 && b != b'\n' && b != b'\t' { Pty::show(i, &[b'^', b ^ 0x40]) } else { Pty::show(i, &[b]) }
                    }
                    if b == b'\n' {
                        let line = core::mem::take(&mut i.line);
                        i.ends.push_back(line.len());
                        i.ready.extend(line);
                    }
                }
            }
        }
        for (group, signal) in signals {
            signal_group(group, signal);
        }
        self.arrived.fetch_add(1, Ordering::Relaxed);
        tasks::notify_event();
    }

    pub fn write(&self, fd: u64, master: bool, bytes: &[u8]) -> i64 {
        if master {
            self.typed(bytes);
            return bytes.len() as i64;
        }
        let mut sent = 0;
        while sent < bytes.len() {
            let seen = tasks::event_count();
            if self.masters.load(Ordering::SeqCst) == 0 {
                return -EIO;
            }
            let n = {
                let mut i = self.inner.lock();
                let n = (ROOM.saturating_sub(i.screen.len()) / 2).min(bytes.len() - sent);
                Pty::show(&mut i, &bytes[sent..sent + n]);
                n
            };
            sent += n;
            if n > 0 {
                self.arrived.fetch_add(1, Ordering::Relaxed);
                tasks::notify_event();
                continue;
            }
            self.full.fetch_add(1, Ordering::Relaxed);
            if is_nonblocking(fd) {
                return if sent > 0 { sent as i64 } else { -EAGAIN };
            }
            if let Err(e) = wait(seen, u64::MAX) {
                return if sent > 0 { sent as i64 } else { e };
            }
        }
        sent as i64
    }

    pub fn read(&self, fd: u64, master: bool, out: &mut [u8]) -> i64 {
        loop {
            let seen = tasks::event_count();
            sweep();
            {
                let mut guard = self.inner.lock();
                let i = &mut *guard;
                if master {
                    if !i.screen.is_empty() {
                        let n = take(&mut i.screen, out);
                        drop(guard);
                        tasks::notify_event();
                        return n;
                    }
                    if i.opened && self.slaves.load(Ordering::SeqCst) == 0 {
                        return -EIO; // ไม่มีใครใช้จอนี้แล้ว
                    }
                } else {
                    let canonical = flag(&i.settings, 3, 2);
                    if let Some(end) = i.ends.front_mut() {
                        // ทีละบรรทัด (อ่านไม่หมดได้ ครั้งหน้าต่อ)
                        let n = (*end).min(out.len());
                        *end -= n;
                        if *end == 0 {
                            i.ends.pop_front();
                        }
                        return take(&mut i.ready, &mut out[..n]);
                    }
                    if !canonical && !i.ready.is_empty() {
                        return take(&mut i.ready, out);
                    }
                    if self.masters.load(Ordering::SeqCst) == 0 {
                        return 0;
                    }
                    if !canonical && i.settings[17 + 6] == 0 && i.settings[17 + 5] == 0 {
                        return 0; // VMIN = VTIME = 0: ไม่มีก็กลับเลย
                    }
                }
            }
            if is_nonblocking(fd) {
                return -EAGAIN;
            }
            if let Err(e) = wait(seen, u64::MAX) {
                return e;
            }
        }
    }

    pub fn events(&self, master: bool) -> u16 {
        let i = self.inner.lock();
        if master {
            let gone = i.opened && self.slaves.load(Ordering::SeqCst) == 0;
            (if i.screen.is_empty() { 0 } else { IN }) | OUT | if gone { HANG_UP } else { 0 }
        } else {
            let gone = self.masters.load(Ordering::SeqCst) == 0;
            let ready = !i.ends.is_empty() || !flag(&i.settings, 3, 2) && !i.ready.is_empty();
            (if ready || gone { IN } else { 0 }) | (if i.screen.len() < ROOM / 2 { OUT } else { 0 }) | if gone { HANG_UP } else { 0 }
        }
    }

    pub fn waiting_bytes(&self, master: bool) -> usize {
        let i = self.inner.lock();
        if master { i.screen.len() } else { i.ready.len() }
    }

    // ปลาย master ปิดหมดแล้ว: เหมือนถอดสายเทอร์มินัล ทุกคนที่ใช้อยู่ได้ SIGHUP
    pub fn closed(&self) {
        if self.masters.load(Ordering::SeqCst) == 0 {
            let (group, session) = { let mut i = self.inner.lock(); (core::mem::take(&mut i.foreground), core::mem::take(&mut i.session)) };
            signal_group(group, 1);
            if session != group {
                signal_group(session, 1);
            }
        }
        self.arrived.fetch_add(1, Ordering::Relaxed);
    }

    // (เจ้าของ, เลขอุปกรณ์)
    pub fn about(&self) -> ((u32, u32), u64) {
        (self.owner, 136 << 8 | self.number as u64)
    }

    pub fn control(self: &Arc<Self>, master: bool, request: u64, argument: u64) -> i64 {
        let number = || user_slice(argument, 4).and_then(|b| u32_at(&b, 0));
        match request {
            0x5401 => { let t = self.inner.lock().settings; put(argument, &t) }
            0x802C_542A => {
                let t = self.inner.lock().settings;
                put(argument, &[&t[..], &38400u32.to_le_bytes(), &38400u32.to_le_bytes()].concat())
            }
            0x5402..=0x5404 | 0x402C_542B..=0x402C_542D => {
                let Some(b) = user_slice(argument, 36).map(|b| b.to_vec()) else { return -EFAULT };
                let mut i = self.inner.lock();
                let before = flag(&i.settings, 3, 2);
                i.settings.copy_from_slice(&b);
                // เปลี่ยนเป็นแบบดิบ: ที่พิมพ์ค้างในบรรทัดอ่านได้เลย
                if before && !flag(&i.settings, 3, 2) {
                    let line = core::mem::take(&mut i.line);
                    i.ready.extend(line);
                    i.ends.clear();
                }
                drop(i);
                tasks::notify_event();
                0
            }
            0x5413 => { let s = self.inner.lock().size; put(argument, &s) }
            0x5414 => {
                let Some(b) = user_slice(argument, 8).map(|b| b.to_vec()) else { return -EFAULT };
                let (changed, group) = {
                    let mut i = self.inner.lock();
                    let changed = i.size[..] != b[..];
                    i.size.copy_from_slice(&b);
                    (changed, i.foreground)
                };
                if changed {
                    signal_group(group, 28);
                    tasks::notify_event();
                }
                0
            }
            0x540F => { let g = self.inner.lock().foreground; put(argument, &g.to_le_bytes()) }
            0x5410 => match number() {
                Some(group) => {
                    self.inner.lock().foreground = group;
                    0
                }
                None => -EFAULT,
            },
            0x5429 => { let s = self.inner.lock().session; put(argument, &s.to_le_bytes()) }
            0x540E if !master => {
                adopt(self);
                if state(|s| s.pty.as_ref().is_some_and(|p| Arc::ptr_eq(p, self))) { 0 } else { -EPERM }
            }
            0x5422 => {
                state(|s| s.pty = None);
                0
            }
            0x8004_5430 if master => put(argument, &self.number.to_le_bytes()),
            0x4004_5431 if master => match number() {
                Some(on) => {
                    self.inner.lock().locked = on != 0;
                    0
                }
                None => -EFAULT,
            },
            0x5441 if master => {
                self.inner.lock().locked = false;
                open(self.clone(), argument)
            }
            0x541B => put(argument, &(self.waiting_bytes(master) as u32).to_le_bytes()),
            0x5411 => { let n = self.inner.lock().screen.len() as u32; put(argument, &n.to_le_bytes()) }
            0x540B => {
                // TCFLSH: ทิ้งที่ยังไม่อ่าน (0, 2) / ที่ยังไม่แสดง (1, 2)
                let mut i = self.inner.lock();
                if argument != 1 {
                    i.ready.clear();
                    i.ends.clear();
                    i.line.clear();
                }
                0
            }
            0x5409 | 0x540A | 0x540C | 0x540D | 0x5425 => 0, // รอส่งหมด, หยุด/เดินต่อ, ใช้คนเดียว
            _ => -ENOTTY,
        }
    }
}

fn take(from: &mut VecDeque<u8>, out: &mut [u8]) -> i64 {
    let n = from.len().min(out.len());
    for (o, b) in out.iter_mut().zip(from.drain(..n)) {
        *o = b;
    }
    n as i64
}
