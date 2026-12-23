// archive.rs — บีบและแตก zip ของระบบไฟล์ (รูปแบบไฟล์อยู่ใน zip.rs) เรียกในงานเบื้องหลังเสมอ
//
// แตก: ถ้าทุกอย่างใน zip อยู่ในโฟลเดอร์เดียวกันอยู่แล้ว ได้โฟลเดอร์นั้นเลย ไม่งั้นสร้างโฟลเดอร์ตามชื่อ zip
// (ไม่มีไฟล์กระจายเต็มโฟลเดอร์) พลาดกลางทาง = ลบของที่แตกไปแล้วทิ้ง ไม่เหลือครึ่ง ๆ กลาง ๆ

use crate::fs::{self, FsError, Handle, FS};
use crate::tasks;
use crate::zip::{self, Sink, Source};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

struct Disk(Handle);

impl Source for Disk {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }
    fn read(&self, at: u64, out: &mut [u8]) -> Result<(), String> {
        if tasks::should_stop() {
            return Err(String::from("stopped"));
        }
        let mut got = 0;
        while got < out.len() {
            match self.0.read(at as usize + got, &mut out[got..]).map_err(text)? {
                0 => return Err(String::from("the file ends too early")),
                n => got += n,
            }
        }
        Ok(())
    }
}

impl Sink for Disk {
    fn write(&mut self, at: u64, data: &[u8]) -> Result<(), String> {
        put(&self.0, at, data)
    }
}

fn put(handle: &Handle, at: u64, data: &[u8]) -> Result<(), String> {
    let mut done = 0;
    while done < data.len() {
        match handle.write(Some(at as usize + done), &data[done..]).map_err(text)?.0 {
            0 => return Err(text(FsError::DiskFull)),
            n => done += n,
        }
    }
    Ok(())
}

fn text(e: FsError) -> String {
    e.to_string()
}

pub fn is_zip(path: &str) -> bool {
    path.len() > 4 && path.is_char_boundary(path.len() - 4) && path[path.len() - 4..].eq_ignore_ascii_case(".zip")
}

fn mkdirs(path: &str) -> Result<(), String> {
    if FS.lock().is_dir(path) {
        return Ok(());
    }
    if let Some((parent, _)) = path.rsplit_once('/') {
        mkdirs(parent)?;
    }
    fs::mkdir_any(path).map_err(text)
}

// คืน (ได้อะไรมา, กี่ไฟล์) into = โฟลเดอร์ที่จะวาง
pub fn extract(path: &str, into: &str) -> Result<(String, usize), String> {
    let src = Disk(fs::open_handle(path).map_err(text)?);
    let items = zip::list(&src)?;
    let names: Vec<Option<String>> = items.iter().map(|i| zip::safe_name(&i.name)).collect();
    if names.iter().all(|n| n.is_none()) {
        return Err(String::from("there is nothing in it"));
    }
    if fs::mounted(into).is_none() {
        let total: u64 = items.iter().fold(0, |t, i| t.saturating_add(i.size));
        if !FS.lock().has_room(total as usize) {
            return Err(text(FsError::DiskFull));
        }
    }
    // __MACOSX = ของแถมที่ Mac ใส่ไว้ ไม่มีใครใช้
    let wanted = || names.iter().zip(&items).filter_map(|(n, i)| Some((n.as_ref()?, i))).filter(|(n, i)| !i.is_link && !n.starts_with("__MACOSX/"));
    let first = |n: &str| String::from(n.split('/').next().unwrap_or(""));
    let root = wanted().next().map(|(n, _)| first(n)).filter(|r| wanted().all(|(n, _)| first(n) == *r));
    let base = fs::base_name(path);
    let stem = if is_zip(base) { &base[..base.len() - 4] } else { base };
    let target = FS.lock().free_name(into, root.as_deref().unwrap_or(stem));
    let work = || -> Result<usize, String> {
        let mut count = 0;
        if root.is_none() {
            mkdirs(&target)?;
        }
        for (name, item) in wanted() {
            let to = match &root {
                Some(r) => format!("{}{}", target, &name[r.len()..]),
                None => fs::join(&target, name),
            };
            if item.is_dir {
                mkdirs(&to)?;
                continue;
            }
            if let Some((parent, _)) = to.rsplit_once('/') {
                mkdirs(parent)?;
            }
            fs::write_any(&to, &[]).map_err(text)?;
            let file = fs::open_handle(&to).map_err(text)?;
            let mut at = 0;
            zip::unpack(&src, item, &mut |data| {
                put(&file, at, data)?;
                at += data.len() as u64;
                if tasks::should_stop() { Err(String::from("stopped")) } else { Ok(()) }
            })?;
            file.flush().map_err(text)?;
            drop(file);
            // สิทธิ์: รับมาแค่ว่า "รันได้ไหม" (แฟลชไดรฟ์ไม่มีที่เก็บ ไม่เป็นไร)
            let mut fs = FS.lock();
            if item.mode.is_some_and(|m| m & 0o111 != 0) {
                let _ = fs.chmod(&to, 0o755);
            }
            if item.time.is_some() {
                let _ = fs.set_times(&to, item.time, item.time, true);
            }
            count += 1;
        }
        Ok(count)
    };
    match work() {
        Ok(count) => Ok((target, count)),
        Err(e) => {
            let _ = fs::remove_tree_any(&target);
            Err(e)
        }
    }
}

