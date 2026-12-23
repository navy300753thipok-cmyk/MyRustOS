# boot.s — ส่วนแรกที่ CPU รัน หลังจาก GRUB โหลดเคอร์เนลเข้ามา
# ตอนนี้ CPU ยังอยู่ในโหมด 32 บิต เราต้องพามันเข้าโหมด 64 บิต (long mode)
# แล้วค่อยกระโดดไปเรียกฟังก์ชัน Rust ชื่อ kernel_main

# ---------- Multiboot2 header: ป้ายบอก GRUB ว่า "ไฟล์นี้คือเคอร์เนล" ----------
.section .multiboot_header, "a"
.align 8
mb_start:
    .long 0xe85250d6                # magic number ของ multiboot2
    .long 0                         # สถาปัตยกรรม: i386
    .long mb_end - mb_start         # ความยาว header
    .long -(0xe85250d6 + 0 + (mb_end - mb_start))  # checksum

    # แท็กขอโหมดกราฟิก (framebuffer): "ขอจอ 1920x1080 สีละ 32 บิตนะ" (จอทำไม่ได้ GRUB เลือกโหมดอื่นให้เอง)
    # flags = 1 แปลว่า "ไม่บังคับ" ถ้า GRUB ทำให้ไม่ได้ก็ยังบูตต่อในโหมดข้อความ
    .short 5                        # ชนิดแท็ก 5 = framebuffer
    .short 1                        # flags: ไม่บังคับ
    .long 20                        # ความยาวแท็ก
    .long 1920                      # ความกว้าง (พิกเซล)
    .long 1080                       # ความสูง (พิกเซล)
    .long 32                        # จำนวนบิตต่อพิกเซล
    .align 8                        # แท็กถัดไปต้องเริ่มที่ address หาร 8 ลงตัว

    .short 0                        # แท็กปิดท้าย
    .short 0
    .long 8
mb_end:

    # ป้ายสำหรับตัวบูต UEFI ของเราเอง (uefi/): "MYOS64EN" ตามด้วยที่อยู่ทางเข้าแบบ 64 บิต
    # (GRUB ไม่สนเพราะอยู่นอกความยาว header) ตัวบูต UEFI หาป้ายนี้ในไฟล์ แล้วกระโดดมาที่ _start64
    .align 8
    .ascii "MYOS64EN"
    .quad _start64

# ---------- ตารางหน้า (page tables) และ stack ----------
.section .bss, "aw", @nobits
.align 4096
p4_table: .skip 4096
p3_table: .skip 4096
p2_tables: .skip 4096 * 4           # 4 ตาราง ตารางละ 1 GiB รวม 4 GiB
.global boot_stack_guard
boot_stack_guard: .skip 4096        # หน้ากันชน (main.rs เอาออกจากตารางหน้า)
stack_bottom: .skip 65536             # stack 64 KiB
stack_top:

# ---------- โค้ด 32 บิต ----------
.section .text
.code32
.global _start
_start:
    mov $stack_top, %esp

    # GRUB ฝากของไว้ให้สองอย่าง: eax = เลขยืนยันว่าบูตด้วย multiboot2, ebx = address ของข้อมูลบูต
    # (ในนั้นมีข้อมูลจอ framebuffer) เก็บไว้ใน edi/esi ซึ่งโค้ดข้างล่างไม่แตะ
    # และเป็นรีจิสเตอร์ของพารามิเตอร์ตัวที่ 1 และ 2 ตอนเรียกฟังก์ชัน Rust พอดี
    mov %ebx, %edi                  # พารามิเตอร์ 1: multiboot_info
    mov %eax, %esi                  # พารามิเตอร์ 2: magic

    # ตั้งตารางหน้า: map 4 GiB แรกแบบ address เท่ากันทุกอย่าง (identity map)
    # ต้องถึง 4 GiB เพราะหน่วยความจำจอกราฟิก (framebuffer) มักอยู่สูง เช่น 0xFD000000 ใน QEMU
    mov $p3_table, %eax
    or $0b11, %eax                  # present + writable
    mov %eax, p4_table

    # p3_table ช่อง 0-3 ชี้ไปที่ p2 ทั้ง 4 ตาราง (แต่ละช่องคุม 1 GiB)
    mov $0, %ecx
3:  mov %ecx, %eax
    shl $12, %eax                   # คูณ 4096 = ขนาดหนึ่งตาราง
    add $p2_tables, %eax
    or $0b11, %eax
    mov %eax, p3_table(,%ecx,8)
    inc %ecx
    cmp $4, %ecx
    jne 3b

    # p2 ทั้ง 4 ตารางรวม 2048 ช่อง ช่องละหนึ่งหน้า 2 MiB
    mov $0, %ecx
