// mp4.rs — อ่านกล่องของไฟล์ MP4 / M4A / MOV (ISO/IEC 14496-12) ไม่พึ่งเคอร์เนล
//
// แนวคิด: ไฟล์ = กล่องซ้อนกล่อง (ขนาด 4 ไบต์ + ชื่อ 4 ตัว + เนื้อ) ตัวภาพ/เสียงจริงกองรวมอยู่ใน mdat
// ส่วน moov เป็นสารบัญ: ภาพที่ n อยู่ไบต์ไหน ยาวเท่าไร แสดงเมื่อไร เริ่มดูจากตรงนั้นได้ไหม (keyframe)
// ไฟล์จากเว็บมักเป็นแบบ "ชิ้น ๆ" (fragmented): moov ว่าง แล้วมี moof + mdat ต่อกันไปทีละไม่กี่วินาที
// ห้ามเชื่อเลขในไฟล์: ทุกการอ่านผ่าน Part ซึ่งเกินท้ายแล้วได้ศูนย์ และจำกัดจำนวนรวม

use alloc::vec::Vec;

const MOST_SAMPLES: usize = 4_000_000; // ~18 ชั่วโมงที่ 60 ภาพต่อวินาที

#[derive(Clone, Copy)]
struct Part<'a>(&'a [u8]);

impl<'a> Part<'a> {
    fn u8(&self, at: usize) -> u32 {
        self.0.get(at).copied().unwrap_or(0) as u32
    }
    fn u16(&self, at: usize) -> u32 {
        self.u8(at) << 8 | self.u8(at + 1)
    }
    fn u32(&self, at: usize) -> u32 {
        self.u16(at) << 16 | self.u16(at + 2)
    }
    fn u64(&self, at: usize) -> u64 {
        (self.u32(at) as u64) << 32 | self.u32(at + 4) as u64
    }
    fn from(&self, at: usize) -> Part<'a> {
        Part(self.0.get(at..).unwrap_or(&[]))
    }
    // (ชื่อ, เนื้อ, ตำแหน่งของเนื้อ) ทีละกล่อง
    fn boxes(self) -> impl Iterator<Item = ([u8; 4], Part<'a>)> {
        let mut at = 0;
        core::iter::from_fn(move || {
            let (name, head, size) = box_head(self.0.get(at..)?)?;
            let end = if size == 0 { self.0.len() } else { at.checked_add(usize::try_from(size).ok()?)?.min(self.0.len()) };
            let body = self.0.get(at + head..end)?;
            at = end;
            Some((name, Part(body)))
        })
    }
    fn find(self, name: &[u8; 4]) -> Option<Part<'a>> {
        self.boxes().find(|b| &b.0 == name).map(|b| b.1)
    }
}

// (ชื่อ, ขนาดหัว, ขนาดทั้งกล่อง; 0 = ถึงท้ายไฟล์)
pub fn box_head(b: &[u8]) -> Option<([u8; 4], usize, u64)> {
    if b.len() < 8 {
        return None;
    }
    let p = Part(b);
    let (head, size) = match p.u32(0) {
        1 if b.len() >= 16 => (16, p.u64(8)),
        1 => return None,
        n => (8, n as u64),
    };
    (size == 0 || size >= head as u64).then_some(([b[4], b[5], b[6], b[7]], head, size))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    pub at: u64, // ตำแหน่งในไฟล์
    pub size: u32,
    pub key: bool,
    pub shift: i32, // แสดงช้ากว่าลำดับถอด (ภาพ B)
    pub time: u64,  // เวลาถอด หน่วยของ track
}

#[derive(Clone, Debug, PartialEq)]
pub enum Codec {
    H264 { config: Vec<u8>, width: u32, height: u32 }, // avcC
    Aac { config: Vec<u8> },
    Other([u8; 4]),
}

#[derive(Clone, Debug)]
pub struct Track {
    pub id: u32,
    pub codec: Codec,
    pub video: bool,
    pub scale: u32,   // หน่วยเวลาต่อวินาที
    pub start: u64,   // เวลาที่ถือเป็นศูนย์ (edit list)
    pub samples: Vec<Sample>,
    pub end: u64, // เวลาหลัง sample สุดท้าย
    default: (u32, u32, u32), // trex: ระยะเวลา ขนาด ธง
}

