// netsettings.rs — หน้า Network ของแอป Settings (settings.rs): ดูสถานะเน็ต, ต่อ/ตัด, ขอ IP ใหม่, ทดสอบการเชื่อมต่อ, เลือก DNS, กราฟความเร็ว
//
// แนวคิด (ให้ลื่น): แอปนี้แค่ "อ่านค่า" จาก net.rs วินาทีละครั้งแล้ววาด ไม่ทำงานเน็ตเองบน desktop
// ปุ่ม Test connection ส่งงานไปทำใน task เบื้องหลัง ("nettest") แล้วมารับผลด้วย tasks::collect
// เพราะ DNS + ping + HTTPS อาจใช้เวลาหลายวินาที ถ้าทำตรงนี้ทั้งจอจะค้าง

use crate::gfx::{text_width, Canvas, Rect, Rgb};
use crate::theme::Tone;
use crate::net::{self, Ip, Status};
use crate::tasks::{self, Outcome};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;

pub const PIXEL_WIDTH: i32 = 480;
pub const PIXEL_HEIGHT: i32 = 420;

const SAMPLES: usize = 60;
const GRAPH: Rect = Rect::new(12, 230, 456, 64);

const BACKGROUND: Tone = crate::theme::PAGE;
const PANEL: Tone = crate::theme::FIELD;
const GRID: Tone = crate::theme::LINE;
const TEXT: Tone = crate::theme::TEXT;
const DIM: Tone = crate::theme::DIM;
const HEADER: Tone = Tone(Rgb(110, 176, 255), Rgb(10, 90, 200));
const GREEN: Tone = crate::theme::GOOD;
const ORANGE: Tone = Tone(Rgb(255, 166, 77), Rgb(180, 90, 0));
const RED: Tone = crate::theme::BAD;
const BUTTON: Tone = crate::theme::BUTTON;
const BUTTON_ON: Rgb = crate::theme::ACCENT;

// ปุ่มทั้งหมด (ตำแหน่งนับจากมุมแอป) ใช้ทั้งวาดและตรวจคลิก ต้องตรงกัน
#[derive(Clone, Copy, PartialEq)]
enum Button {
    Toggle,
    Renew,
    Test,
    DnsAuto,
    Dns1,
    Dns8,
}

const BUTTONS: [(Button, Rect); 6] = [
    (Button::Toggle, Rect::new(12, 314, 140, 28)),
    (Button::Renew, Rect::new(164, 314, 140, 28)),
    (Button::Test, Rect::new(316, 314, 152, 28)),
    (Button::DnsAuto, Rect::new(100, 354, 80, 24)),
    (Button::Dns1, Rect::new(188, 354, 90, 24)),
    (Button::Dns8, Rect::new(286, 354, 90, 24)),
];

const CLOUDFLARE: Ip = Ip::V4([1, 1, 1, 1]);
const GOOGLE: Ip = Ip::V4([8, 8, 8, 8]);

pub struct NetSettings {
    status: Status,
    info: Option<net::Info>,
    // ความเร็ว (ไบต์ต่อวินาที) ย้อนหลัง: (รับ, ส่ง)
    history: VecDeque<(u64, u64)>,
    last_bytes: Option<(u64, u64)>,
    last_sample: Option<u64>,
    test_task: Option<u32>,      // งานทดสอบที่กำลังทำ (pid)
    test_result: Option<String>, // ผลล่าสุด
    pressed: Option<(Button, u64)>, // ปุ่มที่เพิ่งกด (ให้สว่างแป๊บหนึ่ง)
}

impl NetSettings {
    pub fn new() -> NetSettings {
        let mut s = NetSettings {
            status: net::status(),
            info: None,
            history: VecDeque::with_capacity(SAMPLES),
            last_bytes: None,
            last_sample: None,
            test_task: None,
            test_result: None,
            pressed: None,
        };
        s.sample();
        s
    }

    fn sample(&mut self) {
        self.status = net::status();
        self.info = net::info();
        if let Some(i) = &self.info {
            let bytes = (i.rx_bytes, i.tx_bytes);
            if let Some((rx, tx)) = self.last_bytes {
                if self.history.len() == SAMPLES {
                    self.history.pop_front();
                }
                self.history.push_back((bytes.0.saturating_sub(rx), bytes.1.saturating_sub(tx)));
            }
            self.last_bytes = Some(bytes);
        }
    }

    // เรียกทุกรอบ main loop: คืน true เมื่อต้องวาดใหม่
    pub fn update(&mut self, now: u64) -> bool {
        let mut changed = false;
        // ผลการทดสอบมาแล้วหรือยัง
        if let Some(pid) = self.test_task {
            match tasks::collect(pid) {
                Outcome::Running => {}
                Outcome::Ended { result, note, .. } => {
                    self.test_task = None;
                    self.test_result = Some(result.unwrap_or_else(|| String::from(note.as_str())));
                    changed = true;
                }
                Outcome::NotFound => {
                    self.test_task = None;
                    changed = true;
                }
            }
        }
        if let Some((_, at)) = self.pressed {
            if now - at > 15 {
                self.pressed = None;
                changed = true;
            }
        }
        // สถานะเปลี่ยน = วาดทันที ไม่ต้องรอครบวินาที
        if net::status() != self.status {
            self.sample();
            changed = true;
        }
        match self.last_sample {
            Some(last) if now - last < crate::pic::TIMER_HZ => changed,
            _ => {
                self.last_sample = Some(now);
                self.sample();
                true
            }
        }
    }

