// exfat.rs — ส่วนที่ exFAT ต่างจาก FAT (แฟลชไดรฟ์และการ์ด 64 GB ขึ้นไปส่วนมากเป็นแบบนี้) เป็นส่วนหนึ่งของ fat.rs
//
// แนวคิด:
// - ไฟล์ใหญ่เกิน 4 GB ได้ (FAT32 ไม่ได้ เพราะช่องขนาดไฟล์มีแค่ 32 บิต)
// - ที่ว่างจดเป็น "แผนที่บิต" (allocation bitmap) หนึ่งบิตต่อ cluster หาที่ว่างเร็วกว่าไล่ตาราง FAT มาก
// - ไฟล์ที่ได้ cluster ติดกันหมด ติดธง "ไม่มีโซ่" ไว้ ตาราง FAT ของมันไม่ถูกเขียนเลย ห้ามไปอ่าน
// - ไฟล์หนึ่งใช้หลายช่องเรียงกันในโฟลเดอร์ (ช่องละ 32 ไบต์):
//   0x85 = คุณสมบัติและเวลา, 0xC0 = ที่อยู่และขนาด, 0xC1... = ชื่อช่องละ 15 ตัว  มี checksum รวมทั้งชุด
// - ลบ = ล้างบิต 7 ของทุกช่อง (0x85 → 0x05)
// - ชื่อไม่สนตัวเล็กใหญ่ ตามตาราง "ตัวใหญ่" (up-case table) ที่อยู่บนดิสก์เอง และเก็บ hash ของชื่อไว้ให้หาเร็ว
//
// สเปก: Microsoft exFAT file system specification (เปิดเผยตั้งแต่ปี 2019)

use super::*;

const FILE: u8 = 0x85;
const STREAM: u8 = 0xC0;
const NAME: u8 = 0xC1;
const CONTIGUOUS: u8 = 1 << 1; // ธงใน 0xC0: ไม่มีโซ่ใน FAT
const MAX_BITMAP: usize = 16 << 20; // 134 ล้าน cluster

pub struct ExFat {
    bitmap: Vec<u8>, // บิตที่ n = cluster n + 2 ถูกใช้อยู่ไหม
    bitmap_clusters: Vec<u32>,
    upper: Vec<u16>, // ตัวอักษร → ตัวใหญ่ของมัน
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u32_at(b, at) as u64 | (u32_at(b, at + 4) as u64) << 32
}

fn rotate(sum: u16, byte: u8) -> u16 {
    sum.rotate_right(1).wrapping_add(byte as u16)
}

// checksum ของทั้งชุด (ข้ามสองไบต์ที่เก็บตัวมันเอง)
fn set_sum(set: &[u8]) -> u16 {
    set.iter().enumerate().filter(|(i, _)| *i != 2 && *i != 3).fold(0, |s, (_, &b)| rotate(s, b))
}

