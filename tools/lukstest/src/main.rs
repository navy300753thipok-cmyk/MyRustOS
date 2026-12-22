// Tests src/luks.rs against published vectors, and makes / opens disks that qemu-img (its own LUKS code) can check.
//   cargo run --release                          vectors and speed
//   cargo run --release -- make PLAIN OUT PASSWORD    encrypt a raw image into a LUKS disk
//   cargo run --release -- open LUKS OUT PASSWORD     decrypt it again
extern crate alloc;
#[path = "../../../src/luks.rs"]
mod luks;
use luks::*;
use std::time::Instant;

fn hex(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64 | 1;
    let mut random = move |b: &mut [u8]| b.iter_mut().for_each(|x| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; *x = (seed >> 32) as u8 });
    if args.len() == 4 {
        let data = std::fs::read(&args[1]).unwrap();
        if args[0] == "make" {
            let mut key = [0u8; 64];
            random(&mut key);
            let mut head = Head::new(&key, 1000, &mut random);
            head.set_slot(0, b"some other password", &key, 1000, &mut random);
            head.set_slot(1, args[3].as_bytes(), &key, 2000, &mut random);
            head.clear_slot(0, &mut random);
            let mut out = head.0.clone();
            out.resize(PAYLOAD as usize * SECTOR, 0);
            out.extend_from_slice(&data);
            Xts::new(&key).encrypt(0, &mut out[PAYLOAD as usize * SECTOR..]);
            std::fs::write(&args[2], out).unwrap();
        } else {
            assert!(Head::is_ours(&data));
            let (slot, key) = Head(data[..HEAD_SECTORS * SECTOR].to_vec()).open(args[3].as_bytes()).expect("wrong password");
            let mut out = data[PAYLOAD as usize * SECTOR..].to_vec();
            Xts::new(&key).decrypt(0, &mut out);
            std::fs::write(&args[2], out).unwrap();
            println!("opened with slot {slot}");
        }
        return;
    }
    // RFC 7914 section 11
    let mut out = [0u8; 64];
    pbkdf2(b"passwd", b"salt", 1, &mut out);
    assert_eq!(out[..32], hex("55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc")[..]);
    pbkdf2(b"Password", b"NaCl", 80000, &mut out);
    assert_eq!(out[..32], hex("4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56")[..]);
    // IEEE 1619 vector 10 (AES-256-XTS, sector 0xff)
    let key: [u8; 64] = hex("27182818284590452353602874713526624977572470936999595749669676273141592653589793238462643383279502884197169399375105820974944592").try_into().unwrap();
    let mut data: Vec<u8> = (0..512).map(|i| i as u8).collect();
    let x = Xts::new(&key);
    x.encrypt(0xff, &mut data);
    assert_eq!(data[..32], hex("1c3b3a102f770386e4836c99e370cf9bea00803f5e482357a4ae12d414a3e63b")[..]);
    x.decrypt(0xff, &mut data);
    assert!(data.iter().enumerate().all(|(i, &b)| b == i as u8));
    let mut big = vec![7u8; 256 << 20];
    let t = Instant::now();
    x.encrypt(5, &mut big);
    println!("vectors are right; AES-XTS {:.0} MB/s", 256.0 / t.elapsed().as_secs_f64());
    let t = Instant::now();
    pbkdf2(b"x", b"y", 200_000, &mut out[..32]);
    println!("PBKDF2 {:.0} thousand rounds/s", 200.0 / t.elapsed().as_secs_f64());
}
