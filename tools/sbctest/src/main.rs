// ทดสอบ src/sbc.rs บน Windows: sbctest IN.pcm OUT.sbc BITPOOL แล้ว python tools/sbcdec.py check OUT.sbc IN.pcm
extern crate alloc;
#[path = "../../../src/sbc.rs"]
mod sbc;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let pcm: Vec<[i16; 2]> = std::fs::read(&a[1]).unwrap().chunks_exact(4).map(|b| [i16::from_le_bytes([b[0], b[1]]), i16::from_le_bytes([b[2], b[3]])]).collect();
    let mut e = sbc::Encoder::new(a[3].parse().unwrap());
    let mut out = vec![];
    let start = std::time::Instant::now();
    for part in pcm.chunks_exact(sbc::SAMPLES) {
        let before = out.len();
        e.frame(part, &mut out);
        assert_eq!(out.len() - before, sbc::Encoder::size(e.bitpool));
    }
    println!("{} seconds of sound in {:?}, {} kbit/s", pcm.len() / 48000, start.elapsed(), out.len() as u64 * 8 * 48 / pcm.len() as u64);
    std::fs::write(&a[2], out).unwrap();
}
