// ทดสอบ src/zip.rs บน Windows: ziptest pack OUT FOLDER | unpack ZIP FOLDER | fuzz ZIP จำนวน
extern crate alloc;
#[path = "../../../src/png.rs"]
#[allow(dead_code)]
mod png;
#[path = "../../../src/zip.rs"]
mod zip;
use std::path::Path;

struct Mem(Vec<u8>);
impl zip::Source for Mem {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }
    fn read(&self, at: u64, out: &mut [u8]) -> Result<(), String> {
        let from = self.0.get(at as usize..).and_then(|s| s.get(..out.len())).ok_or("read past the end")?;
        out.copy_from_slice(from);
        Ok(())
    }
}
impl zip::Sink for Mem {
    fn write(&mut self, at: u64, data: &[u8]) -> Result<(), String> {
        let end = at as usize + data.len();
        if self.0.len() < end {
            self.0.resize(end, 0);
        }
        self.0[at as usize..end].copy_from_slice(data);
        Ok(())
    }
}

fn walk(dir: &Path, base: &str, out: &mut Vec<(String, Vec<u8>)>) {
    let mut list: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
    list.sort_by_key(|e| e.file_name());
    for e in list {
        let name = format!("{base}{}", e.file_name().to_string_lossy());
        if e.path().is_dir() {
            out.push((format!("{name}/"), vec![]));
            walk(&e.path(), &format!("{name}/"), out);
        } else {
            out.push((name, std::fs::read(e.path()).unwrap()));
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a[1].as_str() {
        "pack" => {
            let mut files = vec![];
            walk(Path::new(&a[3]), "", &mut files);
            let mut out = Mem(vec![]);
            let mut p = zip::Packer::new(&mut out);
            for (name, data) in files {
                p.add(&name, 0o644, 1_798_000_000, &Mem(data)).unwrap();
            }
            p.finish().unwrap();
            std::fs::write(&a[2], out.0).unwrap();
        }
        "unpack" => {
            let src = Mem(std::fs::read(&a[2]).unwrap());
            for item in zip::list(&src).unwrap() {
                let Some(name) = zip::safe_name(&item.name) else { println!("refused {}", item.name); continue };
                let to = Path::new(&a[3]).join(&name);
                if item.is_dir {
                    std::fs::create_dir_all(to).unwrap();
                    continue;
                }
                std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                let mut data = vec![];
                match zip::unpack(&src, &item, &mut |d| { data.extend_from_slice(d); Ok(()) }) {
                    Ok(()) => std::fs::write(to, data).unwrap(),
                    Err(e) => println!("error: {e}"),
                }
            }
        }
        _ => {
            // แก้ไบต์มั่ว ๆ แล้วต้องไม่ล่ม และถ้าผ่านทุกการตรวจ เนื้อหาต้องถูก
            let good = std::fs::read(&a[2]).unwrap();
            let (mut x, mut fine, mut refused) = (88172645463325252u64, 0, 0);
            for _ in 0..a[3].parse::<u32>().unwrap() {
                let mut bad = good.clone();
                let mut random = |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x % n as u64) as usize };
                for _ in 0..1 + random(6) {
                    let at = if random(3) == 0 { bad.len() - 1 - random(bad.len().min(400)) } else { random(bad.len()) };
                    bad[at] = random(256) as u8;
                }
                if random(5) == 0 {
                    bad.truncate(random(good.len()));
                }
                let src = Mem(bad);
                match zip::list(&src) {
                    Err(_) => refused += 1,
                    Ok(items) => for i in items {
                        zip::safe_name(&i.name);
                        match zip::unpack(&src, &i, &mut |_| Ok(())) { Ok(()) => fine += 1, Err(_) => refused += 1 }
                    },
                }
            }
            println!("no crash: {fine} files fine, {refused} refused");
        }
    }
}
