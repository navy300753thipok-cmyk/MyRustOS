// usb.rs — ไดรเวอร์ USB แบบ xHCI (USB 3) + คีย์บอร์ด/เมาส์ (HID) + แฟลชไดรฟ์ (Mass Storage)
//
// แนวคิด OS:
// - คอมพิวเตอร์ใหม่ ๆ ไม่มีช่อง PS/2 แล้ว คีย์บอร์ดและเมาส์ต่อผ่าน USB ทั้งหมด ตอนบูตแบบ BIOS เก่า
//   firmware ช่วย "แกล้งทำเป็น PS/2" ให้ แต่บูตแบบ UEFI ไม่มีตัวช่วยนี้ OS ต้องคุยกับ USB เอง
// - ตัวควบคุม USB 3 (xHCI) เป็นอุปกรณ์ PCI ประเภท 0C/03/30 สั่งงานด้วย "วงแหวน" (ring) ใน RAM:
//   * Command Ring: OS เขียนคำสั่งถึงตัวควบคุม (เช่น "เปิดช่องให้อุปกรณ์ใหม่")
//   * Transfer Ring: หนึ่งวงต่อ endpoint (ท่อส่งข้อมูลของอุปกรณ์) OS เขียนว่าจะส่ง/รับข้อมูลที่ buffer ไหน
//   * Event Ring: ตัวควบคุมเขียนกลับว่า "คำสั่ง/การส่งนั้นเสร็จแล้ว"
//   แต่ละช่องในวงคือ TRB (Transfer Request Block) 16 ไบต์ บิตสุดท้าย (cycle bit) บอกว่าช่องนี้ "ใหม่" หรือยัง
//   วนครบรอบแล้วค่าที่หมายถึง "ใหม่" สลับ 0/1 จึงไม่ต้องล้างวงเลย
// - "เคาะประตู" (doorbell) = เขียนเลขลงรีจิสเตอร์ บอกตัวควบคุมว่ามีงานใหม่ในวง
// - เสียบอุปกรณ์: reset ช่อง (port) → Enable Slot (ได้เลขช่องอุปกรณ์) → Address Device (ตั้งที่อยู่บนบัส)
//   → ขอ descriptor (บัตรประจำตัว: เป็นอุปกรณ์อะไร มี endpoint อะไร) → Set Configuration → Configure Endpoint
// - คีย์บอร์ด/เมาส์ใช้ "boot protocol" (รูปแบบรายงานง่าย ๆ ที่ BIOS ก็ใช้): คีย์บอร์ดส่ง 8 ไบต์
//   (ปุ่ม Ctrl/Shift/Alt + แป้นที่กดอยู่ 6 ตัว), เมาส์ส่ง ปุ่ม + dx + dy (+ ล้อ)
//   เราแปลงเป็นรหัสแบบ PS/2 แล้วส่งให้โค้ดคีย์บอร์ด/เมาส์เดิม (ภาษาไทย Ctrl Alt ใช้ได้ทันที)
// - แฟลชไดรฟ์ใช้ "Bulk-Only Transport": ห่อคำสั่ง SCSI (READ(10), WRITE(10)) ในซอง CBW 31 ไบต์
//   ส่งข้อมูล แล้วรับซองตอบ CSW 13 ไบต์
// - เสียบ/ถอดระหว่างใช้งาน: งานเบื้องหลัง "usb" ดูบิต "มีอะไรต่ออยู่" ของทุกช่อง 5 ครั้งต่อวินาที (watch)
// - เราไม่ใช้ interrupt ของ USB: desktop ถาม (poll) ทุกรอบ ~100 ครั้งต่อวินาที เร็วพอสำหรับคน

use crate::ahci::zeroed_box;
use crate::mouse::{Buttons, MouseEvent};
use crate::port::inb;
use crate::spin::SpinLock;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};

// ---------- ข้อมูลที่ส่งให้ desktop ----------

pub enum Input {
    Scancode(u8),      // รหัสแป้นแบบ PS/2 (set 1)
    Mouse(MouseEvent), // เมาส์ขยับ/กดปุ่ม
}

static INPUT: SpinLock<VecDeque<Input>> = SpinLock::new(VecDeque::new());
static CONTROLLERS: SpinLock<Vec<Xhci>> = SpinLock::new(Vec::new());

// desktop เรียกทุกรอบ: อ่านรายงานจากคีย์บอร์ด/เมาส์ แล้วคืนของที่ได้
// ใช้ try_lock: ถ้าแฟลชไดรฟ์กำลังอ่าน/เขียนอยู่ (ถือกุญแจ) ข้ามไปก่อน ไม่ให้หน้าจอค้าง
// (ระหว่างนั้นโค้ดแฟลชไดรฟ์อ่านรายงานคีย์บอร์ดใส่คิวให้แทน)
pub fn poll(out: &mut Vec<Input>) {
    if let Some(mut controllers) = CONTROLLERS.try_lock() {
        for c in controllers.iter_mut() {
            c.poll_events();
        }
    }
    if let Some(mut queue) = INPUT.try_lock() {
        out.extend(queue.drain(..));
    }
}

// ---------- รอเวลาแบบไม่ใช้ timer (ตอนบูต interrupt ยังไม่เปิด) ----------

// อ่านพอร์ต 0x80 (พอร์ตเปล่าสำหรับหน่วงเวลา) ครั้งละ ~1 ไมโครวินาที
pub fn delay_us(us: u32) {
    for _ in 0..us {
        inb(0x80);
    }
}

fn delay_ms(ms: u32) {
    delay_us(ms * 1000);
}

// ---------- วงแหวน ----------

const RING_SIZE: usize = 256;

#[repr(C, align(64))]
struct RingMemory([[u32; 4]; RING_SIZE]);

// วงที่เราเป็นคนเขียน (Command / Transfer): ช่องสุดท้ายเป็น Link TRB ชี้กลับต้นวง
struct Ring {
    memory: Box<RingMemory>,
    index: usize,
    cycle: u32,
}

impl Ring {
    fn new() -> Ring {
        let mut memory: Box<RingMemory> = zeroed_box();
        let address = memory.0.as_ptr() as u64;
        let link = &mut memory.0[RING_SIZE - 1];
        link[0] = address as u32;
        link[1] = (address >> 32) as u32;
        Ring { memory, index: 0, cycle: 1 }
    }

    fn address(&self) -> u64 {
        self.memory.0.as_ptr() as u64
    }

    // เขียน TRB ลงช่องถัดไป คืนที่อยู่ของช่องนั้น (ไว้จับคู่กับ event ตอนเสร็จ)
    fn push(&mut self, trb: [u32; 4]) -> u64 {
        let at = self.address() + (self.index * 16) as u64;
        let slot = &mut self.memory.0[self.index];
        unsafe {
            write_volatile(&mut slot[0], trb[0]);
            write_volatile(&mut slot[1], trb[1]);
            write_volatile(&mut slot[2], trb[2]);
            // cycle bit เขียนท้ายสุด: ตัวควบคุมจะเห็นว่าช่องนี้ "พร้อม" ก็ต่อเมื่อข้อมูลอื่นครบแล้ว
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            write_volatile(&mut slot[3], (trb[3] & !1) | self.cycle);
        }
        self.index += 1;
        if self.index == RING_SIZE - 1 {
            // ถึง Link TRB: ชนิด 6, บิต 1 = สลับ cycle เมื่อวิ่งผ่าน
            let link = &mut self.memory.0[RING_SIZE - 1];
            unsafe { write_volatile(&mut link[3], (6 << 10) | (1 << 1) | self.cycle) };
            self.index = 0;
            self.cycle ^= 1;
        }
        at
    }
}

// วงที่ตัวควบคุมเขียน (Event Ring)
struct EventRing {
    memory: Box<RingMemory>,
    index: usize,
    cycle: u32,
}

impl EventRing {
    fn pop(&mut self) -> Option<[u32; 4]> {
        let slot = &self.memory.0[self.index];
        let control = unsafe { read_volatile(&slot[3]) };
        if control & 1 != self.cycle {
            return None; // ช่องนี้ยังไม่ใหม่ = ไม่มี event
        }
        let trb = unsafe { [read_volatile(&slot[0]), read_volatile(&slot[1]), read_volatile(&slot[2]), control] };
        self.index += 1;
        if self.index == RING_SIZE {
            self.index = 0;
            self.cycle ^= 1;
        }
        Some(trb)
    }

    fn dequeue_address(&self) -> u64 {
        self.memory.0.as_ptr() as u64 + (self.index * 16) as u64
    }
}

// ---------- context (ข้อมูลอุปกรณ์ที่ตัวควบคุมใช้) ----------

#[repr(C, align(64))]
struct Context([u8; 4096]);

