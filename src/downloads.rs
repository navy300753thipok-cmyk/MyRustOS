// downloads.rs — ดาวน์โหลดไฟล์จากเว็บลงโฟลเดอร์ Downloads ของผู้ใช้ (NetSurf สั่งผ่าน system call 53, wget ใช้ตัวเดียวกัน)
//
// แนวคิด:
// - ไฟล์อาจใหญ่กว่า RAM: รับมาทีละก้อนแล้วเขียนลงดิสก์ทันที ไม่เก็บทั้งไฟล์ไว้ (หน้าเว็บธรรมดายังใช้ http::request ที่เก็บทั้งก้อน)
// - ทำในงานเบื้องหลัง "download" ปิดเบราว์เซอร์ไปแล้วก็โหลดต่อ
// - ระหว่างโหลดชื่อไฟล์ลงท้าย ".part" ครบแล้วค่อยเปลี่ยนเป็นชื่อจริง: ไม่มีทางเห็นไฟล์ครึ่งเดียวแล้วนึกว่าครบ
// - เน็ตหลุดกลางทาง: ขอเว็บส่งต่อจากไบต์ที่ค้าง (Range) เฉพาะเมื่อเว็บบอกได้ว่ายังเป็นไฟล์เดิม (ETag / Last-Modified)

use crate::fs::{self, FsError, Handle, FS};
use crate::http::{self, Response};
use crate::spin::SpinLock;
use crate::tasks;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

pub const FOLDER: &str = "Downloads";
const MAX_ACTIVE: usize = 8;
const TRIES: u32 = 6;

#[derive(Clone)]
pub struct Item {
    pub id: u32,
    pub uid: u32,
    pub name: String,
    pub got: u64,
    pub total: Option<u64>,
    task: Option<u32>,
}

static ACTIVE: SpinLock<Vec<Item>> = SpinLock::new(Vec::new());
static NEWS: SpinLock<Vec<(u32, String)>> = SpinLock::new(Vec::new()); // (ของผู้ใช้คนไหน, ข้อความ)
static NEXT: AtomicU32 = AtomicU32::new(1);

// ที่กำลังโหลดของผู้ใช้คนนี้
pub fn active(uid: u32) -> Vec<Item> {
    ACTIVE.lock().iter().filter(|i| i.uid == uid).cloned().collect()
}

// รวมกันไปกี่ % แล้ว (None = มีอันที่เว็บไม่บอกขนาด)
pub fn percent(items: &[Item]) -> Option<u32> {
    let total = items.iter().map(|i| i.total).sum::<Option<u64>>()?;
    let got: u64 = items.iter().map(|i| i.got).sum();
    Some((got * 100 / total.max(1)).min(100) as u32)
}

pub fn take_news(uid: u32) -> Vec<String> {
    let mut news = NEWS.lock();
    let (mine, rest) = core::mem::take(&mut *news).into_iter().partition(|n: &(u32, String)| n.0 == uid || n.0 == EVERYONE);
    *news = rest;
    mine.into_iter().map(|n| n.1).collect()
}

const EVERYONE: u32 = u32::MAX;

pub fn tell_everyone(text: String) {
    NEWS.lock().push((EVERYONE, text));
}

// ข่าวจากงานเบื้องหลังอื่น (zip) ใช้กล่องแจ้งเตือนเดียวกัน
pub fn tell(text: String) {
    NEWS.lock().push((tasks::cred().uid, text));
}

pub fn cancel(id: u32) {
    let task = ACTIVE.lock().iter().find(|i| i.id == id).and_then(|i| i.task);
    if let Some(task) = task {
        let _ = tasks::stop(task);
    }
}

// ชื่อที่เว็บเสนอมา → ชื่อไฟล์ที่ปลอดภัย: ไม่มี / ไม่ขึ้นต้นด้วยจุด (จะกลายเป็นไฟล์ซ่อน) ไม่ยาวเกิน
pub fn clean_name(hint: &str) -> String {
    let last = hint.rsplit(|c| c == '/' || c == '\\').next().unwrap_or("");
    let plain = decode(last);
    let mut out = String::new();
    for c in plain.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }) {
        if out.len() + c.len_utf8() > 150 {
            break;
        }
        out.push(c);
    }
    let out = out.trim().trim_start_matches('.').trim_end_matches('.').trim();
    if out.is_empty() { String::from("download") } else { String::from(out) }
}

