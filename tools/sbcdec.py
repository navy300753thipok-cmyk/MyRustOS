"""An SBC decoder in plain Python, written from the A2DP specification apart from src/sbc.rs, to check it.

  python tools/sbcdec.py check IN.sbc ORIGINAL.pcm     decode and compare (16-bit stereo)
"""
import array
import math
import sys

HALF = """0 1.56575398E-04 3.43256425E-04 5.54620202E-04 8.23919506E-04 1.13992507E-03 1.47640169E-03 1.78371725E-03
2.01182542E-03 2.10371989E-03 1.99454554E-03 1.61656283E-03 9.02154502E-04 -1.78805361E-04 -1.64973098E-03 -3.49717454E-03
5.65949473E-03 8.02941163E-03 1.04584443E-02 1.27472335E-02 1.46525263E-02 1.59045603E-02 1.62208471E-02 1.53184106E-02
1.29371806E-02 8.85757540E-03 2.92408442E-03 -4.91578024E-03 -1.46404076E-02 -2.61098752E-02 -3.90751381E-02 -5.31873032E-02
6.79989431E-02 8.29847578E-02 9.75753918E-02 1.11196689E-01 1.23264548E-01 1.33264415E-01 1.40753505E-01 1.45389847E-01 1.46955068E-01"""
C = [float(x) for x in HALF.split()]
C += [(-1 if i in (48, 64) else 1) * C[80 - i] for i in range(41, 80)]
D = [-8 * c for c in C]
N = [[math.cos((i + 0.5) * (k + 4) * math.pi / 8) for i in range(8)] for k in range(16)]
OFFSET = {0: (-2, 0, 0, 0, 0, 0, 0, 1), 1: (-3, 0, 0, 0, 0, 0, 1, 2), 2: (-4, 0, 0, 0, 0, 0, 1, 2), 3: (-4, 0, 0, 0, 0, 0, 1, 2)}


def crc8(bits):
    c = 0x0F
    for b in bits:
        c = (c << 1 & 255) ^ (0x1D if (c >> 7) ^ b else 0)
    return c


def allocate(sf, rate, pool):
    need = [[-5 if f == 0 else (n // 2 if (n := f - OFFSET[rate][b]) > 0 else n) for b, f in enumerate(ch)] for ch in sf]
    count, slices, level = 0, 0, max(map(max, need)) + 1
    while True:
        level -= 1
        count += slices
        slices = sum(1 if level + 1 < n < level + 16 else 2 if n == level + 1 else 0 for ch in need for n in ch)
        if count + slices >= pool:
            break
    if count + slices == pool:
        count += slices
        level -= 1
    bits = [[0 if n < level + 2 else min(n - level, 16) for n in ch] for ch in need]
    order = [(c, b) for b in range(8) for c in (0, 1)]
    for c, b in order:
        if count >= pool:
            break
        if 2 <= bits[c][b] < 16:
            bits[c][b] += 1
            count += 1
        elif need[c][b] == level + 1 and pool > count + 1:
            bits[c][b] = 2
            count += 2
    for c, b in order:
        if count >= pool:
            break
        if bits[c][b] < 16:
            bits[c][b] += 1
            count += 1
    return bits


class Decoder:
    def __init__(self):
        self.v = [[0.0] * 160, [0.0] * 160]

    def frame(self, d):
        """one frame -> (its length, [left, right, left, ...])"""
        assert d[0] == 0x9C, "no sync word"
        rate, blocks, mode, alloc, bands = d[1] >> 6, 4 * ((d[1] >> 4 & 3) + 1), d[1] >> 2 & 3, d[1] >> 1 & 1, 8 if d[1] & 1 else 4
        assert mode == 3 and alloc == 0 and bands == 8, "only the kind that src/sbc.rs makes"
        pool, size = d[2], 4 + 8 + (8 + blocks * d[2] + 7) // 8
        assert len(d) >= size, "cut short"
        word = int.from_bytes(d[4:size], "big")
        left = [(size - 4) * 8]

        def take(n):
            left[0] -= n
            return word >> left[0] & (1 << n) - 1

        join = [take(1) for _ in range(8)]
        sf = [[take(4) for _ in range(8)] for _ in (0, 1)]
        head = [d[1] >> 7 - i & 1 for i in range(8)] + [d[2] >> 7 - i & 1 for i in range(8)] + join + [f >> 3 - i & 1 for ch in sf for f in ch for i in range(4)]
        assert crc8(head) == d[3], "wrong checksum"
        bits = allocate(sf, rate, pool)
        out = []
        for _ in range(blocks):
            s = [[2 ** (sf[c][b] + 1) * ((take(n) * 2 + 1) / (2 ** n - 1) - 1) if (n := bits[c][b]) else 0.0 for b in range(8)] for c in (0, 1)]
            for b in range(8):
                if join[b]:
                    s[0][b], s[1][b] = s[0][b] + s[1][b], s[0][b] - s[1][b]
            both = []
            for c in (0, 1):
                v = self.v[c] = [sum(map(float.__mul__, row, s[c])) for row in N] + self.v[c][:144]
                u = [x for i in range(5) for x in v[i * 32:i * 32 + 8] + v[i * 32 + 24:i * 32 + 32]]
                both.append([sum(u[j + 8 * i] * D[j + 8 * i] for i in range(10)) for j in range(8)])
            for l, r in zip(*both):
                out += [max(-32768, min(32767, round(l))), max(-32768, min(32767, round(r)))]
        return size, out


def decode(data):
    dec, at, out = Decoder(), 0, array.array("h")
    while at < len(data):
        n, pcm = dec.frame(data[at:])
        out.extend(pcm)
        at += n
    return out


def compare(got, want, shift=73):
    """signal to noise in dB; the filters delay the sound by 73 samples"""
    got = got[2 * shift:]
    n = min(len(got), len(want))
    noise = sum((a - b) ** 2 for a, b in zip(got[:n], want[:n])) or 1
    return 10 * math.log10(sum(x * x for x in want[:n]) / noise)


if __name__ == "__main__":
    got = decode(open(sys.argv[2], "rb").read())
    want = array.array("h", open(sys.argv[3], "rb").read())
    best = max(range(60, 90), key=lambda s: compare(got[:8000], want[:8000], s))
    print(f"{len(got) // 256} frames right, delay {best}, signal to noise {compare(got, want, best):.1f} dB")
