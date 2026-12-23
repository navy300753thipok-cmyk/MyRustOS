# bash tools/webfonttest/run.sh OUTDIR   (from the project folder; needs clang and PowerShell 7)
set -e
O=$1; mkdir -p $O/plain $O/br; W=$(cygpath -m $O)
CC="/c/Program Files/LLVM/bin/clang.exe"
B="-DBROTLI_BIN=\"third_party/netsurf/myos/brotli.bin\""
"$CC" -O2 -Wall -Wno-deprecated-declarations "$B" tools/webfonttest/webfonttest.c -o $O/t.exe
"$CC" -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=undefined -Wno-deprecated-declarations "$B" tools/webfonttest/webfonttest.c -o $O/san.exe || echo "no sanitizer"
python tools/webfonttest/makefonts.py third_party/fonts/Inter.ttf $W
cp CLAUDE.md README.md src/font_thai.rs third_party/netsurf/myos/modern.js third_party/netsurf/myos/welcome.html third_party/netsurf/myos/font_web.bin $O/plain/
head -c 30000 /dev/urandom > $O/plain/noise; printf a > $O/plain/one; : > $O/plain/empty; head -c 300000 /dev/zero > $O/plain/zero
pwsh -NoProfile -File tools/webfonttest/pack.ps1 $W
bad=0; n=0
for f in $O/br/*; do p=$(basename $f); p=${p%.*}; p=${p%.*}; n=$((n+1)); $O/t.exe brotli $f $O/plain/$p || bad=$((bad+1)); done
echo "brotli: $n files, $bad wrong"
$O/t.exe same third_party/fonts/Inter.ttf $O/font.woff
$O/t.exe same third_party/fonts/Inter.ttf $O/font.woff2
