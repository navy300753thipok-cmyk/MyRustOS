# run.ps1 - start My Rust OS in QEMU with the disk that keeps your files
#   -cdrom os.iso      : boot from the OS image (build it with .\build.ps1)
#   -drive disk.img    : the hard disk where files are saved
#   -smp N             : N CPU cores (up to 4 of the ones this PC has)
#   -m 4096M           : 4 GB of RAM (files you use stay in RAM), or half of what this PC has if that is less
#   -nic user,...      : a network card (RTL8139) connected to the internet through Windows
#                        (QEMU "user networking": router 10.0.2.2, DNS 10.0.2.3, we get 10.0.2.15)
#                        hostfwd: http://localhost:8080 in Windows goes to port 8080 of the OS (try "webserver")
#                        127.0.0.1 = only this PC can use it, not the rest of your network
#   -audiodev / hda    : a sound card (Intel HD Audio) that plays through Windows
#                        (timer-period=1000: QEMU skips 43 ms of sound now and then; this makes it rarer)
#   -display gtk,zoom-to-fit=on : the 1920x1080 picture shrinks to fit the window
#                        (Ctrl+Alt+F = full screen, sharp 1:1 on a 1920x1080 monitor; again = back)
#   -accel whpx -accel tcg : use the real CPU (Windows Hypervisor Platform, about 3x faster);
#                        if Windows does not have it, fall back to the slow software CPU
$ErrorActionPreference = "Stop"
$qemu = "C:\Program Files\qemu\qemu-system-x86_64.exe"
$iso = Join-Path $PSScriptRoot "os.iso"
$disk = Join-Path $PSScriptRoot "disk.img"
if (-not (Test-Path $disk)) {
    $stream = [System.IO.File]::Create($disk)
    $stream.SetLength(4GB)
    $stream.Close()
}
# A disk of an older version is changed to ext4 (the file system of Linux) by the OS when it starts. First keep a copy
# of your files here, in the old format: disk-before-ext4.img. It is only as big as your files need.
function Backup-OldDisk([string]$Path) {
    try { $in = [IO.File]::Open($Path, "Open", "Read", "Read") } catch { return } # another copy of the OS is using it
    try {
        $head = [byte[]]::new(512)
        [void]$in.Read($head, 0, 512)
        if ([Text.Encoding]::ASCII.GetString($head, 0, 8) -ne "MYRUSTFS") { return }
        $active = [BitConverter]::ToUInt32($head, 12)
        $half = [Math]::Floor(($in.Length / 512 - 1) / 2) * 512
        $stem = Join-Path (Split-Path $Path) ([IO.Path]::GetFileNameWithoutExtension($Path) + "-before-ext4")
        $backup = "$stem.img"
        for ($i = 2; Test-Path $backup; $i++) { $backup = "$stem-$i.img" } # never write over an older backup
        Write-Host "Keeping a copy of your files in $backup ..."
        $length = [long][BitConverter]::ToUInt32($head, 20 + 8 * $active)
        if ($active -gt 1 -or $length -eq 0 -or $length -gt $half) { throw "The disk looks damaged. Nothing was changed; ask for help before you start the OS." }
        # the copy: a small disk of the old format whose half A holds the newest files
        $sum = [BitConverter]::ToUInt32($head, 24 + 8 * $active)
        [BitConverter]::GetBytes([uint32]0).CopyTo($head, 12)
        [BitConverter]::GetBytes([uint32]$length).CopyTo($head, 20)
        [BitConverter]::GetBytes([uint32]$sum).CopyTo($head, 24)
        [Array]::Clear($head, 28, 8)
        $out = [IO.File]::Create("$backup.part")
        try {
            $out.SetLength(512 + 2 * ([Math]::Ceiling($length / 1MB) + 8) * 1MB)
            $out.Write($head, 0, 512)
            $buffer = [byte[]]::new(4MB)
            $in.Position = 512 + $active * $half
            for ($left = $length; $left -gt 0; $left -= $n) {
                $n = $in.Read($buffer, 0, [Math]::Min($left, $buffer.Length))
                if ($n -eq 0) { throw "The disk ends too early. Nothing was changed." }
                $out.Write($buffer, 0, $n)
            }
            $out.Flush($true)
        } finally { $out.Close() }
        Move-Item "$backup.part" $backup
    } finally { $in.Close() }
}
Backup-OldDisk $disk
# a very small disk of an older version has no room for ext4 next to the old files: make it 4 GB, like a new one
if ((Get-Item $disk).Length -lt 128MB) { & (Join-Path $PSScriptRoot "grow-disk.ps1") -SizeMB 4096 -Disk $disk }
$memory = [Math]::Min(4096, [Math]::Floor((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 2MB))
$cores = [Math]::Min(4, [Environment]::ProcessorCount)
# QEMU refuses to start when port 8080 is taken (a second copy of the OS, another web server): then go without
$forward = ""
try {
    $probe = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 8080)
    $probe.ExclusiveAddressUse = $true
    $probe.Start()
    $probe.Stop()
    $forward = ",hostfwd=tcp:127.0.0.1:8080-:8080"
} catch {
    Write-Host "Port 8080 of Windows is in use: http://localhost:8080 will not reach this copy of the OS."
}
& $qemu -display "gtk,zoom-to-fit=on" -smp $cores -accel whpx -accel tcg -cdrom $iso -drive "file=$disk,format=raw,index=0,media=disk" -m "$($memory)M" -nic "user,model=rtl8139$forward" -audiodev dsound,id=snd0,timer-period=1000 -device intel-hda -device hda-output,audiodev=snd0
