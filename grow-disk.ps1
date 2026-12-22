# grow-disk.ps1 - make disk.img bigger, so big programs from the App Store (Python, curl) fit
#   .\grow-disk.ps1              makes it 128 MB (your files stay; the old one is kept as disk-old.img)
#   .\grow-disk.ps1 -SizeMB 4096   (4 GB, the most)
# Only for a disk of an older version (before ext4). Close My Rust OS (QEMU) first.
#
# How the disk looks (src/storage.rs): sector 0 = header, then two halves A and B. Each save goes to the half
# that is not in use, so the newest files can be in B - and B starts in the middle of the disk, which moves
# when the disk grows. So: read the newest half, write it as half A of a new, bigger file.
param([int]$SizeMB = 128, [string]$Disk = (Join-Path $PSScriptRoot "disk.img"))
$ErrorActionPreference = "Stop"
$old = [IO.Path]::GetFullPath($Disk)
$backup = Join-Path (Split-Path $old) ([IO.Path]::GetFileNameWithoutExtension($old) + "-old.img")
if (-not (Test-Path $old)) { throw "There is no $old yet: run.ps1 makes one that is big enough." }
# never write over an older backup: it may be the only copy of older files
for ($i = 2; Test-Path $backup; $i++) { $backup = Join-Path (Split-Path $old) ([IO.Path]::GetFileNameWithoutExtension($old) + "-old-$i.img") }
if ($SizeMB -lt 16 -or $SizeMB -gt 4096) { throw "Choose a size from 16 to 4096 MB." }

# None = nobody else may have the file open: fails while QEMU is running
try { $in = [IO.File]::Open($old, "Open", "Read", "None") } catch { throw "disk.img is in use. Close My Rust OS (QEMU) first." }
try {
    if ($in.Length -ge [long]$SizeMB * 1MB) { throw "The disk is already $([int]($in.Length / 1MB)) MB." }
    $head = [byte[]]::new(512)
    [void]$in.Read($head, 0, 512)
    $super = [byte[]]::new(1024)
    $in.Position = 1024
    [void]$in.Read($super, 0, 1024)
    if ($super[0x38] -eq 0x53 -and $super[0x39] -eq 0xEF) { throw "This disk is ext4 already. To make it bigger: boot any Linux with it, make the file bigger, and run resize2fs. (New disks are 4 GB.)" }
    if ([Text.Encoding]::ASCII.GetString($head, 0, 8) -ne "MYRUSTFS" -or [BitConverter]::ToUInt32($head, 8) -ne 2) { throw "This is not a disk of My Rust OS (or a much older one)." }
    $active = [BitConverter]::ToUInt32($head, 12)
    $length = [BitConverter]::ToUInt32($head, 20 + 8 * $active)
    $half = [Math]::Floor(($in.Length / 512 - 1) / 2) * 512
    if ($active -gt 1 -or $length -eq 0 -or $length -gt $half) { throw "The header of the disk makes no sense. Nothing was changed." }
    $data = [byte[]]::new($length)
    $in.Position = 512 + $active * $half
    for ($at = 0; $at -lt $length; $at += $n) {
        $n = $in.Read($data, $at, $length - $at)
        if ($n -eq 0) { throw "The disk ends too early. Nothing was changed." }
    }
} finally { $in.Close() }

# the new header: half A is in use, half B is empty; length and checksum of the files stay the same
$sum = $head[(24 + 8 * $active)..(27 + 8 * $active)]
[BitConverter]::GetBytes([uint32]0).CopyTo($head, 12)
[BitConverter]::GetBytes([uint32]$length).CopyTo($head, 20)
[byte[]]$sum | ForEach-Object -Begin { $i = 24 } -Process { $head[$i++] = $_ }
[Array]::Clear($head, 28, 8)
$new = "$old.new"
$out = [IO.File]::Create($new)
try {
    $out.SetLength([long]$SizeMB * 1MB)
    $out.Write($head, 0, 512)
    $out.Write($data, 0, $length)
    $out.Flush($true)
} finally { $out.Close() }
Move-Item $old $backup
Move-Item $new $old
Write-Host "disk.img is now $SizeMB MB. The old one is $backup - delete it when you have seen that your files are there."
