// http.rs — ตัวดึงหน้าเว็บด้วย HTTP/1.1 (และ HTTPS ผ่าน tls.rs)
//
// แนวคิด:
// - HTTP เป็นข้อความธรรมดาที่ส่งบนท่อ TCP: เราส่ง "คำขอ" แล้วเว็บตอบ "คำตอบ"
//     คำขอ:   GET /path HTTP/1.1          คำตอบ:  HTTP/1.1 200 OK
//             Host: example.com                   Content-Type: text/html
//             (บรรทัดว่าง = จบหัว)                  (บรรทัดว่าง)
//                                                 <html>...ตัวหน้าเว็บ...
// - URL = scheme://host:port/path?query เช่น https://en.wikipedia.org/wiki/Rust
//   http ใช้พอร์ต 80, https ใช้พอร์ต 443
// - redirect (301/302/...) = เว็บบอกว่า "ย้ายไปอยู่ที่นี่แล้ว" พร้อมหัว Location ให้ไปขอใหม่
// - "chunked" = เว็บไม่บอกความยาวล่วงหน้า แต่ส่งเป็นท่อน ๆ แต่ละท่อนบอกความยาว (เลขฐาน 16) นำหน้า
// - keep-alive: เปิดการเชื่อมต่อใหม่แพง (TCP 1 รอบ + TLS อีก 1-2 รอบ + คำนวณกุญแจ) หน้าเว็บหนึ่งหน้าขอ CSS/รูปอีกหลายสิบไฟล์
//   จากเว็บเดิม จึงเก็บการเชื่อมต่อที่ใช้เสร็จไว้ใน POOL แล้วใช้ซ้ำกับคำขอถัดไปที่ไปเว็บเดียวกัน

use crate::net::{self, TcpStream};
use crate::spin::SpinLock;
use crate::tls::TlsStream;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const MAX_BODY: usize = 4 * 1024 * 1024; // หน้าเว็บใหญ่สุดที่รับ (4 MB)
const MAX_REDIRECTS: usize = 8;

// ---------- URL ----------

#[derive(Clone)]
pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path: String, // รวม ?query ด้วย เริ่มด้วย / เสมอ
}

impl Url {
    // แปลงข้อความเป็น URL ไม่ใส่ http:// มา → ถือว่าเป็น http
    pub fn parse(text: &str) -> Result<Url, String> {
        let text = text.trim();
        let (https, rest) = if let Some(rest) = strip_prefix_ignore_case(text, "https://") {
            (true, rest)
        } else if let Some(rest) = strip_prefix_ignore_case(text, "http://") {
            (false, rest)
        } else if text.contains("://") {
            return Err(format!("unsupported address (only http:// and https://): {}", text));
        } else {
            (false, text)
        };
        // ตัดส่วน #fragment ทิ้ง (เป็นตำแหน่งในหน้า ไม่ส่งไปที่เว็บ)
        let rest = rest.split('#').next().unwrap_or("");
        // host จบที่ / หรือ ? ตัวแรก
        let split = rest.find(|c| c == '/' || c == '?').unwrap_or(rest.len());
        let (authority, path) = rest.split_at(split);
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().map_err(|_| format!("bad port in {}", text))?),
            None => (authority, if https { 443 } else { 80 }),
        };
        if host.is_empty() || host.contains(|c: char| c.is_whitespace()) {
            return Err(format!("bad address: {}", text));
        }
        let path = if path.is_empty() {
            String::from("/")
        } else if path.starts_with('?') {
            format!("/{}", path)
        } else {
            String::from(path)
        };
        Ok(Url { https, host: host.to_ascii_lowercase(), port, path: encode_path(&path) })
    }

    fn default_port(&self) -> bool {
        self.port == if self.https { 443 } else { 80 }
    }

    // ส่วน scheme://host[:port] (ไม่มี path)
    pub fn origin(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        if self.default_port() {
            format!("{}://{}", scheme, self.host)
        } else {
            format!("{}://{}:{}", scheme, self.host, self.port)
        }
    }

    // ลิงก์ในหน้าเว็บมักเขียนแบบย่อ (relative) เช่น "/about" หรือ "page2.html"
    // ฟังก์ชันนี้แปลงให้เป็นที่อยู่เต็มโดยอิงหน้าปัจจุบัน คืน None ถ้าเป็นลิงก์ที่เราเปิดไม่ได้ (mailto:, javascript:)
    pub fn join(&self, href: &str) -> Option<String> {
        let href = href.trim();
        if href.is_empty() || href.starts_with('#') {
            return Some(self.to_string());
        }
        if let Some(colon) = href.find(':') {
            let scheme = &href[..colon];
            if scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.') {
                // มี scheme ของตัวเอง
                let lower = scheme.to_ascii_lowercase();
                return if lower == "http" || lower == "https" { Some(String::from(href)) } else { None };
            }
        }
        if let Some(rest) = href.strip_prefix("//") {
            return Some(format!("{}://{}", if self.https { "https" } else { "http" }, rest));
        }
        if href.starts_with('/') {
            return Some(format!("{}{}", self.origin(), href));
        }
        let base_path = self.path.split('?').next().unwrap_or("/");
        if href.starts_with('?') {
            return Some(format!("{}{}{}", self.origin(), base_path, href));
        }
        // relative: ต่อจากโฟลเดอร์ของหน้าปัจจุบัน แล้วจัดการ "." และ ".."
        let directory = &base_path[..base_path.rfind('/').map(|i| i + 1).unwrap_or(0)];
        let combined = format!("{}{}", directory, href);
        let (path_part, query) = match combined.split_once('?') {
            Some((p, q)) => (String::from(p), Some(String::from(q))),
            None => (combined, None),
        };
        let mut parts: Vec<&str> = Vec::new();
        for segment in path_part.split('/') {
            match segment {
                "." => {}
                ".." => {
                    parts.pop();
                }
                s => parts.push(s),
            }
        }
        let mut path = parts.join("/");
        if !path.starts_with('/') {
            path.insert(0, '/');
        }
        if path_part.ends_with("/.") || path_part.ends_with("/..") {
            path.push('/');
        }
        if let Some(q) = query {
            path.push('?');
            path.push_str(&q);
        }
        Some(format!("{}{}", self.origin(), path))
    }
}

