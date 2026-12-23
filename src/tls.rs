// tls.rs — ท่อเข้ารหัส TLS (ตัว "S" ใน HTTPS) ด้วยไลบรารี rustls
//
// แนวคิด:
// - HTTPS = HTTP ธรรมดาที่วิ่งผ่านท่อ TLS ซึ่งวิ่งอยู่บน TCP อีกที
//   [TCP] ← ไบต์เข้ารหัส → [TLS] ← ข้อความ HTTP อ่านออก → [browser]
// - ตอนเริ่ม (handshake) ทั้งสองฝั่งคุยกันหลายรอบ:
//   1. เราบอกว่ารองรับวิธีเข้ารหัสแบบไหน + ส่งครึ่งหนึ่งของกุญแจ (X25519 / ECDHE)
//   2. เว็บตอบวิธีที่เลือก + ครึ่งกุญแจของมัน + "ใบรับรอง" (certificate) ที่บอกว่าเป็นเว็บนี้จริง
//   3. เราตรวจใบรับรอง: ลายเซ็นต้องย้อนไปถึงผู้ออกใบรับรองที่เชื่อถือได้ (root CA จาก Mozilla ใน webpki-roots)
//      ชื่อในใบต้องตรงกับชื่อเว็บ และยังไม่หมดอายุ (จึงต้องรู้วันเวลาปัจจุบันจากนาฬิกา RTC)
//   4. สองฝั่งได้กุญแจลับร่วมกัน คนที่ดักฟังกลางทางถอดไม่ได้ แล้วจึงเริ่มส่ง HTTP ที่เข้ารหัสแล้ว
// - rustls ทำส่วนคณิตศาสตร์ทั้งหมด เราแค่เป็น "คนส่งของ": ส่งไบต์ที่ rustls ให้ออกไปทาง TCP
//   และป้อนไบต์ที่ได้จาก TCP กลับเข้าไป (API แบบ "unbuffered" ของ rustls ใช้ได้โดยไม่มี std)

use crate::net::TcpStream;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use rustls::client::UnbufferedClientConnection;
use rustls::pki_types::{ServerName, UnixTime};
use rustls::unbuffered::{ConnectionState, EncodeError, EncryptError, UnbufferedStatus};
use rustls::ClientConfig;

// rustls ถามเวลาปัจจุบันผ่าน trait นี้ (ใช้ตรวจวันหมดอายุใบรับรอง)
#[derive(Debug)]
struct RtcClock;

impl rustls::time_provider::TimeProvider for RtcClock {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(core::time::Duration::from_secs(unix_time())))
    }
}

// วินาทีนับจาก 1 ม.ค. 1970 (เวลาแบบ Unix) จากนาฬิกา RTC ของเครื่อง (QEMU ตั้งเป็นเวลา UTC)
pub fn unix_time() -> u64 {
    let t = crate::rtc::now();
    // นับวันจาก 1970 ด้วยสูตร "days from civil" (เลื่อนให้ปีเริ่มเดือนมีนาคม กุมภาพันธ์ที่มี 29 วันจะอยู่ท้ายปี)
    let (y, m) = if t.month <= 2 { (t.year as i64 - 1, t.month as i64 + 9) } else { (t.year as i64, t.month as i64 - 3) };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let day_of_year = (153 * m + 2) / 5 + t.day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146097 + day_of_era - 719468;
    (days * 86400 + t.hour as i64 * 3600 + t.minute as i64 * 60 + t.second as i64).max(0) as u64
}

// เวลาปัจจุบันแบบเร็ว: อ่านนาฬิกา RTC จริงแค่นาทีละครั้ง ระหว่างนั้นบวกเวลาจากตัวนับ timer เอา
// (อ่าน RTC = เคาะ I/O port หลายสิบครั้ง + รอชิปอัปเดตเสร็จ ช้ามาก โดยเฉพาะใน VM
//  เว็บเบราว์เซอร์ถาม time() เป็นแสนครั้งต่อหน้า ถ้าอ่าน RTC ทุกครั้ง CPU หมดไปกับตรงนี้)
static BASE_TIME: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static BASE_TICKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn unix_now() -> u64 {
    use core::sync::atomic::Ordering::Relaxed;
    let ticks = crate::pic::ticks();
    let base = BASE_TIME.load(Relaxed);
    let since = ticks.saturating_sub(BASE_TICKS.load(Relaxed));
    if base == 0 || since >= 60 * crate::pic::TIMER_HZ {
        let now = unix_time();
        BASE_TICKS.store(ticks, Relaxed);
        BASE_TIME.store(now, Relaxed);
        return now;
    }
    base + since / crate::pic::TIMER_HZ
}

