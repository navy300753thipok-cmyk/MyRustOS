// music.rs — ถอดรหัสไฟล์เพลง: WAV (ข้อมูลดิบ), MP3 (mp3.rs), AAC (aac.rs) และ FLAC (บีบอัดแบบไม่เสียคุณภาพ) เขียนเองทั้งหมด
//
// แนวคิด FLAC:
// - เสียงจุดถัดไปมักใกล้เคียงกับที่ "เดา" ได้จากจุดก่อน ๆ (linear prediction) จึงเก็บแค่ส่วนที่เดาผิด (residual)
//   ซึ่งเป็นเลขเล็ก ๆ แล้วเข้ารหัสเลขเล็กด้วย Rice code (เลขน้อยใช้บิตน้อย)
// - ไฟล์แบ่งเป็น frame อิสระ (~4096 จุด) เริ่มถอดจาก frame ไหนก็ได้ จึงเลื่อนเพลงได้
// - ไฟล์มาจากที่ไหนก็ได้ ห้ามเชื่อ: อ่านเกินท้าย = จบ, ค่าผิดปกติ = ข้าม frame นั้น ไม่มีทางทำ OS พัง

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub fn is_music_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".wav") || n.ends_with(".flac") || n.ends_with(".mp3") || n.ends_with(".m4a") || n.ends_with(".aac")
}

pub struct Song {
    data: Arc<Vec<u8>>,
    kind: Kind,
    pub rate: u32,
    pub channels: usize,
    pub bits: u32,
    pub total: u64, // จำนวนเฟรมทั้งเพลง (0 = ไม่รู้)
    pub title: String,
    pub artist: String,
    pub format: String, // เช่น "FLAC 16-bit", "MP3 128 kbps"
    at: u64, // เฟรมถัดไป
}

enum Kind {
    Wav { start: usize, end: usize, float: bool },
    Flac { first: usize, pos: usize, fixed_block: u32, skip: usize },
    Aac { frames: Vec<(u32, u32)>, frame: usize, start: usize, skip: usize, decoder: Box<crate::aac::Decoder> },
    Mp3 { frames: Vec<u32>, frame: usize, start: usize, skip: usize, decoder: Box<crate::mp3::Decoder> }, // start = จุดเปล่าที่ต้องข้ามตอนเริ่มเพลง
}

fn le(b: &[u8]) -> u32 {
    b.iter().rev().fold(0, |v, &x| v << 8 | x as u32)
}

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0, |v, &x| v << 8 | x as u64)
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).trim_matches(|c: char| c == '\0' || c.is_whitespace()).chars().take(80).collect()
}