// Display = ทำให้ใช้ .to_string() หรือ {} กับ Url ได้
impl core::fmt::Display for Url {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{}{}", self.origin(), self.path)
    }
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() >= prefix.len() && text.is_char_boundary(prefix.len()) && text[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&text[prefix.len()..])
    } else {
        None
    }
}

// ---------- การเชื่อมต่อ: TCP ธรรมดา หรือ TLS ----------

// enum ที่แต่ละแบบพกของต่างกัน: ใช้แทน "อะไรก็ได้ที่ส่ง/รับได้" โดยไม่ต้องใช้ trait object
enum Connection {
    Plain(TcpStream),
    Secure(TlsStream),
}

impl Connection {
    fn open(url: &Url) -> Result<Connection, String> {
        let ip = net::resolve(&url.host).map_err(|e| format!("{}: {}", url.host, e))?;
        let tcp = net::connect(ip, url.port).map_err(|e| format!("{} ({}:{}): {}", url.host, ip, url.port, e))?;
        if url.https {
            Ok(Connection::Secure(TlsStream::connect(tcp, &url.host)?))
        } else {
            Ok(Connection::Plain(tcp))
        }
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        match self {
            Connection::Plain(tcp) => tcp.write_all(data).map_err(String::from),
            Connection::Secure(tls) => tls.write_all(data),
        }
    }

    fn read(&mut self, out: &mut Vec<u8>) -> Result<usize, String> {
        match self {
            Connection::Plain(tcp) => tcp.read(out, 2000).map_err(String::from),
            Connection::Secure(tls) => tls.read(out),
        }
    }
}

// ---------- เก็บการเชื่อมต่อไว้ใช้ซ้ำ (keep-alive) ----------

struct Idle {
    key: String,     // "https://host:port" ใช้ซ้ำได้เฉพาะเว็บเดิม พอร์ตเดิม แบบเดิม
    connection: Connection,
    since: u64,      // tick ที่ว่างลง (100 ต่อวินาที)
}

static POOL: SpinLock<Vec<Idle>> = SpinLock::new(Vec::new());
const POOL_MAX: usize = 8; // เก็บไว้ไม่เกิน 8 สาย
const IDLE_TICKS: u64 = 1000; // ว่างเกิน 10 วินาทีทิ้ง (เว็บส่วนใหญ่ปิดสายที่ว่างเองใน 5-60 วินาที)

fn pool_key(url: &Url) -> String {
    format!("{}://{}:{}", if url.https { "https" } else { "http" }, url.host, url.port)
}

// หยิบสายที่ว่างอยู่ของเว็บนี้ (ถ้ามี) ทิ้งสายที่ว่างนานเกินไปไปพร้อมกัน
fn pool_take(key: &str) -> Option<Connection> {
    let now = crate::pic::ticks();
    let mut pool = POOL.lock();
    pool.retain(|idle| now.saturating_sub(idle.since) < IDLE_TICKS);
    let i = pool.iter().rposition(|idle| idle.key == key)?;
    Some(pool.remove(i).connection)
}

