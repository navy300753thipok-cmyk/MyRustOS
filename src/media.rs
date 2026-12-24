// media.rs — เครื่องเล่นวิดีโอกลางของ OS: ใช้ทั้งแอป Video และ <video> ในหน้าเว็บ
//
// แนวคิด:
// - สามงานเดินพร้อมกัน (คนละคอร์ได้): "video decode" ถอดภาพล่วงหน้าไม่กี่ภาพ, "video sound" ถอดเสียงป้อนตัวผสมเสียง,
//   "video clock" ดูนาฬิกาแล้วเลือกภาพที่ถึงเวลา ย่อขยายและแปลงสีให้พร้อมวาด desktop แค่ก๊อปภาพนั้นขึ้นจอ
// - นาฬิกาเดินตามเสียง: หูจับเสียงสะดุดได้ง่ายกว่าตาจับภาพหาย ภาพจึงต้องเป็นฝ่ายตามเสียง
// - ข้อมูลหมดกลางทาง (เน็ตช้า) = หยุดนาฬิกา รอจนมีของพอแล้วเดินต่อ | ถอดไม่ทัน = ทิ้งภาพที่ไม่มีใครอ้างถึงก่อน
// - ของมาได้สามทาง: ไฟล์บนดิสก์, ดาวน์โหลดจากเว็บ (ดูไปโหลดไป), เว็บส่งมาทีละชิ้นเอง (Media Source Extensions)
//
// ลำดับกุญแจ: ถือได้ทีละอันเท่านั้น

use crate::aac;
use crate::audio;
use crate::fs::{self, Handle};
use crate::h264::{self, Picture};
use crate::mp4::{box_head, Codec, Movie};
use crate::pic::ticks;
use crate::yuv::paint;
use crate::spin::SpinLock;
use crate::tasks;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::*};

const LATENCY: i64 = 120_000; // เสียงที่อยู่ในบัฟเฟอร์ของการ์ดแล้ว (ไมโครวินาที)
const AHEAD: usize = 8; // ถอดภาพล่วงหน้ากี่ภาพ
const TICK: i64 = 10_000;
const MOST_MOOV: u64 = 64 << 20;

#[derive(Clone, Copy)]
struct Item {
    dts: i64, // ไมโครวินาทีทั้งหมด
    pts: i64,
    len: i64,
    at: u64,
    size: u32,
    config: u16,
    key: bool,
}

#[derive(Default)]
struct Lane {
    here: bool, // มีสายนี้
    items: Vec<Item>, // เรียงตาม dts
    configs: Vec<Codec>,
}

impl Lane {
    fn config(&mut self, codec: &Codec) -> u16 {
        self.here = true;
        match self.configs.iter().position(|c| c == codec) {
            Some(i) => i as u16,
            None => {
                self.configs.push(codec.clone());
                self.configs.len() as u16 - 1
            }
        }
    }
    // ช่วงเวลาที่มีของแล้ว (ช่องว่างไม่เกิน 0.1 วินาทีถือว่าต่อกัน)
    fn ranges(&self) -> Vec<(i64, i64)> {
        // ภาพ B ทำให้ลำดับถอดไม่ใช่ลำดับแสดง: เรียงตามเวลาแสดงก่อน ไม่งั้นได้ช่วงแตกเป็นชิ้น (YouTube จะส่งซ้ำไม่จบ)
        let mut all: Vec<(i64, i64)> = self.items.iter().map(|i| (i.pts, i.pts + i.len)).collect();
        all.sort_unstable();
        let mut out: Vec<(i64, i64)> = Vec::new();
        for (from, to) in all {
            match out.last_mut() {
                Some(r) if from <= r.1 + 100_000 => r.1 = r.1.max(to),
                _ => out.push((from, to)),
            }
        }
        out
    }
}

enum Store {
    File(Handle),
    Memory(SpinLock<BTreeMap<u64, Arc<Vec<u8>>>>),
}

struct Clock {
    base: i64,
    tick: u64,
    running: bool,
}

impl Clock {
    fn now(&self) -> i64 {
        self.base + if self.running { (ticks() - self.tick) as i64 * TICK } else { 0 }
    }
    fn set(&mut self, base: i64, running: bool) {
        (self.base, self.tick, self.running) = (base, ticks(), running);
    }
}

pub struct Shown {
    pub pixels: Vec<u32>, // ว่างเมื่อมี film
    pub film: Option<Arc<Picture>>, // ภาพดิบ ให้การ์ดจอแปลงสีและย่อขยายเอง
    pub w: usize,
    pub h: usize,
    pub serial: u32,
}

#[derive(Clone, Default, PartialEq)]
pub struct About {
    pub title: String,
    pub format: String,
    pub w: usize, // 0 = มีแต่เสียง
    pub h: usize,
}

struct Ready {
    pts: i64,
    len: i64,
    pic: Arc<Picture>,
}

