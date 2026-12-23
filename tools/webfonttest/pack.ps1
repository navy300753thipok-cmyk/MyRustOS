# packs with the Brotli of .NET: pack.ps1 DIR -> font.woff2, and N.br of every file in DIR/plain with several settings
param([string]$dir)
function Pack([byte[]]$b, [int]$quality, [int]$window) {
    $out = [byte[]]::new([IO.Compression.BrotliEncoder]::GetMaxCompressedLength($b.Length) + 100); $n = 0
    if (-not [IO.Compression.BrotliEncoder]::TryCompress($b, $out, [ref]$n, $quality, $window)) { throw "brotli" }
    , $out[0..($n - 1)]
}
$head = [IO.File]::ReadAllBytes("$dir/font.head"); $body = Pack ([IO.File]::ReadAllBytes("$dir/font.raw")) 9 22
$size = [BitConverter]::GetBytes([uint32]$body.Length); [Array]::Reverse($size); [Array]::Copy($size, 0, $head, 20, 4)
[IO.File]::WriteAllBytes("$dir/font.woff2", [byte[]]($head + $body))
foreach ($f in Get-ChildItem "$dir/plain" -File) {
    $b = [IO.File]::ReadAllBytes($f.FullName)
    foreach ($s in @(@(0, 18), @(1, 10), @(2, 16), @(5, 22), @(9, 24), @(11, 22), @(11, 11))) { [IO.File]::WriteAllBytes("$dir/br/$($f.Name).$($s[0]).$($s[1])", [byte[]](Pack $b $s[0] $s[1])) }
}
