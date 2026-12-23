# bash tools/mediatest/run-h264.sh OUTDIR (from the project folder, after run-aac.sh built mf.exe)
O=$1; W=$(cygpath -m $O)
(cd tools/mediatest && cargo build --release -q 2>/dev/null)
T=tools/mediatest/target/release/mediatest.exe
# w h fps frames kbps profile(66 base 77 main 100 high) b-frames
for s in "320 240 30 90 300 66 0" "320 240 30 90 300 77 0" "320 240 30 90 300 77 2" "320 240 30 90 400 100 0" "640 360 30 120 700 100 2" "322 182 25 60 200 100 1" "1280 720 30 60 3000 100 2" "640 360 30 60 6000 77 2" "640 360 30 60 90 100 2"; do set -- $s; f=$W/v$(echo $s | tr ' ' -)
 [ -f $f.mp4 ] || $O/mf.exe h264 $f.mp4 $s; [ -f $f.yuv ] || $O/mf.exe yuv $f.mp4 $f.yuv >/dev/null; $T h264 $f.mp4 $f.yuv; done
