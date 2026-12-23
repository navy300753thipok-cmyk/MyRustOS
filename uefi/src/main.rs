// ตัวบูต UEFI ของ My Rust OS (ไฟล์ EFI/BOOT/BOOTX64.EFI บนแผ่น USB)
//
// แนวคิด OS:
// - เครื่องสมัยใหม่ไม่มี BIOS แบบเก่าแล้ว มี "UEFI firmware" แทน ตอนเปิดเครื่อง firmware หาไฟล์
//   EFI/BOOT/BOOTX64.EFI ในพาร์ทิชันระบบ (FAT) แล้วรันมัน โปรแกรมนั้นได้ CPU ในโหมด 64 บิตเลย
// - ระหว่างนี้ firmware ยังให้บริการ ("Boot Services"): จองหน่วยความจำ, เปลี่ยนโหมดจอ (GOP), ขอแผนที่หน่วยความจำ
//   พอเรียก ExitBootServices แล้ว firmware ถอยออก เครื่องเป็นของเราคนเดียว (ห้ามเรียกบริการอีก)
// - งานของตัวบูตนี้ = ทำหน้าที่แทน GRUB:
//   1) ก๊อปเคอร์เนล (ไฟล์ ELF ที่ฝังไว้ในตัวเรา) ไปวางที่ 16 MiB ตามที่เคอร์เนลถูกลิงก์ไว้ (linker.ld)
//   2) ตั้งจอ 1920x1080 ผ่าน GOP (Graphics Output Protocol)
//   3) ขอแผนที่หน่วยความจำ แล้ว ExitBootServices
//   4) เขียน "ข้อมูลบูต" ในรูปแบบเดียวกับ multiboot2 (จอ + แผนที่หน่วยความจำ) เคอร์เนลจะได้ไม่ต้องรู้ว่าบูตมาทางไหน
//   5) กระโดดไปที่ _start64 ในเคอร์เนล (ทางเข้าแบบ 64 บิต ดู boot.s)
//
// Rust:
// - extern "efiapi" = เรียกฟังก์ชันแบบที่ UEFI กำหนด (แบบ Microsoft x64) ต่างจากแบบ Linux ที่เคอร์เนลใช้
// - firmware ส่ง "ตาราง" ของ pointer ฟังก์ชันมาให้ เราประกาศ struct ให้ตรงกับสเปกแล้วเรียกผ่าน pointer

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::ptr::{null_mut, read_unaligned};

type Handle = *mut c_void;
type Status = usize;
const SUCCESS: Status = 0;

// เคอร์เนลทั้งไฟล์ฝังอยู่ในตัวบูต (include_bytes! อ่านไฟล์ตอนคอมไพล์มาเป็น &[u8])
static KERNEL: &[u8] = include_bytes!("../../iso/boot/kernel.bin");
// ชุดโปรแกรม (tools/mkpak.py) ส่งให้เคอร์เนลแบบเดียวกับ module2 ของ GRUB (แท็ก 3 ในข้อมูลบูต)
static PAK: &[u8] = include_bytes!("../../user/out/programs.pak");

#[repr(C)]
struct SystemTable {
    header: [u64; 3],
    firmware_vendor: *const u16,
    firmware_revision: u32,
    console_in_handle: Handle,
    console_in: *mut c_void,
    console_out_handle: Handle,
    console_out: *mut TextOutput,
    error_handle: Handle,
    error_out: *mut c_void,
    runtime_services: *mut c_void,
    boot_services: *mut BootServices,
    table_entries: usize, // ตารางของ firmware (เราหาแค่ ACPI)
    tables: *const ConfigurationTable,
}

#[repr(C)]
struct ConfigurationTable {
    guid: Guid,
    table: *const u8,
}

#[repr(C)]
struct TextInput {
    reset: usize,
    read_key: extern "efiapi" fn(*mut TextInput, *mut [u16; 2]) -> Status, // [รหัสแป้นพิเศษ, ตัวอักษร]
}

#[repr(C)]
struct TextOutput {
    reset: usize,
    output_string: extern "efiapi" fn(*mut TextOutput, *const u16) -> Status,
}

// Boot Services = ตาราง pointer ฟังก์ชัน เราเก็บเป็น array แล้วหยิบตามลำดับในสเปก
#[repr(C)]
struct BootServices {
    header: [u64; 3],
    functions: [usize; 40],
}

// ลำดับฟังก์ชันใน Boot Services (นับจากหลังส่วนหัว)
const ALLOCATE_PAGES: usize = 2;
const GET_MEMORY_MAP: usize = 4;
const ALLOCATE_POOL: usize = 5;
const STALL: usize = 28;
const EXIT_BOOT_SERVICES: usize = 26;
const SET_WATCHDOG_TIMER: usize = 29;
const LOCATE_PROTOCOL: usize = 37;

#[repr(C)]
#[derive(PartialEq)]
struct Guid(u32, u16, u16, [u8; 8]);

const GOP_GUID: Guid = Guid(0x9042_a9de, 0x23dc, 0x4a38, [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a]);

// RSDP = จุดเริ่มของตาราง ACPI (เคอร์เนลใช้หาจำนวนคอร์ของ CPU) รุ่นใหม่ / รุ่นเก่า
const ACPI2_GUID: Guid = Guid(0x8868_e871, 0xe4f1, 0x11d3, [0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81]);
const ACPI1_GUID: Guid = Guid(0xeb9d_2d30, 0x2d88, 0x11d3, [0x9a, 0x16, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d]);

fn find_rsdp(st: *mut SystemTable) -> Option<(*const u8, usize)> {
    let tables = unsafe { core::slice::from_raw_parts((*st).tables, (*st).table_entries) };
    let find = |guid: &Guid| tables.iter().find(|t| t.guid == *guid).map(|t| t.table);
    find(&ACPI2_GUID).map(|t| (t, 36)).or_else(|| find(&ACPI1_GUID).map(|t| (t, 20)))
}

#[repr(C)]
struct Gop {
    query_mode: extern "efiapi" fn(*mut Gop, u32, *mut usize, *mut *mut ModeInfo) -> Status,
    set_mode: extern "efiapi" fn(*mut Gop, u32) -> Status,
    blt: usize,
    mode: *mut GopMode,
}

#[repr(C)]
struct GopMode {
    max_mode: u32,
    mode: u32,
    info: *mut ModeInfo,
    size_of_info: usize,
    framebuffer_base: u64,
    framebuffer_size: usize,
}

#[repr(C)]
struct ModeInfo {
    version: u32,
    width: u32,
    height: u32,
    pixel_format: u32, // 0 = RGB, 1 = BGR, 2 = บอกด้วย mask, 3 = ไม่มี framebuffer
    masks: [u32; 4],
    stride: u32, // พิกเซลต่อแถว (อาจมากกว่า width)
}

// ทางลัดเรียกฟังก์ชันที่ n ใน Boot Services ตามชนิดที่บอก
// transmute = มองตัวเลข (ที่อยู่ฟังก์ชัน) เป็น pointer ฟังก์ชันชนิดนั้น
macro_rules! boot_fn {
    ($st:expr, $index:expr, $ty:ty) => {
        unsafe { core::mem::transmute::<usize, $ty>((*(*$st).boot_services).functions[$index]) }
    };
}

fn print(st: *mut SystemTable, text: &str) {
    // UEFI ใช้ข้อความแบบ UTF-16 ลงท้ายด้วย 0
    let mut buffer = [0u16; 160];
    let mut n = 0;
    for c in text.chars() {
        if c == '\n' && n < buffer.len() - 2 {
            buffer[n] = '\r' as u16;
            n += 1;
        }
        if n >= buffer.len() - 1 {
            break;
        }
        buffer[n] = c as u16;
        n += 1;
    }
    unsafe {
        let out = (*st).console_out;
        ((*out).output_string)(out, buffer.as_ptr());
    }
}

