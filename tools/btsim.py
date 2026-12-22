"""A pretend Bluetooth USB adapter, so the Bluetooth code can be tested in QEMU without real hardware.

QEMU can take a USB device from a network socket (the "usb-redir" protocol). This script is that device:
it answers USB requests like a Bluetooth dongle and plays a few made-up devices "in the air".

  python tools/btsim.py 7070
  qemu ... -device qemu-xhci,id=x -chardev socket,id=bt,host=127.0.0.1,port=7070 -device usb-redir,bus=x.0,chardev=bt

Only listens on this computer. Options: --bad (also sends broken packets), --mute (never answers commands)
"""
import socket
import struct
import sys
import threading
import time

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
    ("C0:11:22:33:44:01", -45, ad(1, b"\x06") + ad(0x19, b"\xc2\x03") + ad(9, b"Test Mouse")),
    ("C0:11:22:33:44:02", -62, ad(1, b"\x06") + ad(0x19, b"\xc1\x03") + ad(9, "คีย์บอร์ด".encode())),
    ("5A:00:00:00:00:03", -91, ad(0xFF, b"\x4c\x00\x10\x05")),
]
CLASSIC = [  # address, rssi, class, name, sends its name while searching?
    ("00:1B:66:00:00:11", -55, 0x240404, b"Test Headphones", True),
    ("00:1B:66:00:00:12", -75, 0x5A020C, b"Test Phone", False),
]


class Adapter:
    def __init__(self, sock, flags):
        self.sock, self.flags = sock, flags
        self.lock = threading.Lock()
        self.listening = False
        self.scanning = False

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
            if "--bad" in self.flags:
                self.event(0x3E, b"\x02\x09\x00\x01" + address("BA:D0:00:00:00:01") + b"\xf0\x20")  # says 240 bytes, has 1
                self.event(0x3E, b"\x02\x01\x00\x01" + address("BA:D0:00:00:00:02") + b"\x03\xff\x09AB")  # broken inside
                self.event(0x3E, b"\x02")
                self.event(0x2F, b"\x01\x02")
                self.event(0x22, b"\xff" + b"\x11" * 20)
            time.sleep(0.5)

    def inquiry(self):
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
        if opcode == 0x1001:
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
        else:
            self.complete(opcode)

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
                # bulk in: nothing to say yet, leave it waiting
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


def main():
    server = socket.create_server(("127.0.0.1", int(sys.argv[1])))
    while True:
        sock, _ = server.accept()
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        print("QEMU connected", flush=True)
        try:
            Adapter(sock, sys.argv[2:]).run()
        except (EOFError, OSError):
            print("QEMU left", flush=True)


if __name__ == "__main__":
    main()
