"""A pretend Bluetooth USB adapter, so the Bluetooth code can be tested in QEMU without real hardware.

QEMU can take a USB device from a network socket (the "usb-redir" protocol). This script is that device:
it answers USB requests like a Bluetooth dongle and plays a few made-up devices "in the air".

  python tools/btsim.py 7070
  qemu ... -device qemu-xhci,id=x -chardev socket,id=bt,host=127.0.0.1,port=7070 -device usb-redir,bus=x.0,chardev=bt

Only listens on this computer. Options: --bad (also sends broken packets), --mute (never answers commands),
--serial FILE (the serial log of the machine: the keyboards read the code to type there), --wrong (types a wrong code),
--next, --pause (the headphones press that button), --drop (every device goes out of range once, a few seconds after it was used)
The devices themselves are in btpeers.py.
"""
import os
import queue
import socket
import struct
import sys
import threading
import time

from btpeers import Headphones, Link, peers

HELLO, CONNECT, RESET, IFACE, EPS, SET_CONF, GET_CONF, CONF_STATUS = 0, 1, 3, 4, 5, 6, 7, 8
SET_ALT, GET_ALT, ALT_STATUS, START_INT, STOP_INT, INT_STATUS = 9, 10, 11, 15, 16, 17
CANCEL, CONTROL, BULK, INTERRUPT = 21, 100, 101, 103
CAPS = (1 << 1) | (1 << 4) | (1 << 5) | (1 << 6)  # device version, packet sizes, 64-bit ids, long bulk packets (xHCI needs them)

DEVICE = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0xE0, 1, 1, 64, 0xF055, 0x0001, 0x0100, 0, 0, 0, 1)


def endpoint(address, kind, size, interval):
    return struct.pack("<BBBBHB", 7, 5, address, kind, size, interval)


BODY = (struct.pack("<BBBBBBBBB", 9, 4, 0, 0, 3, 0xE0, 1, 1, 0) + endpoint(0x81, 3, 16, 1) + endpoint(0x02, 2, 64, 0) + endpoint(0x82, 2, 64, 0)
        + struct.pack("<BBBBBBBBB", 9, 4, 1, 0, 2, 0xE0, 1, 1, 0) + endpoint(0x03, 1, 0, 1) + endpoint(0x83, 1, 0, 1))
CONFIG = struct.pack("<BBHBBBBB", 9, 2, 9 + len(BODY), 2, 1, 0, 0xE0, 50) + BODY


def ad(kind, data):
    return bytes([len(data) + 1, kind]) + data


def address(text):
    return bytes(int(x, 16) for x in reversed(text.split(":")))


LE = [  # address, rssi, advertising data
    ("5A:00:00:00:00:03", -91, ad(0xFF, b"\x4c\x00\x10\x05")),
]
CLASSIC = [  # address, rssi, class, name, sends its name while searching?
    ("00:1B:66:00:00:12", -75, 0x5A020C, b"Test Phone", False),
]