// ทางถอย: ถ้าเครื่องมีปัญหากับการใช้หลายคอร์ กด 1 ตอนบูตเพื่อใช้คอร์เดียว
// แป้นที่กดในวินาทีแรก: 1 = คอร์เดียว, 0 = ไม่ใช้รุ่นที่อัปเดตไว้บนดิสก์
fn boot_option(st: *mut SystemTable) -> Option<&'static [u8; 16]> {
    print(st, "Press 1 now to use only one CPU core, 0 to start without updates.\n");
    let stall = boot_fn!(st, STALL, extern "efiapi" fn(usize) -> Status);
    let input = unsafe { (*st).console_in } as *mut TextInput;
    if input.is_null() {
        return None;
    }
    for _ in 0..20 {
        let mut key = [0u16; 2];
        if unsafe { ((*input).read_key)(input, &mut key) } == SUCCESS {
            if key[1] == '1' as u16 {
                print(st, "Using one core.\n");
                return Some(b"cores=1\0\0\0\0\0\0\0\0\0");
            }
            if key[1] == '0' as u16 {
                print(st, "Starting without updates.\n");
                return Some(b"original\0\0\0\0\0\0\0\0");
            }
        }
        stall(50_000);
    }
    None
}

fn fail(st: *mut SystemTable, text: &str) -> Status {
    print(st, text);
    print(st, "\nCannot start My Rust OS. Restarting in 10 seconds.\n");
    let stall = boot_fn!(st, STALL, extern "efiapi" fn(usize) -> Status);
    stall(10_000_000);
    1
}

fn print_hex(st: *mut SystemTable, value: u64) {
    let mut text = [0u8; 18];
    text[0] = b'0';
    text[1] = b'x';
    for i in 0..16 {
        let digit = (value >> ((15 - i) * 4)) & 0xF;
        text[2 + i] = b"0123456789ABCDEF"[digit as usize];
    }
    print(st, core::str::from_utf8(&text).unwrap_or(""));
}

