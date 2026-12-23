// ทดสอบ src/aac.rs, mp4.rs บน Windows: mediatest aac IN.m4a REF.pcm ช่อง | fuzz IN จำนวน | math
extern crate alloc;
#[path = "../../../src/aac.rs"]
mod aac;
#[path = "../../../src/aac_tables.rs"]
mod aac_tables;
#[path = "../../../src/h264.rs"]
#[allow(dead_code)]
mod h264;
#[path = "../../../src/h264_simd.rs"]
mod h264_simd;
#[path = "../../../src/h264_tables.rs"]
mod h264_tables;
#[path = "../../../src/yuv.rs"]
mod yuv;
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

// THREADS=n: ถอดหลายภาพพร้อมกันแบบในเคอร์เนล (ไม่ใส่ = ทำทันทีในงานเดียว)
struct Team { send: Option<std::sync::mpsc::SyncSender<h264::Job>>, hands: Vec<std::thread::JoinHandle<()>>, scratch: h264::Scratch }
impl Team {
    fn new() -> Team {
        let n: usize = std::env::var("THREADS").map_or(0, |v| v.parse().unwrap());
        let (send, take) = std::sync::mpsc::sync_channel::<h264::Job>(1);
        let take = std::sync::Arc::new(std::sync::Mutex::new(take));
        let hands = (0..n).map(|_| { let take = take.clone(); std::thread::spawn(move || {
            let mut scratch = h264::Scratch::default();
            loop {
                let Ok(job) = take.lock().unwrap().recv() else { break };
                job.run(&mut scratch, &|n| { if n < 100 { std::hint::spin_loop() } else { std::thread::yield_now() } assert!(n < 1 << 28, "waits forever"); true });
            }
        }) }).collect();
        Team { send: (n > 0).then_some(send), hands, scratch: Default::default() }
    }
    fn decode(&mut self, d: &mut h264::Decoder, b: &[u8]) -> Option<std::sync::Arc<h264::Picture>> {
        let mut jobs = vec![];
        let pic = d.decode(b, &mut jobs);
        for j in jobs { match &self.send { Some(s) => s.send(j).unwrap(), None => j.run(&mut self.scratch, &|_| panic!("nobody to wait for")) } }
        pic
    }
    fn end(&mut self) { self.send = None; for h in self.hands.drain(..) { h.join().unwrap(); } }
}