#[repr(C, align(64))]
struct Dcbaa([u64; 256]); // ตาราง: ช่องอุปกรณ์ n → ที่อยู่ device context

#[repr(C, align(64))]
struct Small([u8; 64]); // buffer เล็กสำหรับรายงานคีย์บอร์ด/เมาส์ และ descriptor

#[repr(C, align(65536))]
struct Big([u8; 65536]); // buffer 64 KiB (TRB ห้ามข้ามเส้น 64 KiB จึงจัดให้ตรงเส้นพอดี)

enum Kind {
    Keyboard { dci: u8, ring: Ring, buffer: Box<Small>, previous: [u8; 8] },
    Mouse { dci: u8, ring: Ring, buffer: Box<Small> },
    Storage { in_dci: u8, in_ring: Ring, out_dci: u8, out_ring: Ring, buffer: Box<Big>, tag: u32, sectors: u32 },
    Bluetooth { events: Listener, acl: Listener, out_dci: u8, out_ring: Ring },
    Hub { usb3: bool, ports: Vec<Port> },
    Other,
}

// อุปกรณ์อยู่ตรงไหน: รูที่ตัวเครื่อง และถ้าต่อผ่าน hub ก็ต้องบอกทางเดินทีละชั้น (route: ชั้นละ 4 บิต ชั้นใกล้เครื่องอยู่บิตล่าง)
#[derive(Clone, Copy, Default)]
struct Place {
    root: u8,
    route: u32,
    depth: u8,       // ผ่าน hub มากี่ตัว
    hub: u8,         // ช่องอุปกรณ์ของ hub ที่ต่ออยู่ (0 = เสียบที่ตัวเครื่อง)
    hub_port: u8,
    translator: (u8, u8), // อุปกรณ์ช้าหลัง hub เร็ว: hub ตัวไหน รูไหน เป็นคนแปลงความเร็วให้ (Transaction Translator)
}

// ท่อขาเข้าที่เตรียม buffer ไว้หลายใบ (อะแดปเตอร์ Bluetooth ส่งมาเมื่อไรก็ได้ ต้องมีที่รับตลอด)
// ใบละหนึ่ง packet: รู้ขอบเขตแน่นอนโดยไม่ต้องรอ packet สั้น ประกอบเป็นข้อความเต็มใน bluetooth.rs
const LISTEN: usize = 16;

struct Listener {
    dci: u8,
    ring: Ring,
    size: u32,
    buffers: Vec<Box<Small>>,
    next: usize,
}

impl Listener {
    fn new(dci: u8, size: u16) -> Listener {
        Listener { dci, ring: Ring::new(), size: (size as u32).clamp(8, 64), buffers: (0..LISTEN).map(|_| zeroed_box()).collect(), next: 0 }
    }

    fn queue(&mut self, i: usize) {
        let address = self.buffers[i].0.as_ptr() as u64;
        self.ring.push([address as u32, (address >> 32) as u32, self.size, (1 << 10) | (1 << 5) | (1 << 2)]);
    }
}

// ในข้อความ: "2" = รู 2 ของเครื่อง, "2.3" = รู 3 ของ hub ที่เสียบรู 2
impl core::fmt::Display for Place {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{}", self.root)?;
        (0..self.depth).try_for_each(|i| write!(f, ".{}", self.route >> (4 * i) & 0xF))
    }
}

struct Device {
    slot: u8,
    place: Place,
    speed: u8,
    broken: bool, // ท่อเสีย (สายหลวม สัญญาณรบกวน): ต้องเริ่มคุยใหม่ทั้งตัว
    drive: u32,   // แฟลชไดรฟ์: เลขประจำตัวที่ disk.rs ใช้ (0 = ไม่ใช่)
    identity: Vec<u8>, // แฟลชไดรฟ์: ยี่ห้อ รุ่น หมายเลขเครื่อง (ใช้รู้ว่าเป็นอันเดิม)
    ep0: Ring,
    input: Box<Context>,
    output: Box<Context>,
    kind: Kind,
}

pub struct Xhci {
    op: usize,       // operational registers
    runtime: usize,  // runtime registers
    doorbells: usize,
    ctx_size: usize, // 32 หรือ 64 ไบต์ต่อ context
    max_ports: usize,
    commands: Ring,
    events: EventRing,
    _erst: Box<Small>,
    dcbaa: Box<Dcbaa>,
    _scratch: Vec<Box<Context>>,
    devices: Vec<Device>,
    command_done: Option<[u32; 4]>,
    transfers: Vec<[u32; 4]>, // event ของการส่งข้อมูลที่ยังไม่มีใครมารับ
    slot_ports: [u8; 256],    // ช่องอุปกรณ์ → รูเสียบ (0 = ไม่มี)
    opening: u8,              // ช่องที่กำลังเปิดใช้อยู่ (ทำไม่สำเร็จต้องคืน)
    ports: Vec<Port>,
    lost: Vec<Lost>,
}

// รูเสียบหนึ่งรู ตามที่งาน watch เห็น
#[derive(Clone, Copy, Default)]
struct Port {
    since: u64, // เริ่มลองได้ตั้งแต่เวลานี้ (เสียบแล้วหน้าสัมผัสยังเด้ง รอให้นิ่งก่อน)
    tries: u8,
}

// แฟลชไดรฟ์ที่เพิ่งหลุด: อันเดิมเสียบกลับภายใน 1 นาที = ใช้ต่อได้เลย (มือปัดโดนตอนบูตจาก USB ไฟล์ไม่หาย)
// นานกว่านั้นอาจถูกเอาไปแก้ที่เครื่องอื่น สิ่งที่เราจำไว้ใน RAM ไม่ตรงแล้ว ห้ามใช้ต่อ
struct Lost {
    identity: Vec<u8>,
    sectors: u32,
    drive: u32,
    at: u64,
}

const SAME_DRIVE: u64 = 60 * crate::pic::TIMER_HZ;
static NEXT_DRIVE: AtomicU32 = AtomicU32::new(1);

enum News {
    Drive(u32),
    Gone(u32),
    Bluetooth,
}

fn reg(address: usize) -> u32 {
    unsafe { read_volatile(address as *const u32) }
}

fn set_reg(address: usize, value: u32) {
    unsafe { write_volatile(address as *mut u32, value) }
}

fn set_reg64(address: usize, value: u64) {
    set_reg(address, value as u32);
    set_reg(address + 4, (value >> 32) as u32);
}

fn wait_ms(ms: u32, mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..ms * 100 {
        if done() {
            return true;
        }
        delay_us(10);
    }
    done()
}

// รีจิสเตอร์ operational
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
const CRCR: usize = 0x18;
const DCBAAP: usize = 0x30;
const CONFIG: usize = 0x38;
const PORTS: usize = 0x400;

// บิตของ PORTSC
const PORT_CONNECTED: u32 = 1 << 0;
const PORT_ENABLED: u32 = 1 << 1;
const PORT_RESET: u32 = 1 << 4;
const PORT_POWER: u32 = 1 << 9;
const PORT_CONNECT_CHANGE: u32 = 1 << 17; // มีการเสียบ/ถอดตั้งแต่ล้างครั้งก่อน
const PORT_RESET_CHANGE: u32 = 1 << 21;
// บิตที่ "เขียน 1 = ล้าง" (ห้ามเขียนกลับไปโดยไม่ตั้งใจ) + บิต enabled (เขียน 1 = ปิดช่อง)
const PORT_WRITE_MASK: u32 = !(PORT_ENABLED | 0x00FE_0000);

// หาตัวควบคุม xHCI ทุกตัวแล้วเปิดใช้ (เรียกครั้งเดียวตอนบูต ก่อนเปิดดิสก์)
pub fn init() {
    let found = crate::pci::find_class(0x0C, 0x03, 0x30);
    serial_println!("usb: {} xHCI controller(s)", found.len());
    for pci in found {
        pci.enable_io_and_dma();
        let Some(base) = pci.mmio_base(0) else {
            serial_println!("usb: controller has no memory BAR ({:#x})", pci.bar(0));
            continue;
        };
        match Xhci::start(base as usize) {
            Some(mut c) => {
                c.scan_ports();
                // ของที่ต่อผ่าน hub (hub ซ้อน hub ได้ 5 ชั้น) ต้องพร้อมก่อนเปิดดิสก์ด้วย
                for _ in 0..5 {
                    c.check_hubs(&mut Vec::new());
                }
                serial_println!("usb: xHCI ready, {} device(s)", c.devices.len());
                CONTROLLERS.lock().push(c);
            }
            None => serial_println!("usb: xHCI did not start"),
        }
    }
}