impl Song {
    pub fn open(data: Arc<Vec<u8>>) -> Result<Song, &'static str> {
        if data.len() > 44 && &data[..4] == b"RIFF" && &data[8..12] == b"WAVE" {
            Song::open_wav(data)
        } else if data.len() > 42 && &data[..4] == b"fLaC" {
            Song::open_flac(data)
        } else if data.len() > 16 && &data[4..8] == b"ftyp" {
            Song::open_mp4(data)
        } else if crate::aac::adts(&data).is_some_and(|(_, _, size)| data.get(size..).is_some_and(|b| crate::aac::adts(b).is_some())) {
            Song::open_adts(data)
        } else {
            Song::open_mp3(data)
        }
    }

    // เสียงในไฟล์ MP4 (.m4a หรือเสียงของวิดีโอ)
    fn open_mp4(data: Arc<Vec<u8>>) -> Result<Song, &'static str> {
        use crate::mp4::{box_head, Codec, Movie};
        let (mut at, mut movie) = (0usize, None::<Movie>);
        while let Some((name, head, size)) = data.get(at..).and_then(box_head) {
            let end = if size == 0 { data.len() } else { at.saturating_add(size as usize).min(data.len()) };
            let body = data.get(at + head..end).unwrap_or(&[]);
            match (&name, &mut movie) {
                (b"moov", _) => movie = Movie::read(body),
                (b"moof", Some(m)) => m.add_fragment(body, at as u64),
                _ => {}
            }
            at = end;
        }
        let m = movie.ok_or("damaged MP4 file")?;
        let sound = m.tracks.iter().find(|t| !t.video).ok_or("no sound in this file")?;
        let Codec::Aac { config } = &sound.codec else { return Err("this kind of sound is not supported") };
        let config = crate::aac::Config::read(config).ok_or("this kind of AAC is not supported")?;
        let frames = sound.samples.iter().filter(|s| s.at < u32::MAX as u64).map(|s| (s.at as u32, s.size)).collect();
        let mut song = Song::aac(data, config, frames, (sound.start * config.rate as u64 / sound.scale as u64) as usize);
        (song.title, song.artist) = (text(&m.title), text(&m.artist));
        Ok(song)
    }

    fn open_adts(data: Arc<Vec<u8>>) -> Result<Song, &'static str> {
        let (mut frames, mut at, mut config) = (Vec::new(), 0, None);
        while let Some((c, head, size)) = data.get(at..).and_then(crate::aac::adts) {
            config.get_or_insert(c);
            frames.push(((at + head) as u32, (size - head) as u32));
            at += size;
        }
        Ok(Song::aac(data, config.ok_or("damaged AAC file")?, frames, 0))
    }

    fn aac(data: Arc<Vec<u8>>, c: crate::aac::Config, frames: Vec<(u32, u32)>, start: usize) -> Song {
        let bytes: u64 = frames.iter().map(|f| f.1 as u64).sum();
        let total = (frames.len() as u64 * 1024).saturating_sub(start as u64);
        let format = alloc::format!("AAC  {} kbps", bytes * 8 * c.rate as u64 / (frames.len().max(1) as u64 * 1024 * 1000));
        let kind = Kind::Aac { frames, frame: 0, start, skip: start, decoder: Box::new(crate::aac::Decoder::new(c)) };
        Song { data, kind, rate: c.rate, channels: c.channels, bits: 0, total, title: String::new(), artist: String::new(), format, at: 0 }
    }

    fn open_mp3(data: Arc<Vec<u8>>) -> Result<Song, &'static str> {
        let i = crate::mp3::scan(&data).ok_or("not a WAV, FLAC, MP3 or AAC file")?;
        // อัตราเฉลี่ยทั้งเพลง (ไฟล์แบบ VBR แต่ละเฟรมไม่เท่ากัน)
        let kbps = (data.len() as u64 * 8 * i.header.rate as u64 / (i.total.max(1) * 1000) + 4) / 8 * 8;
        let kind = Kind::Mp3 { frames: i.frames, frame: 0, start: i.skip, skip: i.skip, decoder: Box::new(crate::mp3::Decoder::new()) };
        Ok(Song { data, kind, rate: i.header.rate, channels: i.header.channels, bits: 0, total: i.total, title: i.title, artist: i.artist, format: alloc::format!("MP3  {} kbps", kbps), at: 0 })
    }

    fn open_wav(data: Arc<Vec<u8>>) -> Result<Song, &'static str> {
        let mut song = Song { data: data.clone(), kind: Kind::Wav { start: 0, end: 0, float: false }, rate: 0, channels: 0, bits: 0, total: 0, title: String::new(), artist: String::new(), format: String::new(), at: 0 };
        let mut at = 12;
        while at + 8 <= data.len() {
            let size = le(&data[at + 4..at + 8]) as usize;
            let body = at + 8;
            let end = body.saturating_add(size).min(data.len());
            let chunk = &data[body..end];
            match &data[at..at + 4] {
                b"fmt " if chunk.len() >= 16 => {
                    let mut format = le(&chunk[0..2]);
                    if format == 0xFFFE && chunk.len() >= 26 {
                        format = le(&chunk[24..26]); // แบบขยาย: ชนิดจริงอยู่ข้างหลัง
                    }
                    song.channels = le(&chunk[2..4]) as usize;
                    song.rate = le(&chunk[4..8]);
                    song.bits = le(&chunk[14..16]);
                    if !matches!((format, song.bits), (1, 8 | 16 | 24 | 32) | (3, 32)) {
                        return Err("this kind of WAV is not supported");
                    }
                    song.kind = Kind::Wav { start: 0, end: 0, float: format == 3 };
                }
                b"data" => {
                    if let Kind::Wav { start, end: e, .. } = &mut song.kind {
                        (*start, *e) = (body, end);
                    }
                }
                b"LIST" if chunk.starts_with(b"INFO") => {
                    let mut p = 4;
                    while p + 8 <= chunk.len() {
                        let n = le(&chunk[p + 4..p + 8]) as usize;
                        let value = &chunk[p + 8..(p + 8).saturating_add(n).min(chunk.len())];
                        match &chunk[p..p + 4] {
                            b"INAM" => song.title = text(value),
                            b"IART" => song.artist = text(value),
                            _ => {}
                        }
                        p = p.saturating_add(8 + n + n % 2);
                    }
                }
                _ => {}
            }
            at = body.saturating_add(size).saturating_add(size % 2);
        }
        let Kind::Wav { start, end, .. } = song.kind else { return Err("damaged file") };
        if start == 0 || !(1..=8).contains(&song.channels) || !(4000..=192_000).contains(&song.rate) {
            return Err("damaged WAV file");
        }
        song.format = alloc::format!("WAV  {}-bit", song.bits);
        song.total = ((end - start) / (song.channels * song.bits as usize / 8)) as u64;
        Ok(song)
    }

    fn open_flac(data: Arc<Vec<u8>>) -> Result<Song, &'static str> {
        let mut song = Song { data: data.clone(), kind: Kind::Flac { first: 0, pos: 0, fixed_block: 0, skip: 0 }, rate: 0, channels: 0, bits: 0, total: 0, title: String::new(), artist: String::new(), format: String::new(), at: 0 };
        let mut at = 4;
        let mut block_size = 0;
        loop {
            let head = data.get(at..at + 4).ok_or("damaged FLAC file")?;
            let (last, kind, size) = (head[0] & 0x80 != 0, head[0] & 0x7F, be(&head[1..4]) as usize);
            let body = data.get(at + 4..at + 4 + size).ok_or("damaged FLAC file")?;
            match kind {
                0 if size >= 34 => {
                    block_size = be(&body[0..2]) as u32;
                    let packed = be(&body[10..18]);
                    song.rate = (packed >> 44) as u32;
                    song.channels = (packed >> 41 & 7) as usize + 1;
                    song.bits = (packed >> 36 & 31) as u32 + 1;
                    song.total = packed & 0xF_FFFF_FFFF;
                }
                4 => song.read_comments(body),
                _ => {}
            }
            at += 4 + size;
            if last {
                break;
            }
        }
        if !(4000..=192_000).contains(&song.rate) || song.bits < 4 || song.bits > 24 {
            return Err("this kind of FLAC is not supported");
        }
        song.format = alloc::format!("FLAC  {}-bit", song.bits);
        song.kind = Kind::Flac { first: at, pos: at, fixed_block: block_size, skip: 0 };
        Ok(song)
    }

    // ป้ายชื่อเพลงแบบ "TITLE=..." (Vorbis comment)
    fn read_comments(&mut self, b: &[u8]) {
        let mut at = 0;
        let mut next = |n: Option<usize>| -> Option<&[u8]> {
            let size = match n {
                Some(n) => n,
                None => {
                    let v = le(b.get(at..at + 4)?) as usize;
                    at += 4;
                    v
                }
            };
            let part = b.get(at..at.checked_add(size)?)?;
            at += size;
            Some(part)
        };
        if next(None).is_none() {
            return;
        }
        let count = next(Some(4)).map_or(0, le);
        for _ in 0..count.min(200) {
            let Some(item) = next(None) else { return };
            let Some(eq) = item.iter().position(|&c| c == b'=') else { continue };
            if item[..eq].eq_ignore_ascii_case(b"TITLE") {
                self.title = text(&item[eq + 1..]);
            } else if item[..eq].eq_ignore_ascii_case(b"ARTIST") {
                self.artist = text(&item[eq + 1..]);
            }
        }
    }

    pub fn position(&self) -> u64 {
        self.at
    }

    // ถอดช่วงถัดไปต่อท้าย out เป็นสเตอริโอ 16 บิต คืน false = จบเพลง
    pub fn next(&mut self, out: &mut Vec<i16>) -> bool {
        let data = self.data.clone(); // Arc: ก๊อปแค่ตัวชี้
        match &mut self.kind {
            Kind::Mp3 { frames, frame, skip, decoder, .. } => {
                let mut wave = Vec::new();
                loop {
                    let Some(&at) = frames.get(*frame).filter(|_| self.total == 0 || self.at < self.total) else { return false };
                    *frame += 1;
                    let Some((h, bytes)) = crate::mp3::Header::read(&data[at as usize..]).and_then(|h| Some((h, data.get(at as usize..at as usize + h.size)?))) else { continue };
                    wave.clear();
                    decoder.frame(&h, bytes, &mut wave);
                    let from = (*skip).min(wave.len() / 2);
                    *skip -= from;
                    if from * 2 < wave.len() {
                        // ท้ายเพลง: จุดเปล่าที่ตัวเข้ารหัสเติมไว้ไม่ต้องเล่น
                        let left = if self.total > 0 { (self.total - self.at) as usize } else { usize::MAX };
                        let n = (wave.len() / 2 - from).min(left);
                        out.extend_from_slice(&wave[from * 2..(from + n) * 2]);
                        self.at += n as u64;
                        return true;
                    }
                }
            }
            Kind::Aac { frames, frame, skip, decoder, .. } => {
                let mut wave = Vec::new();
                while let Some(&(at, size)) = frames.get(*frame) {
                    *frame += 1;
                    wave.clear();
                    decoder.frame(data.get(at as usize..).and_then(|b| b.get(..size as usize)).unwrap_or(&[]), &mut wave);
                    let from = (*skip).min(1024);
                    *skip -= from;
                    if from < 1024 {
                        out.extend_from_slice(&wave[from * 2..]);
                        self.at += 1024 - from as u64;
                        return true;
                    }
                }
                false
            }
            Kind::Wav { start, end, float } => {
                let width = self.bits as usize / 8;
                let frame = width * self.channels;
                let from = *start + self.at as usize * frame;
                let to = (from + 4096 * frame).min(*end);
                if from + frame > to {
                    return false;
                }
                for f in data[from..to].chunks_exact(frame) {
                    let sample = |c: usize| {
                        let b = &f[c * width..(c + 1) * width];
                        match width {
                            1 => (b[0] as i16 - 128) << 8,
                            4 if *float => (f32::from_le_bytes([b[0], b[1], b[2], b[3]]) * 32767.0) as i16,
                            _ => i16::from_le_bytes([b[width - 2], b[width - 1]]), // 16/24/32 บิต: สองไบต์บนสุด
                        }
                    };
                    out.push(sample(0));
                    out.push(sample(if self.channels > 1 { 1 } else { 0 }));
                }
                self.at += ((to - from) / frame) as u64;
                true
            }
            Kind::Flac { pos, fixed_block, skip, .. } => {
                // frame เสีย: หาหัวของ frame ถัดไปแล้วทำต่อ
                while *pos + 8 < data.len() {
                    let Some(h) = Header::read(&data, *pos, *fixed_block) else {
                        *pos += 1;
                        continue;
                    };
                    let bits = if h.bits == 0 { self.bits } else { h.bits };
                    let Some((channels, end)) = decode_frame(&data, *pos, &h, bits) else {
                        *pos += 1;
                        continue;
                    };
                    *pos = end;
                    let right = if channels.len() > 1 { 1 } else { 0 };
                    let to16 = |v: i32| if bits > 16 { (v >> (bits - 16)) as i16 } else { (v << (16 - bits)) as i16 };
                    let from = core::mem::take(skip).min(h.block);
                    for i in from..h.block {
                        out.push(to16(channels[0][i]));
                        out.push(to16(channels[right][i]));
                    }
                    self.at += (h.block - from) as u64;
                    return true;
                }
                false
            }
        }
    }

    // ไปที่เฟรม target
    pub fn seek(&mut self, target: u64) {
        let target = if self.total > 0 { target.min(self.total) } else { target };
        if let Kind::Flac { first, pos, fixed_block, skip } = &mut self.kind {
            // ค้นแบบแบ่งครึ่ง: กระโดดไปกลางไฟล์ หาหัว frame อ่านว่าเป็นเฟรมที่เท่าไร แล้วตัดครึ่งที่ไม่ใช่ทิ้ง
            let data = &self.data;
            // ข้อมูลเสียงบางช่วงบังเอิญหน้าตาเหมือนหัว frame: ต้องถอดได้และ checksum ท้าย frame ถูกด้วยถึงจะเชื่อ
            let depth = self.bits;
            let find = |from: usize, to: usize| {
                (from..to).find_map(|p| {
                    let h = Header::read(data, p, *fixed_block)?;
                    decode_frame(data, p, &h, if h.bits == 0 { depth } else { h.bits })?;
                    Some((p, h))
                })
            };
            let (mut low, mut high) = (*first, data.len());
            let mut best = (*first, 0u64);
            while high - low > 1 {
                let middle = low + (high - low) / 2;
                match find(middle, high) {
                    Some((p, h)) if h.first <= target => {
                        best = (p, h.first);
                        low = p + 1;
                    }
                    _ => high = middle,
                }
            }
            *pos = best.0;
            *skip = (target - best.1) as usize;
        }
        if let Kind::Aac { frames, frame, start, skip, decoder } = &mut self.kind {
            // คลื่นทับกับเฟรมก่อน: ถอดเฟรมก่อนหน้าด้วยแล้วทิ้ง
            let sample = target as usize + *start;
            *frame = (sample / 1024).saturating_sub(1).min(frames.len());
            *skip = sample - *frame * 1024;
            decoder.reset();
        }
        if let Kind::Mp3 { frames, frame, start, skip, decoder } = &mut self.kind {
            // เริ่มถอดก่อนถึงจุดนั้นสักหน่อย: เฟรมหนึ่งใช้ข้อมูลที่ค้างจากเฟรมก่อน ๆ (ไม่เกิน 511 ไบต์) และคลื่นทับกับเฟรมก่อน
            let size = crate::mp3::Header::read(&self.data[frames[0] as usize..]).map_or(1152, |h| h.samples());
            let sample = target as usize + *start;
            *frame = (sample / size).saturating_sub(12).min(frames.len());
            *skip = sample - *frame * size;
            decoder.reset();
        }
        self.at = target;
    }
}