fn pool_put(key: String, connection: Connection) {
    let mut pool = POOL.lock();
    if pool.len() >= POOL_MAX {
        pool.remove(0); // สายที่เก่าที่สุดออกก่อน (drop = ปิดสาย)
    }
    pool.push(Idle { key, connection, since: crate::pic::ticks() });
}

// ---------- คำตอบ ----------

pub struct Response {
    pub status: u16,
    pub reason: String,
    pub url: String, // ที่อยู่สุดท้าย (หลังตาม redirect แล้ว)
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub truncated: bool,
}

impl Response {
    // หาค่าหัวตามชื่อ (ไม่สนตัวพิมพ์เล็ก/ใหญ่)
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn content_type(&self) -> &str {
        self.header("content-type").unwrap_or("")
    }
}

// ดึงหน้าเว็บ ตาม redirect ให้เอง (ไม่เกิน 8 ครั้ง)
pub fn get(address: &str) -> Result<Response, String> {
    let mut url = Url::parse(address)?;
    for _ in 0..=MAX_REDIRECTS {
        let response = fetch(&url)?;
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = response.header("location") {
                let next = url.join(location).ok_or_else(|| format!("redirect to an unsupported address: {}", location))?;
                url = Url::parse(&next)?;
                continue;
            }
        }
        return Ok(response);
    }
    Err(String::from("too many redirects"))
}

// ขอหนึ่งครั้ง (ไม่ตาม redirect)
fn fetch(url: &Url) -> Result<Response, String> {
    send(url, "GET", "", None)
}

// คำขอแบบเต็มสำหรับโปรแกรมผู้ใช้ (userfetch.rs): method ใดก็ได้ (GET/POST/HEAD), หัวเพิ่มเติม (เช่น Cookie)
// เป็นบรรทัด "Name: value\r\n", ข้อมูลที่ส่ง (ฟอร์ม POST) และเลือกได้ว่าจะตาม redirect เองไหม
// (NetSurf ตามเอง เพราะต้องจดคุกกี้และเปลี่ยน URL ของหน้าเอง)
pub fn request(method: &str, address: &str, headers: &str, body: Option<&[u8]>, follow: bool) -> Result<Response, String> {
    let mut url = Url::parse(address)?;
    let mut method = String::from(method);
    let mut body = body;
    for _ in 0..=MAX_REDIRECTS {
        let response = send(&url, &method, headers, body)?;
        if follow && matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = response.header("location") {
                let next = url.join(location).ok_or_else(|| format!("redirect to an unsupported address: {}", location))?;
                url = Url::parse(&next)?;
                if response.status == 303 || (method == "POST" && response.status <= 302) {
                    method = String::from("GET"); // แบบเดียวกับเบราว์เซอร์ทั่วไป: POST แล้วถูกส่งต่อ = GET หน้าใหม่
                    body = None;
                }
                continue;
            }
        }
        return Ok(response);
    }
    Err(String::from("too many redirects"))
}

// ส่งคำขอ: ลองสายที่เก็บไว้ก่อน ถ้าเว็บปิดสายนั้นไปแล้วระหว่างว่าง (ยังไม่ได้คำตอบสักไบต์) ลองใหม่ด้วยสายใหม่หนึ่งครั้ง
fn send(url: &Url, method: &str, extra_headers: &str, body: Option<&[u8]>) -> Result<Response, String> {
    let key = pool_key(url);
    if let Some(connection) = pool_take(&key) {
        match exchange(connection, &key, url, method, extra_headers, body) {
            Ok(response) => return Ok(response),
            Err(Failure::Stale) => {} // สายเก่าใช้ไม่ได้แล้ว เปิดใหม่ข้างล่าง
            Err(Failure::Error(e)) => return Err(e),
        }
        if crate::tasks::should_stop() {
            return Err(String::from("stopped"));
        }
    }
    match exchange(Connection::open(url)?, &key, url, method, extra_headers, body) {
        Ok(response) => Ok(response),
        Err(Failure::Stale) => Err(String::from("the server closed the connection without an answer")),
        Err(Failure::Error(e)) => Err(e),
    }
}

enum Failure {
    Stale,         // ยังไม่ได้คำตอบเลยแล้วสายขาด (สายที่เก็บไว้หมดอายุฝั่งเว็บ)
    Error(String), // ผิดพลาดจริง
}

impl From<String> for Failure {
    fn from(e: String) -> Failure {
        Failure::Error(e)
    }
}

