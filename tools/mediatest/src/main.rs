// ทดสอบ src/aac.rs, mp4.rs บน Windows: mediatest aac IN.m4a REF.pcm ช่อง | fuzz IN จำนวน | math
extern crate alloc;
#[path = "../../../src/aac.rs"]
mod aac;
#[path = "../../../src/aac_tables.rs"]
mod aac_tables;
#[path = "../../../src/mp4.rs"]
#[allow(dead_code)]
mod mp4;

fn open(data: &[u8]) -> Option<mp4::Movie> {
    let (mut at, mut movie) = (0usize, None::<mp4::Movie>);
    while let Some((name, head, size)) = mp4::box_head(data.get(at..)?) {
        let end = if size == 0 { data.len() } else { at.saturating_add(size as usize).min(data.len()) };
        let body = data.get(at + head..end).unwrap_or(&[]);
        match (&name, &mut movie) {
            (b"moov", _) => movie = mp4::Movie::read(body),
            (b"moof", Some(m)) => m.add_fragment(body, at as u64),
            _ => {}
        }
        at = end;
    }
    movie
}

fn sound(data: &[u8], m: &mp4::Movie) -> Option<(aac::Config, Vec<i16>, usize)> {
    let t = m.tracks.iter().find(|t| matches!(t.codec, mp4::Codec::Aac { .. }))?;
    let mp4::Codec::Aac { config } = &t.codec else { return None };
    let c = aac::Config::read(config)?;
    let mut d = aac::Decoder::new(c);
    let (mut out, mut bad) = (vec![], 0);
    for s in &t.samples {
        let Some(b) = data.get(s.at as usize..).and_then(|b| b.get(..s.size as usize)) else { bad += 1; continue };
        bad += !d.frame(b, &mut out) as usize;
    }
    Some((c, out, bad))
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&a[2]).unwrap();
    match a[1].as_str() {
        "aac" => {
            let m = open(&data).expect("mp4");
            let start = std::time::Instant::now();
            let (c, out, bad) = sound(&data, &m).expect("aac");
            let took = start.elapsed().as_secs_f64();
            let channels: usize = a[4].parse().unwrap();
            let r: Vec<i16> = std::fs::read(&a[3]).unwrap().chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            // หาระยะเลื่อนที่ตรงกันที่สุด แล้ววัดความต่าง
            let n = (r.len() / channels).min(out.len() / 2);
            let at = |shift: usize, len: usize| {
                let (mut e, mut s, mut worst, mut count) = (0f64, 0f64, 0i32, 0usize);
                for i in 0..len.min((r.len() / channels).saturating_sub(0)).min((out.len() / 2).saturating_sub(shift)) {
                    for ch in 0..channels.min(2) {
                        let (x, y) = (out[(i + shift) * 2 + ch] as i32, r[i * channels + ch] as i32);
                        e += ((x - y) * (x - y)) as f64;
                        s += (y * y) as f64;
                        worst = worst.max((x - y).abs());
                        count += 1;
                    }
                }
                (10.0 * (s / e.max(1e-9)).log10(), worst, count)
            };
            let best = [0usize, 1024, 2048, 2112, 3072].into_iter().max_by(|&x, &y| at(x, 20000).0.total_cmp(&at(y, 20000).0)).unwrap();
            let (db, worst, _) = at(best, n);
            // เฟรมไหนต่างมาก
            if std::env::var("WHERE").is_ok() {
                for f in 0..n / 1024 {
                    let e: f64 = (0..1024).map(|i| (out[((f * 1024 + i + best) * 2).min(out.len() - 2)] as f64 - r[(f * 1024 + i) * channels] as f64).powi(2)).sum::<f64>() / 1024.0;
                    if e > 100.0 { print!("{}:{:.0} ", f, e.sqrt()); }
                }
                println!();
            }
            println!("{}: {} Hz {} ch, {} frames, {} bad, shift {}, difference to Windows {:.1} dB, worst {}, {:.0}x real time, start {}", a[2], c.rate, c.channels, out.len() / 2, bad, best, db, worst, out.len() as f64 / 2.0 / c.rate as f64 / took, m.tracks[0].start);
        }
        "fuzz" => {
            let mut seed = 1u32;
            let mut r = || { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 8) as usize };
            let mut opened = 0;
            let moov = (0..data.len() - 4).rev().find(|&i| &data[i..i + 4] == b"moov").unwrap_or(0);
            for i in 0..a[3].parse().unwrap() {
                let mut d = data.clone();
                for _ in 0..r() % 20 + 1 {
                    let at = if i % 2 == 0 { moov + r() % 1500 } else { r() } % d.len();
                    d[at] = if r() % 3 == 0 { 255 } else { r() as u8 };
                }
                if r() % 6 == 0 { d.truncate(r() % data.len()); }
                if let Some(m) = open(&d) { opened += sound(&d, &m).is_some() as usize; }
            }
            println!("fuzz: {} opened, no panic", opened);
        }
        _ => {}
    }
}
