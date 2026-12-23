// bt_crypto.rs — สูตรเข้ารหัสตอนจับคู่ Bluetooth LE (Core Specification เล่ม 3 ส่วน H) ไม่พึ่งเคอร์เนล ทดสอบด้วย tools/bttest
//
// แนวคิด: สองเครื่องที่ไม่เคยรู้จักกันต้องตกลงกุญแจลับกันกลางอากาศที่ใครก็ฟังได้
// - แบบใหม่ (LE Secure Connections): แลกกุญแจสาธารณะ P-256 แล้วต่างคนต่างคำนวณความลับเดียวกัน คนฟังคำนวณไม่ได้
// - แบบเก่า (Legacy): กุญแจมาจากเลข 6 หลัก คนที่ดักฟังตอนจับคู่พอดีเดาได้ (หลังจากนั้นปลอดภัย)
//
// ทุกค่าเข้า/ออกเรียงแบบที่ส่งในอากาศ (ไบต์ต่ำก่อน) ส่วน AES ในมาตรฐานคิดไบต์สูงก่อน จึงกลับด้านข้างใน

use aes::cipher::{Block, BlockCipherEncrypt, KeyInit};
use aes::Aes128;
use alloc::vec::Vec;

pub type Key = [u8; 16];
pub type Address = [u8; 7]; // ที่อยู่ 6 ไบต์ + ชนิด (0 = ถาวร, 1 = สุ่ม)

fn flipped<const N: usize>(v: &[u8; N]) -> [u8; N] {
    let mut out = *v;
    out.reverse();
    out
}

fn aes(key: &Key, data: &Key) -> Key {
    let mut block: Block<Aes128> = (*data).into();
    Aes128::new(&(*key).into()).encrypt_block(&mut block);
    block.into()
}

fn xor(a: &Key, b: &Key) -> Key {
    core::array::from_fn(|i| a[i] ^ b[i])
}

// ฟังก์ชัน e ของมาตรฐาน: AES ที่รับ/คืนไบต์ต่ำก่อน
fn e(key: &Key, data: &Key) -> Key {
    flipped(&aes(&flipped(key), &flipped(data)))
}

// AES-CMAC (RFC 4493) ไบต์สูงก่อน: ลายเซ็นของข้อความด้วยกุญแจลับ
pub fn cmac(key: &Key, message: &[u8]) -> Key {
    let double = |v: Key| -> Key {
        let n = u128::from_be_bytes(v);
        (n << 1 ^ if n >> 127 == 1 { 0x87 } else { 0 }).to_be_bytes()
    };
    let k1 = double(aes(key, &[0; 16]));
    let whole = !message.is_empty() && message.len() % 16 == 0;
    let split = if message.is_empty() { 0 } else { (message.len() - 1) / 16 * 16 };
    let mut last = [0u8; 16];
    last[..message.len() - split].copy_from_slice(&message[split..]);
    if !whole {
        last[message.len() - split] = 0x80;
    }
    let last = xor(&last, &if whole { k1 } else { double(k1) });
    let mut state = [0u8; 16];
    for block in message[..split].chunks_exact(16) {
        state = aes(key, &core::array::from_fn(|i| state[i] ^ block[i]));
    }
    aes(key, &xor(&state, &last))
}

// ---------- แบบเก่า ----------

// คำมั่น: ส่งก่อนเปิดเผยเลขสุ่ม อีกฝ่ายจึงเลือกเลขตามเราไม่ได้
pub fn c1(k: &Key, r: &Key, request: &[u8; 7], response: &[u8; 7], ours: &Address, theirs: &Address) -> Key {
    let mut p1 = [0u8; 16];
    p1[0] = ours[6];
    p1[1] = theirs[6];
    p1[2..9].copy_from_slice(request);
    p1[9..].copy_from_slice(response);
    let mut p2 = [0u8; 16];
    p2[..6].copy_from_slice(&theirs[..6]);
    p2[6..12].copy_from_slice(&ours[..6]);
    e(k, &xor(&e(k, &xor(r, &p1)), &p2))
}

// กุญแจชั่วคราวของการเชื่อมต่อครั้งแรก
pub fn s1(k: &Key, theirs: &Key, ours: &Key) -> Key {
    let mut r = [0u8; 16];
    r[..8].copy_from_slice(&ours[..8]);
    r[8..].copy_from_slice(&theirs[..8]);
    e(k, &r)
}

// ---------- Secure Connections ----------

pub fn f4(u: &[u8; 32], v: &[u8; 32], x: &Key, z: u8) -> Key {
    let mut m = Vec::with_capacity(65);
    m.extend_from_slice(&flipped(u));
    m.extend_from_slice(&flipped(v));
    m.push(z);
    flipped(&cmac(&flipped(x), &m))
}