impl From<&str> for Failure {
    fn from(e: &str) -> Failure {
        Failure::Error(String::from(e))
    }
}

// คำขอ-คำตอบหนึ่งรอบบนสายที่ให้มา จบแล้วถ้าสายยังดีอยู่ คืนเข้า POOL
fn exchange(mut connection: Connection, key: &str, url: &Url, method: &str, extra_headers: &str,
            body: Option<&[u8]>) -> Result<Response, Failure> {
    let host = if url.default_port() { url.host.clone() } else { format!("{}:{}", url.host, url.port) };
    // หัวที่โปรแกรมส่งมาเองแทนค่ามาตรฐานได้ (User-Agent, Accept)
    let has = |name: &str| extra_headers.lines().any(|l| l.len() > name.len() && l[..name.len()].eq_ignore_ascii_case(name) && l.as_bytes()[name.len()] == b':');
    let mut request = format!("{} {} HTTP/1.1\r\nHost: {}\r\n", method, url.path, host);
    if !has("user-agent") {
        request.push_str("User-Agent: MyRustOS/0.1 (hobby OS; text browser)\r\n");
    }
    if !has("accept") {
        request.push_str("Accept: text/html,text/plain;q=0.9,*/*;q=0.5\r\n");
    }
    for line in extra_headers.lines().map(str::trim).filter(|l| l.contains(':')) {
        // ห้ามโปรแกรมแทรกหัวที่ทำให้การอ่านคำตอบพัง (เราอ่านแบบไม่บีบอัด และปิดการเชื่อมต่อทุกครั้ง)
        let name = line.split(':').next().unwrap_or("").trim().to_ascii_lowercase();
        if !matches!(name.as_str(), "host" | "connection" | "accept-encoding" | "content-length" | "transfer-encoding") {
            request.push_str(line);
            request.push_str("\r\n");
        }
    }
    if let Some(b) = body {
        request.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    request.push_str("Accept-Encoding: identity\r\nConnection: keep-alive\r\n\r\n");
    if connection.write_all(request.as_bytes()).is_err() {
        return Err(Failure::Stale);
    }
    if let Some(b) = body {
        connection.write_all(b)?;
    }
    let head_only = method == "HEAD";

    // อ่านจนได้หัวครบ (จบด้วยบรรทัดว่าง \r\n\r\n)
    let mut raw: Vec<u8> = Vec::new();
    let header_end = loop {
        if let Some(i) = find(&raw, b"\r\n\r\n") {
            break i;
        }
        if raw.len() > 64 * 1024 {
            return Err(Failure::from("the response headers are too big"));
        }
        match connection.read(&mut raw) {
            Ok(0) | Err(_) if raw.is_empty() => return Err(Failure::Stale),
            Ok(0) => return Err(Failure::from("the server closed the connection without an answer")),
            Err(e) => return Err(Failure::Error(e)),
            Ok(_) => {}
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    // บรรทัดแรก: HTTP/1.1 200 OK
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(Failure::from("not an HTTP server"));
    }
    let status: u16 = parts.next().and_then(|s| s.parse().ok()).ok_or(Failure::from("bad HTTP status line"))?;
    let reason = String::from(parts.next().unwrap_or(""));
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (String::from(name.trim()), String::from(value.trim())))
        .collect();
    let mut response = Response { status, reason, url: url.to_string(), headers, body: Vec::new(), truncated: false };

    let chunked = response.header("transfer-encoding").map_or(false, |v| v.to_ascii_lowercase().contains("chunked"));
    let length: Option<usize> = response.header("content-length").and_then(|v| v.parse().ok());
    let no_body = head_only || status == 204 || status == 304 || (100..200).contains(&status);
    let mut body: Vec<u8> = raw.split_off(header_end + 4); // ส่วนที่อ่านเกินหัวมาแล้ว = ต้นของ body
    // ใช้สายนี้ต่อได้ไหม: HTTP/1.1, เว็บไม่ได้บอกปิด, และรู้ว่าคำตอบจบตรงไหน (ไม่ใช่แบบ "อ่านจนเว็บปิดสาย")
    let close = response.header("connection").map_or(false, |v| v.to_ascii_lowercase().contains("close"));
    let mut reusable = version == "HTTP/1.1" && !close && (no_body || chunked || length.is_some());
    let mut ended = false; // เว็บปิดสายระหว่างส่ง body

    if !no_body {
        loop {
            // รู้ว่าครบเมื่อไร: มีความยาวบอก / chunked เจอท่อนสุดท้าย / ไม่งั้นรอจนเว็บปิดการเชื่อมต่อ
            if let Some(n) = length {
                if body.len() >= n {
                    if body.len() > n {
                        reusable = false; // อ่านเกินความยาวที่บอก = ข้อมูลในสายไม่ตรงจังหวะแล้ว ไม่ใช้ซ้ำ
                    }
                    body.truncate(n);
                    break;
                }
            }
            // chunked ครบเมื่อจบด้วยท่อนขนาด 0 (เช็กแค่ท้าย ไม่ถอดทั้งก้อนทุกรอบ ซึ่งจะช้ามากกับหน้าใหญ่)
            if chunked && (body.ends_with(b"\r\n0\r\n\r\n") || body == b"0\r\n\r\n") {
                break;
            }
            if body.len() > MAX_BODY {
                response.truncated = true;
                reusable = false; // ยังมีข้อมูลค้างในสาย
                break;
            }
            if connection.read(&mut body)? == 0 {
                ended = true;
                break; // เว็บปิดการเชื่อมต่อ = ส่งครบแล้ว
            }
        }
    }
    if reusable && !ended && !crate::tasks::should_stop() {
        pool_put(String::from(key), connection);
    }
    response.body = if chunked { dechunk(&body).map(|(b, _)| b).unwrap_or(body) } else { body };
    Ok(response)
}

// หา needle ใน haystack คืนตำแหน่งแรก
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ถอด chunked: [ขนาดฐาน16]\r\n[ข้อมูล]\r\n ... 0\r\n\r\n  คืน (ข้อมูลรวม, ครบหรือยัง)
fn dechunk(data: &[u8]) -> Option<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        let Some(line_end) = find(&data[i..], b"\r\n") else { return Some((out, false)) };
        let line = core::str::from_utf8(&data[i..i + line_end]).ok()?;
        let size_text = line.split(';').next().unwrap_or("").trim(); // ตัด ;ส่วนขยาย ทิ้ง
        let size = usize::from_str_radix(size_text, 16).ok()?;
        i += line_end + 2;
        if size == 0 {
            return Some((out, true));
        }
        if i + size > data.len() {
            out.extend_from_slice(&data[i..]);
            return Some((out, false));
        }
        out.extend_from_slice(&data[i..i + size]);
        i += size + 2; // ข้าม \r\n ท้ายท่อน
        if i > data.len() {
            return Some((out, false));
        }
    }
}