impl Xhci {
    fn start(base: usize) -> Option<Xhci> {
        let cap_length = reg(base) & 0xFF;
        let params1 = reg(base + 0x04);
        let params2 = reg(base + 0x08);
        let cparams = reg(base + 0x10);
        let op = base + cap_length as usize;
        let doorbells = base + (reg(base + 0x14) & !0x3) as usize;
        let runtime = base + (reg(base + 0x18) & !0x1F) as usize;
        let max_slots = (params1 & 0xFF).min(32);
        let max_ports = (params1 >> 24) as usize;
        let ctx_size = if cparams & (1 << 2) != 0 { 64 } else { 32 };

        take_from_bios(base, cparams);

        // หยุดแล้ว reset ตัวควบคุม
        set_reg(op + USBCMD, reg(op + USBCMD) & !1);
        wait_ms(50, || reg(op + USBSTS) & 1 != 0);
        set_reg(op + USBCMD, 1 << 1);
        if !wait_ms(500, || reg(op + USBCMD) & (1 << 1) == 0 && reg(op + USBSTS) & (1 << 11) == 0) {
            return None;
        }

        set_reg(op + CONFIG, max_slots);
        let mut dcbaa: Box<Dcbaa> = zeroed_box();
        // scratchpad: บางตัวควบคุมขอหน่วยความจำไว้ใช้เอง
        let scratch_count = (((params2 >> 21) & 0x1F) << 5 | (params2 >> 27)) as usize;
        let mut scratch = Vec::new();
        if scratch_count > 0 {
            let table: Box<Context> = zeroed_box();
            let pointers = table.0.as_ptr() as *mut u64;
            for i in 0..scratch_count.min(512) {
                let page: Box<Context> = zeroed_box();
                unsafe { *pointers.add(i) = page.0.as_ptr() as u64 };
                scratch.push(page);
            }
            dcbaa.0[0] = table.0.as_ptr() as u64;
            scratch.push(table);
        }
        set_reg64(op + DCBAAP, dcbaa.0.as_ptr() as u64);

        let commands = Ring::new();
        set_reg64(op + CRCR, commands.address() | 1);

        // Event Ring + ตารางบอกที่อยู่ (ERST) ของ interrupter 0
        let events = EventRing { memory: zeroed_box(), index: 0, cycle: 1 };
        let mut erst: Box<Small> = zeroed_box();
        let event_address = events.memory.0.as_ptr() as u64;
        erst.0[0..8].copy_from_slice(&event_address.to_le_bytes());
        erst.0[8..12].copy_from_slice(&(RING_SIZE as u32).to_le_bytes());
        let interrupter = runtime + 0x20;
        set_reg(interrupter + 0x08, 1); // ERSTSZ = 1 ตาราง
        set_reg64(interrupter + 0x18, event_address); // ERDP
        set_reg64(interrupter + 0x10, erst.0.as_ptr() as u64); // ERSTBA (เขียนท้ายสุด)

        // เริ่มทำงาน
        set_reg(op + USBCMD, reg(op + USBCMD) | 1);
        if !wait_ms(100, || reg(op + USBSTS) & 1 == 0) {
            return None;
        }
        Some(Xhci {
            op,
            runtime,
            doorbells,
            ctx_size,
            max_ports,
            commands,
            events,
            _erst: erst,
            dcbaa,
            _scratch: scratch,
            devices: Vec::new(),
            command_done: None,
            transfers: Vec::new(),
            slot_ports: [0; 256],
            opening: 0,
            ports: alloc::vec![Port::default(); max_ports + 1],
            lost: Vec::new(),
        })
    }

    // ---------- event ----------

    // อ่าน event ทั้งหมดที่รออยู่: คำสั่งเสร็จ → เก็บไว้ให้คนรอ, รายงานคีย์บอร์ด/เมาส์ → แปลงใส่คิว
    fn poll_events(&mut self) {
        let mut any = false;
        while let Some(event) = self.events.pop() {
            any = true;
            match (event[3] >> 10) & 0x3F {
                33 => self.command_done = Some(event),
                32 => {
                    let slot = (event[3] >> 24) as u8;
                    let dci = ((event[3] >> 16) & 0x1F) as u8;
                    if !self.hid_report(slot, dci, event) && !self.bluetooth_data(slot, dci, event) {
                        self.transfers.push(event);
                    }
                }
                _ => {} // port status change: งาน watch ดูจากรีจิสเตอร์ของช่องเอง
            }
        }
        if any {
            // บอกตัวควบคุมว่าอ่านถึงไหนแล้ว (บิต 3 = ล้างธง "กำลังรอ")
            set_reg64(self.runtime + 0x20 + 0x18, self.events.dequeue_address() | (1 << 3));
        }
    }

    fn ring_doorbell(&self, slot: u8, target: u8) {
        set_reg(self.doorbells + slot as usize * 4, target as u32);
    }

    fn command(&mut self, trb: [u32; 4]) -> Option<[u32; 4]> {
        self.command_done = None;
        self.commands.push(trb);
        self.ring_doorbell(0, 0);
        for _ in 0..200_000 {
            self.poll_events();
            if let Some(event) = self.command_done.take() {
                let code = event[2] >> 24;
                return if code == 1 { Some(event) } else { None };
            }
            delay_us(5);
        }
        None
    }

    // รอการส่งข้อมูลที่ TRB ที่อยู่ trb_address เสร็จ คืน (completion code, จำนวนไบต์ที่ขาด)
    fn wait_transfer(&mut self, slot: u8, dci: u8, ms: u32) -> Option<(u32, u32)> {
        for _ in 0..ms * 50 {
            self.poll_events();
            if let Some(i) = self.transfers.iter().position(|e| (e[3] >> 24) as u8 == slot && ((e[3] >> 16) & 0x1F) as u8 == dci) {
                let event = self.transfers.remove(i);
                return Some((event[2] >> 24, event[2] & 0xFF_FFFF));
            }
            let port = self.slot_ports[slot as usize] as usize;
            if port > 0 && reg(self.port_address(port)) & PORT_CONNECTED == 0 {
                return None; // ถูกดึงออกไปแล้ว ไม่ต้องรอจนหมดเวลา
            }
            delay_us(20);
        }
        None
    }

    // ---------- อุปกรณ์ ----------

    fn port_address(&self, port: usize) -> usize {
        self.op + PORTS + (port - 1) * 0x10
    }

    fn scan_ports(&mut self) {
        for port in 1..=self.max_ports {
            let address = self.port_address(port);
            let status = reg(address);
            if status & PORT_POWER == 0 {
                set_reg(address, (status & PORT_WRITE_MASK) | PORT_POWER);
                delay_ms(20);
            }
            set_reg(address, (reg(address) & PORT_WRITE_MASK) | PORT_CONNECT_CHANGE);
            if reg(address) & PORT_CONNECTED != 0 {
                self.open_port(port, false);
            }
        }
    }

    // เริ่มคุยกับอุปกรณ์ที่ช่องนี้ reset = เคยคุยแล้วพัง บังคับให้เริ่มใหม่
    fn open_port(&mut self, port: usize, reset: bool) -> bool {
        let address = self.port_address(port);
        if reset || reg(address) & PORT_ENABLED == 0 {
            // USB 2: ต้อง reset ช่องก่อนถึงจะใช้ได้ (USB 3 เปิดเองหลังเจรจาสาย)
            let status = reg(address);
            set_reg(address, (status & PORT_WRITE_MASK) | PORT_RESET);
            wait_ms(200, || reg(address) & PORT_RESET_CHANGE != 0);
            let status = reg(address);
            set_reg(address, (status & PORT_WRITE_MASK) | PORT_RESET_CHANGE);
            delay_ms(20); // ให้อุปกรณ์พักหลัง reset ตามสเปก
        }
        let status = reg(address);
        if status & PORT_ENABLED == 0 {
            return false;
        }
        let speed = ((status >> 10) & 0xF) as u8;
        self.opening = 0;
        self.add(Place { root: port as u8, ..Place::default() }, speed)
    }

    fn add(&mut self, place: Place, speed: u8) -> bool {
        self.opening = 0;
        match self.attach(place, speed) {
            Some(device) => {
                self.devices.push(device);
                true
            }
            None => {
                self.release_slot(self.opening);
                false
            }
        }
    }

    // ---------- hub ----------

    // คำสั่งถึงรูหนึ่งของ hub: 3 = ตั้ง, 1 = ล้าง  feature: 4 รีเซ็ต, 8 จ่ายไฟ, 16+ ธง "มีการเปลี่ยน"
    fn hub_feature(&mut self, hub: &mut Device, request: u8, feature: u16, port: usize) -> Option<()> {
        self.control(hub, 0x23, request, feature, port as u16, None)
    }