    pub fn click(&mut self, x: i32, y: i32, now: u64) {
        let Some(&(button, _)) = BUTTONS.iter().find(|(_, r)| r.contains(x, y)) else { return };
        self.pressed = Some((button, now));
        match button {
            Button::Toggle => net::set_enabled(!net::enabled()),
            Button::Renew => net::renew(),
            Button::Test => self.start_test(),
            Button::DnsAuto => net::set_dns(None),
            Button::Dns1 => net::set_dns(Some(CLOUDFLARE)),
            Button::Dns8 => net::set_dns(Some(GOOGLE)),
        }
        self.sample();
    }

    pub fn key(&mut self, c: char) {
        match c {
            't' | 'T' => self.start_test(),
            'r' | 'R' => net::renew(),
            _ => {}
        }
    }

    fn start_test(&mut self) {
        if self.test_task.is_some() {
            return; // กำลังทดสอบอยู่
        }
        self.test_result = None;
        self.test_task = tasks::spawn("nettest", true, test_connection);
        if self.test_task.is_none() {
            self.test_result = Some(String::from("cannot start the test (too many tasks)"));
        }
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        c.fill_rect(Rect::new(x, y, PIXEL_WIDTH, PIXEL_HEIGHT), BACKGROUND.now());

        // ---------- สถานะ ----------
        let (color, word) = status_look(self.status);
        c.fill_circle(x + 22, y + 22, 7, color);
        c.draw_text_scaled(x + 38, y + 8, word, TEXT.now(), 2);

        let row = |c: &mut Canvas, n: i32, label: &str, value: &str| {
            c.draw_text(x + 12, y + 50 + n * 20, label, DIM.now());
            c.draw_text(x + 130, y + 50 + n * 20, value, TEXT.now());
        };
        match &self.info {
            None => {
                row(c, 0, "Card", "none found");
                c.draw_text(x + 12, y + 80, "Supported: Realtek RTL8139, RTL8111/8168, Intel e1000", DIM.now());
                c.draw_text(x + 12, y + 100, "(Wi-Fi is not supported - use a network cable)", DIM.now());
            }
            Some(i) => {
                row(c, 0, "Card", &format!("{} ({})", i.card, if i.link { "cable connected" } else { "cable unplugged" }));
                row(c, 1, "MAC address", &format!("{}", i.mac));
                let ready = self.status == Status::Ready;
                let or_dash = |ip: Ip| if ready { format!("{}", ip) } else { String::from("-") };
                row(c, 2, "IP address", &or_dash(i.ip));
                let six = i.v6.first().filter(|_| ready).map_or(String::from("-"), |ip| format!("{}{}", ip, if i.gateway6.is_none() { "  (this network only)" } else { "" }));
                row(c, 3, "IPv6 address", &six);
                row(c, 4, "Gateway", &or_dash(i.gateway));
                let dns_source = if i.custom_dns { "  (custom)" } else { "  (from DHCP)" };
                let dns = if ready || i.custom_dns { format!("{}{}", i.dns, dns_source) } else { String::from("-") };
                row(c, 5, "DNS server", &dns);
                row(c, 6, "Received", &format!("{} ({} packets)", size(i.rx_bytes), i.rx_packets));
                row(c, 7, "Sent", &format!("{} ({} packets)", size(i.tx_bytes), i.tx_packets));
            }
        }

        // ---------- กราฟความเร็ว ----------
        let (rx_now, tx_now) = self.history.back().copied().unwrap_or((0, 0));
        c.draw_text(x + 12, y + GRAPH.y - 20, "Speed", HEADER.now());
        let label = format!("in {}/s   out {}/s", size(rx_now), size(tx_now));
        c.draw_text(x + PIXEL_WIDTH - 12 - text_width(&label), y + GRAPH.y - 20, &label, TEXT.now());
        let g = Rect::new(x + GRAPH.x, y + GRAPH.y, GRAPH.w, GRAPH.h);
        c.fill_rect(g, PANEL.now());
        for quarter in 1..4 {
            c.fill_rect(Rect::new(g.x, g.y + g.h * quarter / 4, g.w, 1), GRID.now());
        }
        // สเกลแกนตั้งตามค่าสูงสุดในกราฟ (อย่างน้อย 1 KB/s)
        let peak = self.history.iter().map(|&(r, t)| r.max(t)).max().unwrap_or(0).max(1024);
        let bar_w = g.w / SAMPLES as i32;
        let start = g.right() - bar_w * self.history.len() as i32;
        for (n, &(rx, tx)) in self.history.iter().enumerate() {
            let bx = start + n as i32 * bar_w;
            let h_rx = ((g.h - 2) as u64 * rx / peak) as i32;
            let h_tx = ((g.h - 2) as u64 * tx / peak) as i32;
            let half = (bar_w - 1) / 2;
            if h_rx > 0 {
                c.fill_rect(Rect::new(bx, g.bottom() - 1 - h_rx, half.max(1), h_rx), GREEN.now());
            }
            if h_tx > 0 {
                c.fill_rect(Rect::new(bx + half, g.bottom() - 1 - h_tx, half.max(1), h_tx), ORANGE.now());
            }
        }
        c.stroke_rect(g, GRID.now());
        c.draw_text(x + 12, y + GRAPH.bottom() + 2, "green = in, orange = out", DIM.now());
        c.draw_text(x + PIXEL_WIDTH - 12 - text_width(&size(peak)), y + GRAPH.y + 2, &size(peak), DIM.now());

        // ---------- ปุ่ม ----------
        let custom = self.info.as_ref().filter(|i| i.custom_dns).map(|i| i.dns);
        c.draw_text(x + 12, y + 358, "DNS server", DIM.now());
        for &(button, r) in BUTTONS.iter() {
            let label = match button {
                Button::Toggle if net::enabled() => "Disconnect",
                Button::Toggle => "Connect",
                Button::Renew => "Renew IP",
                Button::Test if self.test_task.is_some() => "Testing...",
                Button::Test => "Test connection",
                Button::DnsAuto => "Auto",
                Button::Dns1 => "1.1.1.1",
                Button::Dns8 => "8.8.8.8",
            };
            let selected = match button {
                Button::DnsAuto => custom.is_none(),
                Button::Dns1 => custom == Some(CLOUDFLARE),
                Button::Dns8 => custom == Some(GOOGLE),
                _ => false,
            };
            let lit = selected || self.pressed.map(|(b, _)| b) == Some(button);
            let r = Rect::new(x + r.x, y + r.y, r.w, r.h);
            c.blend_round(r, 6, if lit { BUTTON_ON } else { BUTTON.now() }, 255);
            c.draw_text(r.x + (r.w - text_width(label)) / 2, r.y + (r.h - 16) / 2, label, if lit { crate::theme::WHITE } else { TEXT.now() });
        }

        // ---------- ผลทดสอบ ----------
        let result = match (&self.test_result, self.test_task) {
            (_, Some(_)) => String::from("testing: gateway, DNS, then an HTTPS page..."),
            (Some(r), None) => r.clone(),
            (None, None) => String::from("Press \"Test connection\" (or T) to check the internet"),
        };
        let color = if result.starts_with("OK") { GREEN.now() } else if result.starts_with("FAIL") { RED.now() } else { DIM.now() };
        let shown: String = result.chars().take(58).collect();
        c.draw_text(x + 12, y + 392, &shown, color);
    }
}