// ความลับร่วม → (กุญแจตรวจ, กุญแจถาวร LTK)
pub fn f5(secret: &[u8; 32], n1: &Key, n2: &Key, a1: &Address, a2: &Address) -> (Key, Key) {
    const SALT: Key = [0x6C, 0x88, 0x83, 0x91, 0xAA, 0xF5, 0xA5, 0x38, 0x60, 0x37, 0x0B, 0xDB, 0x5A, 0x60, 0x83, 0xBE];
    let t = cmac(&SALT, &flipped(secret));
    let make = |counter: u8| {
        let mut m = Vec::with_capacity(53);
        m.push(counter);
        m.extend_from_slice(b"btle");
        for n in [n1, n2] {
            m.extend_from_slice(&flipped(n));
        }
        for a in [a1, a2] {
            m.extend_from_slice(&flipped(a));
        }
        m.extend_from_slice(&[1, 0]);
        flipped(&cmac(&t, &m))
    };
    (make(0), make(1))
}

// io = [ความสามารถจอ/แป้น, OOB, สิ่งที่ขอ] ตามลำดับในข้อความจับคู่
pub fn f6(key: &Key, n1: &Key, n2: &Key, r: &Key, io: &[u8; 3], a1: &Address, a2: &Address) -> Key {
    let mut m = Vec::with_capacity(65);
    for n in [n1, n2, r] {
        m.extend_from_slice(&flipped(n));
    }
    m.extend_from_slice(&flipped(io));
    for a in [a1, a2] {
        m.extend_from_slice(&flipped(a));
    }
    flipped(&cmac(&flipped(key), &m))
}

// ---------- ที่อยู่ที่เปลี่ยนไปเรื่อย ๆ ----------

// อุปกรณ์ LE เปลี่ยนที่อยู่ทุก ~15 นาทีกันคนตามรอย เฉพาะคนที่มีกุญแจ IRK รู้ว่าเป็นตัวเดิม
pub fn is_same_device(irk: &Key, address: &[u8; 6]) -> bool {
    if address[5] >> 6 != 0b01 {
        return false;
    }
    let mut r = [0u8; 16];
    r[..3].copy_from_slice(&address[3..]);
    e(irk, &r)[..3] == address[..3]
}

// ---------- P-256 ----------

pub struct Pair {
    secret: p256::SecretKey,
    pub public: [u8; 64], // X แล้ว Y ไบต์ต่ำก่อน
}

impl Pair {
    pub fn new(random: &mut dyn FnMut(&mut [u8])) -> Pair {
        loop {
            let mut raw = [0u8; 32];
            random(&mut raw);
            if let Some(pair) = Pair::from_secret(&raw) {
                return pair; // เลขที่ใช้ไม่ได้ (0 หรือเกินขนาดกลุ่ม) มีโอกาสแทบเป็นศูนย์
            }
        }
    }

    // raw = ไบต์สูงก่อน
    pub fn from_secret(raw: &[u8; 32]) -> Option<Pair> {
        let secret = p256::SecretKey::from_slice(raw).ok()?;
        let point = secret.public_key().to_sec1_bytes_plain();
        let mut public = [0u8; 64];
        for i in 0..32 {
            public[i] = point[32 - i];
            public[32 + i] = point[64 - i];
        }
        Some(Pair { secret, public })
    }

    // ความลับร่วม None = จุดของอีกฝ่ายไม่อยู่บนเส้นโค้ง (การโจมตีที่รู้จักกันดี) หรือส่งกุญแจของเราเองกลับมา
    pub fn agree(&self, theirs: &[u8; 64]) -> Option<[u8; 32]> {
        if theirs[..32] == self.public[..32] {
            return None;
        }
        let mut point = [4u8; 65];
        for i in 0..32 {
            point[32 - i] = theirs[i];
            point[64 - i] = theirs[32 + i];
        }
        let key = p256::PublicKey::from_sec1_bytes(&point).ok()?;
        let shared: [u8; 32] = self.secret.diffie_hellman(&key).raw_secret_bytes().as_slice().try_into().ok()?;
        Some(flipped(&shared))
    }
}

trait Plain {
    fn to_sec1_bytes_plain(&self) -> [u8; 65];
}

impl Plain for p256::PublicKey {
    // 04 || X || Y (แบบไม่บีบ)
    fn to_sec1_bytes_plain(&self) -> [u8; 65] {
        use p256::elliptic_curve::sec1::ToSec1Point;
        let point = self.as_affine().to_sec1_point(false);
        let mut out = [0u8; 65];
        out.copy_from_slice(point.as_bytes());
        out
    }
}
