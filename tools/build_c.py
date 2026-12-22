"""Build the C programs in user/ with clang + ld.lld (LLVM for Windows) against our own C library user/libc.

usage: python tools/build_c.py        (build.ps1 runs it; only files that changed are compiled again)

Each program becomes user/out/NAME.elf, linked at 64 TiB by user/user.ld like the Rust programs.
-fPIC: code reaches data with rip-relative addresses (the default "small" code model only works below 2 GiB).
"""
import glob
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
USER = os.path.join(ROOT, "user")
LLVM = r"C:\Program Files\LLVM\bin"
CLANG = os.path.join(LLVM, "clang.exe")
LLD = os.path.join(LLVM, "ld.lld.exe")
OBJ = os.path.join(USER, "obj")

CFLAGS = ["--target=x86_64-unknown-none-elf", "-ffreestanding", "-nostdlibinc", "-fPIC", "-fno-stack-protector",
          "-fno-asynchronous-unwind-tables", "-fno-math-errno", "-ffunction-sections", "-fdata-sections", "-std=gnu11", "-ftls-model=local-exec",
          "-I", os.path.join(USER, "libc", "include"), "-Wall", "-Wno-unused-function"]

PROGRAMS = {
    # name: (source files, extra flags, optimisation)
    "chello": (["chello/hello.c"], [], "-O2"),
    "threads": (["threads/threads.c"], [], "-O2"),
    "paint": (["paint/paint.c"], [], "-O2"),
    "tone": (["tone/tone.c"], [], "-O2"),
    "fetch": (["fetch/fetch.c"], [], "-O2"),
    "lua": ([f for f in sorted(glob.glob(os.path.join(USER, "lua", "src", "*.c")))], ["-DLUA_COMPAT_5_3"], "-Os"),
}


def compile_one(src, flags, opt):
    rel = os.path.relpath(src, USER).replace(os.sep, "_").replace(".c", ".o").replace(".S", ".o")
    out = os.path.join(OBJ, rel)
    if os.path.exists(out) and os.path.getmtime(out) >= os.path.getmtime(src) and os.path.getmtime(out) >= HEADERS_TIME:
        return out
    cmd = [CLANG] + CFLAGS + [opt] + flags + ["-c", src, "-o", out]
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode != 0 or r.stderr.strip():
        print(r.stderr)
    if r.returncode != 0:
        sys.exit(f"compiling {src} failed")
    return out


def main():
    global HEADERS_TIME
    if not os.path.exists(CLANG):
        sys.exit("clang not found: install LLVM (winget install LLVM.LLVM)")
    os.makedirs(OBJ, exist_ok=True)
    os.makedirs(os.path.join(USER, "out"), exist_ok=True)
    HEADERS_TIME = max(os.path.getmtime(h) for h in glob.glob(os.path.join(USER, "libc", "include", "**", "*.h"), recursive=True) + [__file__])
    libc = [compile_one(s, [], "-O2") for s in sorted(glob.glob(os.path.join(USER, "libc", "src", "*.[cS]")))]
    for name, (sources, flags, opt) in PROGRAMS.items():
        objs = [compile_one(s if os.path.isabs(s) else os.path.join(USER, s), flags, opt) for s in sources]
        elf = os.path.join(USER, "out", name + ".elf")
        cmd = [LLD, "-T", os.path.join(USER, "user.ld"), "--gc-sections", "--strip-all", "-e", "_start", "-static",
               "-o", elf] + objs + libc
        r = subprocess.run(cmd, capture_output=True, text=True)
        if r.returncode != 0:
            print(r.stderr)
            sys.exit(f"linking {name} failed")
        print(f"{name}.elf {os.path.getsize(elf)} bytes")
    linux_program("linuxtest")
    linux_program("webserver")


def linux_program(name):
    """user/NAME/NAME.c: a program for real Linux (no libc, static PIE) that runs through src/linux.rs."""
    src, obj, elf = os.path.join(USER, name, name + ".c"), os.path.join(OBJ, name + ".o"), os.path.join(USER, "out", name + ".elf")
    newest = max(os.path.getmtime(f) for f in (src, os.path.join(USER, "linuxtest", "linux.h")))
    if os.path.exists(elf) and os.path.getmtime(elf) >= newest:
        return
    for cmd in ([CLANG, "--target=x86_64-unknown-linux-gnu", "-O2", "-fPIE", "-ffreestanding", "-fno-stack-protector", "-Wall", "-c", src, "-o", obj],
                [LLD, "-pie", "--no-dynamic-linker", "-z", "noexecstack", "--strip-all", "-o", elf, obj]):
        r = subprocess.run(cmd, capture_output=True, text=True)
        if r.stderr.strip():
            print(r.stderr)
        if r.returncode != 0:
            sys.exit(f"building {name} failed")


if __name__ == "__main__":
    main()
