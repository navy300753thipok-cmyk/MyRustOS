# builds svgtest with the address checker (Git Bash): . ./run.sh; then $SVGTEST ...
CL="/c/Program Files/LLVM/bin/clang.exe"; T=../../target/svgtest; mkdir -p $T/shim; printf '#include <string.h>\n#define strncasecmp _strnicmp\n#define strcasecmp _stricmp\n' > $T/shim/strings.h
"$CL" -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=undefined -D_CRT_SECURE_NO_WARNINGS -I$T/shim -I../../third_party/netsurf/myos svgtest.c ../../third_party/netsurf/myos/css_myos.c -o $T/svgtest.exe 2>&1 | grep -E "error|warning" -A4 | head -40
export PATH="$PATH:$(dirname "$(find '/c/Program Files/LLVM/lib/clang' -name 'clang_rt.asan_dynamic-x86_64.dll' | head -1)")"; SVGTEST=$PWD/$T/svgtest.exe
