// letters.rs — ข้อมูลของฟอนต์เรียบฝั่งเคอร์เนล (ตัววาดอยู่ใน smooth.rs) + ผู้ใช้แต่ละคนเลือกฟอนต์แบบไหน
// แอปใน user/ ไม่มีสำเนาของตัวเอง: ขอข้อมูลนี้ด้วย system call 49 ไฟล์แอปจึงเล็ก

static DATA: &[u8] = include_bytes!("font_smooth.bin");
const FILE: &str = "font.cfg";

pub fn data() -> &'static [u8] {
    DATA
}

// แต่ละคนเลือกของตัวเอง
pub fn load() {
    let path = crate::fs::join(&crate::users::home(), FILE);
    let pixel = matches!(crate::fs::FS.lock().read(&path), Ok(data) if data.starts_with(b"pixel"));
    crate::smooth::set(!pixel);
}

pub fn choose(smooth: bool) {
    crate::smooth::set(smooth);
    let path = crate::fs::join(&crate::users::home(), FILE);
    let _ = crate::fs::FS.lock().write(&path, if smooth { b"smooth\n" } else { b"pixel\n" }, false);
}
