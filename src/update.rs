// update.rs — อัปเดต OS ทั้งตัวจากในเครื่อง: เคอร์เนล + ชุดโปรแกรม เซ็นด้วยกุญแจเดียวกับ App Store
//
// แนวคิด: ไม่แตะแผ่น/พาร์ทิชันที่ใช้บูตเลย (ผิดนิดเดียว = เครื่องเปิดไม่ขึ้น)
//   1) โหลดรุ่นใหม่ ตรวจลายเซ็น เก็บไว้บนดิสก์ของเราที่ /boot/update (root เท่านั้นที่เขียนได้)
//   2) ตอนบูต ตัวที่อยู่บนแผ่นเริ่มก่อนเสมอ เปิดดิสก์แล้วเห็นรุ่นที่ใหม่กว่าตัวเอง → ตรวจลายเซ็นอีกรอบ → ส่งเครื่องต่อให้ (takeover.rs)
//   3) ก่อนส่งต่อจดว่า "ลองครั้งที่เท่าไร" รุ่นใหม่เปิดถึงหน้าล็อกอินแล้วค่อยลบเลขนั้น
//      ลองสองครั้งแล้วยังไม่เคยถึง = รุ่นนั้นเสีย ใช้ตัวบนแผ่นต่อไป เครื่องจึงเปิดขึ้นเสมอ

use crate::apps::{self, newer};
use crate::fs::{self, FS};
use crate::spin::SpinLock;
use crate::{takeover, tasks};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub const VERSION: &str = match option_env!("MYOS_VERSION") {
    Some(v) => v, // สำหรับทดสอบ
    None => env!("CARGO_PKG_VERSION"),
};
const HEAD: &str = "MyRustOS update";
const DIR: &str = "boot/update";
const NEW: &str = "boot/update.new";
const MAX_TRIES: u32 = 2;