    // สถานะของรู: บิต 0 มีของเสียบ, 1 ใช้ได้แล้ว, 4 กำลังรีเซ็ต, 9 ช้า, 10 เร็ว, 16+ = อะไรเปลี่ยนไปบ้าง
    fn hub_status(&mut self, hub: &mut Device, port: usize) -> Option<u32> {
        let mut buffer: Box<Small> = zeroed_box();
        self.control(hub, 0xA3, 0, 0, port as u16, Some((&mut buffer.0[..4], true)))?;
        Some(u32::from_le_bytes([buffer.0[0], buffer.0[1], buffer.0[2], buffer.0[3]]))
    }

    fn check_hubs(&mut self, news: &mut Vec<News>) {
        let slots: Vec<u8> = self.devices.iter().filter(|d| matches!(d.kind, Kind::Hub { .. })).map(|d| d.slot).collect();
        for slot in slots {
            let Some(index) = self.devices.iter().position(|d| d.slot == slot) else { continue }; // หายไปพร้อม hub ตัวแม่แล้ว
            let mut hub = self.devices.swap_remove(index);
            let count = if let Kind::Hub { ports, .. } = &hub.kind { ports.len() } else { 0 };
            for port in 1..=count {
                if self.check_hub_port(&mut hub, port, news).is_none() {
                    break; // hub ไม่ตอบ: เดี๋ยวรูที่ตัวเครื่องจะบอกเองว่ามันถูกถอด
                }
            }
            self.devices.push(hub);
        }
    }

    fn check_hub_port(&mut self, hub: &mut Device, port: usize, news: &mut Vec<News>) -> Option<()> {
        let now = crate::pic::ticks();
        let status = self.hub_status(hub, port)?;
        let (connected, changed) = (status & 1 != 0, status & 1 << 16 != 0);
        if changed {
            self.hub_feature(hub, 1, 16, port)?;
        }
        let known = self.devices.iter().find(|d| d.place.hub == hub.slot && d.place.hub_port as usize == port).map(|d| (d.slot, d.broken));
        if let Some((slot, broken)) = known {
            if connected && !changed && !broken {
                return Some(());
            }
            self.detach_tree(slot, news);
        }
        let Kind::Hub { usb3, ports } = &mut hub.kind else { return None };
        let usb3 = *usb3;
        let p = &mut ports[port - 1];
        if changed && now > 0 {
            *p = Port { since: now + 15, tries: 0 }; // ตอนบูตนาฬิกายังไม่เดิน และเสียบไว้นานแล้ว ไม่ต้องรอ
        }
        if !connected || now < p.since || p.tries >= 3 {
            return Some(());
        }
        *p = Port { since: now + 50, tries: p.tries + 1 };
        if status & 2 == 0 || p.tries > 1 || known.is_some() {
            self.hub_feature(hub, 3, 4, port)?;
            for _ in 0..40 {
                delay_ms(5);
                if self.hub_status(hub, port)? & 1 << 4 == 0 {
                    break;
                }
            }
            self.hub_feature(hub, 1, 20, port)?;
            delay_ms(20);
        }
        let status = self.hub_status(hub, port)?;
        if status & 2 == 0 {
            return Some(());
        }
        let speed = match status {
            _ if usb3 => 4,
            s if s & 1 << 9 != 0 => 2,
            s if s & 1 << 10 != 0 => 3,
            _ => 1,
        };
        let from = hub.place;
        let place = Place {
            root: from.root,
            route: from.route | (port.min(15) as u32) << (4 * from.depth),
            depth: from.depth + 1,
            hub: hub.slot,
            hub_port: port as u8,
            translator: if speed >= 3 { (0, 0) } else if hub.speed == 3 { (hub.slot, port as u8) } else { from.translator },
        };
        if place.depth <= 5 && self.add(place, speed) {
            if let Kind::Hub { ports, .. } = &mut hub.kind {
                ports[port - 1].tries = 0;
            }
            self.tell(news);
        }
        Some(())
    }

    // ข่าวของอุปกรณ์ที่เพิ่งเพิ่ม
    fn tell(&self, news: &mut Vec<News>) {
        match self.devices.last() {
            Some(Device { kind: Kind::Storage { sectors, .. }, drive, .. }) if *sectors > 0 => news.push(News::Drive(*drive)),
            Some(Device { kind: Kind::Bluetooth { .. }, .. }) => news.push(News::Bluetooth),
            _ => {}
        }
    }

    // ถอดอุปกรณ์นี้ และถ้าเป็น hub ก็ทุกอย่างที่ต่ออยู่กับมัน (ลูกก่อนแม่)
    fn detach_tree(&mut self, slot: u8, news: &mut Vec<News>) {
        while let Some(child) = self.devices.iter().find(|d| d.place.hub == slot).map(|d| d.slot) {
            self.detach_tree(child, news);
        }
        if let Some(index) = self.devices.iter().position(|d| d.slot == slot) {
            self.detach(index, news);
        }
    }

    // คืนช่องอุปกรณ์ให้ตัวควบคุม (Disable Slot): หลังจากนี้มันไม่แตะหน่วยความจำของอุปกรณ์นั้นอีก
    fn release_slot(&mut self, slot: u8) -> bool {
        if slot == 0 {
            return true;
        }
        let done = self.command([0, 0, 0, (10 << 10) | ((slot as u32) << 24)]).is_some();
        self.dcbaa.0[slot as usize] = 0;
        self.slot_ports[slot as usize] = 0;
        self.transfers.retain(|e| (e[3] >> 24) as u8 != slot);
        done
    }

    // อุปกรณ์หายไป (หรือต้องเริ่มใหม่)
    fn detach(&mut self, index: usize, news: &mut Vec<News>) {
        let device = self.devices.swap_remove(index);
        match &device.kind {
            // แป้นที่กดค้างอยู่ตอนดึงสาย: ปล่อยให้ ไม่งั้น Shift/Ctrl ค้างตลอด
            Kind::Keyboard { previous, .. } => keyboard_report(previous, &[0; 8]),
            Kind::Mouse { .. } => INPUT.lock().push_back(Input::Mouse(MouseEvent { dx: 0, dy: 0, wheel: 0, buttons: Buttons { left: false, right: false, middle: false } })),
            Kind::Storage { sectors, .. } => {
                self.lost.retain(|l| l.identity != device.identity);
                self.lost.push(Lost { identity: device.identity.clone(), sectors: *sectors, drive: device.drive, at: crate::pic::ticks() });
                news.push(News::Gone(device.drive));
            }
            _ => {}
        }
        serial_println!("usb: port {} is empty now", device.place);
        if !self.release_slot(device.slot) {
            core::mem::forget(device); // ตัวควบคุมไม่ตอบ: อาจยังเขียนหน่วยความจำก้อนนี้อยู่ ยอมเสียไปดีกว่าให้คนอื่นใช้
        }
    }

    // เทียบสิ่งที่ต่ออยู่จริงกับที่เรารู้จัก (งาน watch เรียก 5 ครั้งต่อวินาที)
    fn check_ports(&mut self, news: &mut Vec<News>) {
        self.poll_events();
        let now = crate::pic::ticks();
        for port in 1..=self.max_ports {
            let address = self.port_address(port);
            let status = reg(address);
            if status == u32::MAX {
                return; // ตัวควบคุมหายไปจากบัส
            }
            let connected = status & PORT_CONNECTED != 0;
            let changed = status & PORT_CONNECT_CHANGE != 0; // ถอดแล้วเสียบใหม่เร็วกว่าที่เราดู ก็ยังเห็นจากบิตนี้
            if changed {
                set_reg(address, (status & PORT_WRITE_MASK) | PORT_CONNECT_CHANGE);
                self.ports[port] = Port { since: now + 15, tries: 0 };
            }
            let known = self.devices.iter().find(|d| d.place.root as usize == port && d.place.hub == 0).map(|d| (d.slot, d.broken));
            let mut reset = false;
            if let Some((slot, broken)) = known {
                reset = broken;
                if connected && !changed && !reset {
                    continue;
                }
                self.detach_tree(slot, news);
            }
            let p = self.ports[port];
            if !connected || now < p.since || p.tries >= 3 {
                continue;
            }
            self.ports[port] = Port { since: now + 50, tries: p.tries + 1 };
            if self.open_port(port, reset || p.tries > 0) {
                self.ports[port].tries = 0;
                self.tell(news);
            }
        }
        self.check_hubs(news);
    }

    fn input_ctx(&self, device: &Device, index: usize) -> *mut u32 {
        unsafe { device.input.0.as_ptr().add(index * self.ctx_size) as *mut u32 }
    }

