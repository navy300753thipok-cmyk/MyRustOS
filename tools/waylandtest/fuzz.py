# fuzz.py SECONDS [SEED] : a badly behaved Wayland program (run inside the OS, in the Debian room)
# Messages have the right shape but random contents, so they reach deep into src/linux_wayland.rs. The desktop must survive.
import os, random, select, socket, struct, sys, time

SECONDS, SEED = float(sys.argv[1]), int(sys.argv[2]) if len(sys.argv) > 2 else 1
rnd = random.Random(SEED)
# u number, i signed, s text, n:KIND new object, o:KIND object, f file
REQ = {
    'wl_registry': [], 'wl_callback': [],
    'wl_display': ['n:wl_callback', 'n:wl_registry'],
    'wl_compositor': ['n:wl_surface', 'n:wl_region'],
    'wl_region': ['', 'iiii', 'iiii'],
    'wl_shm': ['n:wl_shm_pool f z'],
    'wl_shm_pool': ['n:wl_buffer b', '', 'z'],
    'wl_buffer': [''],
    'wl_surface': ['', 'o:wl_buffer u u', 'iiii', 'n:wl_callback', 'o:wl_region', 'o:wl_region', '', 'u', 'u', 'iiii', 'ii'],
    'wl_seat': ['n:wl_pointer', 'n:wl_keyboard', 'n:wl_touch', ''],
    'wl_pointer': ['u o:wl_surface i i', ''], 'wl_keyboard': [''], 'wl_touch': [''], 'wl_output': [''],
    'wl_subcompositor': ['', 'n:wl_subsurface o:wl_surface o:wl_surface'],
    'wl_subsurface': ['', 'ii', 'o:wl_surface', 'o:wl_surface', '', ''],
    'wl_data_device_manager': ['n:wl_data_source', 'n:wl_data_device o:wl_seat'],
    'wl_data_source': ['s', '', 'u'],
    'wl_data_device': ['o:wl_data_source o:wl_surface o:wl_surface u', 'o:wl_data_source u', ''],
    'xdg_wm_base': ['', 'n:xdg_positioner', 'n:xdg_surface o:wl_surface', 'u'],
    'xdg_positioner': ['', 'ii', 'iiii', 'u', 'u', 'u', 'ii', '', 'ii', 'u'],
    'xdg_surface': ['', 'n:xdg_toplevel', 'n:xdg_popup o:xdg_surface o:xdg_positioner', 'iiii', 'u'],
    'xdg_toplevel': ['', 'o:xdg_toplevel', 's', 's', 'o:wl_seat u i i', 'o:wl_seat u', 'o:wl_seat u u', 'ii', 'ii', '', '', 'u', '', ''],
    'xdg_popup': ['', 'o:wl_seat u', 'o:xdg_positioner u'],
    'zxdg_decoration_manager_v1': ['', 'n:zxdg_toplevel_decoration_v1 o:xdg_toplevel'],
    'zxdg_toplevel_decoration_v1': ['', 'u', ''],
    'org_kde_kwin_server_decoration_manager': ['n:org_kde_kwin_server_decoration o:wl_surface'],
    'org_kde_kwin_server_decoration': ['', 'u'],
    'wp_cursor_shape_manager_v1': ['', 'n:wp_cursor_shape_device_v1 o:wl_pointer'],
    'wp_cursor_shape_device_v1': ['', 'uu'],
    'zwp_primary_selection_device_manager_v1': ['n:primary_source', 'n:primary_device o:wl_seat', ''],
    'primary_source': ['s', ''], 'primary_device': ['o:primary_source u', ''],
    'xdg_wm_dialog_v1': ['', 'n:xdg_dialog_v1 o:xdg_toplevel'], 'xdg_dialog_v1': ['', '', ''],
}
GLOBALS = ['wl_compositor', 'wl_subcompositor', 'wl_shm', 'wl_seat', 'wl_output', 'wl_data_device_manager', 'xdg_wm_base', 'zxdg_decoration_manager_v1',
           'org_kde_kwin_server_decoration_manager', 'wp_cursor_shape_manager_v1', 'zwp_primary_selection_device_manager_v1', 'xdg_wm_dialog_v1']
VERSION = {'wl_compositor': 5, 'wl_seat': 7, 'wl_output': 4, 'wl_data_device_manager': 3, 'xdg_wm_base': 5}
EDGE = [0, 1, 2, 7, 64, 100, 300, 640, 4096, 4097, 16384, 65535, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFF, 0xFFFFFF00]

def number():
    return rnd.choice(EDGE) if rnd.random() < 0.3 else rnd.randrange(0, 700)