pub fn open(disk: Arc<Disk>, start: u32, sectors: u32, place: String, no_write: Option<&'static str>, b: &[u8]) -> Option<Volume> {
    let (volume, fat_start, fat_sectors) = (u64_at(b, 72), u32_at(b, 80), u32_at(b, 84));
    let (heap, clusters, root) = (u32_at(b, 88), u32_at(b, 92), u32_at(b, 96));
    let (sector_shift, cluster_shift, fats) = (b[108], b[109], b[110]);
    let sane = sector_shift == 9 && cluster_shift <= 16 && (1..=2).contains(&fats) && clusters > 0 && fat_start >= 24 && b[11..64].iter().all(|&x| x == 0);
    let fat_end = (fat_start as u64).checked_add((fat_sectors as u64).checked_mul(fats as u64)?)?;
    if !sane || volume > sectors as u64 || fat_end > heap as u64 || heap as u64 + ((clusters as u64) << cluster_shift) > volume || (root < 2 || root - 2 >= clusters) || (fat_sectors as u64) * 128 < clusters as u64 + 2 {
        return None;
    }
    let mut v = Volume {
        name: String::new(),
        label: String::new(),
        place,
        kind: Kind::ExFat,
        writable: false,
        // สองชุด (TexFAT) ใช้กับอุปกรณ์ฝังตัวบางอย่างเท่านั้น: อ่านได้ แต่เราไม่สลับชุดให้
        no_write: no_write.or((fats == 2).then_some("this kind of exFAT (TexFAT) can only be read")),
        gone: false,
        disk,
        start,
        sectors,
        cluster_sectors: 1 << cluster_shift,
        fat_start: fat_start + if u16_at(b, 106) & 1 != 0 && fats == 2 { fat_sectors } else { 0 },
        fat_sectors,
        fats: 1,
        root_start: 0,
        root_sectors: 0,
        root_cluster: root,
        data_start: heap,
        clusters,
        fsinfo: 0,
        fsinfo_cleared: false,
        next_free: 2,
        cache: None,
        ex: None,
    };
    // โฟลเดอร์รากมีช่องพิเศษ: 0x81 แผนที่บิต, 0x82 ตารางตัวใหญ่, 0x83 ป้ายชื่อ
    let mut ex = ExFat { bitmap: Vec::new(), bitmap_clusters: Vec::new(), upper: Vec::new() };
    let second = u16_at(b, 106) & 1 != 0;
    let mut upper_at = None;
    let mut buffer = [0u8; SECTOR_SIZE];
    'all: for lba in v.dir_sectors(&v.root()).ok()? {
        v.read(lba, &mut buffer).ok()?;
        for e in buffer.chunks_exact(32) {
            match e[0] {
                0 => break 'all,
                0x81 if (e[1] & 1 != 0) == second => {
                    let need = (clusters as usize).div_ceil(8);
                    if (u64_at(e, 24) as usize) < need || need > MAX_BITMAP {
                        return None;
                    }
                    let cb = v.cluster_bytes();
                    let need_clusters = need.div_ceil(cb);
                    ex.bitmap_clusters = v.chain(u32_at(e, 20)).ok()?;
                    if ex.bitmap_clusters.len() < need_clusters {
                        return None;
                    }
                    ex.bitmap_clusters.truncate(need_clusters);
                    let alloc_bytes = ex.bitmap_clusters.len().checked_mul(cb)?;
                    if alloc_bytes < need || alloc_bytes > MAX_BITMAP.saturating_add(cb) {
                        return None;
                    }
                    ex.bitmap = vec![0; alloc_bytes];
                    v.read_clusters(&ex.bitmap_clusters, &mut ex.bitmap).ok()?;
                    if ex.bitmap.len() < need {
                        return None;
                    }
                }
                0x82 => upper_at = Some((u32_at(e, 4), u32_at(e, 20), u64_at(e, 24) as usize)),
                0x83 => {
                    let n = (e[1] as usize).min(11);
                    v.label = char::decode_utf16((0..n).map(|i| u16_at(e, 2 + i * 2) as u16)).map(|c| c.unwrap_or('?')).collect();
                }
                _ => {}
            }
        }
    }
    let (sum, first, size) = upper_at?;
    if ex.bitmap.is_empty() || size > 128 << 10 {
        return None;
    }
    let cb = v.cluster_bytes();
    let need_clusters = size.div_ceil(cb).max(1);
    let mut chain = v.chain(first).ok()?;
    chain.truncate(need_clusters);
    let alloc_bytes = chain.len().checked_mul(cb)?;
    if alloc_bytes < size || alloc_bytes > (128usize << 10).saturating_add(cb) {
        return None;
    }
    let mut raw = vec![0u8; alloc_bytes];
    v.read_clusters(&chain, &mut raw).ok()?;
    let raw = raw.get(..size)?;
    if raw.iter().fold(0u32, |s, &x| s.rotate_right(1).wrapping_add(x as u32)) != sum {
        v.no_write.get_or_insert("its table of capital letters is damaged");
    }
    // แบบย่อ: 0xFFFF ตามด้วยจำนวน = ช่วงนั้นตัวใหญ่คือตัวมันเอง
    let mut words = raw.chunks_exact(2).map(|w| u16::from_le_bytes([w[0], w[1]]));
    while let Some(w) = words.next() {
        let at = ex.upper.len();
        if at >= 1 << 16 {
            break;
        }
        if w == 0xFFFF && at != 0xFFFF {
            let n = words.next().unwrap_or(0) as usize;
            ex.upper.extend((at..(at + n).min(1 << 16)).map(|c| c as u16));
        } else {
            ex.upper.push(w);
        }
    }
    let from = ex.upper.len();
    ex.upper.extend((from..1 << 16).map(|c| c as u16));
    v.ex = Some(ex);
    Some(v)
}

impl Volume {
    fn is_used(&self, cluster: u32) -> bool {
        let i = cluster as usize - 2;
        self.ex.as_ref().is_none_or(|x| x.bitmap[i / 8] & 1 << (i % 8) != 0)
    }