pub struct Media {
    pid: u32, // โปรแกรมเจ้าของ (0 = แอปในเคอร์เนล)
    store: Store,
    lanes: SpinLock<[Lane; 2]>, // ภาพ, เสียง
    about: SpinLock<Option<Result<About, String>>>,
    length: AtomicI64,
    full: AtomicBool, // ไม่มีของเพิ่มแล้ว
    closed: AtomicBool,
    playing: AtomicBool,
    clock: SpinLock<Clock>,
    seek: AtomicU32, // เลขครั้งที่เลื่อน: งานถอดเห็นเลขเปลี่ยน = เริ่มใหม่จาก target
    target: AtomicI64,
    queue: SpinLock<Vec<Ready>>,
    work: SpinLock<VecDeque<h264::Job>>, // ภาพที่รอคนถอด ตามลำดับ
    work_count: AtomicU32,
    hands: SpinLock<Vec<u32>>, // งานช่วยถอด (ว่าง = คอร์เดียว ถอดเอง)
    video_done: AtomicU32, // = เลขครั้งที่เลื่อน เมื่อถอดครบ
    sound_done: AtomicU32,
    video_seek: AtomicU32, // งานไหนรับรู้การเลื่อนแล้ว
    sound_seek: AtomicU32,
    sound_end: AtomicI64, // เวลาของเสียงสุดท้ายที่ป้อนไปแล้ว
    sound_rate: AtomicU32,
    stream: AtomicU32,
    volume: AtomicU32,
    size: AtomicU64, // ขนาดที่ต้องการวาด กว้าง << 32 | สูง
    raw: AtomicBool, // คนแสดงขอภาพดิบ
    shown: SpinLock<Option<Arc<Shown>>>,
    pub serial: AtomicU32, // เปลี่ยนเมื่อมีภาพใหม่
    pub ended: AtomicBool,
    pub waiting: AtomicBool, // รอข้อมูลอยู่
    enough: AtomicBool, // มีพอจะเริ่มเล่นได้
    pub dropped: AtomicU32,
    pub drawn: AtomicU32,
    held: AtomicU64, // ไบต์ที่เก็บใน RAM
    base: AtomicU64, // ที่ว่างถัดไปของ Memory
}

impl Media {
    fn new(store: Store, pid: u32) -> Arc<Media> {
        Arc::new(Media {
            pid,
            store,
            lanes: Default::default(),
            about: SpinLock::new(None),
            length: AtomicI64::new(0),
            full: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            clock: SpinLock::new(Clock { base: 0, tick: 0, running: false }),
            seek: AtomicU32::new(1),
            target: AtomicI64::new(0),
            queue: SpinLock::new(Vec::new()),
            work: SpinLock::new(VecDeque::new()),
            work_count: AtomicU32::new(0),
            hands: SpinLock::new(Vec::new()),
            video_done: AtomicU32::new(0),
            sound_done: AtomicU32::new(0),
            video_seek: AtomicU32::new(0),
            sound_seek: AtomicU32::new(0),
            sound_end: AtomicI64::new(0),
            sound_rate: AtomicU32::new(0),
            stream: AtomicU32::new(0),
            volume: AtomicU32::new(100),
            size: AtomicU64::new(0),
            raw: AtomicBool::new(false),
            shown: SpinLock::new(None),
            serial: AtomicU32::new(0),
            ended: AtomicBool::new(false),
            waiting: AtomicBool::new(true),
            enough: AtomicBool::new(false),
            dropped: AtomicU32::new(0),
            drawn: AtomicU32::new(0),
            held: AtomicU64::new(0),
            base: AtomicU64::new(0),
        })
    }

    // ---------- เปิด ----------

    pub fn open_file(path: &str) -> Result<Arc<Media>, String> {
        let handle = fs::open_handle(path).map_err(|_| String::from("Cannot read the file"))?;
        let m = Media::new(Store::File(handle), 0);
        m.task("video open", |m| {
            if let Err(why) = m.read_file() {
                m.fail(&why);
            }
        })?;
        m.start()?;
        Ok(m)
    }

    // เว็บส่งข้อมูลมาเอง (append)
    pub fn open_live(pid: u32) -> Result<Arc<Media>, String> {
        let m = Media::new(Store::Memory(SpinLock::new(BTreeMap::new())), pid);
        m.start()?;
        Ok(m)
    }

    pub fn open_url(url: &str, headers: &str, pid: u32) -> Result<Arc<Media>, String> {
        let m = Media::new(Store::Memory(SpinLock::new(BTreeMap::new())), pid);
        let (url, headers) = (String::from(url), String::from(headers));
        m.task("video download", move |m| {
            if let Err(why) = m.download(&url, &headers) {
                if m.about.lock().is_none() {
                    m.fail(&why);
                }
                m.full.store(true, Release); // เล่นเท่าที่มี
            }
        })?;
        m.start()?;
        Ok(m)
    }

    fn task(self: &Arc<Media>, name: &str, job: impl FnOnce(&Arc<Media>) + Send + 'static) -> Result<u32, String> {
        let m = self.clone();
        let id = tasks::spawn(name, true, move || {
            tasks::set_nice(0, -5); // ภาพและเสียงมีกำหนดเวลา
            job(&m);
            String::new()
        });
        id.inspect(|&id| tasks::release(id)).ok_or_else(|| String::from("Too many tasks running"))
    }

    fn start(self: &Arc<Media>) -> Result<(), String> {
        let started = self.task("video decode", |m| m.decode_pictures()).and_then(|_| self.task("video sound", |m| m.decode_sound())).and_then(|_| self.task("video clock", |m| m.run_clock()));
        if started.is_err() {
            self.close();
        }
        started.map(|_| ())
    }

    pub fn close(&self) {
        self.closed.store(true, Release);
        tasks::unpark(&self.hands.lock());
        audio::close(self.stream.load(Acquire));
    }

    fn stopped(&self) -> bool {
        self.closed.load(Acquire) || tasks::should_stop()
    }

    fn fail(&self, why: &str) {
        *self.about.lock() = Some(Err(String::from(why)));
    }

    pub fn about(&self) -> Option<Result<About, String>> {
        self.about.lock().clone()
    }

    // ---------- อ่านกล่องของ MP4 ----------

