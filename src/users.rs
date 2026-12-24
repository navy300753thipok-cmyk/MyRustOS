// users.rs — บัญชีผู้ใช้ กลุ่ม และรหัสผ่าน แบบ Unix/Linux
//
// แนวคิด OS:
// - เคอร์เนลไม่รู้จักชื่อคน รู้จักแค่ตัวเลข: uid (ผู้ใช้) และ gid (กลุ่ม) uid 0 = root ทำได้ทุกอย่าง
// - ทุกงาน (task) พก Cred ติดตัว = "ทำในนามของใคร" (tasks.rs) งานใหม่ได้ Cred เดียวกับคนที่สร้างมัน
//   ระบบไฟล์ (fs.rs) ดู Cred ของงานที่เรียก เทียบกับเจ้าของ/สิทธิ์ของไฟล์ ที่เดียวจบ แอปไม่ต้องตรวจเอง
// - รายชื่ออยู่ในไฟล์ข้อความธรรมดา รูปแบบเดียวกับ Linux ทุกบรรทัด:
//     /etc/passwd  tom:x:1000:1000:Tom:/home/tom:/bin/sh     ใครอ่านก็ได้
//     /etc/group   sudo:x:27:tom                              สมาชิกกลุ่มคั่นด้วย ,
//     /etc/shadow  tom:$6$rounds=50000$เกลือ$ผลลัพธ์:::::::    อ่านได้เฉพาะ root
// - ไม่เก็บรหัสผ่าน เก็บแค่ผลของการคำนวณทางเดียว (hash) ที่ย้อนกลับไม่ได้ ตอนล็อกอินคำนวณซ้ำแล้วเทียบ
//   "เกลือ" (salt) = เลขสุ่มต่อบัญชี: สองคนใช้รหัสเดียวกันผลก็ไม่เหมือนกัน เดาทีเดียวหลายบัญชีไม่ได้
//   ทำซ้ำ 50,000 รอบ = คนที่ขโมยไฟล์ไปลองเดารหัสได้ช้ามาก แต่ล็อกอินปกติรอแค่เสี้ยววินาที
//   สูตรคือ sha512crypt ("$6$") ตัวเดียวกับ Linux ไฟล์ shadow จึงใช้แทนกันได้จริง

use crate::fs::{FsError, FS};
use crate::spin::SpinLock;
use crate::tasks::AsUser;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha512};

pub const MAX_GROUPS: usize = 32;
pub const SUDO_GROUP: &str = "sudo"; // สมาชิกกลุ่มนี้ใช้ sudo ได้ (แบบ Debian/Ubuntu)
pub const MAX_PASSWORD: usize = 64;
const ROUNDS: u32 = 50_000;

// ทำในนามของใคร (ก๊อปได้ง่าย ไม่ใช้ heap เพราะเก็บในตารางงาน)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cred {
    pub uid: u32,
    pub gid: u32, // กลุ่มหลัก: ไฟล์ใหม่ได้กลุ่มนี้
    groups: [u32; MAX_GROUPS],
    count: u8,
    pub root: u8, // มองระบบไฟล์จากรากไหน (0 = รากจริง, n = รากแยกอันที่ n ใน fs.rs แบบ chroot)
}

impl Cred {
    pub const ROOT: Cred = Cred { uid: 0, gid: 0, groups: [0; MAX_GROUPS], count: 0, root: 0 };
    // ยังไม่มีใครล็อกอิน: ไม่มีสิทธิ์พิเศษใด ๆ
    pub const NOBODY: Cred = Cred { uid: 65534, gid: 65534, groups: [0; MAX_GROUPS], count: 0, root: 0 };

    pub fn in_group(&self, gid: u32) -> bool {
        self.gid == gid || self.groups[..self.count as usize].contains(&gid)
    }

    // กลุ่มเสริม
    pub fn groups(&self) -> &[u32] {
        &self.groups[..self.count as usize]
    }

