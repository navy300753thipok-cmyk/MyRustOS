"""The pairing arithmetic of Bluetooth in plain Python, for the pretend devices of btsim.py.

Written apart from src/bt_crypto.rs on purpose: a mistake on one side makes the two disagree.
Slow and not safe against timing: only for tests. `python tools/btcrypto.py` checks the samples of the specification.
"""

P = 2**256 - 2**224 + 2**192 + 2**96 - 1
B = 0x5AC635D8AA3A93E7B3EBBD55769886BC651D06B0CC53B0F63BCE3C3E27D2604B
G = (0x6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296, 0x4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5)


def add(p, q):
    if p is None or q is None:
        return p or q
    if p[0] == q[0]:
        if (p[1] + q[1]) % P == 0:
            return None
        m = (3 * p[0] * p[0] - 3) * pow(2 * p[1], -1, P)
    else:
        m = (q[1] - p[1]) * pow(q[0] - p[0], -1, P)
    x = (m * m - p[0] - q[0]) % P
    return x, (m * (p[0] - x) - p[1]) % P


def times(k, p):
    out = None
    while k:
        if k & 1:
            out = add(out, p)
        p, k = add(p, p), k >> 1
    return out


def public(secret):
    x, y = times(secret, G)
    return x.to_bytes(32, "little") + y.to_bytes(32, "little")


def agree(secret, theirs):
    p = int.from_bytes(theirs[:32], "little"), int.from_bytes(theirs[32:], "little")
    assert (p[1] ** 2 - p[0] ** 3 + 3 * p[0] - B) % P == 0, "not on the curve"
    return times(secret, p)[0].to_bytes(32, "big")


def _sbox():
    p, q, s = 1, 1, [0x63] * 256
    while True:
        p ^= (p << 1 ^ (0x1B if p & 0x80 else 0)) & 0xFF
        for n in (1, 2, 4):
            q ^= q << n & 0xFF
        if q & 0x80:
            q ^= 9
        s[p] = 0x63 ^ q ^ (q << 1 | q >> 7) & 255 ^ (q << 2 | q >> 6) & 255 ^ (q << 3 | q >> 5) & 255 ^ (q << 4 | q >> 4) & 255
        if p == 1:
            return s


S = _sbox()


def aes(key, data):
    """AES-128, both high byte first"""
    w = [list(key[i:i + 4]) for i in range(0, 16, 4)]
    r = 1
    for i in range(4, 44):
        t = w[-1]
        if i % 4 == 0:
            t = [S[t[1]] ^ r, S[t[2]], S[t[3]], S[t[0]]]
            r = r << 1 ^ (0x11B if r & 0x80 else 0)
        w.append([a ^ b for a, b in zip(w[i - 4], t)])
    keys = [sum(w[i:i + 4], []) for i in range(0, 44, 4)]
    x2 = lambda a: a << 1 ^ (0x11B if a & 0x80 else 0)
    s = [a ^ b for a, b in zip(data, keys[0])]
    for n in range(1, 11):
        s = [S[s[(i + 4 * (i % 4)) % 16]] for i in range(16)]
        if n < 10:
            m = []
            for c in range(0, 16, 4):
                a = s[c:c + 4]
                m += [x2(a[i]) ^ x2(a[(i + 1) % 4]) ^ a[(i + 1) % 4] ^ a[(i + 2) % 4] ^ a[(i + 3) % 4] for i in range(4)]
            s = m
        s = [a ^ b for a, b in zip(s, keys[n])]
    return bytes(s)


def cmac(key, m):
    dbl = lambda v: (int.from_bytes(v, "big") << 1 & (1 << 128) - 1 ^ (0x87 if v[0] & 0x80 else 0)).to_bytes(16, "big")
    k = dbl(aes(key, bytes(16)))
    if not m or len(m) % 16:
        k, m = dbl(k), m + b"\x80" + bytes(-len(m) - 1 & 15)
    c = bytes(16)
    for i in range(0, len(m), 16):
        b = m[i:i + 16]
        if i + 16 == len(m):
            b = bytes(x ^ y for x, y in zip(b, k))
        c = aes(key, bytes(x ^ y for x, y in zip(c, b)))
    return c


R = lambda b: bytes(reversed(b))  # everything below takes and gives the order of the air: low byte first
xor = lambda a, b: bytes(x ^ y for x, y in zip(a, b))
e = lambda k, d: R(aes(R(k), R(d)))


def c1(k, r, preq, pres, ia, ra):  # addresses: 6 bytes + kind
    return e(k, xor(e(k, xor(r, ia[6:] + ra[6:] + preq + pres)), ra[:6] + ia[:6] + bytes(4)))


def s1(k, responder, initiator):
    return e(k, initiator[:8] + responder[:8])


def f4(u, v, x, z):
    return R(cmac(R(x), R(u) + R(v) + bytes([z])))


def f5(w, n1, n2, a1, a2):  # w: high byte first
    t = cmac(bytes.fromhex("6C888391AAF5A53860370BDB5A6083BE"), w)
    return tuple(R(cmac(t, bytes([i]) + b"btle" + R(n1) + R(n2) + R(a1) + R(a2) + b"\x01\x00")) for i in (0, 1))


def f6(k, n1, n2, r, io, a1, a2):
    return R(cmac(R(k), R(n1) + R(n2) + R(r) + R(io) + R(a1) + R(a2)))


def private_address(irk, part=b"\x94\x81\x70"):
    return e(irk, part + bytes(13))[:3] + part


if __name__ == "__main__":
    h = lambda s: R(bytes.fromhex(s))
    assert aes(bytes.fromhex("000102030405060708090a0b0c0d0e0f"), bytes.fromhex("00112233445566778899aabbccddeeff")).hex() == "69c4e0d86a7b0430d8cdb78070b4c55a"
    assert c1(bytes(16), h("5783D52156AD6F0E6388274EC6702EE0"), h("07071000000101"), h("05000800000302"), h("01A1A2A3A4A5A6"), h("00B1B2B3B4B5B6")) == h("1e1e3fef878988ead2a74dc5bef13b86")
    n1, n2 = h("d5cb8454d177733effffb2ec712baeab"), h("a6e8e7cc25a75f6e216583f7ff3dc4cf")
    a = 0x3F49F6D4A3C55F3874C9B3E3D2103F504AFF607BEB40B7995899B8A6CD3C1ABD
    b = 0x55188B3D32F6BB9A900AFCFBEED4E72A59CB9AC2F19D7CFB6B4FDD49F47FC5FD
    w = agree(a, public(b))
    assert w == agree(b, public(a)) and w.hex() == "ec0234a357c8ad05341010a60a397d9b99796b13b4f866f1868d34f373bfa698"
    mac, ltk = f5(w, n1, n2, h("0056123737bfce"), h("00a713702dcfc1"))
    assert ltk == h("6986791169d7cd23980522b594750a38") and mac == h("2965f176a1084a02fd3f6a20ce636e20")
    assert f6(mac, n1, n2, h("12a3343bb453bb5408da42d20c2d0fc8"), h("010102"), h("0056123737bfce"), h("00a713702dcfc1")) == h("e3c473989cd0e8c5d26c0b09da958f61")
    assert private_address(h("ec0234a357c8ad05341010a60a397d9b")) == h("7081940dfbaa")
    print("all samples right")