    fn read_file(&self) -> Result<(), String> {
        let Store::File(file) = &self.store else { return Ok(()) };
        let length = file.len() as u64;
        let (mut at, mut movie) = (0u64, None::<Movie>);
        while at + 8 <= length && !self.stopped() {
            let mut head = [0u8; 16];
            let n = file.read(at as usize, &mut head).map_err(|_| "Cannot read the file")?;
            let Some((name, skip, size)) = box_head(&head[..n]) else { break };
            let end = if size == 0 { length } else { at.saturating_add(size).min(length) };
            if matches!(&name, b"moov" | b"moof") {
                let bytes = (end - at).saturating_sub(skip as u64);
                if bytes > MOST_MOOV {
                    return Err(String::from("This file is damaged"));
                }
                let mut body = alloc::vec![0u8; bytes as usize];
                let n = file.read(at as usize + skip, &mut body).map_err(|_| "Cannot read the file")?;
                body.truncate(n);
                if &name == b"moov" {
                    movie = Movie::read(&body);
                } else if let Some(m) = &mut movie {
                    m.add_fragment(&body, at);
                }
            } else if at == 0 && !matches!(&name, b"ftyp" | b"free" | b"skip" | b"wide" | b"mdat" | b"styp") {
                break;
            }
            at = end;
        }
        let mut movie = movie.ok_or("This is not a video we can play")?;
        self.take_tracks(&mut movie, 0, i64::MIN, i64::MAX);
        self.describe(&movie)?;
        self.full.store(true, Release);
        Ok(())
    }

    // บอกคนใช้ว่าเป็นอะไร หรือเล่นไม่ได้เพราะอะไร
    fn describe(&self, movie: &Movie) -> Result<(), String> {
        let mut about = About { title: String::from_utf8_lossy(&movie.title).chars().take(80).collect(), ..About::default() };
        let mut other = None;
        let mut sound = "";
        for t in &movie.tracks {
            match &t.codec {
                Codec::H264 { config, width, height } => {
                    let (w, h) = h264::Decoder::new(config).and_then(|d| d.size()).ok_or("This kind of H.264 video is not supported")?;
                    (about.w, about.h) = (w, h);
                    about.format = alloc::format!("H.264  {}x{}", width, height);
                }
                Codec::Aac { .. } => sound = "AAC",
                Codec::Other(name) => other = Some(String::from_utf8_lossy(name).into_owned()),
            }
        }
        if about.w == 0 && (sound.is_empty() || movie.tracks.iter().any(|t| t.video)) {
            return Err(match other {
                Some(name) => alloc::format!("This kind of video ({}) is not supported", name.trim()),
                None => String::from("There is no video in this file"),
            });
        }
        if !sound.is_empty() {
            about.format = if about.format.is_empty() { String::from(sound) } else { alloc::format!("{}  {}", about.format, sound) };
        }
        self.length.fetch_max(movie.length_ms as i64 * 1000, AcqRel);
        *self.about.lock() = Some(Ok(about));
        Ok(())
    }

    // ย้าย sample ที่อ่านได้ลงสาย (offset = เลื่อนเวลา, เฉพาะที่แสดงในช่วง from..to)
    fn take_tracks(&self, movie: &mut Movie, offset: i64, from: i64, to: i64) {
        let mut lanes = self.lanes.lock();
        let mut seen = [false; 2];
        for t in &mut movie.tracks {
            let lane = match t.codec {
                Codec::H264 { .. } => 0,
                Codec::Aac { .. } => 1,
                Codec::Other(_) => continue,
            };
            if core::mem::replace(&mut seen[lane], true) {
                continue; // หลายภาษา: เอาสายแรก
            }
            let config = lanes[lane].config(&t.codec);
            let us = |v: i64| (v as i128 * 1_000_000 / t.scale as i128) as i64;
            let start = t.start as i64;
            let count = t.samples.len();
            let mut new: Vec<Item> = Vec::with_capacity(count);
            for (i, s) in t.samples.iter().enumerate() {
                let next = t.samples.get(i + 1).map_or(t.end, |n| n.time);
                let item = Item {
                    dts: us(s.time as i64 - start) + offset,
                    pts: us(s.time as i64 + s.shift as i64 - start) + offset,
                    len: us(next.saturating_sub(s.time) as i64).clamp(1, 10_000_000),
                    at: s.at,
                    size: s.size,
                    config,
                    key: s.key,
                };
                if item.pts + item.len > from && item.pts < to && item.size < 32 << 20 {
                    new.push(item);
                }
            }
            t.samples.clear();
            let (Some(first), Some(last)) = (new.first().map(|i| i.dts), new.last().map(|i| i.dts)) else { continue };
            // ของใหม่แทนของเดิมในช่วงเวลาเดียวกัน (เว็บเปลี่ยนความคมชัด)
            let items = &mut lanes[lane].items;
            let a = items.partition_point(|i| i.dts < first);
            let b = items.partition_point(|i| i.dts <= last);
            items.splice(a..b.max(a), new);
        }
    }

    // ---------- ข้อมูลใน RAM ----------

    fn keep(&self, at: u64, bytes: Vec<u8>) {
        if let Store::Memory(pieces) = &self.store {
            self.held.fetch_add(bytes.len() as u64, AcqRel);
            pieces.lock().insert(at, Arc::new(bytes));
        }
    }

    pub fn held(&self) -> u64 {
        self.held.load(Acquire)
    }

    // อ่านครบ = true
    fn read(&self, at: u64, size: usize, out: &mut Vec<u8>) -> bool {
        out.clear();
        match &self.store {
            Store::File(f) => {
                out.resize(size, 0);
                f.read(at as usize, out).is_ok_and(|n| n == size)
            }
            Store::Memory(pieces) => {
                while out.len() < size {
                    let here = at + out.len() as u64;
                    let piece = pieces.lock().range(..=here).next_back().map(|(a, p)| (*a, p.clone()));
                    let Some((from, p)) = piece else { return false };
                    let skip = (here - from) as usize;
                    if skip >= p.len() {
                        return false;
                    }
                    out.extend_from_slice(&p[skip..p.len().min(skip + size - out.len())]);
                }
                true
            }
        }
    }