    // false = มากเกินที่เก็บได้
    pub fn set_groups(&mut self, new: &[u32]) -> bool {
        if new.len() > MAX_GROUPS {
            return false;
        }
        self.groups[..new.len()].copy_from_slice(new);
        self.count = new.len() as u8;
        true
    }

    pub fn is_root(&self) -> bool {
        self.uid == 0
    }
}

#[derive(Clone)]
pub struct User {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: String, // แบบภายใน: ไม่มี / นำหน้า
}

struct Group {
    name: String,
    gid: u32,
    members: Vec<String>,
}

// แก้ไฟล์บัญชีทีละคน (อ่าน → แก้ → เขียน ต้องไม่มีใครแทรก)
static EDIT: SpinLock<()> = SpinLock::new(());

fn read_text(path: &str) -> String {
    let _root = AsUser::root();
    FS.lock().read(path).map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default()
}

fn write_text(path: &str, text: &str, mode: u16) -> Result<(), FsError> {
    let _root = AsUser::root();
    let mut fs = FS.lock();
    if !fs.exists(path) {
        fs.create(path)?;
    }
    fs.chmod(path, mode)?; // ตั้งสิทธิ์ก่อนใส่เนื้อหา: ไม่มีจังหวะที่คนอื่นอ่าน shadow ได้
    fs.write(path, text.as_bytes(), false)
}

pub fn all() -> Vec<User> {
    read_text("etc/passwd")
        .lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(':').collect();
            // f[..] แบบ [a, b, ...] = แยก slice ออกเป็นตัวแปร ใช้ได้เฉพาะเมื่อมีครบ 7 ช่อง
            let [name, _, uid, gid, _, home, _] = f[..] else { return None };
            Some(User { name: String::from(name), uid: uid.parse().ok()?, gid: gid.parse().ok()?, home: String::from(home.trim_matches('/')) })
        })
        .collect()
}

fn groups() -> Vec<Group> {
    read_text("etc/group")
        .lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(':').collect();
            let [name, _, gid, members] = f[..] else { return None };
            let members = members.split(',').filter(|m| !m.is_empty()).map(String::from).collect();
            Some(Group { name: String::from(name), gid: gid.parse().ok()?, members })
        })
        .collect()
}

pub fn find(name: &str) -> Option<User> {
    all().into_iter().find(|u| u.name == name)
}

pub fn by_uid(uid: u32) -> Option<User> {
    all().into_iter().find(|u| u.uid == uid)
}

pub fn name_of(uid: u32) -> String {
    by_uid(uid).map_or_else(|| format!("{}", uid), |u| u.name)
}

pub fn group_name(gid: u32) -> String {
    groups().into_iter().find(|g| g.gid == gid).map_or_else(|| format!("{}", gid), |g| g.name)
}

pub fn find_group(name: &str) -> Option<u32> {
    groups().into_iter().find(|g| g.name == name).map(|g| g.gid)
}

// กลุ่มทั้งหมดของผู้ใช้ (กลุ่มหลักก่อน)
pub fn groups_of(user: &User) -> Vec<(String, u32)> {
    let mut out = alloc::vec![(group_name(user.gid), user.gid)];
    out.extend(groups().into_iter().filter(|g| g.gid != user.gid && g.members.contains(&user.name)).map(|g| (g.name, g.gid)));
    out
}

pub fn cred_of(user: &User) -> Cred {
    let mut cred = Cred { uid: user.uid, gid: user.gid, groups: [0; MAX_GROUPS], count: 0, root: 0 };
    for (_, gid) in groups_of(user).into_iter().skip(1).take(MAX_GROUPS) {
        cred.groups[cred.count as usize] = gid;
        cred.count += 1;
    }
    cred
}

// ใช้ sudo ได้ไหม
pub fn is_admin(user: &User) -> bool {
    user.uid == 0 || groups_of(user).iter().any(|(name, _)| name == SUDO_GROUP)
}

