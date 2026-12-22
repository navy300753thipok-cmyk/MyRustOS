/* บอกตัวลิงก์ว่าจะวางส่วนต่าง ๆ ของเคอร์เนลไว้ตรงไหนในหน่วยความจำ */
ENTRY(_start)

SECTIONS {
    /* เริ่มที่ 16 MiB: GRUB วางที่ไหนก็ได้ แต่ firmware UEFI มักใช้หน่วยความจำช่วงต่ำ ๆ (แถว 1 MiB) อยู่
       ตัวบูต UEFI ของเรา (uefi/) ต้องจองตรงที่อยู่นี้ให้ได้ จึงเลือกที่ที่มักว่างบนเครื่องทั่วไป */
    . = 16M;

    .boot : { KEEP(*(.multiboot_header)) }
    .text : { *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) }
    .bss : { *(.bss .bss.*) *(COMMON) }

    /* ป้ายบอกตำแหน่งท้ายเคอร์เนล: heap ต้องเริ่มหลังจุดนี้ ไม่งั้นจะทับตัวเคอร์เนลเอง */
    __kernel_end = .;

    /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment) }
}
