"""The pretend keyboards and mice of btsim.py: they pair, encrypt and send reports like real ones.

Each also misbehaves on purpose: it sends key presses BEFORE the link is encrypted. The OS must ignore those.
"""
import os
import queue
import re
import struct
import time

import btcrypto as bt

KEYS = {c: 4 + i for i, c in enumerate("abcdefghijklmnopqrstuvwxyz")} | {c: 30 + i for i, c in enumerate("1234567890")} | {"\n": 40, " ": 44, "-": 45, ".": 55}
KEYBOARD_MAP = bytes.fromhex("05010906a101850105071 9e029e71500250175019508810295017508810195067508150026ff00190029ff8100c0"
                             "050c0901a10185031900 2a3c021500263c02950175108100c0".replace(" ", ""))
MOUSE_MAP = bytes.fromhex("05010902a10185010901a100050919012905150025019505750181029501750381010501093009311601f826ff07750c95028106"
                          "0938158125 7f750895018106c0c0".replace(" ", ""))


class Link:
    """One connection, seen from the device. The adapter puts what the computer sends into `inbox`."""

    def __init__(self, adapter, peer, handle):
        self.adapter, self.peer, self.handle = adapter, peer, handle
        self.inbox = {}
        self.partial = b""
        self.encrypted = False
        self.open = True
        self.key = None  # what the computer must use to encrypt

    def box(self, cid):
        return self.inbox.setdefault(cid, queue.Queue())

    def get(self, cid, seconds=60):
        end = time.time() + seconds
        while self.open and time.time() < end:
            try:
                return self.box(cid).get(timeout=0.2)
            except queue.Empty:
                pass
        raise EOFError("link closed" if not self.open else "the computer says nothing")

    def send(self, cid, data):
        if not self.open:
            raise EOFError("link closed")
        whole = struct.pack("<HH", len(data), cid) + data
        size = 27 if self.peer.le else 300
        for i in range(0, len(whole), size):
            part = whole[i:i + size]
            self.adapter.acl(struct.pack("<HH", self.handle | (1 if i else 2) << 12, len(part)) + part)

    def took(self, flags, data):
        self.partial = self.partial + data if flags & 3 == 1 else data
        if len(self.partial) >= 4 and len(self.partial) >= 4 + struct.unpack("<H", self.partial[:2])[0]:
            size, cid = struct.unpack("<HH", self.partial[:4])
            self.box(cid).put(self.partial[4:4 + size])

    def wait_encrypted(self):
        end = time.time() + 15
        while self.open and not self.encrypted and time.time() < end:
            time.sleep(0.02)
        if not self.encrypted:
            raise EOFError("never encrypted")