// บ้านของคนที่กำลังทำงานอยู่ ("" ถ้าไม่มีบัญชี)
pub fn home() -> String {
    by_uid(crate::tasks::cred().uid).map(|u| u.home).unwrap_or_default()
}

pub fn trash_dir() -> String {
    crate::fs::join(&home(), crate::fs::TRASH)
}

// ชื่อบัญชี: กติกาของ Linux (ตัวเล็ก a-z ขึ้นต้น ตามด้วย a-z 0-9 _ -)
pub fn check_name(name: &str) -> Result<(), &'static str> {
    let mut chars = name.chars();
    let first = chars.next().map_or(false, |c| c.is_ascii_lowercase() || c == '_');
    if !first || name.len() > 16 || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-') {
        return Err("use a-z, 0-9, _ or - (up to 16, starting with a letter)");
    }
    Ok(())
}

// ---------- รหัสผ่าน ----------

const ALPHABET: &[u8; 64] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

// sha512crypt ตามเอกสารของ Ulrich Drepper (สูตรที่ glibc ใช้) คืนผลเป็นข้อความ 86 ตัว
fn sha512_crypt(password: &[u8], salt: &[u8], rounds: u32) -> String {
    let hash = |parts: &[&[u8]]| -> [u8; 64] {
        let mut h = Sha512::new();
        for p in parts {
            h.update(p);
        }
        let mut out = [0u8; 64];
        out.copy_from_slice(&h.finalize());
        out
    };
    // ทำก้อน 64 ไบต์ให้ยาว n ด้วยการวนซ้ำ
    let stretch = |block: &[u8; 64], n: usize| -> Vec<u8> { block.iter().copied().cycle().take(n).collect() };

    let b = hash(&[password, salt, password]);
    let mut h = Sha512::new();
    h.update(password);
    h.update(salt);
    h.update(stretch(&b, password.len()));
    let mut n = password.len();
    while n > 0 {
        h.update(if n & 1 != 0 { &b[..] } else { password });
        n >>= 1;
    }
    let mut c = [0u8; 64];
    c.copy_from_slice(&h.finalize());

    let mut h = Sha512::new();
    for _ in 0..password.len() {
        h.update(password);
    }
    let mut dp = [0u8; 64];
    dp.copy_from_slice(&h.finalize());
    let p = stretch(&dp, password.len());

    let mut h = Sha512::new();
    for _ in 0..16 + c[0] as usize {
        h.update(salt);
    }
    let mut ds = [0u8; 64];
    ds.copy_from_slice(&h.finalize());
    let s = stretch(&ds, salt.len());

    for i in 0..rounds {
        let mut h = Sha512::new();
        h.update(if i & 1 != 0 { &p[..] } else { &c[..] });
        if i % 3 != 0 {
            h.update(&s);
        }
        if i % 7 != 0 {
            h.update(&p);
        }
        h.update(if i & 1 != 0 { &c[..] } else { &p[..] });
        c.copy_from_slice(&h.finalize());
    }

    // แปลงเป็นตัวอักษรทีละ 3 ไบต์ → 4 ตัว ลำดับไบต์สลับตามที่สูตรกำหนด: (0,21,42) (22,43,1) (44,2,23) ...
    let mut out = String::new();
    let mut put = |mut w: u32, n: usize| {
        for _ in 0..n {
            out.push(ALPHABET[(w & 63) as usize] as char);
            w >>= 6;
        }
    };
    let (mut x, mut y, mut z) = (0usize, 21usize, 42usize);
    for _ in 0..21 {
        put((c[x] as u32) << 16 | (c[y] as u32) << 8 | c[z] as u32, 4);
        (x, y, z) = (y + 1, z + 1, x + 1);
    }
    put(c[63] as u32, 2);
    out
}