fn main() {
    let mut team = Team::new();
    let a: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&a[2]).unwrap();
    // SLOW=1 = ตัวธรรมดา ไม่ใช้ AVX2
    h264_simd::ON.store(std::env::var("SLOW").is_err() && std::arch::is_x86_feature_detected!("avx2"), std::sync::atomic::Ordering::Relaxed);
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
        // ภาพทุกภาพต้องตรงกับตัวถอดของ Windows ทุกจุด
        "h264" => {
            let m = open(&data).expect("mp4");
            let t = m.tracks.iter().find(|t| t.video).expect("video");
            let mp4::Codec::H264 { config, .. } = &t.codec else { panic!("{:?}", t.codec) };
            let mut d = h264::Decoder::new(config).expect("config");
            let (w, h) = d.size().unwrap();
            let mut pics = vec![];
            let mut took = 0.0;
            let quick = a.len() < 4;
            for some in t.samples.chunks(60) {
                let start = std::time::Instant::now();
                let got: Vec<_> = some.iter().filter_map(|s| team.decode(&mut d, &data[s.at as usize..][..s.size as usize]).map(|p| (s, p))).collect();
                while got.iter().any(|(_, p)| !p.done()) { std::thread::yield_now(); }
                took += start.elapsed().as_secs_f64();
                for (s, p) in got {
                    if quick { continue; }
                    let mut out = Vec::with_capacity(w * h * 3 / 2);
                    let (cx, cy) = (p.crop[0], p.crop[2]);
                    for y in 0..h { out.extend_from_slice(&p.y[(y + cy) * p.w + cx..][..w]); }
                    for c in [&p.u, &p.v] { for y in 0..h / 2 { out.extend_from_slice(&c[(y + cy / 2) * p.w / 2 + cx / 2..][..w / 2]); } }
                    pics.push((t.ms(s), out));
                }
            }
            pics.sort_by_key(|p| p.0);
            let r = if quick { vec![] } else { std::fs::read(&a[3]).unwrap() };
            let size = w * h * 3 / 2;
            let (mut wrong, mut first) = (0, None);
            for (i, (p, r)) in pics.iter().zip(r.chunks_exact(size)).enumerate() {
                if p.1 != r {
                    wrong += 1;
                    first.get_or_insert_with(|| { let k = p.1.iter().zip(r).position(|(a, b)| a != b).unwrap(); (i, k % w, k / w, p.1[k], r[k], p.1.iter().zip(r).filter(|(a, b)| a != b).count()) });
                }
            }
            println!("{}: {}x{}, {} pictures ({} in the other file), {} differ, {} broken, {:.0} pictures/s {:?}", a[2].rsplit('/').next().unwrap(), w, h, pics.len(), r.len() / size, wrong, d.broken(), t.samples.len() as f64 / took, first);
            if std::env::var("DUMP").is_ok() { if let Some((i, ..)) = first { std::fs::write("bad.yuv", &pics[i].1).unwrap(); } }
        }
        // แปลงสี: AVX2 กับตัวธรรมดาต้องตรงกัน และจับเวลา
        "paint" => {
            let m = open(&data).expect("mp4");
            let t = m.tracks.iter().find(|t| t.video).expect("video");
            let mp4::Codec::H264 { config, .. } = &t.codec else { panic!() };
            let mut d = h264::Decoder::new(config).unwrap();
            let on = |v: bool| h264_simd::ON.store(v, std::sync::atomic::Ordering::Relaxed);
            let pics: Vec<_> = t.samples.iter().take(40).filter_map(|s| team.decode(&mut d, &data[s.at as usize..][..s.size as usize])).collect();
            while pics.iter().any(|p| !p.done()) { std::thread::yield_now(); }
            for (w, h) in [d.size().unwrap(), (640, 360), (1901, 1069), (333, 77), (17, 9)] {
                let (mut a, mut b, mut wrong, mut time) = (vec![], vec![], 0, [0.0; 2]);
                for p in &pics {
                    let s = std::time::Instant::now();
                    on(true); yuv::paint(p, w, h, &mut a);
                    time[0] += s.elapsed().as_secs_f64();
                    let s = std::time::Instant::now();
                    on(false); yuv::paint(p, w, h, &mut b);
                    time[1] += s.elapsed().as_secs_f64();
                    wrong += (a != b) as usize;
                }
                println!("{:4}x{:<4} {:.2} ms with AVX2, {:.2} ms without, {} of {} differ", w, h, time[0] * 1000.0 / pics.len() as f64, time[1] * 1000.0 / pics.len() as f64, wrong, pics.len());
            }
        }
        // ไฟล์เสียหาย: ห้าม panic ห้ามค้าง
        "fuzz264" => {
            let m = open(&data).expect("mp4");
            let t = m.tracks.iter().find(|t| t.video).expect("video");
            let mp4::Codec::H264 { config, .. } = &t.codec else { panic!() };
            let mut seed = a.get(4).map_or(1, |s| s.parse().unwrap());
            let mut r = || { seed = u32::wrapping_mul(seed, 1664525).wrapping_add(1013904223); (seed >> 8) as usize };
            let (mut pics, mut broken, mut sum) = (0, 0, 14695981039346656037u64);
            for _ in 0..a[3].parse().unwrap() {
                let mut c = config.clone();
                if r() % 3 == 0 { let i = r() % c.len(); c[i] ^= 1 << (r() % 8); }
                let Some(mut d) = h264::Decoder::new(&c) else { continue };
                let from = r() % t.samples.len();
                let mut got = vec![];
                for s in t.samples.iter().skip(from).take(12) {
                    let mut b = data[s.at as usize..][..s.size as usize].to_vec();
                    for _ in 0..r() % 6 { let i = if r() % 2 == 0 { 4 + r() % 40 } else { r() } % b.len(); b[i] = r() as u8; }
                    if r() % 9 == 0 { b.truncate(r() % b.len()); }
                    got.extend(team.decode(&mut d, &b));
                }
                while got.iter().any(|p| !p.done()) { std::thread::yield_now(); }
                {
                    for p in &got {
                        pics += 1;
                        // ผลรวมของทุกจุด: SLOW=1 และ THREADS=n ต้องได้เลขเดียวกัน
                        for c in p.y.chunks_exact(8).chain(p.u.chunks_exact(8)).chain(p.v.chunks_exact(8)) { sum = (sum ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(1099511628211); }
                    }
                }
                broken += d.broken();
            }
            println!("fuzz: {} pictures, {} broken parts, no panic, sum {:016x}", pics, broken, sum);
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
    team.end();
}