#[derive(Clone, PartialEq)]
pub enum Stage {
    Unknown,           // ยังไม่ได้ถาม
    Busy(&'static str),
    Latest,
    Found(Info),
    Ready(String),     // ติดตั้งแล้ว รอเปิดเครื่องใหม่
    Failed(String),
}

#[derive(Clone, PartialEq)]
pub struct Info {
    pub version: String,
    pub size: usize,
    pub notes: Vec<String>,
    file: String,
    sha256: String,
    kernel: String, // SHA-256 ของไฟล์ที่แตกแล้ว (ตรวจซ้ำทุกครั้งที่บูต)
    programs: String,
}

static STAGE: SpinLock<Stage> = SpinLock::new(Stage::Unknown);

pub fn stage() -> Stage {
    STAGE.lock().clone()
}

fn hash(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{:02x}", b)).collect()
}

// ข้อความนี้เจ้าของ OS เซ็นไว้จริงไหม ถ้าใช่ แปลให้
fn parse(text: &[u8], signature: &[u8]) -> Option<Info> {
    if !apps::signed(text, signature) {
        return None;
    }
    let text = core::str::from_utf8(text).ok()?;
    let mut lines = text.lines();
    if lines.next()? != HEAD {
        return None; // เซ็นจริงแต่เป็นของอย่างอื่น (เช่นรายชื่อแอป)
    }
    let fields: Vec<(&str, &str)> = lines.filter_map(|l| l.split_once(' ')).collect();
    let get = |name: &str| fields.iter().find(|(n, _)| *n == name).map(|(_, v)| String::from(*v));
    let info = Info {
        version: get("version")?,
        size: get("size")?.parse().ok()?,
        notes: fields.iter().filter(|(n, _)| *n == "note").map(|(_, v)| v.chars().take(90).collect()).take(8).collect(),
        file: get("file")?,
        sha256: get("sha256")?,
        kernel: get("kernel")?,
        programs: get("programs")?,
    };
    (!info.file.contains('/')).then_some(info)
}

fn path(name: &str) -> String {
    fs::join(DIR, name)
}

// รุ่นที่เก็บไว้บนดิสก์
fn stored() -> Option<Info> {
    parse(&fs::read_any(&path("update.txt")).ok()?, &fs::read_any(&path("update.sig")).ok()?)
}

fn tries() -> u32 {
    fs::read_any(&path("tries")).ok().and_then(|d| core::str::from_utf8(&d).ok().and_then(|t| t.trim().parse().ok())).unwrap_or(0)
}

// ---------- ตอนบูต ----------

// ดิสก์เปิดแล้ว: มีรุ่นที่ใหม่กว่าตัวที่รันอยู่ไหม ถ้ามีส่งเครื่องต่อให้เลย (ไม่กลับมา)
pub fn boot(secret: Option<[u8; 64]>) {
    let Some(info) = stored() else { return };
    if !newer(&info.version, VERSION) {
        return;
    }
    let tried = tries();
    if tried >= MAX_TRIES {
        serial_println!("update: {} did not start {} times, staying with {}", info.version, tried, VERSION);
        crate::downloads::tell_everyone(format!("Version {} did not start. This is version {}", info.version, VERSION));
        *STAGE.lock() = Stage::Failed(format!("Version {} did not start on this computer", info.version));
        return;
    }
    // จดก่อนทำอะไรที่เสี่ยงทั้งหมด (รวมถึงโค้ดข้างล่างนี้เอง): ล่มตรงไหนก็ตาม ครั้งที่สามเครื่องเปิดด้วยตัวเดิมได้เสมอ
    if fs::write_any(&path("tries"), format!("{}\n", tried + 1).as_bytes()).is_err() || !fs::save_now() {
        return;
    }
    let (Ok(kernel), Ok(programs)) = (fs::read_any(&path("kernel.bin")), fs::read_any(&path("programs.pak"))) else { return };
    if hash(&kernel) != info.kernel || hash(&programs) != info.programs {
        serial_println!("update: the files of {} are damaged", info.version);
        *STAGE.lock() = Stage::Failed(format!("The files of version {} are damaged", info.version));
        return;
    }
    serial_println!("update: {} -> {} (try {})", VERSION, info.version, tried + 1);
    let why = takeover::jump(&kernel, &programs, secret, fs::close);
    serial_println!("update: cannot start {}: {}", info.version, why);
    *STAGE.lock() = Stage::Failed(format!("Cannot start version {}: {}", info.version, why));
}

// เปิดมาถึงหน้าล็อกอินและอยู่ได้สักพักแล้ว: รุ่นนี้ใช้ได้
pub fn confirm() {
    let _root = tasks::AsUser::root();
    match stored() {
        Some(info) if info.version == VERSION && tries() > 0 => {
            serial_println!("update: version {} works", VERSION);
            let _ = fs::remove_any(&path("tries"));
            crate::downloads::tell_everyone(format!("My Rust OS {} is ready", VERSION));
        }
        // แผ่นบูตใหม่กว่ารุ่นที่เก็บไว้แล้ว: ไม่มีวันได้ใช้อีก
        Some(info) if newer(VERSION, &info.version) => {
            let _ = fs::remove_tree_any(DIR);
        }
        _ => {}
    }
}

// ---------- ถาม โหลด ติดตั้ง (งานเบื้องหลัง) ----------

fn ask() -> Result<(Info, Vec<u8>, Vec<u8>), String> {
    let get = |name: &str| apps::download(name).map_err(|e| format!("Can't ask for updates: {}", e));
    let (text, signature) = (get("update.txt")?, get("update.sig")?);
    let info = parse(&text, &signature).ok_or("The update has a wrong signature - not using it")?;
    Ok((info, text, signature))
}

fn set(stage: Stage) {
    *STAGE.lock() = stage;
}

pub fn check() -> Stage {
    set(Stage::Busy("Checking..."));
    let stage = match ask() {
        Err(e) if e.contains(": 404 ") => Stage::Latest, // คลังยังไม่เคยออกรุ่นใหม่
        Err(e) => Stage::Failed(e),
        Ok((info, ..)) if !newer(&info.version, VERSION) => Stage::Latest,
        Ok((info, ..)) if stored().is_some_and(|s| s == info) && tries() < MAX_TRIES => Stage::Ready(info.version),
        Ok((info, ..)) => Stage::Found(info),
    };
    set(stage.clone());
    stage
}

// คนเรียกต้องเป็นผู้ดูแล (ตรวจแล้ว) ทำในนามของ root
pub fn install() -> Stage {
    set(Stage::Busy("Downloading..."));
    let stage = match fetch() {
        Ok(version) => Stage::Ready(version),
        Err(e) => Stage::Failed(e),
    };
    set(stage.clone());
    stage
}

fn fetch() -> Result<String, String> {
    let _root = tasks::AsUser::root();
    if !fs::on_disk() {
        return Err(String::from("There is no disk to keep the update on"));
    }
    let (info, text, signature) = ask()?;
    if !newer(&info.version, VERSION) {
        return Err(format!("Version {} is not newer than this one", info.version));
    }
    let data = apps::download(&info.file)?;
    if data.len() != info.size || hash(&data) != info.sha256 {
        return Err(String::from("The file is not the one that was signed - refused"));
    }
    set(Stage::Busy("Installing..."));
    let damaged = || String::from("The update is damaged");
    let data = apps::unpacked(data).ok_or_else(damaged)?;
    let files = apps::unpack(&data).ok_or_else(damaged)?;
    let find = |name: &str| files.iter().find(|(n, _)| *n == name).map(|(_, d)| *d).ok_or_else(damaged);
    let (kernel, programs) = (find("kernel.bin")?, find("programs.pak")?);
    if hash(kernel) != info.kernel || hash(programs) != info.programs {
        return Err(damaged());
    }
    // เขียนไว้ข้าง ๆ ให้ครบก่อน แล้วค่อยสลับชื่อ: ไฟดับตอนไหนก็ไม่มีรุ่นครึ่ง ๆ กลาง ๆ
    let result = (|| {
        if !FS.lock().is_dir("boot") {
            fs::mkdir_any("boot")?;
        }
        let _ = fs::remove_tree_any(NEW);
        fs::mkdir_any(NEW)?;
        FS.lock().chmod(NEW, 0o700)?;
        for (name, body) in [("kernel.bin", kernel), ("programs.pak", programs), ("update.txt", &text), ("update.sig", &signature)] {
            fs::write_any(&fs::join(NEW, name), body)?;
        }
        let _ = fs::remove_tree_any(DIR);
        fs::rename_any(NEW, DIR)
    })();
    result.map_err(|e: fs::FsError| format!("{}", e))?;
    fs::sync();
    Ok(info.version)
}

// เลิกใช้รุ่นที่โหลดมา กลับไปใช้ตัวบนแผ่นบูต
pub fn remove() -> Result<(), String> {
    let _root = tasks::AsUser::root();
    if !FS.lock().is_dir(DIR) {
        return Err(String::from("there is no installed update"));
    }
    fs::remove_tree_any(DIR).map_err(|e| format!("{}", e))?;
    fs::sync();
    set(Stage::Unknown);
    Ok(())
}

// ข้อความหนึ่งบรรทัดบอกสถานะ
pub fn text(stage: &Stage) -> String {
    match stage {
        Stage::Unknown => String::new(),
        Stage::Busy(what) => String::from(*what),
        Stage::Latest => String::from("This is the newest version"),
        Stage::Found(i) => format!("Version {} is available ({} MB)", i.version, i.size.div_ceil(1_000_000)),
        Stage::Ready(v) => format!("Version {} is installed, restart to use it", v),
        Stage::Failed(why) => why.clone(),
    }
}