impl Track {
    // เวลาแสดงเป็น ms (ใช้ใน tools/mediatest)
    #[allow(dead_code)]
    pub fn ms(&self, s: &Sample) -> i64 {
        (s.time as i64 + s.shift as i64 - self.start as i64) * 1000 / self.scale as i64
    }
    pub fn length_ms(&self) -> u64 {
        self.end.saturating_sub(self.start).saturating_mul(1000) / self.scale as u64
    }
}

#[derive(Clone, Debug, Default)]
pub struct Movie {
    pub tracks: Vec<Track>,
    pub length_ms: u64,
    pub title: Vec<u8>,
    pub artist: Vec<u8>,
}

impl Movie {
    // เนื้อในของกล่อง moov
    pub fn read(moov: &[u8]) -> Option<Movie> {
        let moov = Part(moov);
        let mut movie = Movie::default();
        let mut movie_scale = 1000;
        if let Some(h) = moov.find(b"mvhd") {
            let (scale, length) = if h.u8(0) == 1 { (h.u32(20), h.u64(24)) } else { (h.u32(12), h.u32(16) as u64) };
            movie_scale = scale.max(1);
            if length != u32::MAX as u64 {
                movie.length_ms = length.saturating_mul(1000) / movie_scale as u64;
            }
        }
        for (_, trak) in moov.boxes().filter(|b| &b.0 == b"trak").take(32) {
            if let Some(t) = read_track(trak, movie_scale) {
                movie.tracks.push(t);
            }
        }
        if let Some(mvex) = moov.find(b"mvex") {
            for (_, x) in mvex.boxes().filter(|b| &b.0 == b"trex") {
                if let Some(t) = movie.tracks.iter_mut().find(|t| t.id == x.u32(4)) {
                    t.default = (x.u32(12), x.u32(16), x.u32(20));
                }
            }
        }
        if let Some(list) = moov.find(b"udta").and_then(|u| u.find(b"meta")).and_then(|m| m.from(4).find(b"ilst")) {
            for (name, item) in list.boxes() {
                let Some(text) = item.find(b"data") else { continue };
                match &name {
                    b"\xA9nam" => movie.title = text.from(8).0.to_vec(),
                    b"\xA9ART" => movie.artist = text.from(8).0.to_vec(),
                    _ => {}
                }
            }
        }
        for t in &movie.tracks {
            movie.length_ms = movie.length_ms.max(t.length_ms());
        }
        (!movie.tracks.is_empty()).then_some(movie)
    }

    // เนื้อในของกล่อง moof หนึ่งกล่อง (at = ตำแหน่งของหัวกล่องในไฟล์)
    pub fn add_fragment(&mut self, moof: &[u8], at: u64) {
        for (_, traf) in Part(moof).boxes().filter(|b| &b.0 == b"traf") {
            let Some(h) = traf.find(b"tfhd") else { continue };
            let Some(t) = self.tracks.iter_mut().find(|t| t.id == h.u32(4)) else { continue };
            let flags = h.u32(0) & 0xFF_FFFF;
            let mut p = 8;
            let mut base = at;
            if flags & 1 != 0 {
                base = h.u64(p);
                p += 8;
            }
            if flags & 2 != 0 {
                p += 4;
            }
            let mut field = |bit: u32, other: u32| {
                if flags & bit == 0 {
                    return other;
                }
                p += 4;
                h.u32(p - 4)
            };
            let default = (field(8, t.default.0), field(0x10, t.default.1), field(0x20, t.default.2));
            let mut time = match traf.find(b"tfdt") {
                Some(d) if d.u8(0) == 1 => d.u64(4),
                Some(d) => d.u32(4) as u64,
                None => t.end,
            };
            let mut place = base;
            for (_, run) in traf.boxes().filter(|b| &b.0 == b"trun") {
                let flags = run.u32(0) & 0xFF_FFFF;
                let count = run.u32(4) as usize;
                let mut p = 8;
                if flags & 1 != 0 {
                    place = base.wrapping_add(run.u32(p) as i32 as i64 as u64);
                    p += 4;
                }
                let first = (flags & 4 != 0).then(|| run.u32(p));
                p += if first.is_some() { 4 } else { 0 };
                let each = (flags >> 8 & 15).count_ones() as usize * 4;
                if count > MOST_SAMPLES.saturating_sub(t.samples.len()) || (each > 0 && count > run.0.len() / each) {
                    return;
                }
                for i in 0..count {
                    let mut field = |bit: u32, other: u32| {
                        if flags & bit == 0 {
                            return other;
                        }
                        p += 4;
                        run.u32(p - 4)
                    };
                    let length = field(0x100, default.0);
                    let size = field(0x200, default.1);
                    let how = field(0x400, if i == 0 { first.unwrap_or(default.2) } else { default.2 });
                    let shift = field(0x800, 0) as i32;
                    t.samples.push(Sample { at: place, size, key: how & 0x1_0000 == 0, shift, time });
                    place = place.wrapping_add(size as u64);
                    time = time.saturating_add(length as u64);
                }
            }
            t.end = time;
            self.length_ms = self.length_ms.max(t.length_ms());
        }
    }
}

