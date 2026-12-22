# ap.s — โค้ดแรกของคอร์ที่เพิ่งถูกปลุก (AP = application processor)
#
# คอร์ตื่นมาในโหมด 16 บิตแบบ CPU ปี 1978 ที่ address ต่ำกว่า 1 MiB เท่านั้น เคอร์เนลเราอยู่ที่ 16 MiB
# smp.rs จึงก๊อปโค้ดนี้ไปไว้ในหน้าต่ำ ๆ แล้วเติมค่าในช่อง ap_... ก่อนปลุก
# ทุกที่อยู่ในโค้ด 16 บิตเขียนเป็น "ระยะจาก ap_start" เพราะ cs/ds ชี้ต้นหน้าที่ก๊อปไป
# ใช้ทางลัด: เปิด protected mode + paging + long mode พร้อมกันในคำสั่งเดียว แล้วกระโดดเข้าโค้ด 64 บิตเลย

.section .text
.balign 16
.global ap_start
.code16
ap_start:
    cli
    cld
    mov %cs, %ax
    mov %ax, %ds
    lgdtl ap_gdt_pointer - ap_start
    movl ap_cr4 - ap_start, %eax
    movl %eax, %cr4
    movl ap_cr3 - ap_start, %eax
    movl %eax, %cr3
    movl $0xC0000080, %ecx              # EFER: เปิด long mode
    movl ap_efer - ap_start, %eax
    xorl %edx, %edx
    wrmsr
    movl ap_cr0 - ap_start, %eax        # PE + PG ในครั้งเดียว
    movl %eax, %cr0
    ljmpl *(ap_jump - ap_start)

.code64
.global ap_long
ap_long:
    xor %eax, %eax
    mov %ax, %ss
    mov %ax, %ds
    mov %ax, %es
    mov %ax, %fs
    mov %ax, %gs
    mov ap_stack(%rip), %rsp
    mov ap_cpu(%rip), %rdi              # พารามิเตอร์ตัวแรกของ ap_entry
    mov ap_entry_address(%rip), %rax
    xor %ebp, %ebp
    call *%rax                          # ไม่กลับมาอีก
    ud2

.balign 8
ap_gdt:
    .quad 0
    .quad (1<<43) | (1<<44) | (1<<47) | (1<<53)
.global ap_gdt_pointer
ap_gdt_pointer:
    .short 15
    .long 0                             # เติม: ที่อยู่จริงของ ap_gdt
.balign 8
.global ap_jump
ap_jump:
    .long 0                             # เติม: ที่อยู่จริงของ ap_long
    .short 0x08
.balign 8
.global ap_cr3
ap_cr3: .long 0
.global ap_cr4
ap_cr4: .long 0
.global ap_cr0
ap_cr0: .long 0
.global ap_efer
ap_efer: .long 0
.global ap_stack
ap_stack: .quad 0
.global ap_cpu
ap_cpu: .quad 0
.global ap_entry_address
ap_entry_address: .quad 0
.global ap_gdt
.global ap_end
ap_end:
