# builds and runs csstest with the address checker (Git Bash): . ./run.sh [arguments]
CL="/c/Program Files/LLVM/bin/clang.exe"; T=../../target/csstest; mkdir -p $T/shim; printf '#include <string.h>\n#define strncasecmp _strnicmp\n#define strcasecmp _stricmp\n' > $T/shim/strings.h
"$CL" -O1 -g -fsanitize=address -D_CRT_SECURE_NO_WARNINGS -I$T/shim -I../../third_party/netsurf/myos csstest.c -o $T/csstest.exe 2>&1 | grep -E "error|warning" -A4 | head -40
export PATH="$PATH:$(dirname "$(find '/c/Program Files/LLVM/lib/clang' -name 'clang_rt.asan_dynamic-x86_64.dll' | head -1)")"
$T/csstest.exe; $T/csstest.exe fuzz ${1:-60000} 2>&1 | grep -v "^  \|^Shadow\|^=>" | head -${2:-24}