class Peer:
    def __init__(self, address, name, rssi, le, keyboard, **how):
        self.address = bytes(int(x, 16) for x in reversed(address.split(":")))
        self.name, self.rssi, self.le, self.keyboard = name.encode(), rssi, le, keyboard
        self.legacy, self.irk, self.sdp = how.get("legacy"), how.get("irk"), how.get("sdp", True)
        self.bond = None  # (ediv + rand, key)
        self.link = None
        self.times = 0

    def air(self):
        """the address it uses now: (bytes, kind)"""
        if self.le and self.irk and self.bond:
            return bt.private_address(self.irk, bytes([self.times, 0x11, 0x55])), 1
        return self.address, 1 if self.le else 0

    def say(self, *text):
        print(f"[{self.name.decode()}]", *text, flush=True)

    # ---------- the life of one connection ----------

    def live(self, link):
        self.times += 1
        try:
            (self.live_le if self.le else self.live_classic)(link)
        except (EOFError, OSError, AssertionError) as e:
            self.say("ends:", repr(e))

    def live_le(self, link):
        link.send(4, b"\x1b\x20\x00" + self.press("e"))  # before encryption: must be ignored
        if not self.bond:
            self.pair(link)
        else:
            link.wait_encrypted()
            self.say("encrypted again with the stored key")
        link.send(5, struct.pack("<BBHHHHH", 0x12, 7, 8, 6, 9, 30, 300))  # wishes for its timing
        self.gatt_ready = self.times > 1
        import threading
        threading.Thread(target=self.play, args=(link, lambda r, i: link.send(4, struct.pack("<BH", 0x1B, 0x20 if i != 3 else 0x24) + r)), daemon=True).start()
        self.gatt(link)

    def pair(self, link):
        ask = link.get(6)
        assert ask[0] == 1, ask.hex()
        self.say("pairing request", ask.hex())
        reply = bytes([2, 2 if self.keyboard else 3, 0, (5 if self.keyboard else 1) | (0 if self.legacy else 8), 16, 0, (1 if self.legacy else 0) | (2 if self.irk else 0)])
        link.send(6, reply)
        us, them = self.air()[0] + b"\x01", self.link_owner
        typed = self.keyboard and ask[3] & 4
        if self.legacy:
            promise = link.get(6)[1:]
            code = self.type_code().to_bytes(16, "little") if typed else bytes(16)
            mine = os.urandom(16)
            link.send(6, b"\x03" + bt.c1(code, mine, ask, reply, them, us))
            his = self.expect(link, 4)
            if bt.c1(code, his, ask, reply, them, us) != promise:
                link.send(6, b"\x05\x04")
                raise EOFError("wrong code")
            link.key = (bytes(10), bt.s1(code, mine, his))
            link.send(6, b"\x04" + mine)
            link.wait_encrypted()
            ident, key = os.urandom(10), os.urandom(16)
            link.send(6, b"\x06" + key)
            link.send(6, b"\x07" + ident)
        else:
            theirs = self.expect(link, 0x0C)
            secret = int.from_bytes(os.urandom(32), "big") >> 1
            public = bt.public(secret)
            link.send(6, b"\x0c" + public)
            w = bt.agree(secret, theirs)
            ax, bx = theirs[:32], public[:32]
            code = 0
            if typed:
                code = self.type_code()
                for bit in range(20):
                    z = 0x80 | code >> bit & 1
                    promise = self.expect(link, 3)
                    nb = os.urandom(16)
                    link.send(6, b"\x03" + bt.f4(bx, ax, nb, z))
                    na = self.expect(link, 4)
                    if bt.f4(ax, bx, na, z) != promise:
                        link.send(6, b"\x05\x04")
                        raise EOFError("wrong code")
                    link.send(6, b"\x04" + nb)
            else:
                nb = os.urandom(16)
                link.send(6, b"\x03" + bt.f4(bx, ax, nb, 0))
                na = self.expect(link, 4)
                link.send(6, b"\x04" + nb)
            mac, key = bt.f5(w, na, nb, them, us)
            r = code.to_bytes(16, "little")
            check = self.expect(link, 0x0D)
            assert check == bt.f6(mac, na, nb, r, ask[1:4], them, us), "check of the computer is wrong"
            link.key = (bytes(10), key)
            link.send(6, b"\x0d" + bt.f6(mac, nb, na, r, reply[1:4], us, them))
            link.wait_encrypted()
            ident = bytes(10)
        if self.irk:
            link.send(6, b"\x08" + self.irk)
            link.send(6, b"\x09\x01" + self.address)
        self.bond = (ident, key)
        self.say("PAIRED", "(old way)" if self.legacy else "(secure connections)", "with a code" if typed else "")

    def expect(self, link, code):
        m = link.get(6)
        assert m[0] == code, f"wanted {code}, got {m.hex()}"
        return m[1:]

    def type_code(self):
        """The person reads the code on the screen: here from the serial log of the test machine."""
        flags = self.flags
        path = flags[flags.index("--serial") + 1]
        end = time.time() + 30
        while time.time() < end:
            found = re.findall(r"test passkey (\d{6})", open(path, encoding="utf-8", errors="replace").read())
            if len(found) > Peer.codes:
                Peer.codes = len(found)
                time.sleep(4)
                self.say("types", found[-1])
                return int(found[-1]) ^ (1 if "--wrong" in flags else 0)
            time.sleep(0.2)
        raise EOFError("no code on the screen")

    codes = 0

    # ---------- GATT ----------

    def table(self):
        ref = lambda i: bytes([i, 1])
        char = lambda props, at, kind: struct.pack("<BHH", props, at, kind)
        t = {0x10: (0x2800, b"\x12\x18"), 0x11: (0x2803, char(2, 0x12, 0x2A4B)), 0x12: (0x2A4B, KEYBOARD_MAP if self.keyboard else MOUSE_MAP),
             0x13: (0x2803, char(6, 0x14, 0x2A4E)), 0x14: (0x2A4E, b"\x01"), 0x1F: (0x2803, char(0x12, 0x20, 0x2A4D)), 0x20: (0x2A4D, b""), 0x21: (0x2902, b"\0\0"), 0x22: (0x2908, ref(1))}
        if self.keyboard:
            t |= {0x23: (0x2803, char(0x12, 0x24, 0x2A4D)), 0x24: (0x2A4D, b""), 0x25: (0x2902, b"\0\0"), 0x26: (0x2908, ref(3)),
                  0x27: (0x2803, char(0x0E, 0x28, 0x2A4D)), 0x28: (0x2A4D, b"\0"), 0x29: (0x2908, b"\x01\x02")}
        t |= {0x40: (0x2800, b"\x0f\x18"), 0x41: (0x2803, char(0x12, 0x42, 0x2A19)), 0x42: (0x2A19, b"\x57"), 0x43: (0x2902, b"\0\0")}
        return t

    def gatt(self, link):
        t = self.table()
        ends = {0x10: 0x2F, 0x40: 0x4F}
        while True:
            m = link.get(4, 3600)
            assert link.encrypted, "asked before encryption"
            op = m[0]
            fail = lambda why, at=0: link.send(4, struct.pack("<BBHB", 1, op, at, why))
            if op == 2:
                link.send(4, b"\x03\x17\x00")
            elif op == 6:
                a, b = struct.unpack("<HH", m[1:5])
                hit = [h for h, (k, v) in t.items() if a <= h <= b and k == 0x2800 and v == m[7:]]
                link.send(4, b"\x07" + b"".join(struct.pack("<HH", h, ends[h]) for h in hit)) if hit else fail(10, a)
            elif op == 8:
                a, b, kind = struct.unpack("<HHH", m[1:7])
                hit = [(h, v) for h, (k, v) in sorted(t.items()) if a <= h <= b and k == kind]
                hit = [x for x in hit if len(x[1]) == len(hit[0][1])][:20 // (2 + len(hit[0][1]))] if hit else []
                link.send(4, bytes([9, 2 + len(hit[0][1])]) + b"".join(struct.pack("<H", h) + v for h, v in hit)) if hit else fail(10, a)
            elif op == 4:
                a, b = struct.unpack("<HH", m[1:5])
                hit = [(h, k) for h, (k, _) in sorted(t.items()) if a <= h <= b][:5]
                link.send(4, b"\x05\x01" + b"".join(struct.pack("<HH", *x) for x in hit)) if hit else fail(10, a)
            elif op in (0x0A, 0x0C):
                h, off = struct.unpack("<H", m[1:3])[0], struct.unpack("<H", m[3:5])[0] if op == 0x0C else 0
                link.send(4, bytes([op + 1]) + t[h][1][off:off + 22]) if h in t else fail(1, h)
            elif op == 0x12:
                h = struct.unpack("<H", m[1:3])[0]
                link.send(4, b"\x13")
                if h == (0x25 if self.keyboard else 0x21):
                    self.gatt_ready = True
            elif op & 1 == 0:
                fail(6)

    # ---------- what the person does with it ----------

    def press(self, c):
        return bytes([0, 0, KEYS[c] if c else 0, 0, 0, 0, 0, 0])

    def play(self, link, report):
        """report(data, id) sends one input report"""
        try:
            while not self.gatt_ready:
                time.sleep(0.1)
            time.sleep(2.5)
            if self.keyboard:
                for c in f"echo {['', 'first', 'second', 'third'][min(self.times, 3)]} time {self.short}\n":
                    report(self.press(c), 1)
                    time.sleep(0.02)
                    report(self.press(""), 1)
                    time.sleep(0.02)
                report(b"\xe9\x00", 3)
                report(b"\x00\x00", 3)
                self.say("typed")
            else:
                for i in range(40):
                    if self.le:
                        xy = (-9 & 0xFFF) | (4 & 0xFFF) << 12
                        report(b"\0" + xy.to_bytes(3, "little") + b"\0", 1)
                    else:
                        report(bytes([0, -9 & 255, 4]), 2)
                    time.sleep(0.01)
                self.say("moved 360 left, 160 down")
            if "--drop" in self.flags and self.times == 1:
                time.sleep(1)
                if self.keyboard:
                    report(b"\x02" + bytes(7), 1)  # Shift is held down while the radio dies
                time.sleep(0.5)
                self.say("goes out of range")
                link.adapter.lose(link, 0x08)
        except (EOFError, OSError):
            pass

    @property
    def short(self):
        return "sc" if self.irk else "old" if self.legacy else "classic"

    # ---------- Classic ----------

    def live_classic(self, link):
        import threading
        remote = {}  # psm -> channel of the computer
        ours = {1: 0x70, 0x11: 0x71, 0x13: 0x72}
        self.gatt_ready = False
        calls = self.times > 1

        def signal(code, ident, body):
            link.send(1, struct.pack("<BBH", code, ident, len(body)) + body)

        def later():
            try:
                self.play(link, lambda r, i: link.send(remote[0x13], b"\xa1" + bytes([i]) + r))
            except KeyError:
                pass

        def sdp():
            try:
                while True:
                    m = link.get(ours[1], 3600)
                    m = m[5:]
                    text = (KEYBOARD_MAP if self.keyboard else MOUSE_MAP)
                    inner = b"\x08\x22\x25" + bytes([len(text)]) + text
                    inner = b"\x35" + bytes([len(inner)]) + inner
                    inner = b"\x09\x02\x06\x35" + bytes([len(inner)]) + inner
                    whole = b"\x35" + bytes([len(inner) + 2]) + b"\x35" + bytes([len(inner)]) + inner if self.sdp else b"\x35\x00"
                    at = m[-1] if len(m) > 13 and m[12] else 0
                    part = whole[at:at + 40]
                    rest = bytes([1, at + 40]) if at + 40 < len(whole) else b"\0"
                    body = struct.pack(">H", len(part)) + part + rest
                    link.send(remote[1], b"\x07\0\0" + struct.pack(">H", len(body)) + body)
            except EOFError:
                pass

        threading.Thread(target=sdp, daemon=True).start()
        if calls:  # it called us: it opens the channels, too early on purpose
            for psm in (0x11, 0x13):
                signal(2, psm, struct.pack("<HH", psm, ours[psm]))
        signal(10, 9, b"\x02\x00")
        ready = set()
        while True:
            m = link.get(1, 3600)
            while m:
                code, ident, size = struct.unpack("<BBH", m[:4])
                b, m = m[4:4 + size], m[4 + size:]
                if code == 2:
                    psm, cid = struct.unpack("<HH", b)
                    assert psm == 1 or link.encrypted, "channel before encryption"
                    remote[psm] = cid
                    signal(3, ident, struct.pack("<HHHH", ours[psm], cid, 0, 0))
                    signal(4, 5, struct.pack("<HH", cid, 0))
                elif code == 3:
                    cid, mine, result, _ = struct.unpack("<HHHH", b)
                    self.say("channel answer", result)
                    if result == 0:
                        assert link.encrypted, "accepted before encryption"
                        psm = next(p for p, c in ours.items() if c == mine)
                        remote[psm] = cid
                        signal(4, 6, struct.pack("<HH", cid, 0))
                elif code == 4:
                    cid = struct.unpack("<H", b[:2])[0]
                    psm = next(p for p, c in ours.items() if c == cid)
                    signal(5, ident, struct.pack("<HHH", remote[psm], 0, 0))
                    ready.add(psm)
                    if psm == 0x13:
                        self.gatt_ready = True
                        threading.Thread(target=later, daemon=True).start()
                elif code == 6:
                    signal(7, ident, b)
                elif code == 10:
                    signal(11, ident, b + b"\x01\x00")


class Headphones(Peer):
    """Plays (writes down) SBC sound. The first time the computer sets everything up; when it comes back it does so itself."""

    calling = False

    def live_classic(self, link):
        import threading
        self.remote, self.mine, self.answers = {}, {}, queue.Queue()
        self.sound = {"start": None, "packets": [], "seq": None, "lost": 0, "late": 0, "buffer": 0.0, "last": 0.0, "low": 9.0}
        self.up = {}
        calls, self.calling = self.calling, False  # only who called sets things up
        threads = [self.signals, self.media, self.avdtp, self.buttons] + ([self.lead] if calls else [])
        for work in threads:
            threading.Thread(target=self.guard(work), args=(link,), daemon=True).start()
        while link.open:
            time.sleep(0.1)
        self.report()

    def guard(self, work):
        def run(link):
            try:
                work(link)
            except EOFError:
                pass
            except Exception as e:
                import traceback
                traceback.print_exc()
                self.say("BROKEN", repr(e))
        return run

    def signal(self, link, code, ident, body):
        link.send(1, struct.pack("<BBH", code, ident, len(body)) + body)

    def open(self, link, psm, mine):
        self.mine[mine] = psm
        self.signal(link, 2, mine & 0x7F, struct.pack("<HH", psm, mine))
        end = time.time() + 20
        while self.up.get(mine) != 3 and time.time() < end and link.open:
            time.sleep(0.02)
        assert self.up.get(mine) == 3, f"channel {psm:#x} did not open"

    def signals(self, link):
        """our side of L2CAP: 0x80.. are channels we asked for, 0x90.. those the computer opened"""
        while True:
            m = link.get(1, 3600)
            code, ident, size = struct.unpack("<BBH", m[:4])
            b = m[4:4 + size]
            if code == 2:
                psm, cid = struct.unpack("<HH", b)
                assert link.encrypted, "channel before encryption"
                mine = 0x90 + sum(c >= 0x90 for c in self.mine)
                self.mine[mine], self.remote[mine] = psm, cid
                self.signal(link, 3, ident, struct.pack("<HHHH", mine, cid, 0, 0))
                self.signal(link, 4, 5, struct.pack("<HHBBH", cid, 0, 1, 2, 895))
            elif code == 3:
                cid, mine, result, _ = struct.unpack("<HHHH", b)
                if result == 0:
                    assert link.encrypted
                    self.remote[mine] = cid
                    self.signal(link, 4, 6, struct.pack("<HHBBH", cid, 0, 1, 2, 895))
                elif result != 1:
                    self.say("channel refused", result)
            elif code == 4:
                mine = struct.unpack("<H", b[:2])[0]
                self.signal(link, 5, ident, struct.pack("<HHH", self.remote[mine], 0, 0))
                self.up[mine] = self.up.get(mine, 0) | 1
            elif code == 5:
                self.up[struct.unpack("<H", b[:2])[0]] = self.up.get(struct.unpack("<H", b[:2])[0], 0) | 2
            elif code == 10:
                self.signal(link, 11, ident, b + b"\x01\x00")

    def channel(self, psm, n=0):
        """my number of the n-th channel of this kind"""
        found = [c for c in self.mine if self.mine[c] == psm]
        return found[n] if len(found) > n else None

    CAPS = bytes([1, 0, 7, 6, 0, 0, 0xFF, 0xFF, 2, 53, 8, 0])

    def avdtp(self, link):
        while (c := self.channel(0x19)) is None:
            time.sleep(0.02)
        while True:
            m = link.get(c, 3600)
            label, kind, sig, b = m[0] & 0xF0, m[0] & 3, m[1], m[2:]
            if kind:
                self.answers.put(m)
                continue
            reply = b""
            if sig == 1:
                reply = bytes([1 << 2 | 2, 8, 5 << 2, 8])  # number 1 is taken, number 5 is free
            elif sig == 2:
                assert b == bytes([5 << 2])
                reply = self.CAPS
            elif sig == 3:
                assert b[0] == 5 << 2 and b[2:] == bytes([1, 0, 7, 6, 0, 0, 0x11, 0x15, 2, 53]), b.hex()
            elif sig == 7:
                self.say("START")
            elif sig == 9:
                self.say("SUSPEND")
                self.report()
            else:
                assert sig == 6, m.hex()
            link.send(self.remote[c], bytes([label | 2, sig]) + reply)

    def ask(self, link, sig, body=b""):
        c = self.channel(0x19)
        link.send(self.remote[c], bytes([0x30, sig]) + body)
        a = self.answers.get(timeout=10)
        self.say(f"asked {sig}:", a.hex())
        assert a[0] == 0x32 and a[1] == sig, "refused"
        return a[2:]

    def lead(self, link):
        """switched on again: it asks what the computer is and sets up the sound itself"""
        link.wait_encrypted()
        self.open(link, 1, 0x80)
        text, more = b"", b"\0"
        while True:
            q = bytes.fromhex("350319110a") + b"\x00\x30" + bytes.fromhex("35050a0000ffff") + more
            link.send(self.remote[0x80], b"\x06\x00\x07" + struct.pack(">H", len(q)) + q)
            a = link.get(0x80, 10)
            n = struct.unpack(">H", a[5:7])[0]
            text, more = text + a[7:7 + n], a[7 + n:]
            if more == b"\0":
                break
        assert bytes.fromhex("191 10a".replace(" ", "")) in text and bytes.fromhex("0900 19".replace(" ", "")) in text and text[1] == len(text) - 2, text.hex()
        self.say("the computer says it can send sound:", len(text), "bytes")
        self.open(link, 0x19, 0x81)
        assert self.ask(link, 1) == b"\x04\x00"
        caps = self.ask(link, 2, b"\x04")
        assert caps == bytes([1, 0, 7, 6, 0, 0, 0x11, 0x15, 2, 53])
        link.send(self.remote[0x81], bytes([0x30, 3, 4, 5 << 2, 1, 0, 7, 6, 0, 0, 0x21, 0x15, 2, 53]))  # 44.1 kHz: it must refuse
        assert self.answers.get(timeout=10)[0] & 3 == 3, "accepted a format it did not offer"
        self.ask(link, 3, bytes([4, 5 << 2, 1, 0, 7, 6, 0, 0, 0x11, 0x15, 2, 40]))
        self.ask(link, 6, b"\x04")
        self.open(link, 0x19, 0x82)

    def media(self, link):
        while (c := self.channel(0x19, 1)) is None:
            time.sleep(0.02)
        s = self.sound
        self.file = open(f"{self.out}-{self.times}.sbc", "wb")
        while True:
            m = link.get(c, 3600)
            now = time.time()
            seq, stamp = struct.unpack(">HI", m[2:8])
            frames = m[12]
            assert m[:2] == b"\x80\x60" and len(m) - 13 == frames * (len(m) - 13) // frames and m[13] == 0x9C, "bad packet"
            assert len(m) <= 895
            if s["seq"] is not None and seq != s["seq"] + 1 & 0xFFFF:
                s["lost"] += seq - s["seq"] - 1 & 0xFFFF
            s["seq"] = seq
            # the buffer of the headphones, in seconds of sound: starts to play at 0.12
            if s["start"]:
                s["buffer"] -= now - s["last"]
                s["low"] = min(s["low"], s["buffer"])
                if s["buffer"] < 0:
                    s["late"] += 1
                    s["buffer"], s["start"] = 0, None
            s["buffer"] += frames * 128 / 48000
            s["last"] = now
            if not s["start"] and s["buffer"] >= 0.12:
                s["start"] = now
            s["packets"].append(now)
            self.file.write(m[13:])
            self.file.flush()

    def report(self):
        s = self.sound
        p = s["packets"]
        if len(p) > 1:
            gaps = sorted(b - a for a, b in zip(p, p[1:]))
            self.say(f"heard {len(p)} packets, lost {s['lost']}, ran dry {s['late']} times, least in the buffer {s['low'] * 1000:.0f} ms, longest gap {gaps[-1] * 1000:.0f} ms")
            s.update(start=None, packets=[], buffer=0.0, low=9.0)

    def buttons(self, link):
        while (c := self.channel(0x17)) is None:
            time.sleep(0.02)
        while self.up.get(c) != 3:
            time.sleep(0.02)
        press = [("--next", 0x4B), ("--pause", 0x46)]
        for ident, (flag, key) in enumerate(press):
            if flag in self.flags:
                time.sleep(6)
                for k in (key, key | 0x80):
                    link.send(self.remote[c], bytes([ident << 4, 0x11, 0x0E, 0, 0x48, 0x7C, k, 0]))
                    a = link.get(c, 5)
                    assert a == bytes([ident << 4 | 2, 0x11, 0x0E, 9, 0x48, 0x7C, k, 0]), a.hex()
                self.say("pressed", flag)
        if "--drop" in self.flags and self.times == 1:
            while not self.sound["start"]:
                time.sleep(0.1)
            time.sleep(6)
            self.say("goes out of range in the middle of the song")
            link.adapter.lose(link, 0x08)
        link.send(self.remote[c], bytes.fromhex("50110e004800001958310000050d00000000"))  # wants news about the song
        self.say("song news:", link.get(c, 5).hex())


def peers(flags):
    Headphones.out = flags[flags.index("--serial") + 1].rsplit("/", 1)[0] + "/heard" if "--serial" in flags else "heard"
    Peer.flags = flags
    return [
        Peer("C0:11:22:33:44:01", "Test Mouse", -45, True, False),
        Peer("C0:11:22:33:44:02", "คีย์บอร์ด", -62, True, True, irk=bytes(range(1, 17))),
        Peer("C0:11:22:33:44:04", "Old Keyboard", -58, True, True, legacy=True),
        Peer("00:1B:66:00:00:21", "Classic Keyboard", -50, False, True),
        Headphones("00:1B:66:00:00:11", "Test Headphones", -55, False, False),
        Peer("00:1B:66:00:00:22", "Classic Mouse", -52, False, False, sdp=False),
    ]