    fn download(&self, url: &str, headers: &str) -> Result<(), String> {
        let limit = (crate::heap::stats().size as u64 / 3).min(1 << 30);
        let mut feed = Feed::default();
        let mut at = 0u64;
        crate::http::stream(url, headers, &mut |answer, data| {
            if answer.status != 200 && answer.status != 206 {
                return Err(alloc::format!("The server answered {}", answer.status));
            }
            if self.stopped() {
                return Err(String::from("stopped"));
            }
            if data.is_empty() {
                return Ok(());
            }
            if self.held() + data.len() as u64 > limit {
                return Err(String::from("This video is too large"));
            }
            self.keep(at, data.to_vec());
            at += data.len() as u64;
            self.walk(&mut feed, at)
        })?;
        if feed.movie.is_none() {
            return Err(String::from("This is not a video we can play"));
        }
        self.full.store(true, Release);
        Ok(())
    }

    // กล่องที่มาครบแล้วใน 0..have ของสิ่งที่ดาวน์โหลด
    fn walk(&self, feed: &mut Feed, have: u64) -> Result<(), String> {
        let mut bytes = Vec::new();
        while feed.at + 16 <= have {
            self.read(feed.at, 16, &mut bytes);
            let (name, skip, size) = box_head(&bytes).ok_or("This is not a video we can play")?;
            let end = if size == 0 { u64::MAX } else { feed.at.saturating_add(size) };
            if matches!(&name, b"moov" | b"moof") {
                if size > MOST_MOOV {
                    return Err(String::from("This file is damaged"));
                }
                if end > have {
                    return Ok(());
                }
                self.read(feed.at + skip as u64, size as usize - skip, &mut bytes);
                if &name == b"moov" {
                    let mut movie = Movie::read(&bytes).ok_or("This file is damaged")?;
                    self.take_tracks(&mut movie, 0, i64::MIN, i64::MAX);
                    self.describe(&movie)?;
                    feed.movie = Some(movie);
                } else if let Some(m) = &mut feed.movie {
                    m.add_fragment(&bytes, feed.at);
                    self.take_tracks(m, 0, i64::MIN, i64::MAX);
                    self.length.fetch_max(m.length_ms as i64 * 1000, AcqRel);
                }
            }
            feed.at = end;
        }
        Ok(())
    }

    // ---------- Media Source Extensions: ชิ้นของ fragmented MP4 (ตัดตรงไหนก็ได้) ----------

    pub fn append(&self, feed: &mut Feed, data: &[u8], offset: i64, from: i64, to: i64) -> Result<(), String> {
        feed.rest.extend_from_slice(data);
        let mut at = 0;
        let mut moof = None;
        while let Some((name, skip, size)) = box_head(&feed.rest[at..]) {
            if size == 0 || size > 256 << 20 {
                feed.rest.clear();
                return Err(String::from("This file is damaged"));
            }
            let end = at + size as usize;
            if end > feed.rest.len() {
                break;
            }
            let body = at + skip..end;
            match &name {
                b"moov" => {
                    let movie = Movie::read(&feed.rest[body]).ok_or("This file is damaged")?;
                    if movie.tracks.iter().all(|t| matches!(t.codec, Codec::Other(_))) {
                        return Err(String::from("This kind of video is not supported"));
                    }
                    {
                        let mut lanes = self.lanes.lock();
                        for t in &movie.tracks {
                            match t.codec {
                                Codec::H264 { .. } => lanes[0].config(&t.codec),
                                Codec::Aac { .. } => lanes[1].config(&t.codec),
                                Codec::Other(_) => continue,
                            };
                        }
                    }
                    let before = self.about().and_then(|a| a.ok()).filter(|a| a.w > 0);
                    self.describe(&movie)?;
                    if let (Some(b), Some(Ok(now))) = (before, self.about.lock().as_mut()) {
                        if now.w == 0 {
                            *now = b; // สายเสียงมาทีหลังสายภาพ
                        }
                    }
                    feed.movie = Some(movie);
                }
                b"moof" => moof = Some((at, body)),
                b"mdat" => {
                    if let (Some((start, head)), Some(movie)) = (moof.take(), &mut feed.movie) {
                        let base = self.base.fetch_add((end - start) as u64, AcqRel);
                        movie.add_fragment(&feed.rest[head], base);
                        self.keep(base, feed.rest[start..end].to_vec());
                        self.take_tracks(movie, offset, from, to);
                    }
                }
                _ => {}
            }
            at = end;
        }
        // moof ที่ mdat ยังมาไม่ครบ: เก็บไว้ทั้งคู่
        let used = moof.map_or(at, |(start, _)| start);
        feed.rest.drain(..used);
        Ok(())
    }

    // ทิ้งของในช่วงเวลานี้
    pub fn remove(&self, lane: usize, from: i64, to: i64) {
        let mut used: Vec<u64> = {
            let mut lanes = self.lanes.lock();
            if let Some(l) = lanes.get_mut(lane) {
                l.items.retain(|i| i.pts < from || i.pts >= to);
            }
            lanes.iter().flat_map(|l| l.items.iter().map(|i| i.at)).collect()
        };
        used.sort_unstable();
        if let Store::Memory(pieces) = &self.store {
            let mut freed = 0;
            pieces.lock().retain(|&at, p| {
                let i = used.partition_point(|&u| u < at);
                let keep = used.get(i).is_some_and(|&u| u < at + p.len() as u64);
                freed += if keep { 0 } else { p.len() as u64 };
                keep
            });
            self.held.fetch_sub(freed, AcqRel);
        }
    }

    pub fn set_length(&self, us: i64) {
        self.length.store(us.max(0), Release);
    }
    pub fn set_full(&self, full: bool) {
        self.full.store(full, Release);
    }
    pub fn has_lane(&self, lane: usize) -> bool {
        self.lanes.lock().get(lane).is_some_and(|l| l.here)
    }
    pub fn buffered(&self, lane: usize) -> Vec<(i64, i64)> {
        self.lanes.lock().get(lane).map_or(Vec::new(), |l| l.ranges())
    }