    // แก้บิตของ cluster เหล่านี้ แล้วเขียนเฉพาะ sector ของแผนที่ที่เปลี่ยน
    fn mark(&mut self, clusters: &[u32], used: bool) -> Result<(), FsError> {
        let per = self.cluster_bytes();
        let Some(x) = &mut self.ex else { return Ok(()) };
        let mut touched: Vec<usize> = Vec::new();
        for &c in clusters {
            let i = c as usize - 2;
            if used { x.bitmap[i / 8] |= 1 << (i % 8) } else { x.bitmap[i / 8] &= !(1 << (i % 8)) }
            let sector = i / 8 / SECTOR_SIZE;
            if touched.last() != Some(&sector) && !touched.contains(&sector) {
                touched.push(sector);
            }
        }
        for s in touched {
            let (x, at) = (self.ex.as_ref().ok_or(FsError::Damaged)?, s * SECTOR_SIZE);
            let lba = self.cluster_lba(x.bitmap_clusters[at / per]) + (at % per / SECTOR_SIZE) as u32;
            let piece: [u8; SECTOR_SIZE] = x.bitmap[at..at + SECTOR_SIZE].try_into().map_err(|_| FsError::Damaged)?;
            self.write(lba, &piece)?;
        }
        Ok(())
    }

    // จอง count cluster (ติดกันถ้าหาได้) เขียนโซ่ใน FAT เสมอ: ไม่ต้องใช้ธง "ไม่มีโซ่" ใครอ่านก็เข้าใจ
    pub(super) fn exfat_allocate(&mut self, count: usize) -> Result<Vec<u32>, FsError> {
        let end = self.clusters + 2;
        let mut got: Vec<u32> = Vec::with_capacity(count);
        // รอบแรกหาช่วงว่างที่ยาวพอ ไม่มีค่อยเก็บทีละก้อน
        let mut run = 0;
        for c in 2..end {
            run = if self.is_used(c) { 0 } else { run + 1 };
            if run == count {
                got.extend(c + 1 - count as u32..=c);
                break;
            }
        }
        if got.is_empty() {
            got.extend((2..end).filter(|&c| !self.is_used(c)).take(count));
        }
        if got.len() < count {
            return Err(FsError::DiskFull);
        }
        self.mark(&got, true)?;
        // โซ่: เขียนทีละ sector ของตาราง ไม่ใช่ทีละค่า (ไฟล์ใหญ่มีเป็นหมื่น cluster)
        let mut i = 0;
        while i < got.len() {
            let sector = got[i] * 4 / 512;
            let mut data = [0u8; SECTOR_SIZE];
            self.read(self.fat_start + sector, &mut data)?;
            while i < got.len() && got[i] * 4 / 512 == sector {
                put32(&mut data, (got[i] * 4 % 512) as usize, got.get(i + 1).copied().unwrap_or(u32::MAX));
                i += 1;
            }
            self.write(self.fat_start + sector, &data)?;
        }
        self.cache = None;
        Ok(got)
    }

    pub(super) fn exfat_free(&mut self, clusters: &[u32]) -> Result<(), FsError> {
        self.mark(clusters, false)
    }

    pub(super) fn exfat_read_dir(&mut self, dir: &Dir) -> Result<Vec<RawEntry>, FsError> {
        let mut out = Vec::new();
        let mut set: Vec<u8> = Vec::new();
        let mut slots: Vec<(u32, usize)> = Vec::new();
        let mut buffer = vec![0u8; 64 * SECTOR_SIZE];
        for (first, count) in Self::runs(&self.dir_sectors(dir)?) {
            self.read(first, &mut buffer[..count * SECTOR_SIZE])?;
            for (n, e) in buffer[..count * SECTOR_SIZE].chunks_exact(32).enumerate() {
                if e[0] == 0 {
                    return Ok(out);
                }
                if e[0] == FILE {
                    set.clear();
                    slots.clear();
                } else if set.is_empty() || e[0] & 0xC0 != 0xC0 {
                    set.clear(); // ช่องพิเศษ ช่องที่ลบแล้ว หรือชุดที่ขาดหัว
                    continue;
                }
                set.extend_from_slice(e);
                slots.push((first + (n / 16) as u32, n % 16 * 32));
                if set.len() == (set[1] as usize + 1) * 32 {
                    out.extend(self.parse_set(&set, core::mem::take(&mut slots)));
                    set.clear();
                }
            }
        }
        Ok(out)
    }

