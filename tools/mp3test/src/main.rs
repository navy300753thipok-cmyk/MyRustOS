// ทดสอบ src/mp3.rs บน Windows: mp3test decode IN.mp3 OUT.pcm (สเตอริโอ 16 บิต) | seek IN.mp3 | fuzz IN.mp3 จำนวน
extern crate alloc;
#[path = "../../../src/aac.rs"]
mod aac;
#[path = "../../../src/aac_tables.rs"]
mod aac_tables;
#[path = "../../../src/mp4.rs"]
#[allow(dead_code)]
mod mp4;
#[path = "../../../src/mp3.rs"]
mod mp3;
#[path = "../../../src/music.rs"]
#[allow(dead_code)]
mod music;

fn decode(data: &[u8]) -> Option<(mp3::Info, Vec<i16>)> {
    let info = mp3::scan(data)?;
    let mut d = mp3::Decoder::new();
    let mut out = vec![];
    for &at in &info.frames {
        let at = at as usize;
        let h = mp3::Header::read(&data[at..])?;
        d.frame(&h, &data[at..at + h.size], &mut out);
    }
    Some((info, out))
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&a[2]).unwrap();
    if a[1] == "seek" {
        // เลื่อนไปที่ไหนก็ต้องได้เสียงเดียวกับที่ถอดจากต้นเพลง
        let data = std::sync::Arc::new(data);
        let all = |from: u64, most: usize| {
            let mut song = music::Song::open(data.clone()).unwrap();
            let mut out = vec![];
            if from > 0 {
                song.seek(from);
            }
            while out.len() < most && song.next(&mut out) {}
            (out, song.total)
        };
        let (whole, total) = all(0, usize::MAX);
        assert_eq!(whole.len() as u64, total * 2);
        let mut worst = 0;
        for k in 0..60u64 {
            let at = total * k / 60 + k;
            let (part, _) = all(at, 20000);
            for (x, y) in part.iter().zip(&whole[at as usize * 2..]) {
                worst = worst.max((*x as i32 - *y as i32).abs());
            }
        }
        println!("{} samples, 60 seeks, largest difference {worst}", total);
        return;
    }
    if a[1] == "decode" {
        let t = std::time::Instant::now();
        let (i, out) = decode(&data).expect("not an MP3");
        println!("{} Hz {} ch {} frames, skip {} total {}, title {:?} artist {:?}, {:?}", i.header.rate, i.header.channels, i.frames.len(), i.skip, i.total, i.title, i.artist, t.elapsed());
        std::fs::write(&a[3], out.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        return;
    }
    let mut x = 88172645463325252u64;
    let mut random = move |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x % n as u64) as usize };
    let mut fine = 0;
    for _ in 0..a[3].parse::<u32>().unwrap() {
        let from = random(data.len() / 2);
        let mut bad = data[from..(from + 6000).min(data.len())].to_vec();
        for _ in 0..random(40) {
            let at = random(bad.len());
            bad[at] = random(256) as u8;
        }
        fine += decode(&bad).is_some() as u32;
    }
    println!("no crash, {fine} decoded");
}