class Program:
    def __init__(self):
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(os.environ['XDG_RUNTIME_DIR'] + '/' + os.environ['WAYLAND_DISPLAY'])
        self.next, self.things, self.sizes, self.sent = 2, {'wl_display': [1]}, {}, 0
        reg = self.new('wl_registry')
        out = self.msg(1, 1, struct.pack('<I', reg))
        for i, g in enumerate(GLOBALS):
            name = g.encode() + b'\0'
            out += self.msg(reg, 0, struct.pack('<II', i + 1, len(name)) + name.ljust((len(name) + 3) // 4 * 4, b'\0') + struct.pack('<II', VERSION.get(g, 1), self.new(g)))
        self.s.sendall(out)

    def msg(self, obj, code, body):
        return struct.pack('<II', obj, (8 + len(body)) << 16 | code) + body

    def new(self, kind):
        n = self.next
        self.next += 1
        self.things.setdefault(kind, []).append(n)
        return n

    def some(self, kind):
        have = self.things.get(kind)
        if have and rnd.random() < 0.998:
            return rnd.choice(have[-6:])
        return 0 if not have or rnd.random() < 0.8 else rnd.randrange(0, self.next + 3)

    def fresh(self):
        # a surface without a role yet
        n = self.new('wl_surface')
        self.s.sendall(self.msg(self.things['wl_compositor'][0], 0, struct.pack('<I', n)))
        return n

    def step(self):
        kind = rnd.choice([k for k in self.things if REQ.get(k)])
        if rnd.random() < 0.35:
            kind = rnd.choice([k for k in ('wl_surface', 'xdg_surface', 'xdg_toplevel', 'xdg_positioner', 'wl_shm_pool') if k in self.things] or ['wl_compositor'])
        code = rnd.randrange(len(REQ[kind]))
        if REQ[kind][code] == '' and kind not in ('wl_surface',) and rnd.random() < 0.8:
            return  # mostly do not destroy
        needs = [p[2:] for p in REQ[kind][code].split() if p[:2] == 'o:']
        if any(not self.things.get(n) for n in needs) and rnd.random() < 0.99:
            return
        role = self.fresh() if 'n:xdg_surface' in REQ[kind][code] or 'n:wl_subsurface' in REQ[kind][code] else 0
        obj = self.some(kind)
        body, files, made = b'', [], []
        for part in REQ[kind][code].split() if ' ' in REQ[kind][code] or ':' in REQ[kind][code] else list(REQ[kind][code]):
            if part[0] == 'n':
                made.append(part[2:])
                body += struct.pack('<I', self.next)
                self.next += 1
            elif part[0] == 'o':
                body += struct.pack('<I', role or self.some(part[2:]))
                role = 0
            elif part == 'f':
                fd = os.memfd_create('x')
                os.ftruncate(fd, rnd.choice([0, 4096, 1 << 20, 4 << 20]))
                files.append(fd)
            elif part == 'z':
                body += struct.pack('<I', rnd.choice([1 << 20, 4 << 20, 4 << 20, 1 << 30] if rnd.random() < 0.998 else [0, 4096, 0xFFFFFFFF]))
            elif part == 'b':
                w, h = rnd.choice([(64, 64), (300, 200), (640, 480), (1000, 900), (5000, 3), (1, 1)])
                body += struct.pack('<iiiiI', rnd.choice([0, 0, 4096]), w, h, w * 4 + rnd.choice([0, 0, 64]), rnd.randrange(2))
            elif part == 's':
                t = bytes(rnd.choice(b'text/plain;UTF8 ') for _ in range(rnd.randrange(0, 60))) + b'\0'
                body += struct.pack('<I', len(t)) + t.ljust((len(t) + 3) // 4 * 4, b'\0')
            else:
                body += struct.pack('<I', number())
        first = self.next - len(made)
        for i, k in enumerate(made):
            self.things.setdefault(k, []).append(first + i)
        data = self.msg(obj, code, body)
        if rnd.random() < 0.001:
            data = bytes(rnd.randrange(256) for _ in range(rnd.randrange(1, 200)))
        if files:
            socket.send_fds(self.s, [data], files)
            for fd in files:
                os.close(fd)
        else:
            self.s.sendall(data)
        self.sent += 1

    def window(self):
        # one proper window, so that the random messages have something to break
        u = lambda *v: struct.pack('<%dI' % len(v), *v)
        t = self.things
        surf, xs, top, pool, buf = (self.new(k) for k in ('wl_surface', 'xdg_surface', 'xdg_toplevel', 'wl_shm_pool', 'wl_buffer'))
        fd = os.memfd_create('w')
        os.ftruncate(fd, 640 * 480 * 4)
        self.s.sendall(self.msg(t['wl_compositor'][0], 0, u(surf)) + self.msg(t['xdg_wm_base'][0], 2, u(xs, surf)) + self.msg(xs, 1, u(top)) + self.msg(surf, 6, b''))
        socket.send_fds(self.s, [self.msg(t['wl_shm'][0], 0, u(pool, 640 * 480 * 4))], [fd])
        os.close(fd)
        self.s.sendall(self.msg(pool, 0, u(buf, 0, 640, 480, 2560, 0)) + self.msg(surf, 1, u(buf, 0, 0)) + self.msg(surf, 6, b''))

    def read(self):
        while select.select([self.s], [], [], 0)[0]:
            data, fds, _, _ = socket.recv_fds(self.s, 65536, 16)
            for fd in fds:
                os.close(fd)
            if not data:
                return False
        return True

end, programs, messages = time.time() + SECONDS, 0, 0
while time.time() < end:
    p = Program()
    programs += 1
    try:
        if rnd.random() < 0.8:
            p.window()
        for i in range(3000):
            p.step()
            if i % 20 == 0 and not p.read() or time.time() > end:
                break
    except (BrokenPipeError, ConnectionResetError):
        pass
    messages += p.sent
    p.s.close()
print('fuzz: %d programs, %d messages, still here' % (programs, messages))
