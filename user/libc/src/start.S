# start.S - program entry point. The kernel jumps here in ring 3 with rsp = 8 (mod 16).
    .text
    .globl _start
_start:
    xor %ebp, %ebp            # marks the outermost stack frame for debuggers
    and $-16, %rsp            # ABI: rsp must be a multiple of 16 before "call"
    call __libc_start_main    # never returns (it calls exit)
    ud2
