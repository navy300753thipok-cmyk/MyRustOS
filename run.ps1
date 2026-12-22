# run.ps1 - start My Rust OS in QEMU with the disk that keeps your files
#   -cdrom os.iso      : boot from the OS image (build it with .\build.ps1)
#   -drive disk.img    : the hard disk where files are saved
#   -smp N             : N CPU cores (up to 4 of the ones this PC has)
#   -m 4096M           : 4 GB of RAM (all files are in RAM too), or half of what this PC has if that is less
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
$qemu = "C:\Program Files\qemu\qemu-system-x86_64.exe"
$iso = Join-Path $PSScriptRoot "os.iso"
$disk = Join-Path $PSScriptRoot "disk.img"
if (-not (Test-Path $disk)) {
    $stream = [System.IO.File]::Create($disk)
    $stream.SetLength(4GB)
    $stream.Close()
}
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