// URL ส่งได้แต่ ASCII: ตัวไทย (UTF-8 ไบต์ละ ≥ 0x80) และช่องว่างต้องเขียนเป็น %XX
// เช่น /wiki/ไทย → /wiki/%E0%B9%84%E0%B8%97%E0%B8%A2 (ตัวที่เป็น %XX อยู่แล้วไม่แตะ)
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b >= 0x80 || b == b' ' {
            out.push_str(&format!("%{:02X}", b));
        } else {
            out.push(b as char);
        }
    }
    out
}

// กลับด้าน (ไว้แสดงในช่องที่อยู่ให้อ่านง่าย): %E0%B9%84... → ไ  ถอดเฉพาะชุดที่เป็น UTF-8 ตัวนอก ASCII
// ส่วน %20 %2F ฯลฯ คงไว้ เพราะถ้าถอดแล้วความหมายของ URL อาจเปลี่ยน
pub fn display_url(url: &str) -> String {
    let bytes = url.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16);
    let mut out = String::with_capacity(url.len());
    let mut i = 0;
    while i < bytes.len() {
        // เก็บ %XX ที่ติดกันและมีค่า ≥ 0x80 เป็นก้อนเดียว แล้วลองแปลงเป็น UTF-8
        let mut run: Vec<u8> = Vec::new();
        let mut j = i;
        while j + 2 < bytes.len() && bytes[j] == b'%' {
            match (hex(bytes[j + 1]), hex(bytes[j + 2])) {
                (Some(h), Some(l)) if h >= 8 => {
                    run.push((h * 16 + l) as u8);
                    j += 3;
                }
                _ => break,
            }
        }
        if !run.is_empty() {
            match core::str::from_utf8(&run) {
                Ok(text) => out.push_str(text),
                Err(_) => out.push_str(&url[i..j]),
            }
            i = j;
        } else {
            // ตัวธรรมดา: ก๊อปทั้งตัว (url อาจมีตัวไทยอยู่แล้ว ห้ามตัดกลางตัว)
            let c = url[i..].chars().next().unwrap_or('?');
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

// เข้ารหัสคำค้นให้ใส่ใน URL ได้: ตัวอักษร/ตัวเลขคงเดิม ช่องว่าง → + ที่เหลือ → %XX
pub fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&alloc::format!("%{:02X}", b)),
        }
    }
    out
}
