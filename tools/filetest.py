# filetest.py - runs INSIDE My Rust OS: python3 filetest.py SECONDS
# Changes many files at random while the system saves them, then checks every byte.
# The check that matters comes after a restart (what is on the disk, not in memory):
#   md5sum -c yy.md5 | grep -v OK        (must print nothing)
import os, sys, time, random, hashlib
random.seed(5); T = time.time(); want = {}; n = 0; err = 0
os.makedirs("yy", exist_ok=True)
while time.time() - T < float(sys.argv[1]):
    n += 1; name = "yy/%d" % random.randrange(120); k = random.random()
    try:
        if k < 0.15 and name in want: os.remove(name); del want[name]
        elif k < 0.25 and name in want:
            new = "yy/r%d" % n; os.rename(name, new); want[new] = want.pop(name)
        elif k < 0.55 and name in want and len(want[name]) > 10:
            at = random.randrange(len(want[name])); d = random.randbytes(random.randrange(1, 90000)); b = want[name]
            with open(name, "r+b") as f: f.seek(at); f.write(d)
            want[name] = b[:at] + d + b[at + len(d):]
        elif k < 0.65 and name in want:
            c = random.randrange(len(want[name]) + 1); os.truncate(name, c); want[name] = want[name][:c]
        else:
            d = random.randbytes(random.randrange(200000)); open(name, "wb").write(d); want[name] = d
    except OSError as e: err += 1; print(e, flush=True)
    time.sleep(0.004)
time.sleep(12); os.sync()
bad = [f for f, d in want.items() if open(f, "rb").read() != d] + [f for f in os.listdir("yy") if "yy/" + f not in want]
with open("yy.md5", "w") as o:
    for f in sorted(want): o.write(hashlib.md5(want[f]).hexdigest() + "  " + f + "\n")
os.sync(); print("DONE %d steps, %d files, %d errors, %d bad" % (n, len(want), err, len(bad)), flush=True)