// ---------- FLAC ----------

struct Bits<'a> {
    data: &'a [u8],
    at: usize, // ตำแหน่งเป็นบิต
}

impl Bits<'_> {
    fn get(&mut self, n: u32) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        let byte = self.at / 8;
        let b = self.data.get(byte..byte + 5).map(be).or_else(|| {
            // ใกล้ท้ายไฟล์: เติมศูนย์
            (self.at + n as usize <= self.data.len() * 8).then(|| {
                let mut tail = [0u8; 5];
                let rest = &self.data[byte..];
                tail[..rest.len()].copy_from_slice(rest);
                be(&tail)
            })
        })?;
        let shift = 40 - (self.at % 8) as u32 - n;
        self.at += n as usize;
        Some((b >> shift & ((1u64 << n) - 1)) as u32)
    }

    fn signed(&mut self, n: u32) -> Option<i32> {
        if n == 0 {
            return Some(0);
        }
        let v = self.get(n)?;
        Some(((v << (32 - n)) as i32) >> (32 - n)) // ดันบิตเครื่องหมายไปบนสุดแล้วเลื่อนกลับ
    }

    // นับศูนย์จนเจอ 1
    fn unary(&mut self) -> Option<u32> {
        let mut count = 0;
        loop {
            let byte = *self.data.get(self.at / 8)? << (self.at % 8);
            if byte != 0 {
                let z = byte.leading_zeros();
                self.at += z as usize + 1;
                return Some(count + z);
            }
            let step = 8 - self.at % 8;
            count += step as u32;
            self.at += step;
        }
    }
}

