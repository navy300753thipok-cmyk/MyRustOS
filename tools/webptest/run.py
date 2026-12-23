"""Compare src/webp.rs with the decoder of Edge (libwebp): python tools/webptest/run.py [folder for the pictures]"""
import http.server, os, subprocess, sys, tempfile, threading, shutil
HERE = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.dirname(os.path.dirname(HERE))
OUT = sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(); os.makedirs(OUT, exist_ok=True)
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
done = threading.Event()
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(s):
        f = {"/": HERE + "/page.html", "/lake.jpg": ROOT + "/src/art/lake.jpg"}.get(s.path)
        s.send_response(200 if f else 404); s.send_header("Content-Type", "text/html" if s.path == "/" else "image/jpeg"); s.end_headers()
        if f: s.wfile.write(open(f, "rb").read())
    def do_POST(s):
        d = s.rfile.read(int(s.headers["Content-Length"])); open(os.path.join(OUT, os.path.basename(s.path)), "wb").write(d)
        s.send_response(200); s.send_header("Content-Length", "0"); s.end_headers()
        if s.path == "/info": done.set()
    def log_message(s, *a): pass
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H); threading.Thread(target=srv.serve_forever, daemon=True).start()
profile = tempfile.mkdtemp()
edge = subprocess.Popen([EDGE, "--headless=new", "--no-first-run", f"--user-data-dir={profile}", f"http://127.0.0.1:{srv.server_port}/"], stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
ok = done.wait(100); edge.terminate(); edge.wait(); shutil.rmtree(profile, ignore_errors=True)
info = open(os.path.join(OUT, "info"), encoding="utf8").read().split("\n") if ok else []
if not info or info[0].startswith("ERROR"): sys.exit("Edge gave no pictures: " + "".join(info))
subprocess.run(["cargo", "build", "--offline", "--release", "-q"], cwd=HERE, check=True)
bad = 0
for line in info:
    n = line.split()[0]; f = os.path.join(OUT, n)
    r = subprocess.run([HERE + "/target/release/webptest.exe", "decode", f + ".webp", f + ".out"], capture_output=True, text=True)
    if r.returncode: print(line, "FAILED", r.stderr.strip()[:200]); bad += 1; continue
    a, b = open(f + ".out", "rb").read(), open(f + ".rgba", "rb").read()
    if a != b:
        # Edge multiplied the colours of half clear pixels with alpha and divided them again: allow that rounding,
        # and only that (alpha itself and pixels that are not clear must be the same)
        diff = [abs(x - y) for i, (x, y) in enumerate(zip(a, b)) if x != y and (i % 4 == 3 or a[i | 3] == 255 or abs(x - y) * a[i | 3] > 2 * 255)]
        if diff or len(a) != len(b): print(line, "sizes", len(a), len(b), "values that differ", len(diff), "most", max(diff or [0])); bad += 1
print(len(info) - bad, "of", len(info), "the same as Edge")