    // ---------- คำสั่ง ----------

    pub fn play(&self, on: bool) {
        if on && self.ended.load(Acquire) {
            self.go(0);
        }
        self.playing.store(on, Release);
    }
    pub fn is_playing(&self) -> bool {
        self.playing.load(Acquire)
    }
    pub fn go(&self, us: i64) {
        let length = self.length.load(Acquire);
        let us = us.clamp(0, if length > 0 { length } else { i64::MAX / 4 });
        self.target.store(us, Release);
        self.clock.lock().set(us, false);
        self.ended.store(false, Release);
        self.waiting.store(true, Release);
        self.enough.store(false, Release);
        self.seek.fetch_add(1, AcqRel);
    }
    pub fn now(&self) -> i64 {
        let now = self.clock.lock().now();
        let length = self.length.load(Acquire);
        if length > 0 { now.clamp(0, length) } else { now.max(0) }
    }
    pub fn length(&self) -> i64 {
        self.length.load(Acquire)
    }
    pub fn set_volume(&self, percent: u32) {
        self.volume.store(percent.min(100), Release);
        audio::set_stream_volume(self.stream.load(Acquire), percent.min(100) as u8);
    }
    pub fn volume(&self) -> u32 {
        self.volume.load(Acquire)
    }
    pub fn seeking(&self) -> bool {
        let s = self.seek.load(Acquire);
        let lanes = [self.has_lane(0), self.has_lane(1)];
        (lanes[0] && self.video_seek.load(Acquire) != s) || (lanes[1] && self.sound_seek.load(Acquire) != s)
    }
    // วาดให้พอดีกรอบนี้ (ภาพจะเล็กกว่าถ้าสัดส่วนไม่เท่ากัน)
    pub fn set_box(&self, w: usize, h: usize) {
        self.size.store((w.min(4096) as u64) << 32 | h.min(4096) as u64, Release);
    }
    // คนแสดงแปลงสีเองได้ (compose.rs): ส่งภาพดิบไปเลย
    pub fn set_raw(&self, on: bool) {
        self.raw.store(on, Release);
    }
    pub fn shown(&self) -> Option<Arc<Shown>> {
        self.shown.lock().clone()
    }

    // ---------- งานถอดภาพ ----------

    // ถอดหลายภาพพร้อมกัน: งานช่วยหยิบภาพจาก work ตามลำดับ ภาพที่ยืมจากภาพก่อนรอกันเองทีละแถว (h264.rs)
    fn help(&self) {
        let mut scratch = h264::Scratch::default();
        loop {
            tasks::park(|| self.work_count.load(Acquire) > 0 || self.closed.load(Acquire));
            if self.stopped() {
                break;
            }
            let job = {
                let mut work = self.work.lock();
                let job = work.pop_front();
                self.work_count.store(work.len() as u32, Release);
                job
            };
            if let Some(job) = job {
                job.run(&mut scratch, &|turn| self.pause(turn));
            }
        }
        self.drop_work();
    }

    // รอแถวของภาพก่อนหน้า ปกติสั้นมาก: หมุนรอก่อน นาน ๆ ค่อยยก CPU ให้คนอื่น
    fn pause(&self, turn: u32) -> bool {
        for _ in 0..200 {
            core::hint::spin_loop();
        }
        if turn % 8 == 7 {
            if self.stopped() {
                return false;
            }
            tasks::yield_now();
        }
        true
    }

    // ทิ้งภาพที่ยังไม่เริ่มถอด (ทิ้งนอกกุญแจ: การคืนภาพใช้เวลา)
    fn drop_work(&self) {
        let old = {
            self.work_count.store(0, Release);
            core::mem::take(&mut *self.work.lock())
        };
        drop(old);
    }

    fn call_helpers(self: &Arc<Media>) {
        let mut hands = Vec::new();
        if tasks::cores() > 1 {
            for _ in 0..tasks::cores().min(4) {
                hands.extend(self.task("video help", |m| m.help()).ok());
            }
        }
        *self.hands.lock() = hands;
    }