fn status_look(s: Status) -> (Rgb, &'static str) {
    match s {
        Status::Ready => (GREEN.now(), "Connected"),
        Status::NoAddress | Status::Starting => (ORANGE.now(), "Connecting..."),
        Status::Disabled => (DIM.now(), "Disconnected"),
        Status::NoCable => (RED.now(), "Cable unplugged"),
        Status::NoCard => (RED.now(), "No network card"),
    }
}

// ขนาดไบต์เป็นข้อความอ่านง่าย
pub fn size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{}.{} KB", bytes / 1024, bytes % 1024 * 10 / 1024)
    } else {
        format!("{}.{} MB", bytes / (1024 * 1024), bytes % (1024 * 1024) * 10 / (1024 * 1024))
    }
}

// งานเบื้องหลัง: ทดสอบทีละชั้น บอกได้ว่าพังตรงไหน (สาย/เราเตอร์ → DNS → อินเทอร์เน็ต + HTTPS)
fn test_connection() -> String {
    if let Err(e) = net::require_ready() {
        return format!("FAIL: {}", e);
    }
    let gateway = net::info().map(|i| i.gateway).unwrap_or(Ip::ZERO);
    let gateway_ms = match net::ping(gateway, 1) {
        Ok(Some(ms)) => format!("{} ms", ms),
        _ => String::from("no reply"), // เราเตอร์บางตัวไม่ตอบ ping ไม่ถือว่าพัง
    };
    let ip = match net::resolve("example.com") {
        Ok(ip) => ip,
        Err(e) => return format!("FAIL: DNS does not work ({})", e),
    };
    let start = crate::pic::ticks();
    match crate::http::get("https://example.com/") {
        Ok(r) => format!(
            "OK - router {}, DNS {}, HTTPS {} in {} ms",
            gateway_ms,
            ip,
            r.status,
            (crate::pic::ticks() - start) * 10
        ),
        Err(e) => format!("FAIL: internet/HTTPS ({})", e),
    }
}
