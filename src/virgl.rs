// virgl.rs — สั่งงานการ์ดจอจริงของเครื่องแม่ผ่าน virtio-gpu (โหมด 3D ชื่อ "virgl")
//
// แนวคิด OS:
// - โหมด 2D ของ virtio-gpu แค่ส่งภาพที่ CPU วาดเสร็จแล้ว โหมด 3D ส่ง "คำสั่งวาด" ไปให้ QEMU
//   แล้ว QEMU สั่งการ์ดจอจริงของเครื่องผ่าน OpenGL อีกต่อ: ระบายสี ก๊อป ย่อขยาย ผสมสี ทำบนการ์ดทั้งหมด
// - ภาพอยู่ในหน่วยความจำของการ์ด (texture) CPU เห็นได้ต่อเมื่อสั่งดึงกลับมา (transfer from host)
// - คำสั่งวาดเรียงเป็นเลข 32 บิต: หัว = (ชนิดคำสั่ง | ชนิดของ << 8 | ยาวกี่คำ << 16) แล้วตามด้วยข้อมูล
//   หลายคำสั่งต่อกันส่งทีเดียวได้ ทุกอย่างอยู่ใน "context" ของใครของมัน
// - fence = ขอให้ตอบเมื่อการ์ดทำเสร็จจริง ไม่ใช่แค่รับเรื่อง (ใช้จับเวลา)
//
// ตอนนี้มีแค่ชุดทดสอบ (คำสั่ง "gpu test"): พิสูจน์ว่าการ์ดทำงานถูกและเร็วแค่ไหน ก่อนเอาไปใช้วาด desktop
// ที่มาของเลข: สเปก VIRTIO 1.2 และไฟล์ virgl_protocol.h ของ virglrenderer (MIT) ใช้เป็นข้อมูลอ้างอิง ไม่ได้ก๊อปโค้ด

use crate::anim::{cycles, micros};
use crate::virtio_gpu::request;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const CAPSET_INFO: u32 = 0x108;
const ATTACH_BACKING: u32 = 0x106;
const UNREF: u32 = 0x102;
const CONTEXT_CREATE: u32 = 0x200;
const CONTEXT_DESTROY: u32 = 0x201;
const CONTEXT_ATTACH: u32 = 0x202;
const CREATE_3D: u32 = 0x204;
const TO_HOST: u32 = 0x205;
const FROM_HOST: u32 = 0x206;
const SUBMIT: u32 = 0x207;

const CREATE_OBJECT: u32 = 1;
const SET_FRAMEBUFFER: u32 = 5;
const CLEAR: u32 = 7;
const BLIT: u32 = 16;
const COPY: u32 = 17;
const SURFACE: u32 = 8;

const BGRA: u32 = 1;
const TEXTURE_2D: u32 = 2;
const TARGET_AND_SOURCE: u32 = 1 << 1 | 1 << 3; // วาดลงได้ และใช้เป็นต้นทางได้

const CONTEXT: u32 = 77;
const FIRST: u32 = 0x7000_0000; // เลขภาพของชุดทดสอบ ห่างจากของ desktop

type Outcome<T> = Result<T, String>;

fn head(kind: u32, object: u32, words: usize) -> u32 {
    kind | object << 8 | (words as u32) << 16
}

