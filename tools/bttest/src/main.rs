// ทดสอบสูตรเข้ารหัสกับตัวอย่างในมาตรฐาน Bluetooth (Core Spec เล่ม 3 ส่วน H ภาคผนวก D และหัวข้อ 2.2) และตัวแปล HID
extern crate alloc;
#[path = "../../../src/bt_crypto.rs"]
mod bt_crypto;
#[path = "../../../src/bt_hid.rs"]
#[allow(dead_code)]
mod bt_hid;
use bt_crypto::*;
use bt_hid::{Mouse, Reader};

// เลขในมาตรฐานเขียนไบต์สูงก่อน → เรียงแบบในอากาศ
fn h<const N: usize>(s: &str) -> [u8; N] {
    let mut v: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    v.reverse();
    v.try_into().unwrap()
}

fn main() {
    // แบบเก่า
    let (ia, ra) = (h("01A1A2A3A4A5A6"), h("00B1B2B3B4B5B6"));
    assert_eq!(c1(&[0; 16], &h("5783D52156AD6F0E6388274EC6702EE0"), &h("07071000000101"), &h("05000800000302"), &ia, &ra), h("1e1e3fef878988ead2a74dc5bef13b86"));
    assert_eq!(s1(&[0; 16], &h("000F0E0D0C0B0A091122334455667788"), &h("010203040506070899AABBCCDDEEFF00")), h("9a1fe1f0e8b0f49b5b4216ae796da062"));
    // Secure Connections
    let u = h("20b003d2f297be2c5e2c83a7e9f9a5b9eff49111acf4fddbcc0301480e359de6");
    let v = h("55188b3d32f6bb9a900afcfbeed4e72a59cb9ac2f19d7cfb6b4fdd49f47fc5fd");
    let (n1, n2) = (h("d5cb8454d177733effffb2ec712baeab"), h("a6e8e7cc25a75f6e216583f7ff3dc4cf"));
    assert_eq!(f4(&u, &v, &n1, 0), h("f2c916f107a9bd1cf1eda1bea974872d"));
    let secret = h("ec0234a357c8ad05341010a60a397d9b99796b13b4f866f1868d34f373bfa698");
    let (a1, a2) = (h("0056123737bfce"), h("00a713702dcfc1"));
    let (mac, ltk) = f5(&secret, &n1, &n2, &a1, &a2);
    assert_eq!(ltk, h("6986791169d7cd23980522b594750a38"));
    assert_eq!(mac, h("2965f176a1084a02fd3f6a20ce636e20"));
    assert_eq!(f6(&mac, &n1, &n2, &h("12a3343bb453bb5408da42d20c2d0fc8"), &h("010102"), &a1, &a2), h("e3c473989cd0e8c5d26c0b09da958f61"));
    // ที่อยู่เปลี่ยนได้: prand 708194, hash 0dfbaa
    let irk = h("ec0234a357c8ad05341010a60a397d9b");
    assert!(is_same_device(&irk, &h("7081940dfbaa")));
    assert!(!is_same_device(&irk, &h("7081940dfbab")));
    // P-256: กุญแจทดสอบในมาตรฐาน
    let mut a: [u8; 32] = h("3f49f6d4a3c55f3874c9b3e3d2103f504aff607beb40b7995899b8a6cd3c1abd");
    let mut b: [u8; 32] = h("55188b3d32f6bb9a900afcfbeed4e72a59cb9ac2f19d7cfb6b4fdd49f47fc5fd");
    (a.reverse(), b.reverse());
    let (a, b) = (Pair::from_secret(&a).unwrap(), Pair::from_secret(&b).unwrap());
    assert_eq!(a.public[..32], u);
    assert_eq!(a.agree(&b.public), b.agree(&a.public));
    assert_eq!(a.agree(&b.public).unwrap(), secret);
    assert!(a.agree(&a.public).is_none());
    let mut off = b.public;
    off[40] ^= 1;
    assert!(a.agree(&off).is_none());
    println!("crypto: all samples of the specification match");

    // boot protocol
    let mut r = Reader::boot();
    assert!(r.has_keys() && r.has_pointer() && r.ids);
    let c = r.feed(1, &[2, 0, 4, 0, 0, 0, 0, 0]); // Shift + A
    assert_eq!((c.pressed, c.released, c.mouse), (vec![0x7_00E1, 0x7_0004], vec![], None));
    let c = r.feed(1, &[2, 0, 4, 5, 0, 0, 0, 0]);
    assert_eq!((c.pressed, c.released), (vec![0x7_0005], vec![]));
    assert_eq!(r.feed(1, &[2, 0, 1, 1, 1, 1, 1, 1]), Default::default());
    let c = r.feed(1, &[0, 0, 5, 0, 0, 0, 0, 0]);
    assert_eq!((c.pressed, c.released), (vec![], vec![0x7_00E1, 0x7_0004]));
    assert_eq!(r.release_all(), vec![0x7_0005]);
    assert_eq!(r.feed(2, &[5, 0xFE, 3, 0xFF]).mouse, Some(Mouse { dx: -2, dy: 3, wheel: -1, buttons: 5 }));
    // เมาส์แบบจริง: 5 ปุ่ม, แกน 12 บิต, ล้อ และปุ่มเพิ่มเสียงในรายงานที่ 3
    let d = [5u8, 1, 9, 2, 0xA1, 1, 0x85, 1, 9, 1, 0xA1, 0, 5, 9, 0x19, 1, 0x29, 5, 0x15, 0, 0x25, 1, 0x95, 5, 0x75, 1, 0x81, 2, 0x95, 1, 0x75, 3, 0x81, 1, //
        5, 1, 9, 0x30, 9, 0x31, 0x16, 1, 0xF8, 0x26, 0xFF, 7, 0x75, 12, 0x95, 2, 0x81, 6, 9, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 8, 0x95, 1, 0x81, 6, 0xC0, 0xC0, //
        5, 12, 9, 1, 0xA1, 1, 0x85, 3, 0x19, 0, 0x2A, 0x3C, 2, 0x15, 0, 0x26, 0x3C, 2, 0x95, 1, 0x75, 16, 0x81, 0, 0xC0];
    let mut r = Reader::new(&d);
    let (x, y) = (-300i32 as u32 & 0xFFF, 5u32);
    let packed = x | y << 12;
    assert_eq!(r.feed(1, &[1, packed as u8, (packed >> 8) as u8, (packed >> 16) as u8, 1]).mouse, Some(Mouse { dx: -300, dy: 5, wheel: 1, buttons: 1 }));
    assert_eq!(r.feed(3, &[0xE9, 0]).pressed, vec![0xC_00E9]);
    assert_eq!(r.feed(1, &[0, 0, 0, 0, 0]).released, vec![]); // รายงานอื่นไม่ทำให้ปุ่มเสียงหลุด
    assert_eq!(r.feed(3, &[0, 0]).released, vec![0xC_00E9]);
    assert_eq!(r.feed(9, &[1, 2, 3]), Default::default());
    // ขยะ
    let mut x = 88172645463325252u64;
    let mut random = move || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 };
    for k in 0..200_000usize {
        let mut junk: Vec<u8> = if k % 2 == 0 { d.to_vec() } else { (0..random()).map(|_| random()).collect() };
        for _ in 0..random() % 8 {
            if !junk.is_empty() {
                let i = random() as usize % junk.len();
                junk[i] = random();
            }
        }
        let mut r = Reader::new(&junk);
        for id in 0..4 {
            r.feed(id, &junk[..junk.len().min(random() as usize)]);
        }
    }
    println!("hid: keyboard, mouse, volume keys right; 200000 broken descriptors survived");
}