// zip ชื่อไหนดีสำหรับของพวกนี้: อันเดียว = ชื่อมัน หลายอัน = Archive
pub fn name_for(paths: &[String]) -> String {
    match paths {
        [one] => {
            let base = fs::base_name(one);
            let stem = base.rsplit_once('.').map_or(base, |(s, _)| if s.is_empty() || FS.lock().is_dir(one) { base } else { s });
            format!("{}.zip", stem)
        }
        _ => String::from("Archive.zip"),
    }
}

// คืนจำนวนไฟล์
pub fn create(paths: &[String], out: &str) -> Result<usize, String> {
    // รายการทั้งหมดก่อน: (path จริง, ชื่อใน zip) ลิงก์ไม่ตาม (อาจวนไม่จบ)
    let mut list: Vec<(String, String, fs::Entry)> = Vec::new();
    for path in paths {
        let entry = FS.lock().stat(path);
        // แฟลชไดรฟ์ไม่มี stat แบบเต็ม
        let is_dir = FS.lock().is_dir(path);
        let base = String::from(fs::base_name(path));
        let entry = entry.unwrap_or_else(|_| fs::Entry::on_fat(base.clone(), is_dir, 0));
        walk(path, &base, entry, &mut list)?;
    }
    fs::write_any(out, &[]).map_err(text)?;
    let result = pack(&list, out);
    if result.is_err() {
        let _ = fs::remove_any(out);
    }
    result
}

fn walk(path: &str, name: &str, entry: fs::Entry, list: &mut Vec<(String, String, fs::Entry)>) -> Result<(), String> {
    if entry.link.is_some() && !list.is_empty() {
        return Ok(());
    }
    if tasks::should_stop() {
        return Err(String::from("stopped"));
    }
    let is_dir = entry.is_dir;
    list.push((String::from(path), if is_dir { format!("{}/", name) } else { String::from(name) }, entry));
    if is_dir {
        let inside = FS.lock().list_dir(path);
        for e in inside {
            let (p, n) = (fs::join(path, &e.name), format!("{}/{}", name, e.name));
            walk(&p, &n, e, list)?;
        }
    }
    Ok(())
}

fn pack(list: &[(String, String, fs::Entry)], out: &str) -> Result<usize, String> {
    let mut file = Disk(fs::open_handle(out).map_err(text)?);
    let mut packer = zip::Packer::new(&mut file);
    let mut count = 0;
    for (path, name, entry) in list {
        if path == out {
            continue; // zip ที่กำลังสร้างอยู่ในโฟลเดอร์ที่กำลังบีบ
        }
        let time = if entry.mtime == 0 { crate::tls::unix_now() as u32 } else { entry.mtime };
        let src = if entry.is_dir { Handle::text(Vec::new()) } else { fs::open_handle(path).map_err(|e| format!("{}: {}", name, e))? };
        packer.add(name, entry.meta.mode & 0o777, time, &Disk(src))?;
        count += !entry.is_dir as usize;
    }
    packer.finish()?;
    file.0.flush().map_err(text)?;
    Ok(count)
}

// คำสั่ง unzip -l
pub fn listing(path: &str) -> Result<String, String> {
    let items = zip::list(&Disk(fs::open_handle(path).map_err(text)?))?;
    let mut out = String::new();
    for i in &items {
        out.push_str(&format!("{:>12}  {}\n", i.size, i.name));
    }
    out.push_str(&format!("{:>12}  {} items", items.iter().fold(0u64, |t, i| t.saturating_add(i.size)), items.len()));
    Ok(out)
}
