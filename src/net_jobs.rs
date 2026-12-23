// net_jobs.rs — คำสั่งเครือข่ายที่รันเป็นงานเบื้องหลัง (ping, nslookup, wget)
//
// ทำไมต้องเป็นงานเบื้องหลัง: การรอคำตอบจากเครือข่ายใช้เวลา (อาจหลายวินาที)
// ถ้ารอในงาน desktop หน้าจอจะค้าง จึงให้แต่ละคำสั่งเป็น task ของตัวเอง (kill ได้ด้วย)
// งานคืนผลเป็นข้อความ String ซึ่ง terminal พิมพ์ให้ตอนงานจบ

use crate::{downloads, http};
use crate::net::{self, Ip};
use crate::tasks;
use alloc::format;
use alloc::string::String;
use core::fmt::Write;

// ping = ส่ง ICMP echo 4 ครั้ง วัดเวลาไป-กลับ
pub fn ping(host: &str) -> String {
    // ping -6 ชื่อ / ping -4 ชื่อ = บังคับแบบ
    let (kind, host) = match host.split_once(' ') {
        Some((k @ ("-4" | "-6"), rest)) => (Some(k == "-6"), rest.trim()),
        _ => (None, host),
    };
    let found = match kind {
        Some(six) if Ip::parse(host).is_none() => net::ask_dns(host, !six, six).map(|all| all[0]),
        _ => net::resolve(host),
    };
    let ip = match found {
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
    if received == 0 && ip != Ip::V4([10, 0, 2, 2]) {
        out.push_str("\n(QEMU on Windows usually cannot ping the internet; try ping 10.0.2.2)");
    }
    out
}

// nslookup = ถาม DNS ว่าชื่อนี้คือ IP อะไร
pub fn nslookup(name: &str) -> String {
    let server = net::info().map(|i| i.dns).unwrap_or(Ip::ZERO);
    if let Err(e) = net::require_ready() {
        return format!("{}: {}", name, e);
    }
    match net::ask_dns(&name.to_ascii_lowercase(), true, true) {
        Ok(all) => {
            let mut out = format!("server {}", server);
            for ip in all {
                let _ = write!(out, "\n  {} has {} {}", name, if ip.is_v6() { "IPv6 address" } else { "address" }, ip);
            }
            out
        }
        Err(e) => format!("{}: {}", name, e),
    }
}

// wget = ดาวน์โหลดหน้าเว็บ (http หรือ https) มาเก็บเป็นไฟล์
// dir = โฟลเดอร์ที่จะเก็บ ถ้าผู้ใช้ไม่ได้บอกชื่อไฟล์ (ชื่อที่บอกมาเป็น path เต็มแล้ว)
pub fn wget(address: &str, file: Option<String>, dir: &str) -> String {
    let place = |r: &http::Response| file.clone().unwrap_or_else(|| crate::fs::join(dir, &downloads::name_of(r)));
    match downloads::fetch(address, "", &place, &mut |_, _, _| {}) {
        Ok(done) => {
            let r = &done.response;
            let mut out = format!("HTTP {} {}  {}\n  saved {} bytes to {}", r.status, r.reason, r.url, done.size, done.path);
            if !r.content_type().is_empty() {
                let _ = write!(out, "  ({})", r.content_type());
            }
            out
        }
        Err(e) => format!("wget: {}", e),
    }
}