fn read_track(trak: Part, movie_scale: u32) -> Option<Track> {
    let head = trak.find(b"tkhd")?;
    let id = head.u32(if head.u8(0) == 1 { 20 } else { 12 });
    let mdia = trak.find(b"mdia")?;
    let time = mdia.find(b"mdhd")?;
    let scale = time.u32(if time.u8(0) == 1 { 20 } else { 12 }).max(1);
    let kind = mdia.find(b"hdlr")?.u32(8).to_be_bytes();
    let video = &kind == b"vide";
    if !video && &kind != b"soun" {
        return None;
    }
    let table = mdia.find(b"minf")?.find(b"stbl")?;
    let codec = read_codec(table.find(b"stsd")?, video);
    let mut t = Track { id, codec, video, scale, start: 0, samples: Vec::new(), end: 0, default: (0, 0, 0) };
    // edit list: ข้ามต้นเสียง (ช่วงอุ่นเครื่องของตัวเข้ารหัส) หรือให้เริ่มช้า
    if let Some(list) = trak.find(b"edts").and_then(|e| e.find(b"elst")) {
        let wide = list.u8(0) == 1;
        let mut late = 0;
        for i in 0..(list.u32(4) as usize).min(4) {
            let p = 8 + i * if wide { 20 } else { 12 };
            let (length, from) = if wide { (list.u64(p), list.u64(p + 8) as i64) } else { (list.u32(p) as u64, list.u32(p + 4) as i32 as i64) };
            if from >= 0 {
                t.start = (from as u64).saturating_sub(late);
                break;
            }
            late = length.saturating_mul(scale as u64) / movie_scale as u64; // ช่วงว่างก่อนเริ่ม
        }
    }
    read_samples(table, &mut t);
    Some(t)
}

fn read_codec(stsd: Part, video: bool) -> Codec {
    let Some((name, entry)) = stsd.from(8).boxes().next() else { return Codec::Other(*b"none") };
    if video {
        if let (b"avc1" | b"avc3", Some(c)) = (&name, entry.from(78).find(b"avcC")) {
            return Codec::H264 { config: c.0.to_vec(), width: entry.u16(24), height: entry.u16(26) };
        }
        return Codec::Other(name);
    }
    if &name != b"mp4a" {
        return Codec::Other(name);
    }
    // MOV รุ่น 1/2 มีข้อมูลเพิ่มก่อนกล่องข้างใน และอาจห่อด้วย wave
    let inner = entry.from(28 + match entry.u16(8) { 1 => 16, 2 => 36, _ => 0 });
    let esds = inner.find(b"esds").or_else(|| inner.find(b"wave").and_then(|w| w.find(b"esds")));
    match esds.and_then(|e| descriptor(e.from(4), 0)) {
        Some(config) => Codec::Aac { config },
        None => Codec::Other(name),
    }
}