// ตั้งค่า TLS ครั้งเดียวแล้วใช้ซ้ำ (การโหลดรายชื่อ root CA ~150 ใบใช้เวลา)
static CONFIG: crate::spin::SpinLock<Option<Arc<ClientConfig>>> = crate::spin::SpinLock::new(None);

fn config() -> Result<Arc<ClientConfig>, String> {
    let mut guard = CONFIG.lock();
    if let Some(config) = guard.as_ref() {
        return Ok(config.clone()); // Arc::clone = เพิ่มตัวนับคนใช้ ไม่ได้ก๊อปข้อมูลจริง
    }
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = ClientConfig::builder_with_details(Arc::new(rustls_rustcrypto::provider()), Arc::new(RtcClock))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS setup failed: {}", e))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let config = Arc::new(config);
    *guard = Some(config.clone());
    Ok(config)
}

pub struct TlsStream {
    tcp: TcpStream,
    conn: UnbufferedClientConnection,
    incoming: Vec<u8>,  // ไบต์เข้ารหัสที่ได้จาก TCP แล้วแต่ rustls ยังใช้ไม่หมด
    outgoing: Vec<u8>,  // ที่ให้ rustls เขียนไบต์เข้ารหัสที่จะส่ง
    plaintext: Vec<u8>, // ข้อมูลที่ถอดรหัสแล้ว รอส่งให้คนอ่าน
    peer_closed: bool,
}

// สิ่งที่อยากให้รอบ pump ทำ
enum Goal<'a> {
    Handshake,
    Send(&'a [u8]),
    Receive,
}

impl TlsStream {
    // ทำ handshake บน TCP ที่ต่อแล้ว host = ชื่อเว็บ (ใช้เทียบกับชื่อในใบรับรอง)
    pub fn connect(tcp: TcpStream, host: &str) -> Result<TlsStream, String> {
        let name = ServerName::try_from(String::from(host.trim_matches(['[', ']']))).map_err(|_| format!("bad host name for TLS: {}", host))?;
        let conn = UnbufferedClientConnection::new(config()?, name).map_err(|e| format!("TLS: {}", e))?;
        let mut stream = TlsStream {
            tcp,
            conn,
            incoming: Vec::new(),
            outgoing: alloc::vec![0; 16 * 1024 + 512],
            plaintext: Vec::new(),
            peer_closed: false,
        };
        stream.pump(Goal::Handshake)?;
        Ok(stream)
    }

