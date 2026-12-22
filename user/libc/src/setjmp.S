# setjmp/longjmp: save and restore the registers a C function must preserve (System V ABI)
# Lua uses these for errors: error() jumps straight back to the pcall that is waiting for it.
    .text
    .globl setjmp
setjmp:                       # rdi = jmp_buf
    mov %rbx, 0(%rdi)
    mov %rbp, 8(%rdi)
    mov %r12, 16(%rdi)
    mov %r13, 24(%rdi)
    mov %r14, 32(%rdi)
    mov %r15, 40(%rdi)
    lea 8(%rsp), %rdx         # stack pointer as it will be after we return
    mov %rdx, 48(%rdi)
    mov (%rsp), %rdx          # return address
    mov %rdx, 56(%rdi)
    xor %eax, %eax            # first time: setjmp returns 0
    ret

    .globl longjmp
longjmp:                      # rdi = jmp_buf, esi = value
    mov %esi, %eax
    test %eax, %eax
    jnz 1f
    inc %eax                  # longjmp(env, 0) must still make setjmp return 1
1:  mov 0(%rdi), %rbx
    mov 8(%rdi), %rbp
    mov 16(%rdi), %r12
    mov 24(%rdi), %r13
    mov 32(%rdi), %r14
    mov 40(%rdi), %r15
    mov 48(%rdi), %rsp
    jmp *56(%rdi)