// ส่งคำสั่งของ virtio-gpu ในนาม context ของเรา
fn send(kind: u32, words: &[u32], payload: Option<&[u32]>, fence: bool) -> Outcome<Vec<u8>> {
    let mut bytes = Vec::with_capacity(24 + words.len() * 4);
    // หัว: ชนิด, flags (1 = ขอ fence), เลข fence 64 บิต, context, สำรอง
    for w in [kind, fence as u32, 1, 0, CONTEXT, 0].iter().chain(words) {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    let payload = payload.map(|p| (p.as_ptr() as u64, p.len() as u32 * 4));
    let reply = request(&bytes, payload).ok_or("the card does not answer")?;
    let answer = u32::from_le_bytes([reply[0], reply[1], reply[2], reply[3]]);
    if answer >= 0x1200 {
        return Err(format!("command {:#x} was refused ({:#x})", kind, answer));
    }
    Ok(reply)
}

fn submit(list: &[u32], fence: bool) -> Outcome<()> {
    send(SUBMIT, &[list.len() as u32 * 4, 0], Some(list), fence).map(|_| ())
}

struct Texture {
    id: u32,
    width: u32,
    height: u32,
    memory: Vec<u32>, // ต้นฉบับ/ที่รับภาพกลับ ใน RAM ของเรา
}

impl Texture {
    fn new(id: u32, width: u32, height: u32) -> Outcome<Texture> {
        send(CREATE_3D, &[id, TEXTURE_2D, BGRA, TARGET_AND_SOURCE, width, height, 1, 1, 0, 0, 0, 0], None, false)?;
        let memory = alloc::vec![0u32; (width * height) as usize];
        let t = Texture { id, width, height, memory };
        let at = t.memory.as_ptr() as u64;
        send(ATTACH_BACKING, &[id, 1, at as u32, (at >> 32) as u32, width * height * 4, 0], None, false)?;
        send(CONTEXT_ATTACH, &[id, 0], None, false)?;
        Ok(t)
    }

    fn all(&self) -> [u32; 12] {
        [0, 0, 0, self.width, self.height, 1, 0, 0, self.id, 0, self.width * 4, 0]
    }

    fn upload(&self) -> Outcome<()> {
        send(TO_HOST, &self.all(), None, false).map(|_| ())
    }

    // fence: ต้องรอการ์ดเขียนลง RAM จนครบก่อนอ่าน
    fn download(&mut self) -> Outcome<()> {
        self.memory.fill(0);
        send(FROM_HOST, &self.all(), None, true).map(|_| ())
    }

    // คำสั่ง: ตั้งภาพนี้เป็นที่วาด
    fn target(&self, list: &mut Vec<u32>) {
        list.extend([head(CREATE_OBJECT, SURFACE, 5), self.id, self.id, BGRA, 0, 0]);
        list.extend([head(SET_FRAMEBUFFER, 0, 3), 1, 0, self.id]);
    }
}

fn clear(list: &mut Vec<u32>, red: f32, green: f32, blue: f32) {
    list.extend([head(CLEAR, 0, 8), 1 << 2, red.to_bits(), green.to_bits(), blue.to_bits(), 1f32.to_bits(), 0, 0, 0]);
}

fn copy(list: &mut Vec<u32>, to: &Texture, from: &Texture) {
    list.extend([head(COPY, 0, 13), to.id, 0, 0, 0, 0, from.id, 0, 0, 0, 0, from.width, from.height, 1]);
}

// ก๊อปพร้อมย่อขยาย เฉลี่ยสีระหว่างจุด (linear)
fn stretch(list: &mut Vec<u32>, to: &Texture, from: &Texture) {
    list.extend([head(BLIT, 0, 21), 0xF | 1 << 8, 0, 0]);
    for t in [to, from] {
        list.extend([t.id, 0, BGRA, 0, 0, 0, t.width, t.height, 1]);
    }
}

pub fn test() -> String {
    let mut out = String::new();
    match run(&mut out) {
        Ok(()) => out.push_str("The graphics card of this computer works for the OS."),
        Err(why) => out.push_str(&format!("FAILED: {}", why)),
    }
    for id in 0..3 {
        let _ = send(UNREF, &[FIRST + id, 0], None, false);
    }
    let _ = send(CONTEXT_DESTROY, &[], None, false);
    serial_println!("{}", out);
    out
}

fn run(out: &mut String) -> Outcome<()> {
    if !crate::virtio_gpu::has_3d() {
        return Err(String::from("this card has no 3D mode (QEMU: -device virtio-vga-gl -display sdl,gl=on)"));
    }
    let info = send(CAPSET_INFO, &[0, 0], None, false)?;
    let word = |at: usize| u32::from_le_bytes([info[at], info[at + 1], info[at + 2], info[at + 3]]);
    out.push_str(&format!("3D protocol {}, version {}\n", word(24), word(28)));

    let mut name = [0u32; 18];
    name[0] = 4;
    name[2] = u32::from_le_bytes(*b"myos");
    send(CONTEXT_CREATE, &name, None, false)?;

    const W: u32 = 1920;
    const H: u32 = 1080;
    let mut a = Texture::new(FIRST, W, H)?;
    let mut b = Texture::new(FIRST + 1, W, H)?;
    let mut small = Texture::new(FIRST + 2, W / 2, H / 2)?;
    let points = (W * H) as usize;

    // 1) ระบายสีบนการ์ด
    let mut list = Vec::new();
    a.target(&mut list);
    clear(&mut list, 1.0, 0.0, 0.2); // 0.2 = 51 พอดี
    submit(&list, false)?;
    a.download()?;
    let wrong = a.memory.iter().filter(|&&p| p & 0xFF_FFFF != 0xFF0033).count();
    out.push_str(&format!("fill:    {} of {} points wrong\n", wrong, points));
    let mut bad = wrong;

    // 2) ส่งภาพขึ้นไป ให้การ์ดก๊อป แล้วเอากลับมาเทียบ
    let mut seed = 1u32;
    for p in a.memory.iter_mut() {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *p = seed | 0xFF00_0000;
    }
    let sent = a.memory.clone();
    a.upload()?;
    list.clear();
    copy(&mut list, &b, &a);
    submit(&list, false)?;
    b.download()?;
    let wrong = b.memory.iter().zip(&sent).filter(|(x, y)| x != y).count();
    out.push_str(&format!("copy:    {} of {} points wrong\n", wrong, points));
    bad += wrong;

    // 3) ย่อครึ่งหนึ่ง: แต่ละจุดต้องเป็นค่าเฉลี่ยของสี่จุด (ปัดเศษต่างได้ 1-2)
    list.clear();
    stretch(&mut list, &small, &a);
    submit(&list, false)?;
    small.download()?;
    let mut wrong = 0;
    for y in 0..(H / 2) as usize {
        for x in 0..(W / 2) as usize {
            let four = [0, 1, W as usize, W as usize + 1].map(|d| sent[y * 2 * W as usize + x * 2 + d]);
            let got = small.memory[y * (W / 2) as usize + x];
            let off = [0, 8, 16].iter().any(|s| {
                let average = four.iter().map(|p| p >> s & 255).sum::<u32>() / 4;
                average.abs_diff(got >> s & 255) > 2
            });
            wrong += off as usize;
        }
    }
    out.push_str(&format!("shrink:  {} of {} points wrong\n", wrong, points / 4));
    bad += wrong;
    if bad > 0 {
        return Err(String::from("the pictures from the card are not right"));
    }

    // ความเร็ว: ทำซ้ำจนนานพอ เพราะ QEMU ดูว่าการ์ดเสร็จหรือยังทุก 10 ms
    const ROUNDS: usize = 500;
    let mut speed = |label: &str, make: &dyn Fn(&mut Vec<u32>, usize), cpu: u64| -> Outcome<()> {
        let mut list = Vec::new();
        a.target(&mut list);
        for i in 0..ROUNDS {
            make(&mut list, i);
        }
        let start = cycles();
        submit(&list, true)?;
        let card = micros(cycles() - start) / ROUNDS as u64;
        out.push_str(&format!("{:<8} card {:>5} us   CPU (one core) {:>5} us\n", label, card, cpu));
        Ok(())
    };
    let time = |work: &mut dyn FnMut()| {
        let start = cycles();
        (0..10).for_each(|_| work());
        micros(cycles() - start) / 10
    };
    let mut target = alloc::vec![0u32; points];
    let fill = time(&mut || core::hint::black_box(&mut target).fill(0xFF0033));
    let copying = time(&mut || core::hint::black_box(&mut target).copy_from_slice(&sent));
    let format = crate::gfx::PixelFormat { red_shift: 16, green_shift: 8, blue_shift: 0 };
    let scaling = time(&mut || {
        let mut c = crate::gfx::Canvas::new(core::hint::black_box(&mut target), W as usize, H as usize, W as usize, format);
        c.draw_image(crate::gfx::Rect::new(0, 0, W as i32, H as i32), (W / 2) as usize, (H / 2) as usize, &small.memory);
    });
    speed("fill", &|l, i| clear(l, (i % 2) as f32, 0.0, 0.0), fill)?;
    speed("copy", &|l, i| if i % 2 == 0 { copy(l, &b, &a) } else { copy(l, &a, &b) }, copying)?;
    speed("enlarge", &|l, i| stretch(l, if i % 2 == 0 { &b } else { &a }, &small), scaling)?;
    Ok(())
}
