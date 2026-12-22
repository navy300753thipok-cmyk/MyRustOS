// theme_choice.rs — ผู้ใช้แต่ละคนเลือกธีมมืดหรือสว่าง (เก็บใน theme.cfg ของตัวเอง)
// แยกจาก theme.rs เพราะไฟล์นั้นแอปใน user/ ใช้ด้วย: แอปถามธีมจากเคอร์เนลด้วย system call 50

const FILE: &str = "theme.cfg";

pub fn load() {
    let path = crate::fs::join(&crate::users::home(), FILE);
    let light = matches!(crate::fs::FS.lock().read(&path), Ok(data) if data.starts_with(b"light"));
    crate::theme::set(light);
}

pub fn choose(light: bool) {
    crate::theme::set(light);
    let path = crate::fs::join(&crate::users::home(), FILE);
    let _ = crate::fs::FS.lock().write(&path, if light { b"light\n" } else { b"dark\n" }, false);
}