    fn attach(&mut self, place: Place, speed: u8) -> Option<Device> {
        let port = place; // สำหรับข้อความ
        let event = self.command([0, 0, 0, 9 << 10])?; // Enable Slot
        let slot = (event[3] >> 24) as u8;
        self.opening = slot;
        self.slot_ports[slot as usize] = place.root;
        let mut device = Device { slot, place, speed, broken: false, drive: 0, identity: Vec::new(), ep0: Ring::new(), input: zeroed_box(), output: zeroed_box(), kind: Kind::Other };
        self.dcbaa.0[slot as usize] = device.output.0.as_ptr() as u64;
        // ขนาด packet แรกของ endpoint 0 ตามความเร็ว (ความเร็ว 1 = Full, 2 = Low, 3 = High, 4+ = Super)
        let mut max_packet = match speed {
            2 => 8,
            1 => 8,
            3 => 64,
            _ => 512,
        };
        unsafe {
            let control = self.input_ctx(&device, 0);
            *control.add(1) = 0b11; // เพิ่ม slot context (A0) + endpoint 0 (A1)
            let slot_ctx = self.input_ctx(&device, 1);
            *slot_ctx = (1 << 27) | ((speed as u32) << 20) | place.route;
            *slot_ctx.add(1) = (place.root as u32) << 16;
            *slot_ctx.add(2) = place.translator.0 as u32 | (place.translator.1 as u32) << 8;
            let ep0 = self.input_ctx(&device, 2);
            *ep0.add(1) = (3 << 1) | (4 << 3) | (max_packet << 16); // ลองผิดได้ 3 ครั้ง, ชนิด control
            let ring = device.ep0.address() | 1;
            *ep0.add(2) = ring as u32;
            *ep0.add(3) = (ring >> 32) as u32;
            *ep0.add(4) = 8;
        }
        let input = device.input.0.as_ptr() as u64;
        self.command([input as u32, (input >> 32) as u32, 0, (11 << 10) | ((slot as u32) << 24)])?; // Address Device
        delay_ms(5);

        let mut buffer: Box<Small> = zeroed_box();
        // อ่าน 8 ไบต์แรกของ device descriptor เพื่อรู้ขนาด packet จริงของ endpoint 0
        self.control(&mut device, 0x80, 6, 0x0100, 0, Some((&mut buffer.0[..8], true)))?;
        let real = if speed >= 4 { 1u32 << buffer.0[7] } else { buffer.0[7] as u32 };
        if real != max_packet && real >= 8 {
            max_packet = real;
            unsafe {
                let control = self.input_ctx(&device, 0);
                *control.add(1) = 0b10; // แก้เฉพาะ endpoint 0
                let ep0 = self.input_ctx(&device, 2);
                *ep0.add(1) = (3 << 1) | (4 << 3) | (max_packet << 16);
            }
            self.command([input as u32, (input >> 32) as u32, 0, (13 << 10) | ((slot as u32) << 24)])?; // Evaluate Context
        }

        // configuration descriptor (ทั้งก้อน: config + interface + endpoint ทุกตัว)
        let mut config = alloc::vec![0u8; 512];
        let mut big: Box<Big> = zeroed_box();
        self.control(&mut device, 0x80, 6, 0x0200, 0, Some((&mut big.0[..9], true)))?;
        let total = (u16::from_le_bytes([big.0[2], big.0[3]]) as usize).min(512);
        self.control(&mut device, 0x80, 6, 0x0200, 0, Some((&mut big.0[..total], true)))?;
        config[..total].copy_from_slice(&big.0[..total]);
        let config_value = config[5];

        // หา interface ที่เรารู้จัก
        let mut at = 0;
        let mut found: Option<(u8, u8, u8)> = None; // (class, protocol, interface)
        let mut endpoints: Vec<(u8, u8, u16, u8)> = Vec::new(); // (ที่อยู่, ชนิด, ขนาด packet, interval)
        while at + 2 <= total {
            let length = config[at] as usize;
            if length < 2 || at + length > total {
                break;
            }
            match config[at + 1] {
                4 if found.is_some() && !endpoints.is_empty() => break, // endpoint ถัดไปเป็นของ interface อื่น
                4 => {
                    let (class, sub, protocol) = (config[at + 5], config[at + 6], config[at + 7]);
                    let known = (class == 3 && sub == 1 && (protocol == 1 || protocol == 2)) || (class == 8 && sub == 6 && protocol == 0x50) || (class == 0xE0 && sub == 1 && protocol == 1) || class == 9;
                    if known && found.is_none() {
                        found = Some((class, protocol, config[at + 2]));
                        endpoints.clear();
                    }
                }
                5 if found.is_some() && endpoints.len() < 4 => {
                    let size = u16::from_le_bytes([config[at + 4], config[at + 5]]) & 0x7FF;
                    endpoints.push((config[at + 2], config[at + 3] & 3, size, config[at + 6]));
                }
                _ => {}
            }
            at += length;
        }
        let Some((class, protocol, interface)) = found else {
            serial_println!("usb: port {} device not supported (keyboard, mouse, USB drives, hubs and Bluetooth only)", port);
            return Some(device);
        };
        // Set Configuration
        self.control(&mut device, 0x00, 9, config_value as u16, 0, None)?;

        if class == 3 {
            // HID: ขอ boot protocol (0) และไม่ต้องส่งรายงานซ้ำถ้าไม่มีอะไรเปลี่ยน (Set Idle 0)
            let _ = self.control(&mut device, 0x21, 0x0B, 0, interface as u16, None);
            let _ = self.control(&mut device, 0x21, 0x0A, 0, interface as u16, None);
            let &(address, _, size, interval) = endpoints.iter().find(|e| e.0 & 0x80 != 0 && e.1 == 3)?;
            let dci = (address & 0xF) * 2 + 1;
            let ring = Ring::new();
            self.configure(&device, &[(dci, 7, size, interval, ring.address())], speed)?;
            let buffer: Box<Small> = zeroed_box();
            device.kind = if protocol == 1 {
                serial_println!("usb: port {} keyboard", port);
                Kind::Keyboard { dci, ring, buffer, previous: [0; 8] }
            } else {
                serial_println!("usb: port {} mouse", port);
                Kind::Mouse { dci, ring, buffer }
            };
            self.queue_report(&mut device);
        } else if class == 9 {
            // ถามจำนวนรู แล้วบอกตัวควบคุมว่านี่คือ hub (มันต้องรู้เพื่อส่งข้อมูลผ่าน)
            let usb3 = speed >= 4;
            if usb3 {
                self.control(&mut device, 0x20, 0x0C, place.depth as u16, 0, None)?; // อยู่ชั้นที่เท่าไร
            }
            self.control(&mut device, 0xA0, 6, if usb3 { 0x2A00 } else { 0x2900 }, 0, Some((&mut buffer.0[..8], true)))?;
            let (count, wait) = (buffer.0[2].min(15) as usize, buffer.0[5] as u32 * 2);
            let think = (buffer.0[3] >> 5 & 3) as u32;
            unsafe {
                core::ptr::write_bytes(device.input.0.as_ptr() as *mut u8, 0, 4096);
                *self.input_ctx(&device, 0).add(1) = 1;
                let slot_ctx = self.input_ctx(&device, 1);
                core::ptr::copy_nonoverlapping(device.output.0.as_ptr() as *const u32, slot_ctx, 3);
                *slot_ctx |= 1 << 26;
                *slot_ctx.add(1) = *slot_ctx.add(1) & 0x00FF_FFFF | (count as u32) << 24;
                if speed == 3 {
                    *slot_ctx.add(2) |= think << 16;
                }
            }
            self.command([input as u32, (input >> 32) as u32, 0, (12 << 10) | ((slot as u32) << 24)])?;
            for p in 1..=count {
                self.hub_feature(&mut device, 3, 8, p)?; // จ่ายไฟ
            }
            delay_ms(wait.max(100));
            serial_println!("usb: port {} hub with {} ports", port, count);
            device.kind = Kind::Hub { usb3, ports: alloc::vec![Port::default(); count] };
        } else if class == 0xE0 {
            let &(event_ep, _, event_size, interval) = endpoints.iter().find(|e| e.0 & 0x80 != 0 && e.1 == 3)?;
            let &(in_ep, _, in_size, _) = endpoints.iter().find(|e| e.0 & 0x80 != 0 && e.1 == 2)?;
            let &(out_ep, _, out_size, _) = endpoints.iter().find(|e| e.0 & 0x80 == 0 && e.1 == 2)?;
            let mut events = Listener::new((event_ep & 0xF) * 2 + 1, event_size);
            let mut acl = Listener::new((in_ep & 0xF) * 2 + 1, in_size);
            let (out_dci, out_ring) = ((out_ep & 0xF) * 2, Ring::new());
            self.configure(
                &device,
                &[(events.dci, 7, event_size, interval, events.ring.address()), (acl.dci, 6, in_size, 0, acl.ring.address()), (out_dci, 2, out_size, 0, out_ring.address())],
                speed,
            )?;
            for i in 0..LISTEN {
                events.queue(i);
                acl.queue(i);
            }
            self.ring_doorbell(slot, events.dci);
            self.ring_doorbell(slot, acl.dci);
            device.kind = Kind::Bluetooth { events, acl, out_dci, out_ring };
            serial_println!("usb: port {} Bluetooth adapter", port);
        } else {
            // Mass Storage: endpoint bulk เข้าและออก
            let &(in_address, _, in_size, _) = endpoints.iter().find(|e| e.0 & 0x80 != 0 && e.1 == 2)?;
            let &(out_address, _, out_size, _) = endpoints.iter().find(|e| e.0 & 0x80 == 0 && e.1 == 2)?;
            let in_dci = (in_address & 0xF) * 2 + 1;
            let out_dci = (out_address & 0xF) * 2;
            let in_ring = Ring::new();
            let out_ring = Ring::new();
            self.configure(&device, &[(in_dci, 6, in_size, 0, in_ring.address()), (out_dci, 2, out_size, 0, out_ring.address())], speed)?;
            device.kind = Kind::Storage { in_dci, in_ring, out_dci, out_ring, buffer: big, tag: 1, sectors: 0 };
            device.identity = self.identity(&mut device);
            let sectors = self.storage_start(&mut device);
            serial_println!("usb: port {} USB drive, {} MB", port, sectors as u64 * 512 >> 20);
            if let Kind::Storage { sectors: s, .. } = &mut device.kind {
                *s = sectors;
            }
            let now = crate::pic::ticks();
            let same = self.lost.iter().position(|l| l.identity == device.identity && l.sectors == sectors && now - l.at < SAME_DRIVE);
            device.drive = match same {
                Some(i) => self.lost.swap_remove(i).drive,
                None => NEXT_DRIVE.fetch_add(1, Ordering::Relaxed),
            };
        }
        Some(device)
    }

