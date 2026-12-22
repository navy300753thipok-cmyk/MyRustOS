/* โปรแกรมผู้ใช้ทุกตัววางที่ 0x400000000000 (64 TiB) = ช่องที่ 128 ของตาราง P4
   เคอร์เนลอยู่ช่อง 0 (4 GiB แรก) จึงไม่ชนกัน และหน้าของเคอร์เนลไม่มีบิต "user" โปรแกรมแตะไม่ได้ */
ENTRY(_start)
SECTIONS {
    . = 0x400000000000;
    .text : { *(.text .text.*) }
    . = ALIGN(4096);
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(4096);
    /* ฟังก์ชันที่ต้องรันก่อน main (C: __attribute__((constructor))) libc เรียกทีละตัวใน __libc_start_main */
    .init_array : {
        __init_array_start = .;
        KEEP(*(SORT_BY_INIT_PRIORITY(.init_array.*)))
        KEEP(*(.init_array .ctors))
        __init_array_end = .;
    }
    .data : { *(.data .data.*) *(.got .got.*) }
    .bss : { *(.bss .bss.*) *(COMMON) }
    /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment) }
}