// %E0%B9%84 → ไ
fn decode(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hex = |k: usize| b.get(k).and_then(|&c| (c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| String::from(text))
}

// ชื่อไฟล์จากคำตอบของเว็บ: Content-Disposition ก่อน ไม่มีก็ท่อนสุดท้ายของที่อยู่
pub fn name_of(r: &Response) -> String {
    if let Some(d) = r.header("content-disposition") {
        let field = |key: &str| d.split(';').map(str::trim).find_map(|p| p.get(..key.len()).filter(|k| k.eq_ignore_ascii_case(key)).map(|_| &p[key.len()..]));
        // filename*=UTF-8''... คือแบบที่ใช้ภาษาอื่นได้
        let wide = field("filename*=").and_then(|v| v.rsplit('\'').next());
        if let Some(name) = wide.or(field("filename=")).map(|v| v.trim_matches('"')).filter(|v| !v.is_empty()) {
            return clean_name(name);
        }
    }
    let path = r.url.split(|c| c == '?' || c == '#').next().unwrap_or("");
    let path = path.split_once("://").map_or(path, |p| p.1);
    match path.split_once('/').map(|p| p.1).filter(|p| !p.is_empty() && !p.ends_with('/')) {
        Some(p) => clean_name(p),
        None => String::from("index.html"),
    }
}

fn folder() -> Result<String, FsError> {
    let dir = fs::join(&crate::users::home(), FOLDER);
    let mut fs = FS.lock();
    if !fs.is_dir(&dir) {
        fs.mkdir(&dir)?;
    }
    Ok(dir)
}

// เริ่มโหลดเบื้องหลัง (สิทธิ์ของคนเรียก)
pub fn start(url: String, headers: String, hint: String) -> bool {
    let uid = tasks::cred().uid;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    {
        let mut active = ACTIVE.lock();
        if active.len() >= MAX_ACTIVE {
            NEWS.lock().push((uid, String::from("Too many downloads at the same time")));
            return false;
        }
        active.push(Item { id, uid, name: clean_name(&hint), got: 0, total: None, task: None });
    }
    let task = tasks::spawn("download", true, move || {
        let result = folder().map_err(|e| e.to_string()).and_then(|dir| {
            let mut progress = |name: &str, got: u64, total: Option<u64>| {
                if let Some(i) = ACTIVE.lock().iter_mut().find(|i| i.id == id) {
                    (i.got, i.total) = (got, total);
                    if i.name != name {
                        i.name = String::from(name);
                    }
                }
            };
            let hint = Some(hint.as_str()).filter(|h| !h.is_empty());
            fetch(&url, &headers, &|r| fs::join(&dir, &hint.map_or_else(|| name_of(r), clean_name)), &mut progress)
        });
        let name = ACTIVE.lock().iter().find(|i| i.id == id).map(|i| i.name.clone()).unwrap_or_default();
        ACTIVE.lock().retain(|i| i.id != id);
        NEWS.lock().push((uid, match result {
            Ok(done) => format!("Saved {} in {}", base(&done.path), FOLDER),
            Err(_) if tasks::should_stop() => format!("Download cancelled: {}", name),
            Err(e) => format!("Cannot download {}: {}", name, e),
        }));
        String::new()
    });
    let Some(task) = task else {
        ACTIVE.lock().retain(|i| i.id != id);
        return false;
    };
    if let Some(i) = ACTIVE.lock().iter_mut().find(|i| i.id == id) {
        i.task = Some(task);
    }
    tasks::release(task);
    true
}

// ข้อมูลอยู่ในมือแล้ว (ไฟล์เล็กที่เบราว์เซอร์โหลดมาครบ หรือคำตอบของฟอร์มที่ขอซ้ำไม่ได้)
pub fn save(hint: &str, data: Vec<u8>) -> Result<(), FsError> {
    let dir = folder()?;
    let path = FS.lock().free_name(&dir, &clean_name(hint));
    fs::write_any(&path, &data)?;
    NEWS.lock().push((tasks::cred().uid, format!("Saved {} in {}", base(&path), FOLDER)));
    Ok(())
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub struct Done {
    pub path: String,
    pub size: u64,
    pub response: Response,
}

// โหลด url ลงไฟล์ (place บอก path จากคำตอบของเว็บ ชื่อซ้ำจะเติม -2) ใช้ทั้งงานเบื้องหลังข้างบนและ wget
pub fn fetch(url: &str, headers: &str, place: &dyn Fn(&Response) -> String, progress: &mut dyn FnMut(&str, u64, Option<u64>)) -> Result<Done, String> {
    let mut file: Option<(String, Handle)> = None; // (path สุดท้าย, ไฟล์ .part)
    let result = pull(url, headers, place, progress, &mut file);
    let part = file.as_ref().map(|(path, _)| format!("{}.part", path));
    let (Some((path, handle)), Some(part)) = (file, part) else { return result.map(|_| unreachable!()) };
    let saved = result.and_then(|(size, response)| {
        handle.flush().map_err(|e| e.to_string())?;
        drop(handle);
        // ชื่ออาจถูกใช้ไประหว่างที่โหลด
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
        let path = FS.lock().free_name(dir, name);
        fs::rename_any(&part, &path).map_err(|e| e.to_string())?;
        Ok(Done { path, size, response })
    });
    if saved.is_err() {
        let _ = fs::remove_any(&part);
    }
    saved
}

fn pull(url: &str, headers: &str, place: &dyn Fn(&Response) -> String, progress: &mut dyn FnMut(&str, u64, Option<u64>), file: &mut Option<(String, Handle)>) -> Result<(u64, Response), String> {
    let mut got = 0u64;
    let mut total: Option<u64> = None;
    let mut same: Option<String> = None; // ETag หรือวันที่ ไว้ยืนยันว่าเป็นไฟล์เดิม
    let mut tries = 0;
    loop {
        let mut ask = String::from(headers);
        if let (true, Some(tag)) = (got > 0, &same) {
            ask.push_str(&format!("Range: bytes={}-\r\nIf-Range: {}\r\n", got, tag));
        }
        let mut refused = false; // เว็บตอบแล้วว่าไม่ให้ หรือดิสก์เรามีปัญหา: ลองใหม่ก็เท่าเดิม
        let before = got;
        let result = http::stream(url, &ask, &mut |r, piece| {
            let fail = |e: FsError| e.to_string();
            if piece.is_empty() {
                // หัวมาถึงแล้ว
                refused = true;
                if r.status != 200 && r.status != 206 {
                    return Err(format!("the server says {} {}", r.status, r.reason));
                }
                let resumed = r.status == 206 && r.header("content-range").is_some_and(|c| c.starts_with(&format!("bytes {}-", got)));
                if r.status == 206 && !resumed {
                    return Err(String::from("the server sent a different part of the file"));
                }
                if !resumed {
                    got = 0;
                    total = r.header("content-length").and_then(|v| v.parse().ok()).filter(|_| r.header("transfer-encoding").is_none());
                    // ETag แบบ W/ แปลว่า "คล้ายเดิม" ใช้ต่อไฟล์ไม่ได้
                    same = r.header("etag").filter(|t| !t.starts_with("W/")).or(r.header("last-modified")).map(String::from);
                }
                if file.is_none() {
                    let wanted = place(r);
                    let (dir, name) = wanted.rsplit_once('/').unwrap_or(("", &wanted));
                    let path = FS.lock().free_name(dir, name);
                    let part = format!("{}.part", path);
                    fs::write_any(&part, &[]).map_err(fail)?;
                    *file = Some((path, fs::open_handle(&part).map_err(fail)?));
                }
                let Some((_, handle)) = file else { return Err(String::new()) };
                if !resumed {
                    handle.set_len(0).map_err(fail)?;
                }
                if total.is_some_and(|t| t > got && fs::mounted(&wanted_path(file)).is_none() && !FS.lock().has_room((t - got) as usize)) {
                    return Err(FsError::DiskFull.to_string());
                }
                refused = false;
            } else if let Some((_, handle)) = file {
                let (n, _) = handle.write(Some(got as usize), piece).map_err(|e| {
                    refused = true;
                    fail(e)
                })?;
                if n < piece.len() {
                    refused = true;
                    return Err(FsError::DiskFull.to_string());
                }
                got += n as u64;
            }
            if let Some((path, _)) = file {
                progress(base(path), got, total);
            }
            Ok(())
        });
        match result {
            Ok(r) if total.is_none_or(|t| t == got) => return Ok((got, r)),
            Ok(_) if tries >= TRIES => return Err(String::from("the connection was lost")),
            Err(e) if refused || tries >= TRIES || same.is_none() || file.is_none() || tasks::should_stop() => return Err(e),
            _ => {}
        }
        if got > before {
            tries = 0; // ได้เพิ่ม = เว็บยังอยู่
        }
        tries += 1;
        tasks::sleep(100 * tries as u64);
        if tasks::should_stop() {
            return Err(String::from("stopped"));
        }
    }
}

fn wanted_path(file: &Option<(String, Handle)>) -> String {
    file.as_ref().map(|f| f.0.clone()).unwrap_or_default()
}

// system call 53: ตาราง u64 8 ช่อง = ที่อยู่ หัวเพิ่ม (Cookie, Referer) ชื่อไฟล์ ข้อมูล ช่องละ (pointer, ยาว)
// ไม่มีข้อมูล = เคอร์เนลโหลดเอง
pub fn request(url: String, headers: String, name: String, data: Option<Vec<u8>>) -> i64 {
    match data {
        Some(data) => save(&name, data).map_or_else(crate::process::errno, |_| 0),
        None if start(url, headers, name) => 0,
        None => -11,
    }
}
