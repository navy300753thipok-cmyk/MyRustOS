# bash tools/mediatest/run-aac.sh OUTDIR (from the project folder)
set -e
O=$1; mkdir -p $O; W=$(cygpath -m $O)
"/c/Program Files/LLVM/bin/clang.exe" -O2 -w tools/mediatest/mf.c -o $O/mf.exe
(cd tools/mediatest && cargo build --release -q)
T=tools/mediatest/target/release/mediatest.exe
for s in "44100 2 128" "48000 2 192" "44100 1 96" "48000 1 128" "44100 2 96"; do set -- $s; f=$W/a$1-$2-$3
 $O/mf.exe aac $f.m4a $1 $2 $3 11; $O/mf.exe pcm $f.m4a $f.pcm >/dev/null; $T aac $f.m4a $f.pcm $2; done
$T fuzz $W/a44100-2-128.m4a 150