    fn decode_pictures(self: &Arc<Media>) {
        let mut pending: VecDeque<Ready> = VecDeque::new(); // ส่งให้ถอดแล้ว รอเสร็จ
        let mut jobs = Vec::new();
        let mut scratch = h264::Scratch::default();
        let (mut seek, mut last, mut decoder) = (0, i64::MIN, None::<(u16, h264::Decoder)>);
        let mut from = 0; // ภาพก่อนเวลานี้ถอดแต่ไม่แสดง
        let mut bytes = Vec::new();
        let mut spare = 0; // เลื่อนแล้วยังหา keyframe ไม่เจอ
        while !self.stopped() {
            // เสร็จแล้วส่งให้คนแสดง ตามลำดับ
            while pending.front().is_some_and(|r| r.pic.done()) {
                self.queue.lock().extend(pending.pop_front());
            }
            let wanted = self.seek.load(Acquire);
            if wanted != seek {
                let target = self.target.load(Acquire);
                let key = {
                    let lanes = self.lanes.lock();
                    let items = &lanes[0].items;
                    let at = items.iter().rposition(|i| i.key && i.pts <= target).or_else(|| items.iter().position(|i| i.key));
                    let there = self.full.load(Acquire) || items.iter().any(|i| i.pts <= target && i.pts + i.len > target);
                    at.filter(|_| there || (target == 0 && !items.is_empty())).map(|a| items[a].dts)
                };
                let nothing = self.full.load(Acquire) && self.about.lock().is_some() && !self.has_lane(0);
                match key {
                    Some(dts) => {
                        self.drop_work();
                        pending.clear();
                        self.queue.lock().clear();
                        if let Some((_, d)) = &mut decoder {
                            d.reset();
                        }
                        (last, from, seek, spare) = (dts - 1, target, wanted, 0);
                        self.video_seek.store(seek, Release);
                    }
                    None => {
                        spare += 1;
                        if nothing {
                            return; // มีแต่เสียง
                        }
                        tasks::sleep(1);
                    }
                }
                continue;
            }
            let hands = self.hands.lock().len();
            if self.queue.lock().len() >= AHEAD || pending.len() > hands + 1 {
                tasks::sleep(1);
                continue;
            }
            // ถัดไป (ตามเวลาถอด)
            let now = self.now();
            let (next, codec) = {
                let lanes = self.lanes.lock();
                let items = &lanes[0].items;
                let mut at = items.partition_point(|i| i.dts <= last);
                // ช้าเกิน 1.5 วินาทีแล้วมี keyframe รออยู่ก่อนถึงเวลา: กระโดดไปเลย
                if let Some(i) = items.get(at).filter(|i| i.pts < now - 1_500_000 && from < i.pts) {
                    if let Some(k) = items[at..].iter().rposition(|k| k.key && k.pts <= now).filter(|k| *k > 0) {
                        self.dropped.fetch_add(k as u32, Relaxed);
                        at += k;
                    }
                    let _ = i;
                }
                let gap = at > 0 && items.get(at).is_some_and(|i| i.dts > items[at - 1].dts + items[at - 1].len + 1_000_000);
                let next = items.get(at).copied().filter(|_| !gap || self.full.load(Acquire));
                (next, next.and_then(|i| lanes[0].configs.get(i.config as usize).cloned()).filter(|_| decoder.as_ref().map(|d| d.0) != next.map(|n| n.config)))
            };
            let Some(item) = next else {
                if !pending.is_empty() {
                    // ยังถอดไม่เสร็จ
                } else if self.full.load(Acquire) {
                    self.video_done.store(seek, Release);
                } else {
                    self.video_done.store(0, Release);
                }
                tasks::sleep(1);
                continue;
            };
            if let Some(Codec::H264 { config, .. }) = codec {
                decoder = h264::Decoder::new(&config).map(|d| (item.config, d));
                if hands == 0 {
                    self.call_helpers();
                }
            }
            if !self.read(item.at, item.size as usize, &mut bytes) {
                if self.full.load(Acquire) {
                    last = item.dts; // หายไปจริง ๆ: ข้าม
                } else {
                    tasks::sleep(1);
                }
                continue;
            }
            last = item.dts;
            let Some((_, d)) = &mut decoder else { continue };
            // ตามไม่ทัน: ภาพที่ไม่มีใครอ้างถึงไม่ต้องถอด
            d.skip_unused = item.pts + item.len < now && item.pts > from;
            let pic = d.decode(&bytes, &mut jobs);
            if self.hands.lock().is_empty() {
                for job in jobs.drain(..) {
                    job.run(&mut scratch, &|turn| self.pause(turn));
                }
            } else {
                let mut work = self.work.lock();
                work.extend(jobs.drain(..));
                self.work_count.store(work.len() as u32, Release);
                drop(work);
                tasks::unpark(&self.hands.lock());
            }
            match pic {
                Some(pic) if item.pts + item.len > from => {
                    if self.seek.load(Acquire) == seek {
                        pending.push_back(Ready { pts: item.pts, len: item.len, pic });
                    }
                }
                Some(_) => {}
                None => {
                    self.dropped.fetch_add(1, Relaxed);
                }
            }
            bytes.clear();
            let _ = spare;
        }
    }

    // ---------- งานถอดเสียง ----------

    fn decode_sound(&self) {
        let (mut seek, mut last, mut decoder) = (0, i64::MIN, None::<(u16, aac::Decoder, u32)>);
        let mut from = 0;
        let (mut bytes, mut wave) = (Vec::new(), Vec::new());
        while !self.stopped() {
            let wanted = self.seek.load(Acquire);
            if wanted != seek {
                let target = self.target.load(Acquire);
                let first = {
                    let lanes = self.lanes.lock();
                    let items = &lanes[1].items;
                    let at = items.partition_point(|i| i.pts <= target);
                    let there = self.full.load(Acquire) || items.iter().any(|i| i.pts <= target && i.pts + i.len > target);
                    (there || (target == 0 && !items.is_empty())).then(|| items.get(at.saturating_sub(2)).map_or(target, |i| i.dts))
                };
                match first {
                    Some(dts) => {
                        audio::flush(self.stream.load(Acquire));
                        if let Some((_, d, _)) = &mut decoder {
                            d.reset();
                        }
                        (last, from, seek) = (dts - 1, target, wanted);
                        self.sound_end.store(target, Release);
                        self.sound_seek.store(seek, Release);
                    }
                    None => tasks::sleep(1),
                }
                continue;
            }
            let (next, codec) = {
                let lanes = self.lanes.lock();
                let items = &lanes[1].items;
                let at = items.partition_point(|i| i.dts <= last);
                let gap = at > 0 && items.get(at).is_some_and(|i| i.dts > items[at - 1].dts + items[at - 1].len + 1_000_000);
                let next = items.get(at).copied().filter(|_| !gap || self.full.load(Acquire));
                (next, next.and_then(|i| lanes[1].configs.get(i.config as usize).cloned()).filter(|_| decoder.as_ref().map(|d| d.0) != next.map(|n| n.config)))
            };
            let Some(item) = next else {
                self.sound_done.store(if self.full.load(Acquire) { seek } else { 0 }, Release);
                tasks::sleep(1);
                continue;
            };
            if let Some(Codec::Aac { config }) = codec {
                let Some(c) = aac::Config::read(&config) else {
                    last = item.dts;
                    continue;
                };
                if self.sound_rate.load(Acquire) != c.rate {
                    audio::close(self.stream.load(Acquire));
                    let id = audio::open(if self.pid == 0 { "Video" } else { "Web" }, c.rate, 2, 0).unwrap_or(0);
                    audio::set_paused(id, true);
                    audio::set_stream_volume(id, self.volume() as u8);
                    self.stream.store(id, Release);
                    self.sound_rate.store(c.rate, Release);
                }
                decoder = Some((item.config, aac::Decoder::new(c), c.rate));
            }
            if !self.read(item.at, item.size as usize, &mut bytes) {
                if self.full.load(Acquire) {
                    last = item.dts;
                } else {
                    tasks::sleep(1);
                }
                continue;
            }
            last = item.dts;
            let Some((_, d, rate)) = &mut decoder else { continue };
            wave.clear();
            d.frame(&bytes, &mut wave);
            let us = |frames: usize| frames as i64 * 1_000_000 / *rate as i64;
            let skip = if item.pts < from { ((from - item.pts) * *rate as i64 / 1_000_000) as usize } else { 0 };
            if skip * 2 >= wave.len() {
                continue;
            }
            let mut rest = &wave[skip * 2..];
            let stream = self.stream.load(Acquire);
            let end = item.pts + us(wave.len() / 2);
            if stream == 0 {
                // ไม่มีการ์ดเสียง: แค่จดว่าถึงไหน แล้วรอนาฬิกา
                while end > self.now() + 500_000 && !self.stopped() && self.seek.load(Acquire) == seek {
                    tasks::sleep(2);
                }
                rest = &[];
            }
            while !rest.is_empty() && !self.stopped() && self.seek.load(Acquire) == seek {
                match audio::write(stream, rest) {
                    None => break,
                    Some(0) => tasks::sleep(1),
                    Some(n) => {
                        rest = &rest[n..];
                        self.sound_end.store(end - us(rest.len() / 2), Release);
                    }
                }
            }
        }
        audio::close(self.stream.load(Acquire));
    }