    // ยี่ห้อ + รุ่น + หมายเลขเครื่อง ไม่มีหมายเลข (ของถูกบางอัน) = ใช้รูเสียบแทน ต้องกลับรูเดิมถึงนับว่าอันเดิม
    fn identity(&mut self, device: &mut Device) -> Vec<u8> {
        let place = [&[device.place.root][..], &device.place.route.to_le_bytes()].concat();
        let mut buffer: Box<Small> = zeroed_box();
        if self.control(device, 0x80, 6, 0x0100, 0, Some((&mut buffer.0[..18], true))).is_none() {
            return place;
        }
        let mut out = buffer.0[8..14].to_vec();
        let serial = buffer.0[16];
        buffer.0.fill(0);
        let found = serial != 0 && self.control(device, 0x80, 6, 0x0300 | serial as u16, 0x0409, Some((&mut buffer.0[..64], true))).is_some();
        let length = (buffer.0[0] as usize).min(64);
        if found && length > 2 {
            out.extend_from_slice(&buffer.0[2..length]);
        } else {
            out.extend(place);
        }
        out
    }

    // Configure Endpoint: (dci, ชนิด, ขนาด packet, interval จาก descriptor, ที่อยู่วง)
    fn configure(&mut self, device: &Device, endpoints: &[(u8, u32, u16, u8, u64)], speed: u8) -> Option<()> {
        let max_dci = endpoints.iter().map(|e| e.0).max()? as u32;
        unsafe {
            core::ptr::write_bytes(device.input.0.as_ptr() as *mut u8, 0, 4096);
            let control = self.input_ctx(device, 0);
            let mut add = 1u32; // slot context
            for e in endpoints {
                add |= 1 << e.0;
            }
            *control.add(1) = add;
            // slot context: ก๊อปของเดิมจาก output แล้วแก้จำนวน context
            let slot_ctx = self.input_ctx(device, 1);
            core::ptr::copy_nonoverlapping(device.output.0.as_ptr() as *const u32, slot_ctx, 8);
            *slot_ctx = (*slot_ctx & !(0x1F << 27)) | (max_dci << 27);
            for &(dci, kind, size, interval, ring) in endpoints {
                let ep = self.input_ctx(device, 1 + dci as usize);
                // interval ในหน่วย 2^n x 125 ไมโครวินาที
                let exponent = if kind == 7 {
                    if speed >= 3 {
                        (interval.max(1) - 1).min(15) as u32
                    } else {
                        let frames = (interval.max(1) as u32) * 8;
                        (31 - frames.leading_zeros()).clamp(3, 10)
                    }
                } else {
                    0
                };
                *ep = exponent << 16;
                *ep.add(1) = (3 << 1) | (kind << 3) | ((size as u32) << 16);
                let pointer = ring | 1;
                *ep.add(2) = pointer as u32;
                *ep.add(3) = (pointer >> 32) as u32;
                *ep.add(4) = (size as u32) | ((size as u32) << 16);
            }
        }
        let input = device.input.0.as_ptr() as u64;
        self.command([input as u32, (input >> 32) as u32, 0, (12 << 10) | ((device.slot as u32) << 24)]).map(|_| ())
    }

    // ส่งคำสั่งทาง endpoint 0 (setup → data → status) data = (buffer, true ถ้ารับเข้า)
    fn control(&mut self, device: &mut Device, request_type: u8, request: u8, value: u16, index: u16, data: Option<(&mut [u8], bool)>) -> Option<()> {
        let length = data.as_ref().map_or(0, |d| d.0.len()) as u32;
        let transfer = match &data {
            None => 0,
            Some((_, true)) => 3,
            Some((_, false)) => 2,
        };
        device.ep0.push([
            request_type as u32 | (request as u32) << 8 | (value as u32) << 16,
            index as u32 | length << 16,
            8,
            (2 << 10) | (1 << 6) | (transfer << 16),
        ]);
        let mut status_in = 1;
        if let Some((buffer, input)) = &data {
            let address = buffer.as_ptr() as u64;
            device.ep0.push([address as u32, (address >> 32) as u32, length, (3 << 10) | ((*input as u32) << 16)]);
            if *input {
                status_in = 0;
            }
        }
        device.ep0.push([0, 0, 0, (4 << 10) | (1 << 5) | (status_in << 16)]);
        self.ring_doorbell(device.slot, 1);
        let (code, _) = self.wait_transfer(device.slot, 1, 1000)?;
        if code == 1 || code == 13 { Some(()) } else { None } // 1 = สำเร็จ, 13 = ได้ข้อมูลน้อยกว่าที่ขอ (ปกติ)
    }

    // ---------- คีย์บอร์ด/เมาส์ ----------

    fn queue_report(&self, device: &mut Device) {
        let (dci, ring, buffer) = match &mut device.kind {
            Kind::Keyboard { dci, ring, buffer, .. } => (*dci, ring, buffer),
            Kind::Mouse { dci, ring, buffer } => (*dci, ring, buffer),
            _ => return,
        };
        let address = buffer.0.as_ptr() as u64;
        // Normal TRB (ชนิด 1) + IOC (บิต 5 แจ้งเมื่อเสร็จ) + ISP (บิต 2 แจ้งแม้ได้ไม่ครบ)
        ring.push([address as u32, (address >> 32) as u32, 8, (1 << 10) | (1 << 5) | (1 << 2)]);
        self.ring_doorbell(device.slot, dci);
    }

    // event นี้เป็นรายงานจากคีย์บอร์ด/เมาส์ไหม ถ้าใช่: แปลงแล้วขอรายงานถัดไป
    fn hid_report(&mut self, slot: u8, dci: u8, event: [u32; 4]) -> bool {
        let Some(index) = self.devices.iter().position(|d| {
            d.slot == slot
                && match &d.kind {
                    Kind::Keyboard { dci: e, .. } | Kind::Mouse { dci: e, .. } => *e == dci,
                    _ => false,
                }
        }) else {
            return false;
        };
        let code = event[2] >> 24;
        let length = 8usize.saturating_sub((event[2] & 0xFF_FFFF) as usize);
        let mut device = self.devices.swap_remove(index);
        if code == 1 || code == 13 {
            match &mut device.kind {
                Kind::Keyboard { buffer, previous, .. } => {
                    let mut report = [0u8; 8];
                    report.copy_from_slice(&buffer.0[..8]);
                    keyboard_report(previous, &report);
                    *previous = report;
                }
                Kind::Mouse { buffer, .. } if length >= 3 => {
                    let b = &buffer.0;
                    let event = MouseEvent {
                        dx: b[1] as i8 as i32,
                        dy: -(b[2] as i8 as i32), // USB: บวก = ลง, ของเรา: บวก = ขึ้น
                        wheel: if length >= 4 { -(b[3] as i8 as i32) } else { 0 },
                        buttons: Buttons { left: b[0] & 1 != 0, right: b[0] & 2 != 0, middle: b[0] & 4 != 0 },
                    };
                    INPUT.lock().push_back(Input::Mouse(event));
                }
                _ => {}
            }
        }
        if code == 1 || code == 13 {
            self.queue_report(&mut device);
        } else {
            device.broken = true; // ขอรายงานต่อบนท่อที่หยุดแล้วไม่ได้ผล: ถอด หรือให้ watch เริ่มใหม่
        }
        self.devices.push(device);
        true
    }

