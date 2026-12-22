# build.ps1 - build os.iso on Windows (no WSL needed)
#
# Needs: Rust (rustup) with target x86_64-unknown-linux-gnu, Python 3,
#        and a GRUB ISO built once on Linux (default: ..\my-rust-os.iso).
# The script compiles the kernel, links it with rust-lld, then puts the new
# kernel.bin and grub.cfg into a copy of that GRUB ISO (tools\patch_iso.py).
param(
    [string]$BaseIso = (Join-Path $PSScriptRoot "..\my-rust-os.iso")
)
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

# โปรแกรมผู้ใช้ (user/): คอมไพล์แต่ละตัวเป็น staticlib แล้วลิงก์เป็น ELF ที่ 0x400000000000 (user.ld)
# ต้องทำก่อนเคอร์เนล เพราะ src/process.rs ฝังไฟล์ ELF พวกนี้ไว้ (include_bytes!)
$lld = Join-Path (rustc --print sysroot) "lib\rustlib\x86_64-pc-windows-msvc\bin\rust-lld.exe"
# ไม่ใช้ relocation-model=static: โปรแกรมอยู่ที่ 64 TiB ที่อยู่แบบ 32 บิตเอื้อมไม่ถึง ใช้แบบอ้างอิงจาก rip (ค่าปกติ) แทน
$env:RUSTFLAGS = '-C target-cpu=x86-64'
Push-Location user
cargo build --release --target x86_64-unknown-linux-gnu
$code = $LASTEXITCODE
Pop-Location
if ($code -ne 0) { throw "user programs build failed" }
New-Item -ItemType Directory -Force user\out | Out-Null
foreach ($program in "hello", "count", "crash", "spinner", "calculator", "calendar", "clock") {
    & $lld -flavor gnu -T user\user.ld --gc-sections --strip-all -e _start `
        -o "user\out\$program.elf" "user\target\x86_64-unknown-linux-gnu\release\lib$program.a"
    if ($LASTEXITCODE -ne 0) { throw "linking user program $program failed" }
}

# โปรแกรมภาษา C (ไลบรารี C ของเรา + Lua) ด้วย clang ของ LLVM: ต้องเสร็จก่อนเคอร์เนลเพราะเคอร์เนลฝังไฟล์ .elf ไว้
python tools\build_c.py
if ($LASTEXITCODE -ne 0) { throw "building C programs failed" }
# NetSurf (เว็บเบราว์เซอร์ภาษา C) + ไลบรารีของมัน: คอมไพล์เฉพาะไฟล์ที่เปลี่ยน
python tools\build_netsurf.py
if ($LASTEXITCODE -ne 0) { throw "NetSurf build failed" }

# --cfg getrandom_backend="custom" = ให้ไลบรารี getrandom ขอเลขสุ่มจากฟังก์ชันของเรา (random.rs) แทน Linux
$env:RUSTFLAGS = '-C relocation-model=static -C no-redzone=yes -C target-cpu=x86-64 --cfg getrandom_backend="custom"'
cargo build --release --target x86_64-unknown-linux-gnu
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

& $lld -flavor gnu -n -T linker.ld --gc-sections --strip-all -e _start `
    -o iso\boot\kernel.bin target\x86_64-unknown-linux-gnu\release\libkernel.a
if ($LASTEXITCODE -ne 0) { throw "link failed" }
# สำเนาที่ยังมีชื่อฟังก์ชัน ไว้แปลที่อยู่จากคำสั่ง prof (llvm-symbolizer) ไม่ได้ใส่ใน ISO
& $lld -flavor gnu -n -T linker.ld --gc-sections -e _start `
    -o target\kernel-symbols.elf target\x86_64-unknown-linux-gnu\release\libkernel.a

# ไม่มี ISO ต้นแบบของ GRUB ที่ ..\my-rust-os.iso แล้ว = ใช้ base.iso (สำเนาที่เก็บไว้ในโปรเจกต์)
if (-not (Test-Path $BaseIso)) { $BaseIso = Join-Path $PSScriptRoot "base.iso" }
# programs that are too big to live inside the kernel go into programs.pak (a GRUB module)
python tools\mkpak.py user\out\programs.pak chello=user\out\chello.elf threads=user\out\threads.elf paint=user\out\paint.elf tone=user\out\tone.elf linuxtest=user\out\linuxtest.elf webserver=user\out\webserver.elf fetch=user\out\fetch.elf lua=user\out\lua.elf netsurf=user\out\netsurf.elf
if ($LASTEXITCODE -ne 0) { throw "mkpak failed" }
python tools\patch_iso.py $BaseIso iso\boot\kernel.bin os.iso iso\boot\grub\grub.cfg user\out\programs.pak
if ($LASTEXITCODE -ne 0) { throw "making os.iso failed" }

# แผ่นสำหรับเครื่อง UEFI: ตัวบูต UEFI (uefi/ ฝังเคอร์เนลไว้ในตัว) + ภาพดิสก์ GPT (os-uefi.img)
# ตัวบูตไม่ใช้ RUSTFLAGS ของเคอร์เนล
$env:RUSTFLAGS = ''
Push-Location uefi
cargo build --release --target x86_64-unknown-uefi
$code = $LASTEXITCODE
Pop-Location
if ($code -ne 0) { throw "UEFI loader build failed" }
python tools\mkuefi.py uefi\target\x86_64-unknown-uefi\release\bootx64.efi os-uefi.img
if ($LASTEXITCODE -ne 0) { throw "making os-uefi.img failed" }

# ฮาร์ดดิสก์จำลอง 64 MB สำหรับเก็บไฟล์ สร้างครั้งเดียว ถ้ามีอยู่แล้วไม่แตะ (ไฟล์ของผู้ใช้อยู่ในนั้น)
$disk = Join-Path $PSScriptRoot "disk.img"
if (-not (Test-Path $disk)) {
    $stream = [System.IO.File]::Create($disk)
    $stream.SetLength(64MB)
    $stream.Close()
    Write-Host "created disk.img (64 MB) for saved files"
}

Write-Host "os.iso is ready. Run it with:  .\run.ps1"