    // ---------- งานนาฬิกา ----------

    fn run_clock(&self) {
        let (mut shown, mut painted, mut seek) = (None::<Arc<Picture>>, (0u64, false), 0);
        let mut last_end = 0;
        let mut fresh = true; // เพิ่งเลื่อน ยังไม่ได้หยิบภาพแรก (กรอบอาจยังไม่มี จึงดูจาก painted ไม่ได้)
        while !self.stopped() {
            tasks::sleep(1);
            if !matches!(&*self.about.lock(), Some(Ok(_))) {
                continue;
            }
            let wanted = self.seek.load(Acquire);
            let has = [self.has_lane(0), self.has_lane(1)];
            let stream = self.stream.load(Acquire);
            if wanted != seek {
                audio::set_paused(stream, true);
                if self.seeking() {
                    continue;
                }
                seek = wanted;
                last_end = 0;
                fresh = true;
            }
            let done = [!has[0] || self.video_done.load(Acquire) == seek, !has[1] || self.sound_done.load(Acquire) == seek];
            let rate = self.sound_rate.load(Acquire).max(1) as i64;
            let queued = audio::queued(stream) as i64 * 1_000_000 / rate;
            let (ready, newest) = {
                let q = self.queue.lock();
                (q.len(), q.iter().map(|r| r.pts + r.len).max().unwrap_or(0))
            };
            let enough = (done[0] || ready >= 3) && (done[1] || stream == 0 && self.sound_rate.load(Acquire) != 0 || queued >= 200_000);
            self.enough.store(enough || self.clock.lock().running, Release);
            let mut now;
            {
                let mut c = self.clock.lock();
                let playing = self.playing.load(Acquire);
                now = c.now();
                if c.running {
                    let dry = (!done[0] && ready == 0 && now >= last_end.max(newest)) || (!done[1] && stream != 0 && queued < 20_000);
                    if !playing || dry {
                        c.set(now, false);
                    } else if stream != 0 && !done[1] {
                        // เสียงถึงไหนแล้วจริง ๆ: ต่างน้อยค่อย ๆ ขยับ ต่างมากตั้งใหม่
                        let heard = self.sound_end.load(Acquire) - queued - LATENCY;
                        let off = heard - now;
                        if off.abs() > 80_000 {
                            c.set(heard.max(self.target.load(Acquire)), true);
                        } else if off.abs() > 12_000 {
                            c.set(now + off / 8, true);
                        }
                        now = c.now();
                    }
                } else if playing && !self.ended.load(Acquire) {
                    if enough {
                        c.set(now, true);
                    }
                }
                self.waiting.store(playing && !c.running, Release);
                drop(c);
            }
            let running = self.clock.lock().running;
            if self.seek.load(Acquire) == seek {
                audio::set_paused(stream, !running && !(done[1] && self.playing.load(Acquire)));
            }
            // ภาพที่ถึงเวลา = ภาพหลังสุดที่เวลาของมันมาถึงแล้ว (เพิ่งเลื่อน: ภาพแรกที่มี)
            {
                let mut q = self.queue.lock();
                if self.seek.load(Acquire) == seek {
                    let pick = q.iter().enumerate().filter(|(_, r)| r.pts <= now + TICK / 2).max_by_key(|(_, r)| r.pts).map(|(i, _)| i);
                    let first = || fresh.then(|| q.iter().enumerate().min_by_key(|(_, r)| r.pts).map(|(i, _)| i)).flatten();
                    if let Some(i) = pick.or_else(first) {
                        let r = q.swap_remove(i);
                        let before = q.len();
                        q.retain(|o| o.pts > r.pts);
                        self.dropped.fetch_add((before - q.len()) as u32, Relaxed);
                        last_end = r.pts + r.len;
                        shown = Some(r.pic);
                        painted.1 = false;
                        fresh = false;
                    }
                }
            }
            let size = self.size.load(Acquire);
            let raw = self.raw.load(Acquire);
            let way = size | (raw as u64) << 63; // เปลี่ยนขนาดหรือเปลี่ยนวิธี = ทำใหม่
            if let Some(p) = &shown {
                if (!painted.1 || painted.0 != way) && size != 0 {
                    let (w, h) = fit(p.size(), ((size >> 32) as usize, size as u32 as usize));
                    let mut pixels = Vec::new();
                    if !raw {
                        paint(p, w, h, &mut pixels);
                    }
                    let film = raw.then(|| p.clone());
                    let serial = self.serial.load(Acquire).wrapping_add(1);
                    *self.shown.lock() = Some(Arc::new(Shown { pixels, film, w, h, serial }));
                    self.serial.store(serial, Release);
                    self.drawn.fetch_add(1, Relaxed);
                    painted = (way, true);
                }
            }
            // จบ
            if running && done[0] && done[1] && self.queue.lock().is_empty() && now >= last_end && (stream == 0 || audio::queued(stream) <= 32) {
                let length = self.length.load(Acquire);
                if length == 0 || now + 1_500_000 >= length || self.full.load(Acquire) {
                    self.clock.lock().set(if length > 0 { length } else { now }, false);
                    self.playing.store(false, Release);
                    self.ended.store(true, Release);
                }
            }
        }
    }
}

