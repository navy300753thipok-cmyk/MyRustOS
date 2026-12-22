// rtc.rs — อ่านวันเวลาจากนาฬิกาของเครื่อง (RTC = Real-Time Clock ในชิป CMOS)
//
// แนวคิด OS:
// - เครื่อง PC มีนาฬิกาเล็ก ๆ ที่มีถ่านเลี้ยง เดินอยู่แม้ปิดเครื่อง
// - คุยผ่านพอร์ต 0x70 (เลือกรีจิสเตอร์) และ 0x71 (อ่านค่า)
//   รีจิสเตอร์: 0x00 วินาที, 0x02 นาที, 0x04 ชั่วโมง, 0x07 วัน, 0x08 เดือน, 0x09 ปี (2 หลัก)
// - ค่าที่อ่านมักเป็น BCD: เลข 59 เก็บเป็น 0x59 (หลักสิบอยู่ 4 บิตบน หลักหน่วยอยู่ 4 บิตล่าง) ต้องแปลงก่อนใช้
// - นาฬิกาอัปเดตตัวเองทุกวินาที ถ้าอ่านตรงจังหวะที่กำลังอัปเดตอาจได้ค่าเพี้ยน
//   จึงอ่านซ้ำสองรอบจนได้ค่าตรงกัน
// - เวลาเป็นเวลาที่ตั้งไว้ใน BIOS: QEMU ใช้ UTC ส่วนเครื่องที่ลง Windows มักตั้งเป็นเวลาท้องถิ่น

use crate::port::{inb, outb};

#[derive(Clone, Copy, PartialEq)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

const NAMES_OF_DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const NAMES_OF_MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

impl DateTime {
    // วันในสัปดาห์ 0 = อาทิตย์ คำนวณจากวันที่ (สูตรของ Sakamoto) ไม่พึ่งรีจิสเตอร์วันของ RTC ซึ่งเชื่อถือไม่ได้
    pub fn weekday(&self) -> usize {
        const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
        let mut y = self.year as i32;
        if self.month < 3 {
            y -= 1;
        }
        ((y + y / 4 - y / 100 + y / 400 + T[self.month as usize - 1] + self.day as i32) % 7) as usize
    }

    pub fn weekday_name(&self) -> &'static str {
        NAMES_OF_DAYS[self.weekday()]
    }

    pub fn month_name(&self) -> &'static str {
        NAMES_OF_MONTHS[(self.month as usize).clamp(1, 12) - 1]
    }
}

// วินาทีนับจาก 1 ม.ค. 1970 → วันเวลา (วันที่แก้ไฟล์ใน ls -l) สูตร "civil from days": เลื่อนให้ปีเริ่มเดือนมีนาคม
pub fn from_unix(seconds: u64) -> DateTime {
    let (days, rest) = ((seconds / 86400) as i64 + 719468, (seconds % 86400) as u32);
    let era = days / 146097;
    let doe = days % 146097; // วันที่เท่าไรในรอบ 400 ปี
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let m = (5 * doy + 2) / 153;
    let month = if m < 10 { m + 3 } else { m - 9 };
    DateTime {
        year: (yoe + era * 400 + (month <= 2) as i64) as u16,
        month: month as u8,
        day: (doy - (153 * m + 2) / 5 + 1) as u8,
        hour: (rest / 3600) as u8,
        minute: (rest / 60 % 60) as u8,
        second: (rest % 60) as u8,
    }
}

fn read_register(register: u8) -> u8 {
    outb(0x70, register);
    inb(0x71)
}

// บิต 7 ของรีจิสเตอร์ 0x0A = กำลังอัปเดตอยู่
fn update_in_progress() -> bool {
    read_register(0x0A) & 0x80 != 0
}

// อ่านค่าดิบทั้ง 6 ตัว (ยังเป็น BCD ได้)
fn read_raw() -> [u8; 6] {
    while update_in_progress() {
        core::hint::spin_loop();
    }
    [
        read_register(0x00),
        read_register(0x02),
        read_register(0x04),
        read_register(0x07),
        read_register(0x08),
        read_register(0x09),
    ]
}

fn from_bcd(value: u8) -> u8 {
    (value >> 4) * 10 + (value & 0x0F)
}

// อ่านหนึ่งค่า = เขียนเลขช่องแล้วอ่านผล สองคอร์ทำพร้อมกันจะได้ค่าของช่องผิด จึงต้องทีละคน
static LOCK: crate::spin::SpinLock<()> = crate::spin::SpinLock::new(());

pub fn now() -> DateTime {
    let _guard = LOCK.lock();
    // อ่านจนได้สองรอบติดกันที่ตรงกัน
    let mut raw = read_raw();
    loop {
        let again = read_raw();
        if again == raw {
            break;
        }
        raw = again;
    }
    let [mut second, mut minute, mut hour, mut day, mut month, mut year] = raw;

    // รีจิสเตอร์ 0x0B: บิต 2 = 1 แปลว่าเป็นเลขฐานสองธรรมดา (ไม่ใช่ BCD), บิต 1 = 1 แปลว่าโหมด 24 ชั่วโมง
    let status = read_register(0x0B);
    let pm = hour & 0x80 != 0; // ในโหมด 12 ชั่วโมง บิต 7 ของชั่วโมง = PM
    hour &= 0x7F;
    if status & 0x04 == 0 {
        second = from_bcd(second);
        minute = from_bcd(minute);
        hour = from_bcd(hour);
        day = from_bcd(day);
        month = from_bcd(month);
        year = from_bcd(year);
    }
    if status & 0x02 == 0 {
        // โหมด 12 ชั่วโมง: 12 AM = 0, 1-11 PM = 13-23
        hour %= 12;
        if pm {
            hour += 12;
        }
    }

    DateTime { year: 2000 + year as u16, month, day, hour, minute, second }
}
