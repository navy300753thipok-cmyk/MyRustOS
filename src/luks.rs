// luks.rs — รูปแบบดิสก์เข้ารหัส LUKS1 ของ Linux (cryptsetup เปิดได้) และ AES-XTS
//
// แนวคิด:
// - เนื้อดิสก์เข้ารหัสด้วย "กุญแจดิสก์" ที่สุ่มขึ้นมาครั้งเดียว (64 ไบต์) ไม่ใช่ด้วยรหัสผ่านโดยตรง
//   รหัสผ่านใช้เข้ารหัส "กุญแจดิสก์" อีกที เก็บไว้ในช่อง (key slot) ที่หัวดิสก์ มีได้หลายช่อง
//   เปลี่ยนรหัสผ่าน = เขียนช่องใหม่ช่องเดียว ไม่ต้องเข้ารหัสดิสก์ใหม่ทั้งลูก และมีรหัสสำรองอีกช่องได้
// - รหัสผ่าน → กุญแจของช่อง ด้วย PBKDF2: คำนวณ SHA-256 ซ้ำหลายแสนรอบ คนที่ขโมยดิสก์ไปลองเดาได้ช้ามาก
// - AES-XTS: แต่ละ sector เข้ารหัสด้วย "tweak" จากเลข sector เนื้อเหมือนกันสองที่จึงออกมาไม่เหมือนกัน
// - AF-split: กระจายกุญแจในช่องเป็น 4000 ท่อน ต้องได้ครบทุกท่อนถึงประกอบกลับได้ ลบช่องทิ้งแล้วกู้กุญแจจากเศษไม่ได้
//
// ไฟล์นี้ไม่รู้จักเคอร์เนล ทดสอบบน Windows ด้วย tools/lukstest (เทียบกับ qemu-img ซึ่งอ่าน LUKS ได้เอง)
// รูปแบบ: https://gitlab.com/cryptsetup/cryptsetup/-/wikis/LUKS-standard/on-disk-format.pdf

