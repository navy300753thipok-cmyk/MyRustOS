// calendar.rs — คำนวณปฏิทิน (คำสั่ง cal ใน Terminal และแอป Calendar ใน user/calendar ใช้ไฟล์นี้ร่วมกัน)
//
// คำนวณเองทั้งหมด: วันแรกของเดือนตรงกับวันอะไร (สูตรของ Sakamoto ใน rtc.rs)
// และเดือนนี้มีกี่วัน (กุมภาพันธ์ 29 วันในปีอธิกสุรทิน)

use crate::rtc::DateTime;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];

// ปีอธิกสุรทิน: หาร 4 ลงตัว ยกเว้นหาร 100 ลงตัว แต่ถ้าหาร 400 ลงตัวก็นับ
pub fn is_leap(year: u16) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub fn first_weekday(year: u16, month: u8) -> usize {
    DateTime { year, month, day: 1, hour: 0, minute: 0, second: 0 }.weekday()
}

// ข้อความปฏิทินแบบคำสั่ง cal ของ Unix (บรรทัดละสัปดาห์)
pub fn month_text(year: u16, month: u8) -> Vec<String> {
    let mut lines = Vec::new();
    let title = format!("{} {}", MONTHS[month as usize - 1], year);
    lines.push(format!("{:^20}", title)); // {:^20} = จัดกึ่งกลางในความกว้าง 20
    lines.push(String::from("Su Mo Tu We Th Fr Sa"));
    let mut line = String::new();
    let first = first_weekday(year, month);
    for _ in 0..first {
        line.push_str("   ");
    }
    for day in 1..=days_in_month(year, month) {
        line.push_str(&format!("{:2} ", day));
        if (first + day as usize) % 7 == 0 {
            lines.push(String::from(line.trim_end()));
            line.clear();
        }
    }
    if !line.is_empty() {
        lines.push(String::from(line.trim_end()));
    }
    lines
}