class Adapter:
    def __init__(self, sock, flags):
        self.sock, self.flags = sock, flags
        self.lock = threading.Lock()
        self.listening = False
        self.scanning = False
        self.peers = PEERS
        self.links = {}
        self.wanted = None  # LE connection the computer waits for
        self.asks, self.queued = [], []  # USB: waiting reads of the bulk pipe, data nobody asked for yet
        self.pages = False
        self.auth = {}
        for p in self.peers:
            p.link = None
        self.air = queue.Queue()
        threading.Thread(target=self.guard(self.radio), daemon=True).start()

    def radio(self):
        """The air is not free: about 1.4 Mbit/s for everybody, and the adapter tells when a piece has left"""
        free = 0.0
        while True:
            came, handle, size = self.air.get()
            free = max(free, came) + (size + 20) * 8 / 1.4e6
            time.sleep(max(0.0, free - time.perf_counter()))
            self.event(0x13, struct.pack("<BHH", 1, handle, 1))

    # ---------- links ----------

    def acl(self, data):
        with self.lock:
            self.queued += [data[i:i + 64] for i in range(0, len(data), 64)]
        self.flush()

    def flush(self):
        with self.lock:
            while self.asks and self.queued:
                (ident, ep, stream), part = self.asks.pop(0), self.queued.pop(0)
                self.sock.sendall(struct.pack("<IIQ", BULK, 10 + len(part), ident) + struct.pack("<BBHIH", ep, 0, len(part), stream, 0) + part)

    def begin(self, peer):
        handle = 0x40 + self.peers.index(peer)
        peer.link = self.links[handle] = Link(self, peer, handle)
        peer.link_owner = address("00:DE:AD:BE:EF:00") + b"\x00"
        return peer.link

    def start_life(self, link):
        threading.Thread(target=link.peer.live, args=(link,), daemon=True).start()

    def lose(self, link, why):
        if link.open:
            link.open = False
            self.links.pop(link.handle, None)
            link.peer.link = None
            self.event(0x05, struct.pack("<BHB", 0, link.handle, why))
            if not link.peer.le and why == 8:
                self.later(3, lambda: self.call(link.peer))

    def call(self, peer):
        """a Classic device calls the computer"""
        print(f"[{peer.name.decode()}] calls, computer listens: {self.pages}", flush=True)
        if self.pages and not peer.link:
            peer.calling = True
            self.event(0x04, peer.address + b"\x40\x05\x00\x01")

    def le_connect(self):
        """the device the computer wants is there"""
        for p in self.peers:
            if p.le and self.wanted == p.air()[0] and not p.link:
                self.wanted = None
                a, kind = p.air()
                link = self.begin(p)
                self.event(0x3E, struct.pack("<BBHBB", 1, 0, link.handle, 0, kind) + a + struct.pack("<HHHB", 12, 0, 500, 0))
                self.start_life(link)

    def encrypt(self, link, key_id, key):
        want = link.key or link.peer.bond
        if want == (key_id, key):
            link.encrypted = True
            self.event(0x08, struct.pack("<BHB", 0, link.handle, 1))
        else:
            print(f"[{link.peer.name.decode()}] KEYS DIFFER", flush=True)
            self.event(0x08, struct.pack("<BHB", 6, link.handle, 0))

    def send(self, kind, ident, data):
        with self.lock:
            self.sock.sendall(struct.pack("<III" if kind == HELLO else "<IIQ", kind, len(data), ident) + data)

    def read(self, n):
        data = b""
        while len(data) < n:
            part = self.sock.recv(n - len(data))
            if not part:
                raise EOFError
            data += part
        return data

    def event(self, code, data):
        """An HCI event, cut into 16-byte USB packets like a real dongle does."""
        whole = bytes([code, len(data)]) + data
        for i in range(0, len(whole), 16):
            part = whole[i:i + 16]
            self.send(INTERRUPT, 0, struct.pack("<BBH", 0x81, 0, len(part)) + part)

    def complete(self, opcode, data=b"\x00"):
        self.event(0x0E, struct.pack("<BH", 1, opcode) + data)

    def status(self, opcode):
        self.event(0x0F, struct.pack("<BBH", 0, 1, opcode))

    def later(self, seconds, work):
        def job():
            time.sleep(seconds)
            try:
                work()
            except OSError:
                pass
        threading.Thread(target=job, daemon=True).start()

    def advertise(self):
        while self.scanning:
            for a, rssi, data in LE:
                self.event(0x3E, bytes([2, 1, 0, 1]) + address(a) + bytes([len(data)]) + data + bytes([rssi & 255]))
            for p in self.peers:
                if p.le and not p.link:
                    a, kind = p.air()
                    data = ad(1, b"\x06") + ad(0x19, b"\xc1\x03" if p.keyboard else b"\xc2\x03") + ad(9, p.name)
                    self.event(0x3E, bytes([2, 1, 0, kind]) + a + bytes([len(data)]) + data + bytes([p.rssi & 255]))
            if "--bad" in self.flags:
                self.event(0x3E, b"\x02\x09\x00\x01" + address("BA:D0:00:00:00:01") + b"\xf0\x20")  # says 240 bytes, has 1
                self.event(0x3E, b"\x02\x01\x00\x01" + address("BA:D0:00:00:00:02") + b"\x03\xff\x09AB")  # broken inside
                self.event(0x3E, b"\x02")
                self.event(0x2F, b"\x01\x02")
                self.event(0x22, b"\xff" + b"\x11" * 20)
            time.sleep(0.5)

    def inquiry(self):
        for p in self.peers:
            if not p.le and not p.link:
                cod = b"\x04\x04\x24" if isinstance(p, Headphones) else b"\x40\x05\x00" if p.keyboard else b"\x80\x05\x00"
                self.event(0x2F, b"\x01" + p.address + b"\x01\x00" + cod + b"\x00\x00" + bytes([p.rssi & 255]) + ad(9, p.name).ljust(240, b"\0"))
        for a, rssi, cod, name, tells in CLASSIC:
            head = address(a) + b"\x01\x00" + cod.to_bytes(3, "little") + b"\x00\x00" + bytes([rssi & 255])
            if tells:
                self.event(0x2F, b"\x01" + head + ad(9, name).ljust(240, b"\0"))
            else:
                self.event(0x22, b"\x01" + head)
            time.sleep(0.3)
        self.event(0x01, b"\x00")

    def command(self, packet):
        opcode, params = struct.unpack("<H", packet[:2])[0], packet[3:]
        print(f"hci {opcode:04x} {params[:12].hex()}", flush=True)
        if "--mute" in self.flags:
            return
        if opcode == 0x0C03:  # reset: every connection is gone, also those of an adapter that was pulled out
            for p in self.peers:
                if p.link:
                    p.link.open = False
                    p.link = None
            self.links, self.scanning = {}, False
            self.complete(opcode)
        elif opcode == 0x1001:
            self.complete(opcode, b"\x00" + struct.pack("<BHBHH", 8, 0, 8, 0xFFFF, 0))
        elif opcode == 0x1009:
            self.complete(opcode, b"\x00" + address("00:DE:AD:BE:EF:00"))
        elif opcode == 0x200C:
            was, self.scanning = self.scanning, params[0] == 1
            self.complete(opcode)
            if self.scanning and not was:
                threading.Thread(target=self.guard(self.advertise), daemon=True).start()
        elif opcode == 0x0401:
            self.status(opcode)
            self.later(0.5, self.inquiry)
        elif opcode == 0x0419:
            self.status(opcode)
            name = next((n for a, _, _, n, _ in CLASSIC if address(a) == params[:6]), b"")
            self.later(0.3, lambda: self.event(0x07, b"\x00" + params[:6] + name.ljust(248, b"\0")))
        elif opcode == 0x1005:
            self.complete(opcode, b"\0" + struct.pack("<HBHH", 1021, 0, 4, 0))
        elif opcode == 0x2002:
            self.complete(opcode, b"\0" + struct.pack("<HB", 27, 3))
        elif opcode == 0x0C1A:
            self.pages = params[0] & 2 != 0
            if self.pages:  # somebody the computer never met calls: it must refuse
                for p in self.peers:
                    if not p.le and p.bond and not p.link:
                        self.later(3, lambda p=p: self.call(p))
                self.later(4, lambda: self.event(0x04, address("66:66:66:66:66:66") + b"\x40\x05\x00\x01"))
            self.complete(opcode)
        elif opcode == 0x200D:
            self.status(opcode)
            self.wanted = params[6:12]
            self.later(0.2, self.le_connect)
        elif opcode == 0x200E:
            self.complete(opcode)
            if self.wanted:
                self.wanted = None
                self.event(0x3E, struct.pack("<BBHBB", 1, 2, 0, 0, 0) + bytes(6) + bytes(7))
        elif opcode == 0x2019:
            self.status(opcode)
            link = self.links.get(struct.unpack("<H", params[:2])[0])
            if link:
                self.later(0.05, lambda: self.encrypt(link, params[10:12] + params[2:10], params[12:28]))
        elif opcode == 0x2013:
            print("timing", params.hex(), flush=True)
            self.status(opcode)
        elif opcode == 0x0406:
            self.status(opcode)
            link = self.links.get(struct.unpack("<H", params[:2])[0])
            if link:
                self.later(0.05, lambda: self.lose(link, 0x16))
        elif opcode in (0x0405, 0x0409):
            self.status(opcode)
            p = next((p for p in self.peers if p.address == params[:6] and not p.le and not p.link), None)

            def answer():
                if p:
                    link = self.begin(p)
                    self.event(0x03, struct.pack("<BH", 0, link.handle) + p.address + b"\x01\x00")
                    self.start_life(link)
                else:
                    self.event(0x03, b"\x04\0\0" + params[:6] + b"\x01\x00")
            self.later(0.2, answer)
        elif opcode == 0x040A:
            print("REFUSED", params[:6][::-1].hex(), flush=True)
            self.status(opcode)
        elif opcode == 0x0411:
            self.status(opcode)
            link = self.links[struct.unpack("<H", params[:2])[0]]
            self.auth[link.peer.address] = link
            self.event(0x17, link.peer.address)
        elif opcode in (0x040B, 0x040C, 0x042B, 0x042C, 0x042D, 0x0434):
            self.complete(opcode, b"\0" + params[:6])
            link = self.auth.get(params[:6])
            if link:
                self.later(0.05, lambda: self.authenticate(link, opcode, params[6:]))
        elif opcode == 0x0413:
            self.status(opcode)
            link = self.links[struct.unpack("<H", params[:2])[0]]
            link.encrypted = True
            self.event(0x08, struct.pack("<BHB", 0, link.handle, 1))
        elif opcode == 0x1408:
            self.complete(opcode, b"\0" + params[:2] + b"\x10")
        else:
            self.complete(opcode)

    def authenticate(self, link, opcode, rest):
        """Classic pairing happens inside the two adapters: this is both of them"""
        p = link.peer
        done = lambda status: self.event(0x06, struct.pack("<BH", status, link.handle))
        if opcode == 0x040B:
            if p.bond and p.bond[1] == rest[:16]:
                p.say("knows this computer")
                done(0)
            else:
                done(6)
        elif opcode == 0x040C:
            self.event(0x31, p.address)
        elif opcode == 0x042B:
            self.event(0x32, p.address + (b"\x02" if p.keyboard else b"\x03") + b"\0\x05")
            if p.keyboard:
                assert rest[0] == 0, "the computer must show the code"
                self.event(0x3B, p.address + struct.pack("<I", 420137))
                self.later(3, lambda: self.finish(link, "--wrong" not in self.flags))
            else:
                self.event(0x33, p.address + struct.pack("<I", 123456))
        elif opcode == 0x042C:
            self.finish(link, True)
        else:
            done(5)

    def finish(self, link, good):
        p = link.peer
        self.event(0x36, bytes([0 if good else 5]) + p.address)
        if good:
            p.bond = (b"", os.urandom(16))
            self.event(0x18, p.address + p.bond[1] + b"\x05")
            p.say("PAIRED (classic)")
        self.event(0x06, struct.pack("<BH", 0 if good else 5, link.handle))

    def guard(self, work):
        def run():
            try:
                work()
            except OSError:
                pass
        return run

    def run(self):
        self.send(HELLO, 0, b"btsim".ljust(64, b"\0") + struct.pack("<I", CAPS))
        header = "<III"  # only the first message has short ids
        while True:
            kind, size, ident = struct.unpack(header, self.read(struct.calcsize(header)))
            header = "<IIQ"
            data = self.read(size)
            if kind == HELLO:
                pad = lambda values: bytes(values).ljust(32, b"\0")
                self.send(IFACE, 0, struct.pack("<I", 2) + pad([0, 1]) + pad([0xE0, 0xE0]) + pad([1, 1]) + pad([1, 1]))
                types, intervals, faces, sizes = [255] * 32, [0] * 32, [0] * 32, [0] * 32
                for ep, t, interval, face, packet in [(0, 0, 0, 0, 64), (0x80, 0, 0, 0, 64), (0x81, 3, 1, 0, 16), (2, 2, 0, 0, 64), (0x82, 2, 0, 0, 64), (3, 1, 1, 1, 0), (0x83, 1, 1, 1, 0)]:
                    i = (ep & 0x80) >> 3 | ep & 0xF
                    types[i], intervals[i], faces[i], sizes[i] = t, interval, face, packet
                self.send(EPS, 0, bytes(types) + bytes(intervals) + bytes(faces) + struct.pack("<32H", *sizes))
                self.send(CONNECT, 0, struct.pack("<BBBBHHH", 1, 0xE0, 1, 1, 0xF055, 1, 0x0100))
            elif kind == SET_CONF:
                self.send(CONF_STATUS, ident, bytes([0, data[0]]))
            elif kind == GET_CONF:
                self.send(CONF_STATUS, ident, bytes([0, 1]))
            elif kind == SET_ALT:
                self.send(ALT_STATUS, ident, bytes([0, data[0], data[1]]))
            elif kind == GET_ALT:
                self.send(ALT_STATUS, ident, bytes([0, data[0], 0]))
            elif kind in (START_INT, STOP_INT):
                self.send(INT_STATUS, ident, bytes([0, data[0]]))
            elif kind == CONTROL:
                self.control(ident, data)
            elif kind == BULK:
                ep, _, length, stream, high = struct.unpack("<BBHIH", data[:10])
                if ep & 0x80 == 0:
                    self.send(BULK, ident, struct.pack("<BBHIH", ep, 0, length, stream, high))
                    body = data[10:]
                    head, size = struct.unpack("<HH", body[:4])
                    assert size == len(body) - 4 and size <= (27 if head & 0xFFF in self.links and self.links[head & 0xFFF].peer.le else 1021), "bad piece"
                    self.air.put((time.perf_counter(), head & 0xFFF, size))
                    if head & 0xFFF in self.links:
                        self.links[head & 0xFFF].took(head >> 12, body[4:])
                else:
                    with self.lock:
                        self.asks.append((ident, ep, stream))
                    self.flush()
            elif kind == CANCEL:
                with self.lock:
                    mine = [a for a in self.asks if a[0] == ident]
                    self.asks = [a for a in self.asks if a[0] != ident]
                for a in mine:
                    self.send(BULK, ident, struct.pack("<BBHIH", a[1], 1, 0, a[2], 0))
            elif kind == RESET:
                self.scanning = False

    def control(self, ident, data):
        ep, request, rtype, _, value, index, length = struct.unpack("<BBBBHHH", data[:10])
        reply, status = b"", 0
        if rtype == 0x20:
            self.command(data[10:])
        elif (rtype, request) == (0x80, 6) and value >> 8 in (1, 2):
            reply = (DEVICE if value >> 8 == 1 else CONFIG)[:length]
        elif rtype & 0x80:
            status = 4  # stall: we do not have that
        size = len(reply) if rtype & 0x80 else length
        self.send(CONTROL, ident, struct.pack("<BBBBHHH", ep, request, rtype, status, value, index, size) + reply)


PEERS = peers(sys.argv[2:])  # outside the adapter: they remember their pairing when the computer restarts


def serve(sock):
    try:
        Adapter(sock, sys.argv[2:]).run()
    except (EOFError, OSError):
        print("QEMU left", flush=True)


def main():
    server = socket.create_server(("127.0.0.1", int(sys.argv[1])))
    while True:
        sock, _ = server.accept()
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        print("QEMU connected", flush=True)
        threading.Thread(target=serve, args=(sock,), daemon=True).start()


if __name__ == "__main__":
    main()
