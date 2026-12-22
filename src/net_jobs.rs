// net_jobs.rs — คำสั่งเครือข่ายที่รันเป็นงานเบื้องหลัง (ping, nslookup, wget)
//
// ทำไมต้องเป็นงานเบื้องหลัง: การรอคำตอบจากเครือข่ายใช้เวลา (อาจหลายวินาที)
// ถ้ารอในงาน desktop หน้าจอจะค้าง จึงให้แต่ละคำสั่งเป็น task ของตัวเอง (kill ได้ด้วย)
// งานคืนผลเป็นข้อความ String ซึ่ง terminal พิมพ์ให้ตอนงานจบ

use crate::fs::FS;
use crate::http;
use crate::net::{self, Ip};
use crate::tasks;
use alloc::format;
use alloc::string::String;
use core::fmt::Write;

// ping = ส่ง ICMP echo 4 ครั้ง วัดเวลาไป-กลับ
pub fn ping(host: &str) -> String {
    let ip = match net::resolve(host) {
        Ok(ip) => ip,
        Err(e) => return format!("{}: {}", host, e),
    };
    let mut out = format!("PING {} ({})\n", host, ip);
    let mut received = 0;
    for seq in 1..=4u16 {
        match net::ping(ip, seq) {
            Ok(Some(ms)) => {
                received += 1;
                if ms == 0 {
                    let _ = writeln!(out, "  reply from {}: seq={} time<10 ms", ip, seq);
                } else {
                    let _ = writeln!(out, "  reply from {}: seq={} time={} ms", ip, seq, ms);
                }
            }
            Ok(None) => {
                let _ = writeln!(out, "  seq={}: no reply (timed out)", seq);
            }
            Err(e) => return format!("{}{}", out, e),
        }
        if tasks::should_stop() {
            break;
        }
        tasks::sleep(50);
    }
    let _ = write!(out, "4 sent, {} received", received);
    if received == 0 && ip != Ip([10, 0, 2, 2]) {
        out.push_str("\n(QEMU on Windows usually cannot ping the internet; try ping 10.0.2.2)");
    }
    out
}

// nslookup = ถาม DNS ว่าชื่อนี้คือ IP อะไร
pub fn nslookup(name: &str) -> String {
    let server = net::info().map(|i| i.dns).unwrap_or(Ip::ZERO);
    match net::resolve(name) {
        Ok(ip) => format!("server {}\n  {} has address {}", server, name, ip),
        Err(e) => format!("{}: {}", name, e),
    }
}

// wget = ดาวน์โหลดหน้าเว็บ (http หรือ https) มาเก็บเป็นไฟล์
// dir = โฟลเดอร์ที่จะเก็บ ถ้าผู้ใช้ไม่ได้บอกชื่อไฟล์ (ชื่อที่บอกมาเป็น path เต็มแล้ว)
pub fn wget(address: &str, file: Option<String>, dir: &str) -> String {
    let response = match http::get(address) {
        Ok(r) => r,
        Err(e) => return format!("wget: {}", e),
    };
    // ชื่อไฟล์: ที่ผู้ใช้ให้มา หรือท่อนสุดท้ายของ path หรือ index.html
    let name = file.unwrap_or_else(|| {
        let path = response.url.split('?').next().unwrap_or("");
        let last = path.rsplit('/').next().unwrap_or("");
        let last: String = last.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_').collect();
        let base = if last.is_empty() || !last.contains('.') && path.ends_with('/') || last.contains(':') { String::from("index.html") } else { last };
        let base: String = base.chars().take(24).collect();
        crate::fs::join(dir, &base)
    });
    const LIMIT: usize = 1024 * 1024; // ดิสก์เราเล็ก เก็บไม่เกิน 1 MB
    let size = response.body.len();
    let keep = &response.body[..size.min(LIMIT)];
    if let Err(e) = FS.lock().write(&name, keep, false) {
        return format!("wget: {}: {}", name, e);
    }
    let mut out = format!("HTTP {} {}  {}\n", response.status, response.reason, response.url);
    let _ = write!(out, "  saved {} bytes to {}", keep.len(), name);
    if response.content_type().len() > 0 {
        let _ = write!(out, "  ({})", response.content_type());
    }
    if size > LIMIT || response.truncated {
        out.push_str("\n  (page was too big, only the first part was saved)");
    }
    out
}