// สิ่งที่อ่านค้างอยู่ของสายข้อมูลหนึ่งสาย
#[derive(Default)]
pub struct Feed {
    movie: Option<Movie>,
    rest: Vec<u8>,
    at: u64,
}

// ขนาดใหญ่สุดที่อยู่ในกรอบโดยไม่ยืดภาพ
pub fn fit((w, h): (usize, usize), (bw, bh): (usize, usize)) -> (usize, usize) {
    let (w, h, bw, bh) = (w.max(1), h.max(1), bw.max(1), bh.max(1));
    if w * bh > h * bw { (bw, (h * bw / w).max(1)) } else { ((w * bh / h).max(1), bh) }
}

// ---------- ของโปรแกรม (NetSurf): system call 55 ----------

struct Opened {
    id: u32,
    media: Arc<Media>,
    feeds: Arc<SpinLock<[Feed; 4]>>,
}

static OPENED: SpinLock<Vec<Opened>> = SpinLock::new(Vec::new());
static NEXT: AtomicU32 = AtomicU32::new(1);
const MOST_OPEN: usize = 6; // ต่อโปรแกรม (วิดีโอหนึ่งเรื่องใช้สี่งาน)

pub fn add(media: Arc<Media>) -> Option<u32> {
    let mut all = OPENED.lock();
    if all.iter().filter(|o| o.media.pid == media.pid).count() >= MOST_OPEN {
        drop(all);
        media.close();
        return None;
    }
    let id = NEXT.fetch_add(1, Relaxed) & 0xFF_FFFF;
    all.push(Opened { id, media, feeds: Default::default() });
    Some(id)
}

pub fn find(id: u32, pid: u32) -> Option<Arc<Media>> {
    OPENED.lock().iter().find(|o| o.id == id && o.media.pid == pid).map(|o| o.media.clone())
}

pub fn remove(id: u32, pid: u32) {
    let gone = {
        let mut all = OPENED.lock();
        all.iter().position(|o| o.id == id && o.media.pid == pid).map(|i| all.swap_remove(i))
    };
    if let Some(o) = gone {
        o.media.close();
    }
}

// โปรแกรมจบ
pub fn forget(pid: u32) {
    let gone: Vec<Opened> = {
        let mut all = OPENED.lock();
        let (gone, stay) = core::mem::take(&mut *all).into_iter().partition(|o| o.media.pid == pid);
        *all = stay;
        gone
    };
    gone.iter().for_each(|o| o.media.close());
}

// 0 = เรียบร้อย, 1 = ข้อมูลใช้ไม่ได้, 2 = เต็ม (เว็บต้องทิ้งของเก่าก่อน)
pub fn append(id: u32, pid: u32, feed: usize, data: &[u8], offset: i64, from: i64, to: i64) -> u32 {
    let Some((media, feeds)) = OPENED.lock().iter().find(|o| o.id == id && o.media.pid == pid).map(|o| (o.media.clone(), o.feeds.clone())) else { return 1 };
    let limit = (crate::heap::stats().size as u64 / 5).min(300 << 20);
    if media.held() + data.len() as u64 > limit {
        return 2;
    }
    // ไม่มีใครแย่ง: โปรแกรมเรียกทีละครั้งต่อสาย และงานถอดไม่แตะ feeds
    let mut own = core::mem::take(&mut feeds.lock()[feed % 4]);
    let done = media.append(&mut own, data, offset, from, to);
    feeds.lock()[feed % 4] = own;
    done.is_err() as u32
}

impl Media {
    // ตัวเลขทั้งหมดที่หน้าเว็บอยากรู้ ในครั้งเดียว
    pub fn status(&self) -> [i64; 10] {
        let about = self.about();
        let (mut w, mut h) = (0, 0);
        let mut flags = match &about {
            Some(Ok(a)) => {
                (w, h) = (a.w, a.h);
                1
            }
            Some(Err(_)) => 2,
            None => 0,
        };
        let bits = [self.is_playing(), self.ended.load(Acquire), self.waiting.load(Acquire), self.seeking(), self.full.load(Acquire), self.enough.load(Acquire)];
        for (i, on) in bits.into_iter().enumerate() {
            flags |= (on as i64) << (i + 2);
        }
        [self.serial.load(Acquire) as i64, w as i64, h as i64, self.now(), self.length(), flags, self.held() as i64, self.drawn.load(Relaxed) as i64, self.dropped.load(Relaxed) as i64, 0]
    }
}
