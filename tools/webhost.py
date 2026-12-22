# webhost.py - lets My Rust OS show real web pages exactly as Edge draws them.
#
# How it works (like Opera Mini / remote browsers):
#   Edge runs hidden (headless) on this Windows PC with its own empty profile (your normal Edge profile,
#   passwords and cookies are NOT used). This script talks to it with the Chrome DevTools Protocol,
#   receives a picture every time the page changes, and serves those pictures over HTTP.
#   The "Web" app in My Rust OS downloads the pictures and sends back clicks, typing and scrolling.
#
# Run (Python 3, nothing to install):   python tools\webhost.py
#   QEMU guests reach it at 10.0.2.2:8765. Only this PC can connect (it listens on 127.0.0.1).
#   --lan  listens on all network cards instead, so a real PC running My Rust OS on the same network can use it.
#          Anyone on your network could then drive this hidden browser: use it only on a home network you trust.

import base64, http.server, json, os, queue, random, shutil, socket, struct, subprocess, sys, tempfile, threading, time
import urllib.parse, urllib.request

PORT = 8765
DEBUG_PORT = 9333
EDGE_PATHS = [
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
]


# ---------------- minimal WebSocket client (RFC 6455), enough for DevTools ----------------
class WebSocket:
    def __init__(self, url):
        u = urllib.parse.urlparse(url)
        self.sock = socket.create_connection((u.hostname, u.port))
        key = base64.b64encode(os.urandom(16)).decode()
        request = (f"GET {u.path} HTTP/1.1\r\nHost: {u.hostname}:{u.port}\r\nUpgrade: websocket\r\n"
                   f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n")
        self.sock.sendall(request.encode())
        reply = b""
        while b"\r\n\r\n" not in reply:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise ConnectionError("browser closed the connection")
            reply += chunk
        if b" 101 " not in reply.split(b"\r\n")[0]:
            raise ConnectionError("websocket refused: " + reply.split(b"\r\n")[0].decode())
        self.buffer = reply.split(b"\r\n\r\n", 1)[1]
        self.lock = threading.Lock()

    def send(self, text):
        data = text.encode()
        header = bytearray([0x81])  # FIN + text frame
        if len(data) < 126:
            header.append(0x80 | len(data))
        elif len(data) < 65536:
            header += bytes([0x80 | 126]) + struct.pack(">H", len(data))
        else:
            header += bytes([0x80 | 127]) + struct.pack(">Q", len(data))
        mask = os.urandom(4)  # clients must mask what they send
        header += mask
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        with self.lock:
            self.sock.sendall(bytes(header) + masked)

    def _read(self, n):
        while len(self.buffer) < n:
            chunk = self.sock.recv(1 << 20)
            if not chunk:
                raise ConnectionError("browser closed the connection")
            self.buffer += chunk
        out, self.buffer = self.buffer[:n], self.buffer[n:]
        return out

    def receive(self):
        message = b""
        while True:
            b0, b1 = self._read(2)
            length = b1 & 0x7F
            if length == 126:
                length = struct.unpack(">H", self._read(2))[0]
            elif length == 127:
                length = struct.unpack(">Q", self._read(8))[0]
            payload = self._read(length)
            opcode = b0 & 0x0F
            if opcode == 8:
                raise ConnectionError("browser closed the connection")
            if opcode in (9, 10):  # ping/pong: ignore
                continue
            message += payload
            if b0 & 0x80:
                return message.decode("utf-8", "replace")


# ---------------- the hidden browser ----------------
class Browser:
    def __init__(self, width=1000, height=640):
        exe = next((p for p in EDGE_PATHS if os.path.exists(p)), None)
        if not exe:
            sys.exit("Edge/Chrome not found")
        self.profile = tempfile.mkdtemp(prefix="myos-webhost-")
        self.process = subprocess.Popen([
            exe, "--headless=new", f"--remote-debugging-port={DEBUG_PORT}", "--remote-allow-origins=*",
            f"--user-data-dir={self.profile}", "--no-first-run", "--no-default-browser-check",
            "--disable-extensions", "--mute-audio", f"--window-size={width},{height}", "about:blank"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        page = None
        for _ in range(100):
            try:
                targets = json.load(urllib.request.urlopen(f"http://127.0.0.1:{DEBUG_PORT}/json", timeout=1))
                page = next((t for t in targets if t.get("type") == "page"), None)
                if page:
                    break
            except OSError:
                pass
            time.sleep(0.1)
        if not page:
            sys.exit("the browser did not start")
        self.ws = WebSocket(page["webSocketDebuggerUrl"])
        self.next_id = 0
        self.waiting = {}
        self.frame = None          # latest picture (JPEG bytes)
        self.seq = 0               # counts pictures, the OS asks "anything newer than N?"
        self.changed = threading.Condition()
        self.width, self.height = width, height
        threading.Thread(target=self._reader, daemon=True).start()
        self.call("Page.enable")
        self.set_size(width, height)
        self.start_screencast()

    def _reader(self):
        while True:
            try:
                msg = json.loads(self.ws.receive())
            except Exception as e:
                print("browser connection lost:", e)
                os._exit(1)
            if "id" in msg:
                q = self.waiting.pop(msg["id"], None)
                if q:
                    q.put(msg)
            elif msg.get("method") == "Page.screencastFrame":
                p = msg["params"]
                self.send("Page.screencastFrameAck", {"sessionId": p["sessionId"]})
                with self.changed:
                    self.frame = base64.b64decode(p["data"])
                    self.seq += 1
                    self.changed.notify_all()

    def send(self, method, params=None):
        self.next_id += 1
        self.ws.send(json.dumps({"id": self.next_id, "method": method, "params": params or {}}))
        return self.next_id

    def call(self, method, params=None, timeout=10):
        q = queue.Queue()
        self.next_id += 1
        i = self.next_id
        self.waiting[i] = q
        self.ws.send(json.dumps({"id": i, "method": method, "params": params or {}}))
        try:
            return q.get(timeout=timeout).get("result", {})
        except queue.Empty:
            return {}

    def start_screencast(self):
        self.call("Page.startScreencast", {"format": "jpeg", "quality": 80, "maxWidth": self.width,
                                           "maxHeight": self.height, "everyNthFrame": 1})

    def set_size(self, w, h):
        self.width, self.height = w, h
        self.call("Emulation.setDeviceMetricsOverride", {"width": w, "height": h, "deviceScaleFactor": 1, "mobile": False})

    def state(self):
        h = self.call("Page.getNavigationHistory", timeout=3)
        entries = h.get("entries") or [{}]
        cur = entries[h.get("currentIndex", 0)] if entries else {}
        return cur.get("url", ""), cur.get("title", ""), h

    def go_history(self, step):
        _, _, h = self.state()
        i = h.get("currentIndex", 0) + step
        entries = h.get("entries", [])
        if 0 <= i < len(entries):
            self.call("Page.navigateToHistoryEntry", {"entryId": entries[i]["id"]})


KEYS = {  # name -> (key, code, windows key code, text)
    "Enter": ("Enter", "Enter", 13, "\r"), "Backspace": ("Backspace", "Backspace", 8, ""),
    "Tab": ("Tab", "Tab", 9, ""), "Escape": ("Escape", "Escape", 27, ""), "Delete": ("Delete", "Delete", 46, ""),
    "Left": ("ArrowLeft", "ArrowLeft", 37, ""), "Up": ("ArrowUp", "ArrowUp", 38, ""),
    "Right": ("ArrowRight", "ArrowRight", 39, ""), "Down": ("ArrowDown", "ArrowDown", 40, ""),
    "Home": ("Home", "Home", 36, ""), "End": ("End", "End", 35, ""),
    "PageUp": ("PageUp", "PageUp", 33, ""), "PageDown": ("PageDown", "PageDown", 34, ""),
}


def to_url(text):
    text = text.strip()
    if "://" in text or text.startswith("about:"):
        return text
    if " " in text or "." not in text:
        # plain words = search. Bing, because Google and DuckDuckGo answer a hidden browser with a CAPTCHA page
        # (you can still open google.com and solve it yourself)
        return "https://www.bing.com/search?q=" + urllib.parse.quote_plus(text)
    return "https://" + text


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply(self, status=200, body=b"", ctype="text/plain", extra=None):
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def do_GET(self):
        b = BROWSER
        u = urllib.parse.urlparse(self.path)
        q = {k: v[0] for k, v in urllib.parse.parse_qs(u.query, keep_blank_values=True).items()}
        num = lambda k, d=0: int(float(q.get(k, d)))
        cmd = u.path
        if cmd == "/frame":
            # long poll: wait up to 1 s for a picture newer than the one the OS already has
            have = num("seq", -1)
            with b.changed:
                b.changed.wait_for(lambda: b.seq != have and b.frame is not None, timeout=1.0)
                seq, frame = b.seq, b.frame
            if seq == have or frame is None:
                return self.reply(204)
            url, title, _ = b.state()
            return self.reply(200, frame, "image/jpeg", {
                "X-Seq": str(seq), "X-Url": urllib.parse.quote(url, safe=":/?&=#%.-_~"),
                "X-Title": urllib.parse.quote(title)})
        if cmd == "/open":
            b.send("Page.navigate", {"url": to_url(q.get("u", ""))})
        elif cmd in ("/down", "/up", "/move", "/click"):
            x, y = num("x"), num("y")
            if cmd == "/click":
                for t in ("mousePressed", "mouseReleased"):
                    b.send("Input.dispatchMouseEvent", {"type": t, "x": x, "y": y, "button": "left", "clickCount": 1})
            else:
                t = {"/down": "mousePressed", "/up": "mouseReleased", "/move": "mouseMoved"}[cmd]
                p = {"type": t, "x": x, "y": y, "button": "left" if cmd != "/move" or q.get("b") else "none",
                     "clickCount": num("n", 1)}
                if cmd == "/move" and q.get("b"):
                    p["buttons"] = 1
                b.send("Input.dispatchMouseEvent", p)
        elif cmd == "/wheel":
            b.send("Input.dispatchMouseEvent", {"type": "mouseWheel", "x": num("x"), "y": num("y"),
                                                "deltaX": 0, "deltaY": num("dy")})
        elif cmd == "/text":
            b.send("Input.insertText", {"text": q.get("t", "")})
        elif cmd == "/key":
            name = q.get("k", "")
            mods = num("m")  # 2 = Ctrl, 8 = Shift
            if name in KEYS:
                key, code, vk, text = KEYS[name]
            elif len(name) == 1:
                key, code, vk, text = name, "Key" + name.upper(), ord(name.upper()), ""
            else:
                return self.reply(400, b"unknown key")
            for t in ("keyDown", "keyUp"):
                p = {"type": t, "key": key, "code": code, "windowsVirtualKeyCode": vk, "modifiers": mods}
                if t == "keyDown" and text and not mods:
                    p["text"] = text
                b.send("Input.dispatchKeyEvent", p)
        elif cmd == "/back":
            b.go_history(-1)
        elif cmd == "/forward":
            b.go_history(1)
        elif cmd == "/reload":
            b.send("Page.reload")
        elif cmd == "/size":
            w, h = max(200, min(num("w", 1000), 1920)), max(150, min(num("h", 640), 1200))
            if (w, h) != (b.width, b.height):
                b.call("Page.stopScreencast")
                b.set_size(w, h)
                b.start_screencast()
        elif cmd == "/hello":
            return self.reply(200, b"webhost 1")
        else:
            return self.reply(404, b"unknown command")
        self.reply(200, b"ok")


def main():
    global BROWSER
    lan = "--lan" in sys.argv
    BROWSER = Browser()
    server = http.server.ThreadingHTTPServer(("0.0.0.0" if lan else "127.0.0.1", PORT), Handler)
    where = f"port {PORT} on all networks (LAN)" if lan else f"127.0.0.1:{PORT} (QEMU guests use 10.0.2.2:{PORT})"
    print(f"webhost ready: {where}. Press Ctrl+C to stop.")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        BROWSER.process.terminate()
        time.sleep(0.5)
        shutil.rmtree(BROWSER.profile, ignore_errors=True)


if __name__ == "__main__":
    main()