fn hash_password(password: &str) -> String {
    if password.is_empty() {
        return String::new(); // ไม่มีรหัสผ่าน (Linux ก็เก็บเป็นช่องว่าง)
    }
    let mut random = [0u8; 16];
    crate::random::fill(&mut random);
    let salt: String = random.iter().map(|b| ALPHABET[(b & 63) as usize] as char).collect();
    format!("$6$rounds={}${}${}", ROUNDS, salt, sha512_crypt(password.as_bytes(), salt.as_bytes(), ROUNDS))
}

// เทียบรหัสกับช่องใน shadow ("!" หรือ "*" นำหน้า = บัญชีถูกล็อก ไม่มีรหัสไหนผ่าน)
fn matches(password: &str, stored: &str) -> bool {
    if stored.is_empty() {
        return password.is_empty();
    }
    let Some(rest) = stored.strip_prefix("$6$") else { return false };
    let (rounds, rest) = match rest.strip_prefix("rounds=").and_then(|r| r.split_once('$')) {
        Some((n, r)) => (n.parse::<u32>().unwrap_or(0).clamp(1000, 1_000_000), r),
        None => (5000, rest), // ไม่ได้บอก = ค่าปกติของสูตร
    };
    let Some((salt, wanted)) = rest.split_once('$') else { return false };
    let got = sha512_crypt(password.as_bytes(), salt.as_bytes(), rounds);
    // เทียบครบทุกตัวเสมอ ไม่หยุดที่ตัวแรกที่ผิด (เวลาที่ใช้จะได้ไม่บอกใบ้ว่าถูกไปกี่ตัว)
    got.len() == wanted.len() && got.bytes().zip(wanted.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

fn shadow_of(name: &str) -> Option<String> {
    read_text("etc/shadow").lines().filter_map(|l| l.split_once(':')).find(|(n, _)| *n == name).map(|(_, rest)| String::from(rest.split(':').next().unwrap_or("!")))
}

// รหัสผ่านถูกไหม ช้าโดยตั้งใจ (~0.1 วินาที): เรียกจากงานเบื้องหลังเท่านั้น
pub fn verify(name: &str, password: &str) -> bool {
    if password.len() > MAX_PASSWORD {
        return false;
    }
    match shadow_of(name) {
        Some(stored) => matches(password, &stored),
        None => {
            let _ = sha512_crypt(password.as_bytes(), b"nobody", ROUNDS); // ไม่มีบัญชีนี้ก็ใช้เวลาเท่ากัน
            false
        }
    }
}

pub fn has_password(name: &str) -> bool {
    shadow_of(name).map_or(true, |s| !s.is_empty())
}

// เปลี่ยนรหัสผ่าน (ผู้เรียกตรวจสิทธิ์แล้ว) ช้าเหมือน verify
pub fn set_password(name: &str, password: &str) -> Result<(), FsError> {
    let field = hash_password(password);
    set_shadow(name, &field)
}

fn set_shadow(name: &str, field: &str) -> Result<(), FsError> {
    let _edit = EDIT.lock();
    let mut text = String::new();
    for line in read_text("etc/shadow").lines().filter(|l| l.split(':').next() != Some(name)) {
        text.push_str(line);
        text.push('\n');
    }
    text.push_str(&format!("{}:{}:::::::\n", name, field));
    write_text("etc/shadow", &text, 0o600)
}

// ---------- เพิ่ม/ลบบัญชี (ต้องเป็น root) ----------

fn need_root() -> Result<(), String> {
    if crate::tasks::cred().is_root() { Ok(()) } else { Err(String::from("only root can do that (use sudo)")) }
}

fn fs_text(e: FsError) -> String {
    format!("{}", e)
}

// สร้างผู้ใช้ใหม่ (ยังไม่มีรหัสผ่าน = ล็อกไว้) พร้อมกลุ่มของตัวเองและบ้านที่คนอื่นเข้าไม่ได้
pub fn add_user(name: &str, admin: bool) -> Result<User, String> {
    need_root()?;
    check_name(name)?; // &str กลายเป็น String ให้เองผ่าน ?  (From<&str> for String)
    let user = {
        let _edit = EDIT.lock();
        let users = all();
        let mut groups_now = groups();
        if users.iter().any(|u| u.name == name) || groups_now.iter().any(|g| g.name == name) {
            return Err(format!("{} already exists", name));
        }
        let highest = users.iter().map(|u| u.uid).chain(groups_now.iter().map(|g| g.gid)).filter(|&n| n >= 1000 && n < 60000).max();
        let id = highest.map_or(1000, |n| n + 1);
        let user = User { name: String::from(name), uid: id, gid: id, home: format!("home/{}", name) };
        {
            let mut fs = FS.lock();
            if fs.exists(&user.home) {
                return Err(format!("/{} already exists", user.home));
            }
            fs.mkdir(&user.home).map_err(fs_text)?;
            fs.chmod(&user.home, 0o700).map_err(fs_text)?;
            fs.chown(&user.home, id, id).map_err(fs_text)?;
        }
        let line = format!("{}:x:{}:{}:{}:/{}:/bin/sh\n", name, id, id, name, user.home);
        write_text("etc/passwd", &(read_text("etc/passwd") + &line), 0o644).map_err(fs_text)?;
        groups_now.push(Group { name: String::from(name), gid: id, members: Vec::new() });
        if admin {
            if let Some(g) = groups_now.iter_mut().find(|g| g.name == SUDO_GROUP) {
                g.members.push(String::from(name));
            }
        }
        write_groups(&groups_now).map_err(fs_text)?;
        user
    };
    set_shadow(name, "!").map_err(fs_text)?;
    Ok(user)
}

fn write_groups(list: &[Group]) -> Result<(), FsError> {
    let text: String = list.iter().map(|g| format!("{}:x:{}:{}\n", g.name, g.gid, g.members.join(","))).collect();
    write_text("etc/group", &text, 0o644)
}

pub fn remove_user(name: &str, with_home: bool) -> Result<(), String> {
    need_root()?;
    let user = find(name).ok_or_else(|| format!("no user {}", name))?;
    if user.uid == 0 {
        return Err(String::from("root cannot be removed"));
    }
    let _edit = EDIT.lock();
    let without = |path: &str| -> String {
        read_text(path).lines().filter(|l| l.split(':').next() != Some(name)).map(|l| format!("{}\n", l)).collect()
    };
    write_text("etc/passwd", &without("etc/passwd"), 0o644).map_err(fs_text)?;
    write_text("etc/shadow", &without("etc/shadow"), 0o600).map_err(fs_text)?;
    let mut list = groups();
    list.retain(|g| g.name != name || g.gid != user.gid);
    for g in list.iter_mut() {
        g.members.retain(|m| m != name);
    }
    write_groups(&list).map_err(fs_text)?;
    if with_home && user.home.starts_with("home/") {
        FS.lock().remove_tree(&user.home).map_err(fs_text)?;
    }
    Ok(())
}

pub fn add_group(name: &str) -> Result<u32, String> {
    need_root()?;
    check_name(name)?;
    let _edit = EDIT.lock();
    let mut list = groups();
    if list.iter().any(|g| g.name == name) {
        return Err(format!("{} already exists", name));
    }
    let highest = all().iter().map(|u| u.uid).chain(list.iter().map(|g| g.gid)).filter(|&n| n >= 1000 && n < 60000).max();
    let gid = highest.map_or(1000, |n| n + 1);
    list.push(Group { name: String::from(name), gid, members: Vec::new() });
    write_groups(&list).map_err(fs_text)?;
    Ok(gid)
}

pub fn add_to_group(user: &str, group: &str) -> Result<(), String> {
    need_root()?;
    find(user).ok_or_else(|| format!("no user {}", user))?;
    let _edit = EDIT.lock();
    let mut list = groups();
    let g = list.iter_mut().find(|g| g.name == group).ok_or_else(|| format!("no group {}", group))?;
    if !g.members.iter().any(|m| m == user) {
        g.members.push(String::from(user));
    }
    write_groups(&list).map_err(fs_text)
}

// ---------- ตอนบูต ----------

// โฟลเดอร์และไฟล์ระบบที่ต้องมี (เรียกทุกครั้งที่บูต สร้างเฉพาะที่ขาด)
pub fn prepare() {
    let have = |p: &str| FS.lock().exists(p);
    for (dir, mode) in [("etc", 0o755), ("home", 0o755), ("root", 0o700), ("tmp", 0o1777)] {
        if !have(dir) {
            let mut fs = FS.lock();
            let _ = fs.mkdir(dir).and_then(|_| fs.chmod(dir, mode));
        }
    }
    if !have("etc/passwd") {
        let _ = write_text("etc/passwd", "root:x:0:0:root:/root:/bin/sh\n", 0o644);
        let _ = write_text("etc/group", "root:x:0:\nsudo:x:27:\n", 0o644);
        let _ = write_text("etc/shadow", "root:!:::::::\n", 0o600); // ล็อก root ไว้ ใช้ผ่าน sudo (แบบ Ubuntu)
    }
    load_quotas();
}

// ---------- โควตา ----------
// /etc/quota บรรทัดละ "ชื่อ:ไบต์:จำนวนไฟล์" (0 = ไม่จำกัด) fs.rs เป็นคนนับและห้าม

fn load_quotas() {
    let text = read_text("etc/quota");
    for line in text.lines() {
        let mut f = line.split(':');
        if let (Some(user), Some(Ok(bytes)), Some(Ok(files))) = (f.next().and_then(find), f.next().map(str::parse), f.next().map(str::parse)) {
            FS.lock().set_limit(user.uid, crate::fs::Usage { bytes, files });
        }
    }
}

pub fn set_quota(name: &str, bytes: u64, files: u64) -> Result<(), String> {
    if !crate::tasks::cred().is_root() {
        return Err(String::from("only root can do that (use sudo)"));
    }
    let _edit = EDIT.lock();
    let user = find(name).ok_or_else(|| format!("no user {}", name))?;
    let prefix = format!("{}:", name);
    let mut text: String = read_text("etc/quota").lines().filter(|l| !l.starts_with(&prefix)).map(|l| format!("{}\n", l)).collect();
    if bytes > 0 || files > 0 {
        text.push_str(&format!("{}:{}:{}\n", name, bytes, files));
    }
    write_text("etc/quota", &text, 0o644).map_err(fs_text)?;
    FS.lock().set_limit(user.uid, crate::fs::Usage { bytes, files });
    Ok(())
}

// ยังไม่มีบัญชีคนจริงเลยไหม (บูตครั้งแรก หรือดิสก์จากรุ่นที่ยังไม่มีผู้ใช้) = ต้องสร้างบัญชีแรก
pub fn needs_setup() -> bool {
    !all().iter().any(|u| u.uid >= 1000)
}

// บัญชีแรกของเครื่อง: เป็นผู้ดูแล และรับไฟล์เดิมทั้งหมดที่เคยอยู่ที่รากไปไว้ในบ้านตัวเอง
pub fn create_first(name: &str, password: &str) -> Result<User, String> {
    let _root = AsUser::root();
    if !needs_setup() {
        return Err(String::from("an account already exists"));
    }
    let user = add_user(name, true)?;
    set_password(name, password).map_err(fs_text)?;
    let kept = FS.lock().adopt(&user.home, user.uid, user.gid);
    if kept > 0 {
        serial_println!("users: {} old item(s) stay in / (path too long)", kept);
    }
    Ok(user)
}