use aes::cipher::{Block, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::Aes256;
use alloc::vec;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub const SECTOR: usize = 512;
pub const MAGIC: &[u8; 6] = b"LUKS\xba\xbe";
pub const PAYLOAD: u64 = 4096; // เนื้อเริ่มที่ sector นี้ (2 MB)
pub const HEAD_SECTORS: usize = 8 + SLOTS_USED * SLOT_SECTORS; // หัว + ช่องที่เราใช้
const SLOTS_USED: usize = 4; // ช่อง 0-3 (ทั้งหมดมี 8): ป้ายของช่องพวกนี้อยู่ใน sector แรก แก้ได้ในจังหวะเดียว
const SLOT_SECTORS: usize = 504; // 64 ไบต์ x 4000 ท่อน ปัดเป็นพหุคูณของ 4 KB
const STRIPES: usize = 4000;
const KEY: usize = 64;
const ON: u32 = 0x00AC_71F3;
const OFF: u32 = 0x0000_DEAD;
// UUID ของดิสก์ที่เราเข้ารหัสขึ้นต้นด้วยนี้ ("MYRU-ST-OS"): LUKS ของ Linux เครื่องอื่นเราไม่แตะ
const OURS: &str = "4d595255-5354-4f53-8";

// ---------- AES-256-XTS ----------

pub struct Xts {
    data: Aes256,
    tweak: Aes256,
}

const BATCH: usize = SECTOR / 16;

impl Xts {
    pub fn new(key: &[u8; KEY]) -> Xts {
        let half = |k: &[u8]| Aes256::new_from_slice(k).unwrap_or_else(|_| unreachable!());
        Xts { data: half(&key[..32]), tweak: half(&key[32..]) }
    }

    // data ยาวเป็นพหุคูณของ 512 เริ่มที่ sector (plain64: tweak = เลข sector แบบ little endian)
    pub fn encrypt(&self, sector: u64, data: &mut [u8]) {
        self.run(sector, data, true);
    }

    pub fn decrypt(&self, sector: u64, data: &mut [u8]) {
        self.run(sector, data, false);
    }

    fn run(&self, sector: u64, data: &mut [u8], encrypt: bool) {
        for (i, part) in data.chunks_exact_mut(SECTOR).enumerate() {
            let mut first = Block::<Aes256>::default();
            first[..8].copy_from_slice(&(sector + i as u64).to_le_bytes());
            self.tweak.encrypt_block(&mut first);
            let mut t = u128::from_le_bytes(first.into());
            let mut tweaks = [0u128; BATCH];
            for slot in tweaks.iter_mut() {
                *slot = t;
                t = t << 1 ^ if t >> 127 != 0 { 0x87 } else { 0 }; // คูณ 2 ใน GF(2^128)
            }
            // ทั้ง sector ทีเดียว: CPU ที่มีคำสั่ง AES ทำ 8 block พร้อมกันได้
            let mut blocks = [Block::<Aes256>::default(); BATCH];
            let mix = |blocks: &mut [Block<Aes256>; BATCH], bytes: &[u8]| {
                for ((b, p), t) in blocks.iter_mut().zip(bytes.chunks_exact(16)).zip(&tweaks) {
                    let v = u128::from_le_bytes(p.try_into().unwrap_or([0; 16])) ^ t;
                    b.copy_from_slice(&v.to_le_bytes());
                }
            };
            mix(&mut blocks, part);
            if encrypt { self.data.encrypt_blocks(&mut blocks) } else { self.data.decrypt_blocks(&mut blocks) }
            for ((b, p), t) in blocks.iter().zip(part.chunks_exact_mut(16)).zip(&tweaks) {
                let v = u128::from_le_bytes(b.as_slice().try_into().unwrap_or([0; 16])) ^ t;
                p.copy_from_slice(&v.to_le_bytes());
            }
        }
    }
}

// ---------- รหัสผ่าน → กุญแจ ----------

pub fn pbkdf2(password: &[u8], salt: &[u8], rounds: u32, out: &mut [u8]) {
    // HMAC: เตรียมสถานะหลังกิน "กุญแจ xor ค่าคงที่" ไว้ครั้งเดียว แล้วใช้ซ้ำทุกรอบ (เร็วขึ้นเท่าตัว)
    let mut key = [0u8; 64];
    if password.len() > 64 { key[..32].copy_from_slice(&Sha256::digest(password)) } else { key[..password.len()].copy_from_slice(password) }
    let start = |x: u8| { let mut h = Sha256::new(); h.update(key.map(|b| b ^ x)); h };
    let (inner, outer) = (start(0x36), start(0x5C));
    let hmac = |parts: &[&[u8]]| -> [u8; 32] {
        let mut h = inner.clone();
        parts.iter().for_each(|p| h.update(p));
        let mut o = outer.clone();
        o.update(h.finalize());
        o.finalize().into()
    };
    for (i, part) in out.chunks_mut(32).enumerate() {
        let mut u = hmac(&[salt, &(i as u32 + 1).to_be_bytes()]);
        let mut sum = u;
        for _ in 1..rounds {
            u = hmac(&[&u]);
            sum.iter_mut().zip(u).for_each(|(s, b)| *s ^= b);
        }
        part.copy_from_slice(&sum[..part.len()]);
    }
}

fn diffuse(block: &mut [u8; KEY]) {
    for (i, part) in block.chunks_mut(32).enumerate() {
        let mut h = Sha256::new();
        h.update((i as u32).to_be_bytes());
        h.update(&*part);
        part.copy_from_slice(&h.finalize());
    }
}

fn split(key: &[u8; KEY], random: &mut dyn FnMut(&mut [u8])) -> Vec<u8> {
    let mut out = vec![0u8; KEY * STRIPES];
    random(&mut out[..KEY * (STRIPES - 1)]);
    let mut d = [0u8; KEY];
    for s in out[..KEY * (STRIPES - 1)].chunks(KEY) {
        d.iter_mut().zip(s).for_each(|(a, b)| *a ^= b);
        diffuse(&mut d);
    }
    out[KEY * (STRIPES - 1)..].iter_mut().zip(d.iter().zip(key)).for_each(|(o, (a, b))| *o = a ^ b);
    out
}

fn merge(data: &[u8]) -> [u8; KEY] {
    let mut d = [0u8; KEY];
    for (i, s) in data.chunks(KEY).take(STRIPES).enumerate() {
        d.iter_mut().zip(s).for_each(|(a, b)| *a ^= b);
        if i + 1 < STRIPES {
            diffuse(&mut d);
        }
    }
    d
}

// ---------- หัวดิสก์ ----------

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

// HEAD_SECTORS แรกของดิสก์: ป้าย + เนื้อของช่องกุญแจ
pub struct Head(pub Vec<u8>);

const SLOT_AT: usize = 208; // ป้ายช่องที่ i อยู่ที่ไบต์ 208 + 48i: ใช้อยู่ไหม, จำนวนรอบ, เกลือ, เนื้ออยู่ sector ไหน, จำนวนท่อน

impl Head {
    // ดิสก์ใหม่: กุญแจสุ่มมาแล้ว ยังไม่มีช่องไหนเปิดได้ (ต้อง set_slot ต่อ)
    pub fn new(key: &[u8; KEY], rounds: u32, random: &mut dyn FnMut(&mut [u8])) -> Head {
        let mut h = vec![0u8; HEAD_SECTORS * SECTOR];
        h[..6].copy_from_slice(MAGIC);
        h[7] = 1; // LUKS1
        h[8..11].copy_from_slice(b"aes");
        h[40..51].copy_from_slice(b"xts-plain64");
        h[72..78].copy_from_slice(b"sha256");
        put32(&mut h, 104, PAYLOAD as u32);
        put32(&mut h, 108, KEY as u32);
        let mut salt = [0u8; 32];
        random(&mut salt);
        h[132..164].copy_from_slice(&salt);
        put32(&mut h, 164, rounds);
        let mut digest = [0u8; 20];
        pbkdf2(key, &salt, rounds, &mut digest);
        h[112..132].copy_from_slice(&digest);
        // UUID: ส่วนต้นของเรา + สุ่ม
        let mut id = [0u8; 8];
        random(&mut id);
        let text = alloc::format!("{}{:03x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}", OURS, u16::from_le_bytes([id[0], id[1]]) & 0xFFF, id[2], id[3], id[4], id[5], id[6], id[7]);
        h[168..168 + text.len()].copy_from_slice(text.as_bytes());
        for i in 0..8 {
            let at = SLOT_AT + i * 48;
            put32(&mut h, at, OFF);
            put32(&mut h, at + 40, (8 + i * SLOT_SECTORS) as u32);
            put32(&mut h, at + 44, STRIPES as u32);
        }
        Head(h)
    }

    // เป็นหัวที่เราสร้างและอ่านได้ไหม
    pub fn is_ours(first: &[u8]) -> bool {
        first.len() >= 592
            && first.starts_with(MAGIC)
            && first[7] == 1
            && first[8..].starts_with(b"aes\0")
            && first[40..].starts_with(b"xts-plain64\0")
            && first[72..].starts_with(b"sha256\0")
            && first[168..].starts_with(OURS.as_bytes())
            && be32(first, 104) as u64 == PAYLOAD
            && be32(first, 108) as usize == KEY
            && (0..SLOTS_USED).all(|i| be32(first, SLOT_AT + i * 48 + 40) as usize == 8 + i * SLOT_SECTORS && be32(first, SLOT_AT + i * 48 + 44) as usize == STRIPES)
    }

    fn slot_area(i: usize) -> core::ops::Range<usize> {
        let at = (8 + i * SLOT_SECTORS) * SECTOR;
        at..at + SLOT_SECTORS * SECTOR
    }

    fn is_on(&self, i: usize) -> bool {
        be32(&self.0, SLOT_AT + i * 48) == ON
    }

    pub fn free_slot(&self) -> Option<usize> {
        (0..SLOTS_USED).find(|&i| !self.is_on(i))
    }

    // ใส่รหัสผ่านลงช่อง i
    pub fn set_slot(&mut self, i: usize, password: &[u8], key: &[u8; KEY], rounds: u32, random: &mut dyn FnMut(&mut [u8])) {
        let mut salt = [0u8; 32];
        random(&mut salt);
        let mut own = [0u8; KEY];
        pbkdf2(password, &salt, rounds, &mut own);
        let mut data = split(key, random);
        data.resize(SLOT_SECTORS * SECTOR, 0);
        Xts::new(&own).encrypt(0, &mut data);
        self.0[Self::slot_area(i)].copy_from_slice(&data);
        let at = SLOT_AT + i * 48;
        put32(&mut self.0, at, ON);
        put32(&mut self.0, at + 4, rounds);
        self.0[at + 8..at + 40].copy_from_slice(&salt);
    }

    // ปิดช่อง (ป้ายก่อน เนื้อถูกทับด้วยเลขสุ่ม)
    pub fn clear_slot(&mut self, i: usize, random: &mut dyn FnMut(&mut [u8])) {
        random(&mut self.0[Self::slot_area(i)]);
        let at = SLOT_AT + i * 48;
        put32(&mut self.0, at, OFF);
        put32(&mut self.0, at + 4, 0);
        self.0[at + 8..at + 40].fill(0);
    }

    // รหัสนี้เปิดช่องไหนได้ → (ช่อง, กุญแจดิสก์)
    pub fn open(&self, password: &[u8]) -> Option<(usize, [u8; KEY])> {
        (0..SLOTS_USED).filter(|&i| self.is_on(i)).find_map(|i| {
            let at = SLOT_AT + i * 48;
            let mut own = [0u8; KEY];
            pbkdf2(password, &self.0[at + 8..at + 40], be32(&self.0, at + 4), &mut own);
            let mut data = self.0[Self::slot_area(i)].to_vec();
            Xts::new(&own).decrypt(0, &mut data);
            let key = merge(&data);
            let mut digest = [0u8; 20];
            pbkdf2(&key, &self.0[132..164], be32(&self.0, 164), &mut digest);
            (digest[..] == self.0[112..132]).then_some((i, key))
        })
    }
}
