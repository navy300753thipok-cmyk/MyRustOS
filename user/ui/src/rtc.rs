// rtc.rs — วันเวลาสำหรับแอป: เคอร์เนลให้เป็น "วินาทีตั้งแต่ 1 ม.ค. 1970" เราแปลงเป็นวัน เดือน ปีเอง

#[derive(Clone, Copy, PartialEq)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

impl DateTime {
    // 0 = อาทิตย์ (สูตรของ Sakamoto แบบเดียวกับ src/rtc.rs)
    pub fn weekday(&self) -> usize {
        const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
        let y = self.year as i32 - (self.month < 3) as i32;
        ((y + y / 4 - y / 100 + y / 400 + T[self.month as usize - 1] + self.day as i32) % 7) as usize
    }

    pub fn weekday_name(&self) -> &'static str {
        DAYS[self.weekday()]
    }

    pub fn month_name(&self) -> &'static str {
        MONTHS[self.month as usize - 1]
    }
}

pub fn now() -> DateTime {
    let seconds = rt::syscall(14, 0, 0, 0, 0).max(0) as u64;
    let (days, rest) = ((seconds / 86400) as i64, seconds % 86400);
    // จำนวนวัน → วันที่ (วิธีของ Howard Hinnant: นับปีเริ่มเดือนมีนาคม วันที่ 29 ก.พ. จึงอยู่ท้ายปีพอดี)
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + (month <= 2) as i64;
    DateTime {
        year: year as u16,
        month: month as u8,
        day: (doy - (153 * mp + 2) / 5 + 1) as u8,
        hour: (rest / 3600) as u8,
        minute: (rest / 60 % 60) as u8,
        second: (rest % 60) as u8,
    }
}