// บอกว่าช่วง [from, to) มีหน่วยความจำชนิดไหนบ้าง (ไว้หาสาเหตุเมื่อจองไม่ได้)
fn show_map(st: *mut SystemTable, from: u64, to: u64) {
    let get_map = boot_fn!(st, GET_MEMORY_MAP, extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status);
    let mut buffer = [0u8; 16384];
    let (mut size, mut key, mut desc, mut version) = (buffer.len(), 0usize, 0usize, 0u32);
    if get_map(&mut size, buffer.as_mut_ptr(), &mut key, &mut desc, &mut version) != SUCCESS || desc == 0 {
        return;
    }
    for i in 0..size / desc {
        let d = &buffer[i * desc..];
        let (kind, start, pages) = (u32_at(d, 0), u64_at(d, 8), u64_at(d, 24));
        if start < to && start + pages * 4096 > from {
            print_hex(st, start);
            print(st, " ");
            print_hex(st, pages * 4096);
            print(st, " type ");
            print_hex(st, kind as u64);
            print(st, "\n");
        }
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    unsafe { read_unaligned(b.as_ptr().add(at) as *const u16) }
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    unsafe { read_unaligned(b.as_ptr().add(at) as *const u32) }
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    unsafe { read_unaligned(b.as_ptr().add(at) as *const u64) }
}

// ส่วนของ ELF ที่ต้องโหลด: (ที่อยู่ปลายทาง, ตำแหน่งในไฟล์, ขนาดในไฟล์, ขนาดในหน่วยความจำ)
fn segments() -> impl Iterator<Item = (u64, usize, usize, usize)> {
    let phoff = u64_at(KERNEL, 0x20) as usize;
    let phentsize = u16_at(KERNEL, 0x36) as usize;
    let phnum = u16_at(KERNEL, 0x38) as usize;
    (0..phnum).filter_map(move |i| {
        let ph = phoff + i * phentsize;
        if u32_at(KERNEL, ph) != 1 {
            return None; // ไม่ใช่ PT_LOAD
        }
        let memsz = u64_at(KERNEL, ph + 40) as usize;
        if memsz == 0 {
            return None;
        }
        Some((u64_at(KERNEL, ph + 24), u64_at(KERNEL, ph + 8) as usize, u64_at(KERNEL, ph + 32) as usize, memsz))
    })
}

#[no_mangle]
extern "efiapi" fn efi_main(image: Handle, st: *mut SystemTable) -> Status {
    print(st, "My Rust OS - UEFI loader\n");
    // ปิด watchdog (firmware รีสตาร์ทเครื่องเองถ้าตัวบูตไม่ทำงานเสร็จใน 5 นาที)
    let watchdog = boot_fn!(st, SET_WATCHDOG_TIMER, extern "efiapi" fn(usize, u64, usize, *const u16) -> Status);
    watchdog(0, 0, 0, core::ptr::null());

    if &KERNEL[0..4] != b"\x7fELF" {
        return fail(st, "kernel.bin is not an ELF file");
    }
    // ทางเข้า 64 บิต: หาป้าย "MYOS64EN" ที่ boot.s วางไว้
    let Some(mark) = KERNEL[..KERNEL.len().min(64 * 1024)].windows(8).position(|w| w == b"MYOS64EN") else {
        return fail(st, "kernel has no 64-bit entry");
    };
    let entry = u64_at(KERNEL, mark + 8);

    // 1) ช่วงที่เคอร์เนลต้องอยู่ (ตาม linker.ld) + 64 KiB ต่อท้ายไว้วางข้อมูลบูต
    let low = segments().map(|s| s.0).min().unwrap_or(0) & !0xFFF;
    let high = segments().map(|s| s.0 + s.3 as u64).max().unwrap_or(0);
    let info_address = (high + 0xFFF) & !0xFFF;
    let range_end = info_address + INFO_SIZE as u64;
    // firmware อาจใช้ช่วงนี้อยู่ (OVMF ใช้แถว 9-23 MiB เป็นข้อมูลชั่วคราวของมันเอง) จึงยังก๊อปลงไปตอนนี้ไม่ได้
    // ทำแบบ Linux: (ก) ช่วงไหนว่าง (Conventional) จองไว้ก่อน กันคนอื่นมาใช้
    //              (ข) ช่วงที่ firmware ใช้ชั่วคราว (BootServices) จะว่างหลัง ExitBootServices ค่อยก๊อปตอนนั้น
    //              (ค) ถ้าทับของที่ต้องอยู่ตลอด (Runtime, ACPI, Reserved) = บูตไม่ได้
    if let Err(message) = reserve_range(st, low, range_end) {
        show_map(st, low, range_end);
        return fail(st, message);
    }
    // เครื่องที่ RAM เกิน 4 GB firmware ชอบวางตัวบูตนี้ไว้เหนือ 4 GiB: หลังสลับตารางหน้าเรายังรันโค้ดและอ่านเคอร์เนล
    // จากตรงนั้นอยู่ ตารางของเราจึงต้อง map ช่วงละ 1 GiB ที่มีตัวบูตเพิ่ม (คาบเกี่ยวได้ไม่เกินสองช่วง)
    let mine = [efi_main as *const () as u64, finish as *const () as u64, &raw const PLAN as u64, KERNEL.as_ptr() as u64, KERNEL.as_ptr() as u64 + KERNEL.len() as u64];
    let first_gib = mine.iter().min().unwrap() >> 30;
    let last_gib = mine.iter().max().unwrap() >> 30;
    if last_gib >= 512 || last_gib - first_gib > 1 {
        return fail(st, "loader was placed too high in memory");
    }
    // ของที่ตัวบูตใช้หลัง ExitBootServices ต้องอยู่นอกช่วงเคอร์เนลและต่ำกว่า 4 GiB:
    // ตารางหน้าของเราเอง 8 หน้า + stack 64 KiB + ที่เตรียมข้อมูลบูต 64 KiB
    let Some(tables) = allocate_low(st, 8) else { return fail(st, "out of memory (page tables)") };
    let Some(stack) = allocate_low(st, 16) else { return fail(st, "out of memory (stack)") };
    let Some(staging) = allocate_low(st, INFO_SIZE / 4096) else { return fail(st, "out of memory (boot info)") };
    // ชุดโปรแกรม: ก๊อปไปไว้ในหน้าของเราเอง (ต่ำกว่า 4 GiB นอกช่วงเคอร์เนล) เคอร์เนลกันไม่ให้ heap ทับเอง
    let Some(pak) = allocate_low(st, PAK.len().div_ceil(4096)) else { return fail(st, "out of memory (programs)") };
    unsafe { core::ptr::copy_nonoverlapping(PAK.as_ptr(), pak as *mut u8, PAK.len()) };
    unsafe {
        // identity map 4 GiB ด้วยหน้า 2 MiB (แบบเดียวกับ boot.s)
        let t = tables as *mut u64;
        core::ptr::write_bytes(t, 0, 8 * 512);
        *t = (tables + 4096) | 0b11;
        for i in 0..4u64 {
            *t.add(512 + i as usize) = (tables + 8192 + i * 4096) | 0b11;
        }
        for i in 0..2048u64 {
            *t.add(1024 + i as usize) = (i << 21) | 0b1000_0011;
        }
        for (n, gib) in (first_gib..=last_gib).enumerate().filter(|(_, gib)| *gib >= 4) {
            let page = 6 + n; // หน้าที่ 6 และ 7 ของตาราง
            *t.add(512 + gib as usize) = (tables + page as u64 * 4096) | 0b11;
            for i in 0..512u64 {
                *t.add(page * 512 + i as usize) = (gib << 30) | (i << 21) | 0b1000_0011;
            }
        }
        PLAN = Plan { entry, info_address, staging, page_tables: tables, stack_top: stack + 16 * 4096, info_length: 0 };
    }

    let option = boot_option(st);
    let rsdp = find_rsdp(st);

    // 2) จอ: หา GOP แล้วเลือกโหมด 1920x1080 (ถ้ามี) ไม่งั้นโหมดใหญ่สุดที่ไม่เกิน 1920x1200
    let locate = boot_fn!(st, LOCATE_PROTOCOL, extern "efiapi" fn(*const Guid, *mut c_void, *mut *mut c_void) -> Status);
    let mut gop: *mut c_void = null_mut();
    if locate(&GOP_GUID, null_mut(), &mut gop) != SUCCESS || gop.is_null() {
        return fail(st, "no graphics output (GOP)");
    }
    let gop = gop as *mut Gop;
    unsafe {
        let mut best: Option<(u32, u32)> = None; // (โหมด, คะแนน)
        for m in 0..(*(*gop).mode).max_mode {
            let mut size = 0usize;
            let mut info: *mut ModeInfo = null_mut();
            if ((*gop).query_mode)(gop, m, &mut size, &mut info) != SUCCESS {
                continue;
            }
            let (w, h, format) = ((*info).width, (*info).height, (*info).pixel_format);
            if format > 2 || w > 1920 || h > 1200 || w < 800 {
                continue;
            }
            let score = if w == 1920 && h == 1080 { u32::MAX } else { w * h };
            if best.map_or(true, |(_, s)| score > s) {
                best = Some((m, score));
            }
        }
        if let Some((m, _)) = best {
            if m != (*(*gop).mode).mode {
                ((*gop).set_mode)(gop, m);
            }
        }
    }
    let (fb, width, height, stride, format, masks) = unsafe {
        let mode = &*(*gop).mode;
        let info = &*mode.info;
        (mode.framebuffer_base, info.width, info.height, info.stride, info.pixel_format, info.masks)
    };
    if format > 2 || fb == 0 {
        return fail(st, "screen mode has no framebuffer");
    }
    if fb + (stride as u64 * height as u64 * 4) > 1 << 32 {
        return fail(st, "screen memory is above 4 GiB (not supported yet)");
    }
    // ตำแหน่งบิตของแต่ละสี (shift) ที่เคอร์เนลใช้ประกอบสีพิกเซล
    let (red, green, blue) = match format {
        0 => (0u8, 8u8, 16u8),
        1 => (16, 8, 0),
        _ => (masks[0].trailing_zeros() as u8, masks[1].trailing_zeros() as u8, masks[2].trailing_zeros() as u8),
    };
    print(st, "Starting the kernel...\n");

    // 3) แผนที่หน่วยความจำ + ExitBootServices
    let get_map = boot_fn!(st, GET_MEMORY_MAP, extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status);
    let pool = boot_fn!(st, ALLOCATE_POOL, extern "efiapi" fn(u32, usize, *mut *mut u8) -> Status);
    let exit = boot_fn!(st, EXIT_BOOT_SERVICES, extern "efiapi" fn(Handle, usize) -> Status);
    let (mut map_size, mut key, mut desc_size, mut version) = (0usize, 0usize, 0usize, 0u32);
    get_map(&mut map_size, null_mut(), &mut key, &mut desc_size, &mut version); // ถามขนาดก่อน
    let capacity = map_size + 16 * desc_size.max(48); // เผื่อ: การจอง buffer เองทำให้แผนที่ยาวขึ้น
    let mut map: *mut u8 = null_mut();
    if pool(2, capacity, &mut map) != SUCCESS {
        return fail(st, "cannot allocate the memory map");
    }
    let mut exited = false;
    for _ in 0..4 {
        map_size = capacity;
        if get_map(&mut map_size, map, &mut key, &mut desc_size, &mut version) != SUCCESS {
            break;
        }
        // ถ้าแผนที่เปลี่ยนระหว่างนี้ (key ไม่ตรง) firmware ปฏิเสธ ต้องขอแผนที่ใหม่แล้วลองอีก
        if exit(image, key) == SUCCESS {
            exited = true;
            break;
        }
    }
    if !exited {
        return fail(st, "ExitBootServices failed");
    }
    // ---- ตั้งแต่ตรงนี้ firmware ไม่อยู่แล้ว: ห้ามเรียก print/บริการใด ๆ ----

    // 4) เตรียมข้อมูลบูตแบบ multiboot2 ใน staging (ยังวางที่จริงไม่ได้ เพราะช่วงเคอร์เนลอาจยังเป็นของ firmware)
    unsafe {
        let base = staging as *mut u8;        let mut at = 8usize;
        let put32 = |at: usize, v: u32| core::ptr::write_unaligned(base.add(at) as *mut u32, v);
        let put64 = |at: usize, v: u64| core::ptr::write_unaligned(base.add(at) as *mut u64, v);
        let put8 = |at: usize, v: u8| *base.add(at) = v;

        // แท็ก 8: framebuffer
        put32(at, 8);
        put32(at + 4, 38);
        put64(at + 8, fb);
        put32(at + 16, stride * 4); // pitch = ไบต์ต่อแถว
        put32(at + 20, width);
        put32(at + 24, height);
        put8(at + 28, 32);
        put8(at + 29, 1); // แบบ RGB
        put8(at + 30, 0);
        put8(at + 31, 0);
        put8(at + 32, red);
        put8(at + 33, 8);
        put8(at + 34, green);
        put8(at + 35, 8);
        put8(at + 36, blue);
        put8(at + 37, 8);
        at += 40; // ปัดขึ้นให้หาร 8 ลงตัว

        // แท็ก 3: module (start, end, ชื่อ "programs" ปิดด้วย 0)
        put32(at, 3);
        put32(at + 4, 16 + 9);
        put32(at + 8, pak as u32);
        put32(at + 12, (pak + PAK.len() as u64) as u32);
        for (i, b) in b"programs\0".iter().enumerate() {
            put8(at + 16 + i, *b);
        }
        at += 32;

        // แท็ก 1: ตัวเลือกของเคอร์เนล
        if let Some(text) = option {
            put32(at, 1);
            put32(at + 4, 8 + 16);
            for (i, b) in text.iter().enumerate() {
                put8(at + 8 + i, *b);
            }
            at += 24;
        }
        // แท็ก 15 (หรือ 14 = รุ่นเก่า): สำเนา RSDP
        if let Some((table, length)) = rsdp {
            put32(at, if length == 36 { 15 } else { 14 });
            put32(at + 4, 8 + length as u32);
            core::ptr::copy_nonoverlapping(table, base.add(at + 8), length);
            at += (8 + length + 7) & !7;
        }

        // แท็ก 6: แผนที่หน่วยความจำ (รวมช่องที่ติดกันและชนิดเดียวกันเป็นช่องเดียว)
        let tag = at;
        put32(tag, 6);
        put32(tag + 8, 24); // ขนาดแต่ละรายการ
        put32(tag + 12, 0);
        at += 16;
        let mut last: Option<(u64, u64, u32)> = None;
        let count = map_size / desc_size;
        for i in 0..=count {
            let region = if i < count {
                let d = map.add(i * desc_size);
                let kind = read_unaligned(d as *const u32);
                let start = read_unaligned(d.add(8) as *const u64);
                let pages = read_unaligned(d.add(24) as *const u64);
                // ชนิดหน่วยความจำของ UEFI → ชนิดแบบ multiboot2
                // LoaderCode/Data, BootServicesCode/Data, Conventional = ใช้ได้หลัง ExitBootServices
                let mb = match kind {
                    1 | 2 | 3 | 4 | 7 | OS_TYPE => 1,
                    9 => 3,
                    10 => 4,
                    8 => 5,
                    _ => 2,
                };
                Some((start, pages * 4096, mb))
            } else {
                None
            };
            match (last, region) {
                (Some((s, l, k)), Some((s2, l2, k2))) if k == k2 && s + l == s2 => last = Some((s, l + l2, k)),
                _ => {
                    if let Some((s, l, k)) = last {
                        if at + 24 + 16 < INFO_SIZE {
                            put64(at, s);
                            put64(at + 8, l);
                            put32(at + 16, k);
                            put32(at + 20, 0);
                            at += 24;
                        }
                    }
                    last = region;
                }
            }
        }
        put32(tag + 4, (at - tag) as u32);
        at = (at + 7) & !7;
        // แท็กปิดท้าย
        put32(at, 0);
        put32(at + 4, 8);
        at += 8;
        put32(0, at as u32); // ขนาดทั้งหมด
        put32(4, 0);
        PLAN.info_length = at;

        // 5) สลับไปใช้ตารางหน้าและ stack ของเราเอง (ของ firmware อาจอยู่ในช่วงที่กำลังจะก๊อปเคอร์เนลทับ)
        //    แล้วเรียก finish ซึ่งก๊อปเคอร์เนลเข้าที่และกระโดดเข้าไป
        core::arch::asm!(
            "cli",
            "mov cr3, {tables}",
            "mov rsp, {stack}",
            "call {finish}",
            tables = in(reg) PLAN.page_tables,
            stack = in(reg) PLAN.stack_top,
            finish = sym finish,
            options(noreturn)
        );
    }
}

// ขนาดที่เตรียมไว้สำหรับข้อมูลบูต
const INFO_SIZE: usize = 0x10000;
// ชนิดหน่วยความจำของ OS เอง (UEFI ให้ใช้เลข 0x80000000 ขึ้นไป) = ของตัวบูต ใช้ได้หลังเคอร์เนลเริ่ม
const OS_TYPE: u32 = 0x8000_4D52;

// สิ่งที่ต้องทำหลัง ExitBootServices (เก็บใน static เพราะหลังสลับ stack ตัวแปรเดิมหายหมด)
struct Plan {
    entry: u64,
    info_address: u64,
    staging: u64,
    page_tables: u64,
    stack_top: u64,
    info_length: usize,
}

static mut PLAN: Plan = Plan { entry: 0, info_address: 0, staging: 0, page_tables: 0, stack_top: 0, info_length: 0 };

// รันบน stack และตารางหน้าของเรา: ก๊อปเคอร์เนล + ข้อมูลบูตเข้าที่ แล้วกระโดดไป _start64
extern "sysv64" fn finish() -> ! {
    unsafe {
        for (dest, offset, file_size, mem_size) in segments() {
            core::ptr::copy(KERNEL.as_ptr().add(offset), dest as *mut u8, file_size);
            core::ptr::write_bytes((dest as *mut u8).add(file_size), 0, mem_size - file_size); // .bss = ศูนย์
        }
        core::ptr::copy(PLAN.staging as *const u8, PLAN.info_address as *mut u8, PLAN.info_length);
        core::arch::asm!("jmp {entry}", entry = in(reg) PLAN.entry, in("rdi") PLAN.info_address, options(noreturn));
    }
}

// จองหน้าว่าง n หน้าที่ไหนก็ได้ต่ำกว่า 4 GiB (เป็นชนิด OS_TYPE)
fn allocate_low(st: *mut SystemTable, pages: usize) -> Option<u64> {
    let allocate_pages = boot_fn!(st, ALLOCATE_PAGES, extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status);
    let mut address = 0xFFFF_FFFFu64;
    // 1 = AllocateMaxAddress (ที่ไหนก็ได้ไม่เกิน address)
    if allocate_pages(1, OS_TYPE, pages, &mut address) == SUCCESS { Some(address) } else { None }
}

// ทำข้อ (ก)-(ค) ด้านบนกับช่วง [from, to)
fn reserve_range(st: *mut SystemTable, from: u64, to: u64) -> Result<(), &'static str> {
    let get_map = boot_fn!(st, GET_MEMORY_MAP, extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status);
    let allocate_pages = boot_fn!(st, ALLOCATE_PAGES, extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status);
    let mut buffer = [0u8; 16384];
    let (mut size, mut key, mut desc, mut version) = (buffer.len(), 0usize, 0usize, 0u32);
    if get_map(&mut size, buffer.as_mut_ptr(), &mut key, &mut desc, &mut version) != SUCCESS || desc == 0 {
        return Err("cannot read the memory map");
    }
    let mut covered = 0u64;
    for i in 0..size / desc {
        let d = &buffer[i * desc..];
        let (kind, start, pages) = (u32_at(d, 0), u64_at(d, 8), u64_at(d, 24));
        let (a, b) = (start.max(from), (start + pages * 4096).min(to));
        if a >= b {
            continue;
        }
        covered += b - a;
        match kind {
            7 => {
                // ว่าง: จองไว้ (2 = AllocateAddress, 2 = LoaderData)
                let mut address = a;
                if allocate_pages(2, 2, ((b - a) / 4096) as usize, &mut address) != SUCCESS {
                    return Err("cannot reserve memory for the kernel");
                }
            }
            3 | 4 => {} // firmware ใช้ชั่วคราว ว่างหลัง ExitBootServices
            _ => return Err("memory where the kernel goes (16 MiB) is used by the firmware for good"),
        }
    }
    if covered != to - from {
        return Err("memory where the kernel goes (16 MiB) does not exist");
    }
    Ok(())
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        unsafe { core::arch::asm!("hlt") };
    }
}