    pub fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        // TLS ส่งเป็น "record" ละไม่เกิน 16 KiB
        for chunk in data.chunks(16 * 1024) {
            self.pump(Goal::Send(chunk))?;
        }
        Ok(())
    }

    // อ่านข้อมูลที่ถอดรหัสแล้วต่อท้าย out คืนจำนวนไบต์ (0 = เว็บปิดการเชื่อมต่อแล้ว)
    pub fn read(&mut self, out: &mut Vec<u8>) -> Result<usize, String> {
        if self.plaintext.is_empty() && !self.peer_closed {
            self.pump(Goal::Receive)?;
        }
        let n = self.plaintext.len();
        out.append(&mut self.plaintext); // append = ย้ายข้อมูลทั้งหมดจาก Vec หนึ่งไปต่อท้ายอีกตัว
        Ok(n)
    }

    // หัวใจของการใช้ rustls แบบ unbuffered: ถาม rustls ว่า "ตอนนี้ต้องทำอะไร" แล้วทำตาม วนจนบรรลุ goal
    fn pump(&mut self, goal: Goal) -> Result<(), String> {
        let mut to_send: &[u8] = match goal {
            Goal::Send(data) => data,
            _ => &[],
        };
        let mut used = 0; // ไบต์ใน outgoing ที่เขียนแล้วแต่ยังไม่ได้ส่ง
        loop {
            // แยกยืม field ทีละตัว (Rust ยอมให้ยืม field ต่างกันพร้อมกันได้)
            let TlsStream { tcp, conn, incoming, outgoing, plaintext, peer_closed } = self;
            let UnbufferedStatus { mut discard, state } = conn.process_tls_records(incoming);
            let state = state.map_err(|e| tls_error(e))?;
            let mut need_more = false;
            let mut done = false;
            match state {
                // ข้อมูลจากเว็บมาถึงแล้ว (ถอดรหัสแล้ว)
                ConnectionState::ReadTraffic(mut traffic) => {
                    while let Some(record) = traffic.next_record() {
                        let record = record.map_err(|e| tls_error(e))?;
                        discard += record.discard;
                        plaintext.extend_from_slice(record.payload);
                    }
                }
                // rustls มีข้อความ handshake ให้เราเขียนลงบัฟเฟอร์
                ConnectionState::EncodeTlsData(mut encode) => loop {
                    match encode.encode(&mut outgoing[used..]) {
                        Ok(n) => {
                            used += n;
                            break;
                        }
                        Err(EncodeError::InsufficientSize(size)) => outgoing.resize(used + size.required_size, 0),
                        Err(e) => return Err(format!("TLS: {}", e)),
                    }
                },
                // ส่งที่เขียนไว้ออกทาง TCP
                ConnectionState::TransmitTlsData(transmit) => {
                    tcp.write_all(&outgoing[..used]).map_err(String::from)?;
                    used = 0;
                    transmit.done();
                }
                // handshake ยังไม่จบ ต้องรอข้อมูลจากเว็บเพิ่ม
                ConnectionState::BlockedHandshake => need_more = true,
                // handshake เสร็จแล้ว: ส่ง/รับข้อมูลจริงได้
                ConnectionState::WriteTraffic(mut write) => {
                    if !to_send.is_empty() {
                        let n = loop {
                            match write.encrypt(to_send, &mut outgoing[..]) {
                                Ok(n) => break n,
                                Err(EncryptError::InsufficientSize(size)) => outgoing.resize(size.required_size, 0),
                                Err(e) => return Err(format!("TLS: {}", e)),
                            }
                        };
                        tcp.write_all(&outgoing[..n]).map_err(String::from)?;
                        to_send = &[];
                    } else {
                        match goal {
                            Goal::Handshake | Goal::Send(_) => done = true,
                            Goal::Receive if !plaintext.is_empty() || *peer_closed => done = true,
                            Goal::Receive => need_more = true,
                        }
                    }
                }
                // เว็บส่ง "close_notify" = ส่งครบแล้ว ปิดอย่างเรียบร้อย
                ConnectionState::PeerClosed | ConnectionState::Closed => {
                    *peer_closed = true;
                    done = true;
                }
                _ => return Err(String::from("TLS: unexpected state")),
            }
            // ทิ้งไบต์ที่ rustls ใช้แล้วจากหัวบัฟเฟอร์ (ต้องทำก่อนเรียก process_tls_records รอบหน้า)
            self.incoming.drain(..discard);
            if done {
                return Ok(());
            }
            if need_more {
                let n = self.tcp.read(&mut self.incoming, 2000).map_err(String::from)?;
                if n == 0 {
                    // TCP ปิดโดยไม่ส่ง close_notify (เว็บเก่าบางที่ทำแบบนี้) ถือว่าจบ
                    self.peer_closed = true;
                    if matches!(goal, Goal::Handshake) {
                        return Err(String::from("the server closed the connection during the TLS handshake"));
                    }
                    return Ok(());
                }
            }
        }
    }
}

// แปลง error ของ rustls เป็นข้อความที่คนอ่านเข้าใจ
fn tls_error(e: rustls::Error) -> String {
    use rustls::{CertificateError, Error};
    match e {
        Error::InvalidCertificate(CertificateError::Expired) | Error::InvalidCertificate(CertificateError::ExpiredContext { .. }) => {
            String::from("the site's certificate has expired (or the clock is wrong)")
        }
        Error::InvalidCertificate(CertificateError::NotValidForName)
        | Error::InvalidCertificate(CertificateError::NotValidForNameContext { .. }) => {
            String::from("the certificate belongs to a different site name")
        }
        Error::InvalidCertificate(CertificateError::UnknownIssuer) => {
            String::from("the certificate is not signed by a trusted authority")
        }
        other => format!("TLS: {}", other),
    }
}