// esds = ป้ายซ้อนป้าย: 3 (ES) → 4 (DecoderConfig) → 5 (ตั้งค่าของตัวถอด)
fn descriptor(p: Part, depth: u32) -> Option<Vec<u8>> {
    let mut at = 0;
    while at < p.0.len() && depth < 4 {
        let tag = p.u8(at);
        at += 1;
        let mut size = 0;
        for _ in 0..4 {
            let b = p.u8(at);
            at += 1;
            size = size << 7 | (b & 0x7F) as usize;
            if b & 0x80 == 0 {
                break;
            }
        }
        let body = Part(p.0.get(at..(at + size).min(p.0.len()))?);
        match tag {
            3 => {
                let flags = body.u8(2);
                let skip = 3 + if flags & 0x80 != 0 { 2 } else { 0 } + if flags & 0x40 != 0 { 1 + body.u8(3) as usize } else { 0 } + if flags & 0x20 != 0 { 2 } else { 0 };
                return descriptor(body.from(skip), depth + 1);
            }
            4 => {
                // 0x40 = MPEG-4 audio, 0x66..0x68 = MPEG-2 AAC (อย่างอื่นเช่น 0x6B = MP3)
                return matches!(body.u8(0), 0x40 | 0x66..=0x68).then(|| descriptor(body.from(13), depth + 1)).flatten();
            }
            5 => return Some(body.0.to_vec()),
            _ => at += size,
        }
    }
    None
}

fn read_samples(table: Part, t: &mut Track) -> Option<()> {
    let sizes = table.find(b"stsz")?;
    let (same, count) = (sizes.u32(4), sizes.u32(8) as usize);
    if count > MOST_SAMPLES || (same == 0 && count > sizes.0.len() / 4) {
        return None;
    }
    t.samples = (0..count).map(|i| Sample { size: if same > 0 { same } else { sizes.u32(12 + i * 4) }, key: true, ..Sample::default() }).collect();
    // อยู่ไบต์ไหน: ภาพถูกรวมเป็น chunk และตาราง stsc บอกว่า chunk ช่วงไหนมีกี่ภาพ
    let (places, wide) = match table.find(b"stco") {
        Some(p) => (p, false),
        None => (table.find(b"co64")?, true),
    };
    let chunks = (places.u32(4) as usize).min(places.0.len() / if wide { 8 } else { 4 });
    let runs = table.find(b"stsc")?;
    let run_count = (runs.u32(4) as usize).min(runs.0.len() / 12);
    let (mut run, mut next) = (0, 0);
    for chunk in 0..chunks {
        while run + 1 < run_count && runs.u32(8 + (run + 1) * 12) as usize <= chunk + 1 {
            run += 1;
        }
        let mut at = if wide { places.u64(8 + chunk * 8) } else { places.u32(8 + chunk * 4) as u64 };
        for _ in 0..runs.u32(8 + run * 12 + 4) {
            let Some(s) = t.samples.get_mut(next) else { break };
            s.at = at;
            at = at.saturating_add(s.size as u64);
            next += 1;
        }
    }
    t.samples.truncate(next);
    let mut each = |name: &[u8; 4], mut set: &mut dyn FnMut(&mut Sample, u32)| {
        let Some(p) = table.find(name) else { return };
        let mut i = 0;
        for r in 0..(p.u32(4) as usize).min(p.0.len() / 8) {
            for _ in 0..p.u32(8 + r * 8) {
                let Some(s) = t.samples.get_mut(i) else { return };
                (&mut set)(s, p.u32(12 + r * 8));
                i += 1;
            }
        }
    };
    let mut time = 0u64;
    each(b"stts", &mut |s, length| {
        s.time = time;
        time = time.saturating_add(length as u64);
    });
    each(b"ctts", &mut |s, shift| s.shift = shift as i32);
    t.end = time;
    if let Some(keys) = table.find(b"stss") {
        t.samples.iter_mut().for_each(|s| s.key = false);
        for i in 0..(keys.u32(4) as usize).min(keys.0.len() / 4) {
            if let Some(s) = t.samples.get_mut((keys.u32(8 + i * 4) as usize).wrapping_sub(1)) {
                s.key = true;
            }
        }
    }
    Some(())
}