1:  mov $0x200000, %eax             # หน้าละ 2 MiB
    mul %ecx
    or $0b10000011, %eax            # present + writable + huge page
    mov %eax, p2_tables(,%ecx,8)
    inc %ecx
    cmp $2048, %ecx
    jne 1b

    # บอก CPU ว่าตารางหน้าอยู่ไหน
    mov $p4_table, %eax
    mov %eax, %cr3

    # เปิด PAE (CR4 บิต 5) และ SSE (บิต 9, 10)
    mov %cr4, %eax
    or $(1 << 5 | 1 << 9 | 1 << 10), %eax
    mov %eax, %cr4

    # เปิด long mode (EFER บิต 8)
    mov $0xC0000080, %ecx
    rdmsr
    or $(1 << 8), %eax
    wrmsr

    # เปิด paging (CR0 บิต 31) และตั้งค่า SSE ใน CR0
    mov %cr0, %eax
    and $~(1 << 2), %eax            # ปิด EM
    or $(1 << 31 | 1 << 1 | 1 << 5), %eax    # PG + MP + NE
    mov %eax, %cr0

    # โหลด GDT 64 บิต แล้วกระโดดเข้าโค้ด 64 บิต
    lgdt gdt64_pointer
    ljmp $0x08, $long_mode_start

# ---------- GDT ----------
.section .rodata
.align 8
gdt64:
    .quad 0                                         # null descriptor
    .quad (1<<43) | (1<<44) | (1<<47) | (1<<53)     # code segment 64 บิต
gdt64_pointer:
    .short gdt64_pointer - gdt64 - 1
    .quad gdt64

# ---------- โค้ด 64 บิต ----------
.section .text
.code64
long_mode_start:
    xor %ax, %ax
    mov %ax, %ss
    mov %ax, %ds
    mov %ax, %es
    mov %ax, %fs
    mov %ax, %gs
    # ล้างครึ่งบนของ rdi/rsi ให้เป็น 0 (ตอนสลับโหมด ค่าครึ่งบนไม่แน่นอน)
    # การเขียนรีจิสเตอร์ 32 บิตในโหมด 64 บิตจะล้างครึ่งบนให้เอง
    mov %edi, %edi
    mov %esi, %esi
    call kernel_main                # ไปที่ Rust! kernel_main(multiboot_info, magic)
2:  hlt
    jmp 2b

# ---------- ทางเข้าจากตัวบูต UEFI (CPU อยู่ในโหมด 64 บิตแล้ว) ----------
# UEFI เปิด long mode + paging ให้ตั้งแต่ต้น แต่ตารางหน้าเป็นของ firmware (อยู่ในหน่วยความจำที่เราจะเอาไปทำ heap)
# จึงต้องสร้างตารางหน้าของเราเอง (identity map 4 GiB แบบเดียวกับทาง 32 บิต) แล้วสลับไปใช้
# rdi = ที่อยู่ข้อมูลบูต (ตัวบูตสร้างในรูปแบบ multiboot2 ให้ kernel_main อ่านได้เหมือนบูตจาก GRUB)
.global _start64
_start64:
    cli
    lea stack_top(%rip), %rsp
    mov %rdi, %r12                  # เก็บที่อยู่ข้อมูลบูตไว้ (r12 ไม่ถูกแตะข้างล่าง)

    lea p3_table(%rip), %rax
    or $0b11, %rax
    mov %rax, p4_table(%rip)

    xor %ecx, %ecx
3:  mov %rcx, %rax
    shl $12, %rax
    lea p2_tables(%rip), %rdx
    add %rdx, %rax
    or $0b11, %rax
    lea p3_table(%rip), %rdx
    mov %rax, (%rdx,%rcx,8)
    inc %ecx
    cmp $4, %ecx
    jne 3b

    xor %ecx, %ecx
    lea p2_tables(%rip), %rdx
1:  mov %rcx, %rax
    shl $21, %rax                   # x 2 MiB
    or $0b10000011, %rax
    mov %rax, (%rdx,%rcx,8)
    inc %ecx
    cmp $2048, %ecx
    jne 1b

    lea p4_table(%rip), %rax
    mov %rax, %cr3                  # สลับไปใช้ตารางหน้าของเรา (โค้ดตรงนี้ map ที่เดิมทั้งสองตาราง จึงรันต่อได้)

    mov %cr4, %rax
    or $(1 << 5 | 1 << 9 | 1 << 10), %rax
    mov %rax, %cr4
    mov %cr0, %rax
    and $~(1 << 2), %rax
    or $(1 << 1 | 1 << 5), %rax     # MP + NE (NE: ข้อผิดพลาดของ x87 เป็น exception 16 แทนสาย FERR แบบเก่าที่ทำให้ค้าง)
    mov %rax, %cr0

    lgdt gdt64_pointer(%rip)
    # โหลด CS ใหม่ด้วย "far return": วาง selector + ที่อยู่บน stack แล้ว lretq
    lea 4f(%rip), %rax
    pushq $0x08
    push %rax
    lretq
4:  mov %r12, %rdi
    mov $0x36d76289, %esi           # เลขยืนยันแบบ multiboot2 (ตัวบูตทำตามรูปแบบเดียวกัน)
    jmp long_mode_start
