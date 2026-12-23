// ทดสอบ src/webp.rs บน Windows (หน้าเว็บคู่กัน: page.html ให้ Edge สร้างรูปและถอดเทียบ ดู run.py)
// webptest decode IN.webp OUT.rgba | fuzz จำนวน FILES... | speed FILES...
extern crate alloc;
#[path = "../../../src/webp.rs"]
mod webp;
#[path = "../../../src/webp_tables.rs"]
mod webp_tables;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a[1].as_str() {
        "decode" => {
            let p = webp::decode(&std::fs::read(&a[2]).unwrap()).unwrap_or_else(|e| panic!("{}: {}", a[2], e));
            assert_eq!(p.pixels.len(), p.width * p.height);
            let out: Vec<u8> = p.pixels.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect();
            std::fs::write(&a[3], out).unwrap();
        }
        "speed" => {
            for f in &a[2..] {
                let d = std::fs::read(f).unwrap();
                let t = std::time::Instant::now();
                let p = webp::decode(&d).unwrap();
                println!("{} {}x{} {:.1} ms", f, p.width, p.height, t.elapsed().as_secs_f64() * 1000.0);
            }
        }
        _ => {
            // แก้ไฟล์มั่ว ๆ: ต้องไม่ panic (เปิด overflow-checks ไว้)
            let mut seed = 1u64;
            let mut next = |n: usize| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed % n as u64) as usize
            };
            let files: Vec<Vec<u8>> = a[3..].iter().map(|f| std::fs::read(f).unwrap()).collect();
            let (mut fine, count) = (0, a[2].parse::<usize>().unwrap());
            for _ in 0..count {
                let mut d = files[next(files.len())].clone();
                for _ in 0..1 + next(6) {
                    let reach = if next(2) == 0 { d.len().min(80) } else { d.len() };
                    let i = next(reach);
                    d[i] = if next(3) == 0 { next(256) as u8 } else { d[i] ^ 1 << next(8) };
                }
                if next(5) == 0 {
                    d.truncate(next(d.len()) + 1);
                }
                if webp::dimensions(&d).is_some_and(|(w, h)| w * h <= 1 << 20) {
                    fine += webp::decode(&d).is_ok() as usize;
                }
            }
            println!("{} files, {} still gave a picture", count, fine);
        }
    }
}