struct Header {
    first: u64, // เฟรมแรกของ frame นี้อยู่ลำดับที่เท่าไรของเพลง
    block: usize,
    assignment: u32,
    bits: u32, // 0 = ตามหัวไฟล์
    length: usize,
}

impl Header {
    fn read(data: &[u8], at: usize, fixed_block: u32) -> Option<Header> {
        let b = data.get(at..(at + 16).min(data.len()))?;
        if b.len() < 6 || b[0] != 0xFF || b[1] & 0xFE != 0xF8 {
            return None;
        }
        let (size, rate, assignment, depth) = (b[2] >> 4, b[2] & 15, (b[3] >> 4) as u32, b[3] >> 1 & 7);
        if size == 0 || rate == 15 || assignment > 10 || b[3] & 1 != 0 {
            return None;
        }
        // เลขลำดับแบบ UTF-8 ขยาย (ยาวได้ 7 ไบต์)
        let ones = b[4].leading_ones() as usize;
        let extra = match ones {
            0 => 0,
            2..=7 => ones - 1,
            _ => return None,
        };
        let mut number = if ones == 0 { b[4] as u64 } else { b[4] as u64 & (0x7Fu64 >> ones) };
        let mut p = 5;
        for _ in 0..extra {
            number = number << 6 | (*b.get(p)? & 0x3F) as u64;
            p += 1;
        }
        let block = match size {
            1 => 192,
            2..=5 => 576 << (size - 2),
            6 => {
                p += 1;
                *b.get(p - 1)? as usize + 1
            }
            7 => {
                p += 2;
                be(b.get(p - 2..p)?) as usize + 1
            }
            _ => 256 << (size - 8),
        };
        p += match rate {
            12 => 1,
            13 | 14 => 2,
            _ => 0,
        };
        if crc8(b.get(..p)?) != *b.get(p)? {
            return None;
        }
        let first = if b[1] & 1 != 0 { number } else { number * fixed_block as u64 };
        let bits = [0, 8, 12, 0, 16, 20, 24, 0][depth as usize];
        Some(Header { first, block, assignment, bits, length: p + 1 })
    }
}

fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |mut crc, &b| {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { crc << 1 ^ 7 } else { crc << 1 };
        }
        crc
    })
}

const CRC16: [u16; 256] = {
    let mut table = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut k = 0;
        while k < 8 {
            crc = if crc & 0x8000 != 0 { crc << 1 ^ 0x8005 } else { crc << 1 };
            k += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

// คืน (เสียงของแต่ละช่อง, ตำแหน่งไบต์ถัดจาก frame นี้)
fn decode_frame(data: &[u8], at: usize, h: &Header, bits: u32) -> Option<(Vec<Vec<i32>>, usize)> {
    let mut r = Bits { data, at: (at + h.length) * 8 };
    let count = if h.assignment < 8 { h.assignment as usize + 1 } else { 2 };
    let mut channels = Vec::with_capacity(count);
    for c in 0..count {
        // ช่อง "ผลต่าง" ต้องใช้เพิ่มหนึ่งบิต
        let side = matches!((h.assignment, c), (8, 1) | (9, 0) | (10, 1));
        channels.push(subframe(&mut r, h.block, bits + side as u32)?);
    }
    let end = r.at.div_ceil(8);
    let crc = data.get(at..end)?.iter().fold(0u16, |crc, &b| crc << 8 ^ CRC16[(crc >> 8) as usize ^ b as usize]);
    if crc as u64 != be(data.get(end..end + 2)?) {
        return None;
    }
    if h.assignment >= 8 {
        let (a, b) = channels.split_at_mut(1);
        for (x, y) in a[0].iter_mut().zip(b[0].iter_mut()) {
            match h.assignment {
                8 => *y = x.wrapping_sub(*y),  // ซ้าย + ผลต่าง
                9 => *x = x.wrapping_add(*y),  // ผลต่าง + ขวา
                _ => {
                    let middle = x.wrapping_shl(1) | (*y & 1); // กลาง + ผลต่าง
                    (*x, *y) = (middle.wrapping_add(*y) >> 1, middle.wrapping_sub(*y) >> 1);
                }
            }
        }
    }
    Some((channels, end + 2))
}

fn subframe(r: &mut Bits, n: usize, bits: u32) -> Option<Vec<i32>> {
    let head = r.get(8)?;
    if head & 0x80 != 0 {
        return None;
    }
    let wasted = if head & 1 != 0 { r.unary()? + 1 } else { 0 };
    let bits = bits.checked_sub(wasted).filter(|&b| b > 0)?;
    let kind = head >> 1 & 63;
    let mut out = Vec::with_capacity(n);
    match kind {
        0 => out.resize(n, r.signed(bits)?),
        1 => {
            for _ in 0..n {
                out.push(r.signed(bits)?);
            }
        }
        8..=12 | 32..=63 => {
            let order = if kind < 32 { kind as usize - 8 } else { kind as usize - 31 };
            if order > n {
                return None;
            }
            for _ in 0..order {
                out.push(r.signed(bits)?);
            }
            // ตัวคูณของการเดา: แบบสำเร็จรูป (fixed) หรือที่ตัวบีบอัดคำนวณมาให้ (LPC)
            let mut coefs = [0i64; 32];
            let mut shift = 0;
            if kind < 32 {
                let fixed: &[i64] = [&[][..], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]][order];
                coefs[..order].copy_from_slice(fixed);
            } else {
                let precision = r.get(4)? + 1;
                shift = r.signed(5)?;
                if precision == 16 || shift < 0 {
                    return None;
                }
                for c in &mut coefs[..order] {
                    *c = r.signed(precision)? as i64;
                }
            }
            residual(r, n, order, &mut out)?;
            for i in order..n {
                let guess: i64 = out[i - order..i].iter().rev().zip(&coefs).map(|(&s, &c)| (s as i64).wrapping_mul(c)).fold(0, i64::wrapping_add);
                out[i] = out[i].wrapping_add((guess >> shift) as i32);
            }
        }
        _ => return None,
    }
    if wasted > 0 {
        for v in &mut out {
            *v = v.wrapping_shl(wasted);
        }
    }
    Some(out)
}

fn residual(r: &mut Bits, n: usize, order: usize, out: &mut Vec<i32>) -> Option<()> {
    let wide = match r.get(2)? {
        0 => 4,
        1 => 5,
        _ => return None,
    };
    let parts = 1usize << r.get(4)?;
    if n % parts != 0 || n / parts < order {
        return None;
    }
    for p in 0..parts {
        let count = n / parts - if p == 0 { order } else { 0 };
        let k = r.get(wide)?;
        if k == (1 << wide) - 1 {
            let raw = r.get(5)?;
            for _ in 0..count {
                out.push(r.signed(raw)?);
            }
            continue;
        }
        for _ in 0..count {
            let v = r.unary()?.wrapping_shl(k) | r.get(k)?;
            out.push((v >> 1) as i32 ^ -((v & 1) as i32)); // 0 1 2 3 4 → 0 -1 1 -2 2
        }
    }
    Some(())
}