    // ---------- อะแดปเตอร์ Bluetooth ----------

    // packet ที่อะแดปเตอร์ส่งมา: ใส่คิวให้ bluetooth.rs แล้ววาง buffer ใบเดิมกลับเข้าวง
    fn bluetooth_data(&mut self, slot: u8, dci: u8, event: [u32; 4]) -> bool {
        let Some(device) = self.devices.iter_mut().find(|d| d.slot == slot) else { return false };
        let Kind::Bluetooth { events, acl, .. } = &mut device.kind else { return false };
        let is_event = events.dci == dci;
        let listener = if is_event {
            events
        } else if acl.dci == dci {
            acl
        } else {
            return false;
        };
        let code = event[2] >> 24;
        if code != 1 && code != 13 {
            return true; // ท่อเสีย/อุปกรณ์หาย: ไม่วางใบใหม่ (วางไปก็พังวน)
        }
        let i = listener.next;
        listener.next = (i + 1) % LISTEN;
        let length = listener.size.saturating_sub(event[2] & 0xFF_FFFF) as usize;
        if length > 0 {
            let mut inbox = BLUETOOTH_IN.lock();
            if inbox.len() < 512 {
                inbox.push_back((is_event, listener.buffers[i].0[..length].to_vec()));
            }
        }
        listener.queue(i);
        self.ring_doorbell(slot, dci);
        true
    }

    // ส่งคำสั่ง HCI (ทาง endpoint 0) หรือข้อมูล ACL (ทางท่อ bulk)
    fn bluetooth_send(&mut self, data: &mut [u8], command: bool) -> Option<()> {
        let index = self.devices.iter().position(|d| matches!(d.kind, Kind::Bluetooth { .. }))?;
        let mut device = self.devices.swap_remove(index);
        let slot = device.slot;
        let result = if command {
            self.control(&mut device, 0x20, 0, 0, 0, Some((data, false)))
        } else if let Kind::Bluetooth { out_dci, out_ring, .. } = &mut device.kind {
            let (dci, address) = (*out_dci, data.as_ptr() as u64);
            out_ring.push([address as u32, (address >> 32) as u32, data.len() as u32, (1 << 10) | (1 << 5)]);
            self.ring_doorbell(slot, dci);
            self.wait_transfer(slot, dci, 500).filter(|r| r.0 == 1).map(|_| ())
        } else {
            None
        };
        self.devices.push(device);
        // ข้อมูลขาเข้าที่มาถึงระหว่างที่อุปกรณ์ไม่อยู่ในรายการ ถูกพักไว้ใน transfers: เอามาส่งต่อตอนนี้
        let (mine, others): (Vec<_>, Vec<_>) = core::mem::take(&mut self.transfers).into_iter().partition(|e| (e[3] >> 24) as u8 == slot);
        self.transfers = others;
        for event in mine {
            self.bluetooth_data(slot, ((event[3] >> 16) & 0x1F) as u8, event);
        }
        result
    }

    // ---------- แฟลชไดรฟ์ (Bulk-Only Transport + SCSI) ----------

    fn storage_start(&mut self, device: &mut Device) -> u32 {
        // บางอันต้องรอสักพักกว่าจะพร้อม: ลอง TEST UNIT READY หลายครั้ง
        for _ in 0..20 {
            if self.scsi(device, &[0x00, 0, 0, 0, 0, 0], 0, false).is_some() {
                break;
            }
            delay_ms(50);
        }
        // READ CAPACITY(10): ตอบ sector สุดท้าย + ขนาด sector (big endian)
        let mut capacity = [0u8; 8];
        if self.scsi(device, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, false).is_none() {
            return 0;
        }
        if let Kind::Storage { buffer, .. } = &device.kind {
            capacity.copy_from_slice(&buffer.0[..8]);
        }
        let last = u32::from_be_bytes([capacity[0], capacity[1], capacity[2], capacity[3]]);
        let block = u32::from_be_bytes([capacity[4], capacity[5], capacity[6], capacity[7]]);
        if block != 512 {
            serial_println!("usb: drive uses {}-byte sectors, not supported", block);
            return 0;
        }
        last.saturating_add(1)
    }

    // ส่งคำสั่ง SCSI หนึ่งคำสั่ง ข้อมูลอยู่ใน buffer ของอุปกรณ์ (length ไบต์) write = ส่งออกไปที่ไดรฟ์
    fn scsi(&mut self, device: &mut Device, command: &[u8], length: usize, write: bool) -> Option<()> {
        let slot = device.slot;
        let Kind::Storage { in_dci, out_dci, out_ring, tag, .. } = &mut device.kind else { return None };
        let (in_dci, out_dci) = (*in_dci, *out_dci);
        *tag = tag.wrapping_add(1);
        // ซองคำสั่ง CBW 31 ไบต์ วางท้าย buffer ใหญ่ (ส่วนต้นเป็นข้อมูล)
        let mut cbw = [0u8; 31];
        cbw[0..4].copy_from_slice(b"USBC");
        cbw[4..8].copy_from_slice(&tag.to_le_bytes());
        cbw[8..12].copy_from_slice(&(length as u32).to_le_bytes());
        cbw[12] = if write { 0 } else { 0x80 };
        cbw[14] = command.len() as u8;
        cbw[15..15 + command.len()].copy_from_slice(command);
        let mut envelope: Box<Small> = zeroed_box();
        envelope.0[..31].copy_from_slice(&cbw);
        let address = envelope.0.as_ptr() as u64;
        out_ring.push([address as u32, (address >> 32) as u32, 31, (1 << 10) | (1 << 5)]);
        self.ring_doorbell(slot, out_dci);
        let (code, _) = self.wait_transfer(slot, out_dci, 2000)?;
        if code != 1 {
            return None;
        }
        let Kind::Storage { in_ring, out_ring, buffer, .. } = &mut device.kind else { return None };
        if length > 0 {
            let data = buffer.0.as_ptr() as u64;
            let (ring, dci) = if write { (out_ring, out_dci) } else { (in_ring, in_dci) };
            ring.push([data as u32, (data >> 32) as u32, length as u32, (1 << 10) | (1 << 5) | (1 << 2)]);
            self.ring_doorbell(slot, dci);
            let (code, _) = self.wait_transfer(slot, dci, 5000)?;
            if code != 1 && code != 13 {
                return None;
            }
        }
        // ซองตอบ CSW 13 ไบต์: "USBS" + tag + ที่ขาด + สถานะ (0 = สำเร็จ)
        let Kind::Storage { in_ring, .. } = &mut device.kind else { return None };
        envelope.0[..16].fill(0);
        in_ring.push([address as u32, (address >> 32) as u32, 13, (1 << 10) | (1 << 5) | (1 << 2)]);
        self.ring_doorbell(slot, in_dci);
        let (code, _) = self.wait_transfer(slot, in_dci, 2000)?;
        if (code != 1 && code != 13) || &envelope.0[0..4] != b"USBS" || envelope.0[12] != 0 {
            return None;
        }
        Some(())
    }

    fn storage_io(&mut self, drive: u32, lba: u32, data: &mut [u8], write: bool) -> Option<()> {
        let index = self.devices.iter().position(|d| d.drive == drive && !d.broken)?;
        let mut device = self.devices.swap_remove(index);
        let mut result = Some(());
        for (i, chunk) in data.chunks_mut(65536).enumerate() {
            let at = lba + (i * 128) as u32;
            let count = (chunk.len() / 512) as u16;
            let opcode = if write { 0x2A } else { 0x28 }; // WRITE(10) / READ(10)
            let a = at.to_be_bytes();
            let c = count.to_be_bytes();
            let command = [opcode, 0, a[0], a[1], a[2], a[3], 0, c[0], c[1], 0];
            if write {
                if let Kind::Storage { buffer, .. } = &mut device.kind {
                    buffer.0[..chunk.len()].copy_from_slice(chunk);
                }
            }
            if self.scsi(&mut device, &command, chunk.len(), write).is_none() {
                device.broken = true;
                result = None;
                break;
            }
            if !write {
                if let Kind::Storage { buffer, .. } = &device.kind {
                    chunk.copy_from_slice(&buffer.0[..chunk.len()]);
                }
            }
        }
        self.devices.push(device);
        result
    }
}