    fn parse_set(&self, set: &[u8], slots: Vec<(u32, usize)>) -> Option<RawEntry> {
        if set.len() < 96 || set[32] != STREAM || u16_at(set, 2) as u16 != set_sum(set) {
            return None;
        }
        let length = set[32 + 3] as usize;
        let units: Vec<u16> = set[64..].chunks_exact(32).filter(|e| e[0] == NAME).flat_map(|e| e[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]))).take(length).collect();
        if units.len() != length || length == 0 {
            return None;
        }
        let (valid, size) = (u64_at(set, 32 + 8), u64_at(set, 32 + 24));
        let mut cluster = u32_at(set, 32 + 20);
        if size == 0 || cluster < 2 || cluster >= self.clusters + 2 {
            cluster = 0;
        }
        Some(RawEntry {
            name: char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect(),
            short: [b' '; 11],
            attr: u16_at(set, 4) as u8 & (ATTR_READ_ONLY | ATTR_HIDDEN | ATTR_SYSTEM | ATTR_DIR | ATTR_ARCHIVE),
            cluster,
            size,
            valid: valid.min(size),
            contiguous: set[33] & CONTIGUOUS != 0,
            slots,
            set: set.to_vec(),
        })
    }

    fn name_hash(&self, units: &[u16]) -> u16 {
        let upper = |c: u16| self.ex.as_ref().map_or(c, |x| x.upper[c as usize]);
        units.iter().flat_map(|&c| upper(c).to_le_bytes()).fold(0, rotate)
    }

    // ชุดช่องของไฟล์ใหม่ old = ชุดเดิมตอนเปลี่ยนชื่อ (เวลาสร้าง ที่อยู่ ธง ต้องคงไว้)
    pub(super) fn exfat_add(&mut self, dir: &Dir, name: &str, attr: u8, cluster: u32, size: u64, old: Option<&[u8]>) -> Result<(), FsError> {
        let units: Vec<u16> = name.encode_utf16().collect();
        if units.is_empty() || units.len() > 255 {
            return Err(FsError::InvalidName);
        }
        let mut set = vec![0u8; 64];
        match old {
            Some(old) => set.copy_from_slice(&old[..64]),
            None => {
                let (date, time) = fat_now();
                set[0] = FILE;
                put16(&mut set, 4, attr as u32);
                for at in [8, 12, 16] {
                    put32(&mut set, at, date << 16 | time);
                }
                set[32] = STREAM;
                set[33] = 1; // มีการจองที่ได้ และใช้โซ่ใน FAT
                for at in [8, 24] {
                    put32(&mut set[32..], at, size as u32);
                    put32(&mut set[32..], at + 4, (size >> 32) as u32);
                }
                put32(&mut set[32..], 20, cluster);
            }
        }
        set[32 + 3] = units.len() as u8;
        put16(&mut set[32..], 4, self.name_hash(&units) as u32);
        for part in units.chunks(15) {
            let mut e = [0u8; 32];
            e[0] = NAME;
            for (i, u) in part.iter().enumerate() {
                e[2 + i * 2..4 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            set.extend_from_slice(&e);
        }
        set[1] = (set.len() / 32 - 1) as u8;
        let sum = set_sum(&set);
        put16(&mut set, 2, sum as u32);

        let mut run = self.exfat_room(dir, set.len() / 32)?;
        // เขียนช่องหัว (0x85) เป็น sector สุดท้าย: ไฟดับก่อนนั้น = ยังไม่มีไฟล์นี้
        let mut pieces: Vec<(u32, Vec<(usize, usize)>)> = Vec::new();
        for (i, (lba, at)) in run.drain(..).enumerate() {
            match pieces.last_mut() {
                Some(p) if p.0 == lba => p.1.push((at, i)),
                _ => pieces.push((lba, vec![(at, i)])),
            }
        }
        for (lba, list) in pieces.into_iter().rev() {
            let mut buffer = [0u8; SECTOR_SIZE];
            self.read(lba, &mut buffer)?;
            for (at, i) in list {
                buffer[at..at + 32].copy_from_slice(&set[i * 32..i * 32 + 32]);
            }
            self.write(lba, &buffer)?;
        }
        Ok(())
    }

    // ช่องว่างติดกัน count ช่อง ไม่พอ = ต่อโฟลเดอร์อีกหนึ่ง cluster
    fn exfat_room(&mut self, dir: &Dir, count: usize) -> Result<Vec<(u32, usize)>, FsError> {
        let mut run = Vec::new();
        let mut buffer = vec![0u8; 64 * SECTOR_SIZE];
        for (first, sectors) in Self::runs(&self.dir_sectors(dir)?) {
            self.read(first, &mut buffer[..sectors * SECTOR_SIZE])?;
            for n in 0..sectors * SECTOR_SIZE / 32 {
                if buffer[n * 32] & 0x80 == 0 { run.push((first + (n / 16) as u32, n % 16 * 32)) } else { run.clear() }
                if run.len() == count {
                    return Ok(run);
                }
            }
        }
        // โฟลเดอร์ย่อยเก็บขนาดของตัวเองไว้ในแม่ด้วย (dir_owner) รากไม่มี
        let (first, owner) = match dir {
            Dir::Chain(first) if *first == self.root_cluster => (*first, None),
            Dir::Chain(first) | Dir::Run(first, _) => (*first, Some(self.exfat_owner(*first)?)),
            Dir::Fixed => return Err(FsError::Damaged),
        };
        let have = match dir {
            Dir::Run(first, n) => (*first..first + n).collect(),
            _ => self.chain(first)?,
        };
        if have.len() >= (256 << 20) / self.cluster_bytes() {
            return Err(FsError::DiskFull); // โฟลเดอร์ใหญ่สุดตามสเปก
        }
        let new = self.exfat_allocate(1)?[0];
        self.zero_cluster(new)?;
        if matches!(dir, Dir::Run(..)) {
            // เดิมไม่มีโซ่: ต้องเขียนโซ่ของทั้งโฟลเดอร์ก่อนต่อท้าย
            for w in have.windows(2) {
                self.fat_set(w[0], w[1])?;
            }
        }
        self.fat_set(*have.last().ok_or(FsError::Damaged)?, new)?;
        if let Some(mut entry) = owner {
            let size = ((have.len() + 1) * self.cluster_bytes()) as u64;
            entry.set[33] &= !CONTIGUOUS;
            for at in [8, 24] {
                put32(&mut entry.set[32..], at, size as u32);
                put32(&mut entry.set[32..], at + 4, (size >> 32) as u32);
            }
            self.exfat_rewrite(&mut entry)?;
        }
        let lba = self.cluster_lba(new);
        let room = (0..self.cluster_sectors).flat_map(|s| (0..SECTOR_SIZE / 32).map(move |i| (lba + s, i * 32)));
        run.extend(room.take(count - run.len()));
        if run.len() < count { Err(FsError::DiskFull) } else { Ok(run) }
    }

    pub(super) fn zero_cluster(&mut self, cluster: u32) -> Result<(), FsError> {
        let zero = vec![0u8; self.cluster_bytes().min(64 << 10)];
        let step = (zero.len() / SECTOR_SIZE) as u32;
        (0..self.cluster_sectors).step_by(step as usize).try_for_each(|s| self.write(self.cluster_lba(cluster) + s, &zero))
    }

    // ช่องในแม่ที่เป็นของโฟลเดอร์ซึ่งเริ่มที่ cluster นี้ (ไล่จากราก: ไม่มี ".." ให้ย้อนขึ้นไป)
    fn exfat_owner(&mut self, cluster: u32) -> Result<RawEntry, FsError> {
        let mut left = vec![self.root()];
        let mut seen = 0;
        while let Some(dir) = left.pop() {
            seen += 1;
            if seen > 100_000 {
                break;
            }
            for e in self.exfat_read_dir(&dir)? {
                if e.attr & ATTR_DIR != 0 {
                    if e.cluster == cluster {
                        return Ok(e);
                    }
                    left.push(self.dir_of(&e));
                }
            }
        }
        Err(FsError::Damaged)
    }

    // เขียนชุดเดิมทับที่เดิม (checksum ใหม่)
    fn exfat_rewrite(&mut self, entry: &mut RawEntry) -> Result<(), FsError> {
        let sum = set_sum(&entry.set);
        put16(&mut entry.set, 2, sum as u32);
        for (&(lba, at), e) in entry.slots.iter().zip(entry.set.chunks_exact(32)) {
            let mut buffer = [0u8; SECTOR_SIZE];
            self.read(lba, &mut buffer)?;
            buffer[at..at + 32].copy_from_slice(e);
            self.write(lba, &buffer)?;
        }
        Ok(())
    }
}