// BIOS ใช้ USB อยู่ (แกล้งเป็น PS/2): ขอคืนผ่าน extended capability ชนิด 1 (USB Legacy Support)
fn take_from_bios(base: usize, cparams: u32) {
    let mut offset = ((cparams >> 16) as usize) * 4;
    while offset != 0 {
        let address = base + offset;
        let cap = reg(address);
        if cap & 0xFF == 1 {
            set_reg(address, cap | (1 << 24)); // OS ขอเป็นเจ้าของ
            wait_ms(1000, || reg(address) & (1 << 16) == 0); // รอ BIOS ปล่อย
            // ปิด SMI ของ BIOS (บิต 0, 4, 13-15) และล้างธงที่ค้าง (บิต 29-31 เขียน 1 = ล้าง)
            set_reg(address + 4, (reg(address + 4) & !0x0000_E011) | 0xE000_0000);
            return;
        }
        let next = ((cap >> 8) & 0xFF) as usize * 4;
        if next == 0 {
            break;
        }
        offset += next;
    }
}

// ---------- แปลงรายงานคีย์บอร์ด USB → รหัสแป้น PS/2 ----------

// รหัส PS/2 set 1 ของแป้น USB usage 0x04.. (0 = ไม่รองรับ, 0xE0xx = แป้นที่ต้องมี E0 นำหน้า)
const USAGE_TO_SET1: [u16; 0x64] = [
    0, 0, 0, 0, // 0x00-0x03
    0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19, // a-p
    0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C, // q-z
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, // 1-0
    0x1C, 0x01, 0x0E, 0x0F, 0x39, 0x0C, 0x0D, 0x1A, 0x1B, 0x2B, 0x2B, 0x27, 0x28, 0x29, 0x33, 0x34, 0x35, 0x3A, // Enter .. Caps
    0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58, // F1-F12
    0xE037, 0x46, 0, 0xE052, 0xE047, 0xE049, 0xE053, 0xE04F, 0xE051, // PrtSc ScrLk Pause Ins Home PgUp Del End PgDn
    0xE04D, 0xE04B, 0xE050, 0xE048, // ขวา ซ้าย ลง ขึ้น
    0x45, 0xE035, 0x37, 0x4A, 0x4E, 0xE01C, // NumLock, แป้นตัวเลข / * - + Enter
    0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49, 0x52, 0x53, // แป้นตัวเลข 1-9 0 .
];

// ปุ่ม Ctrl/Shift/Alt/Win (บิต 0-7 ของไบต์แรก)
const MODIFIERS: [u16; 8] = [0x1D, 0x2A, 0x38, 0xE05B, 0xE01D, 0x36, 0xE038, 0xE05C];

fn send_code(queue: &mut VecDeque<Input>, code: u16, released: bool) {
    if code == 0 {
        return;
    }
    if code >> 8 == 0xE0 {
        queue.push_back(Input::Scancode(0xE0));
    }
    let byte = code as u8 | if released { 0x80 } else { 0 };
    queue.push_back(Input::Scancode(byte));
}

fn usage_code(usage: u8) -> u16 {
    USAGE_TO_SET1.get(usage as usize).copied().unwrap_or(0)
}

// เทียบรายงานเก่ากับใหม่: แป้นที่หายไป = ปล่อย, แป้นที่เพิ่งมา = กด
fn keyboard_report(previous: &[u8; 8], report: &[u8; 8]) {
    if report[2] == 1 {
        return; // "กดพร้อมกันมากเกินไป" (rollover error) ไม่ใช่รายงานจริง
    }
    let mut queue = INPUT.lock();
    for bit in 0..8 {
        let (was, now) = (previous[0] & (1 << bit) != 0, report[0] & (1 << bit) != 0);
        if was != now {
            send_code(&mut queue, MODIFIERS[bit], !now);
        }
    }
    for &usage in &previous[2..] {
        if usage > 3 && !report[2..].contains(&usage) {
            send_code(&mut queue, usage_code(usage), true);
        }
    }
    for &usage in &report[2..] {
        if usage > 3 && !previous[2..].contains(&usage) {
            send_code(&mut queue, usage_code(usage), false);
        }
    }
}

// ---------- ให้ Bluetooth ใช้คิวเดียวกัน ----------

pub fn push_key(usage: u8, released: bool) {
    let code = if (0xE0..=0xE7).contains(&usage) { MODIFIERS[usage as usize - 0xE0] } else { usage_code(usage) };
    push_code(code, released);
}

pub fn push_code(code: u16, released: bool) {
    send_code(&mut INPUT.lock(), code, released);
}

pub fn push_mouse(event: MouseEvent) {
    INPUT.lock().push_back(Input::Mouse(event));
}

// ---------- ให้ bluetooth.rs ใช้อะแดปเตอร์ ----------

static BLUETOOTH_IN: SpinLock<VecDeque<(bool, Vec<u8>)>> = SpinLock::new(VecDeque::new());

pub fn has_bluetooth() -> bool {
    CONTROLLERS.lock().iter().any(|c| c.devices.iter().any(|d| matches!(d.kind, Kind::Bluetooth { .. })))
}

// ชิ้นข้อมูลที่เข้ามา: (เป็น event ไหม, ข้อมูล)
pub fn bluetooth_receive() -> Option<(bool, Vec<u8>)> {
    if let Some(mut controllers) = CONTROLLERS.try_lock() {
        for c in controllers.iter_mut() {
            c.poll_events();
        }
    }
    BLUETOOTH_IN.lock().pop_front()
}

pub fn bluetooth_send(data: &[u8], command: bool) -> bool {
    let mut copy = data.to_vec(); // ต้องอยู่บน heap: ที่อยู่จริง = ที่อยู่เสมือน ตัวควบคุมอ่านเองได้
    CONTROLLERS.lock().iter_mut().any(|c| c.bluetooth_send(&mut copy, command).is_some())
}

// ---------- ให้ disk.rs ใช้แฟลชไดรฟ์ ----------

// (เลขประจำตัว, จำนวน sector) ของแฟลชไดรฟ์ทุกอัน
pub fn drives() -> Vec<(u32, u32)> {
    let controllers = CONTROLLERS.lock();
    let mut out = Vec::new();
    for d in controllers.iter().flat_map(|c| &c.devices) {
        if let Kind::Storage { sectors, .. } = d.kind {
            if sectors > 0 {
                out.push((d.drive, sectors));
            }
        }
    }
    out
}

pub fn drive_io(drive: u32, lba: u32, data: &mut [u8], write: bool) -> bool {
    let mut controllers = CONTROLLERS.lock();
    let Some(c) = controllers.iter_mut().find(|c| c.devices.iter().any(|d| d.drive == drive)) else { return false };
    c.storage_io(drive, lba, data, write).is_some()
}

// ---------- เสียบ/ถอดขณะเปิดเครื่อง ----------

// งานเบื้องหลัง: ทำทั้งชีวิตเครื่อง (คีย์บอร์ด/เมาส์ใช้ได้เองทันทีที่ check_ports เปิดมันขึ้นมา)
pub fn watch() -> String {
    let count = CONTROLLERS.lock().len();
    let mut news = Vec::new();
    while count > 0 {
        crate::tasks::sleep(20);
        for i in 0..count {
            CONTROLLERS.lock()[i].check_ports(&mut news);
        }
        // ปล่อยกุญแจก่อน: ข้างในนี้ต้องอ่านไดรฟ์
        for item in news.drain(..) {
            match item {
                News::Drive(drive) => {
                    let Some((_, sectors)) = drives().into_iter().find(|d| d.0 == drive) else { continue };
                    let text = crate::fat::plugged(crate::disk::add_usb(drive, sectors));
                    let text = if crate::storage::is_on(drive) { String::from("Your files are back, everything is being saved again") } else { text };
                    *crate::vm::NOTICE.lock() = Some(text);
                }
                News::Gone(drive) => {
                    let ours = crate::storage::is_on(drive);
                    let names = crate::fat::unplugged(drive);
                    crate::disk::remove_usb(drive);
                    let text = if ours {
                        Some(String::from("Your files are on the USB drive you removed! Put it back now"))
                    } else {
                        names.first().map(|n| alloc::format!("USB drive {} was removed", n))
                    };
                    if text.is_some() {
                        *crate::vm::NOTICE.lock() = text;
                    }
                }
                News::Bluetooth => crate::bluetooth::start_once(),
            }
        }
    }
    String::new()
}
