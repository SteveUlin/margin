"""shot: what a command really draws in Ghostty, as a PNG and a text dump.

Run through the launcher: `tools/shot -o out.png [flags] -- CMD [ARG...]`.

The harness starts a private headless Wayland compositor (sway on wlroots' headless backend,
drawing in software), opens the real Ghostty in it with sulin's Ghostty config, runs CMD inside
(wrapped in Zellij with the repo's layout under --zellij), plays the scripted input, waits for
the screen to stop changing, and captures it with grim. Everything it starts dies with it.

Why it exists: a session cannot see a terminal. Rendering an ANSI stream through an emulator
library (tests/e2e/shot.py) shows what vellum wrote, not what Ghostty's font fallback, glyph
constraints and graphics protocol, or Zellij in between, turn that into. This shows the latter.
"""
from __future__ import annotations

import argparse
import fcntl
import glob
import hashlib
import json
import os
import re
import secrets
import shutil
import signal
import struct
import subprocess
import sys
import termios
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MARK = "MARGIN_SHOT_ID"
# Ghostty runs the screen dump on this chord; nothing a terminal program would ask for.
DUMP_CHORD = ["ctrl", "alt", "shift"], "F12"
EXIT_FAIL, EXIT_USAGE, EXIT_DIFFERS = 1, 2, 3

KEY_ALIASES = {
    "enter": "Return", "return": "Return", "esc": "Escape", "escape": "Escape", "tab": "Tab",
    "space": "space", "backspace": "BackSpace", "delete": "Delete", "del": "Delete",
    "insert": "Insert", "up": "Up", "down": "Down", "left": "Left", "right": "Right",
    "home": "Home", "end": "End", "pageup": "Page_Up", "pgup": "Page_Up",
    "pagedown": "Page_Down", "pgdn": "Page_Down",
}
MOD_ALIASES = {"ctrl": "ctrl", "control": "ctrl", "alt": "alt", "shift": "shift", "super": "logo", "logo": "logo"}


class Pointer:
    """A virtual pointer held on the compositor for the whole run (wlr-virtual-pointer-unstable-v1).

    Spoken on the wire by hand, for two reasons. The device must exist before Ghostty starts and
    live until the end: a headless seat has no pointer, offers none, and a client only binds one
    once the seat does, so events from a device created just for one click arrive before Ghostty
    listens (sway's `seat cursor press`, which needs no device, is dropped the same way). And a
    process per event would not keep a device. The protocol is six requests.
    """

    BUTTONS = {"left": 0x110, "right": 0x111, "middle": 0x112}

    def __init__(self, sock_path: str):
        import socket

        self.s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.s.connect(sock_path)
        self.buf = b""
        self.req(1, 1, struct.pack("I", 2))  # wl_display.get_registry -> id 2
        self.req(1, 0, struct.pack("I", 3))  # wl_display.sync -> callback id 3
        name = None
        done = False
        while not done:
            for obj, op, body in self.events():
                if obj == 2 and op == 0:  # wl_registry.global(name, interface, version)
                    n, slen = struct.unpack_from("II", body)
                    if body[8:8 + slen - 1] == b"zwlr_virtual_pointer_manager_v1":
                        name = n
                elif obj == 3:
                    done = True
        if name is None:
            raise Fail("the compositor offers no zwlr_virtual_pointer_manager_v1: no mouse input")
        iface = b"zwlr_virtual_pointer_manager_v1\0"
        iface += b"\0" * (-len(iface) % 4)
        # wl_registry.bind(name, interface, version, new id 4); create_virtual_pointer(seat none, new id 5)
        self.req(2, 0, struct.pack("II", name, 32) + iface + struct.pack("II", 1, 4))
        self.req(4, 0, struct.pack("II", 0, 5))

    def req(self, obj: int, op: int, body: bytes = b""):
        self.s.sendall(struct.pack("II", obj, (8 + len(body)) << 16 | op) + body)

    def events(self):
        data = self.s.recv(65536)
        if not data:
            raise Fail("the compositor closed the pointer's connection")
        self.buf += data
        while len(self.buf) >= 8:
            obj, word = struct.unpack_from("II", self.buf)
            size = word >> 16
            if len(self.buf) < size:
                break
            body, self.buf = self.buf[8:size], self.buf[size:]
            if obj == 1 and (word & 0xFFFF) == 0:  # wl_display.error
                raise Fail(f"the compositor refused a pointer request: {body[12:].split(bytes(1))[0].decode(errors='replace')}")
            yield obj, word & 0xFFFF, body

    def drain(self):
        self.s.setblocking(False)
        try:
            while True:
                list(self.events())
        except BlockingIOError:
            pass
        finally:
            self.s.setblocking(True)

    @staticmethod
    def now() -> int:
        return int(time.monotonic() * 1000) & 0xFFFFFFFF

    def move(self, x: float, y: float, extent: tuple[int, int]):
        """To (x, y) in logical pixels of an output that is `extent` logical pixels."""
        self.req(5, 1, struct.pack("IIIII", self.now(), int(x), int(y), extent[0], extent[1]))  # motion_absolute
        self.req(5, 4)  # frame
        self.drain()

    def button(self, which: str, down: bool):
        self.req(5, 2, struct.pack("III", self.now(), self.BUTTONS[which], 1 if down else 0))
        self.req(5, 4)
        self.drain()

    def wheel(self, notches: int):
        step = 1 if notches > 0 else -1
        for _ in range(abs(notches)):
            self.req(5, 5, struct.pack("I", 0))  # axis_source wheel
            self.req(5, 7, struct.pack("IIii", self.now(), 0, step * 15 * 256, step))  # axis_discrete, vertical
            self.req(5, 4)
            time.sleep(0.02)
        self.drain()


class Fail(Exception):
    """A harness failure: the message says which stage failed and what the logs held."""


def tail(path: str, n: int = 12) -> str:
    try:
        with open(path, errors="replace") as f:
            lines = f.read().rstrip().splitlines()
    except OSError:
        return "(no log)"
    return "\n".join("    " + l for l in lines[-n:]) or "    (empty log)"


# ---------------------------------------------------------------------------------------------
# inner: the process Ghostty runs. It reports the pty's size until the harness says go, then
# runs the command as a child and keeps reporting, so the harness can check a resize arrived
# and can still capture the screen of a command that has exited.

def winsize(fd: int = 0):
    rows, cols, xpx, ypx = struct.unpack("HHHH", fcntl.ioctl(fd, termios.TIOCGWINSZ, b"\0" * 8))
    return {"cols": cols, "rows": rows, "xpx": xpx, "ypx": ypx}


def cell_size(fd: int = 0) -> dict:
    """The terminal's cell size in device pixels, asked with `CSI 16 t` (reply `CSI 6 ; h ; w t`)."""
    import select

    old = termios.tcgetattr(fd)
    try:
        new = termios.tcgetattr(fd)
        new[3] &= ~(termios.ICANON | termios.ECHO)
        termios.tcsetattr(fd, termios.TCSANOW, new)
        os.write(1, b"\x1b[16t")
        buf, end = b"", time.monotonic() + 0.3
        while time.monotonic() < end:
            if select.select([fd], [], [], 0.05)[0]:
                buf += os.read(fd, 64)
                m = re.search(rb"\x1b\[6;(\d+);(\d+)t", buf)
                if m:
                    return {"ch": int(m.group(1)), "cw": int(m.group(2))}
    except (termios.error, OSError):
        pass
    finally:
        termios.tcsetattr(fd, termios.TCSANOW, old)
    return {}


def write_atomic(path: str, text: str):
    tmp = f"{path}.{os.getpid()}.tmp"
    with open(tmp, "w") as f:
        f.write(text)
    os.rename(tmp, path)


def inner(run: str) -> int:
    spec = json.load(open(os.path.join(run, "spec.json")))
    write_atomic(os.path.join(run, "inner.pid"), str(os.getpid()))
    last = None

    cell: dict = {}

    def report(ask: bool = False):
        nonlocal last, cell
        ws = winsize()
        if ws != last:
            last = ws
            if ask:
                cell = cell_size() or cell
            write_atomic(os.path.join(run, "winsize"), json.dumps({**ws, **cell}))

    # until go the tty is this process's, so it can ask Ghostty for the exact cell size
    while not os.path.exists(os.path.join(run, "go")):
        report(ask=True)
        time.sleep(0.02)
    # the command gets the caller's environment plus what Ghostty set (TERM, COLORTERM, ...):
    # the harness's own variables (private runtime dir, compositor socket, fonts) are put back
    for k, v in spec["restore"].items():
        if v is None:
            os.environ.pop(k, None)
        else:
            os.environ[k] = v
    os.environ.update(spec["set"])
    os.chdir(spec["cwd"])
    try:
        child = subprocess.Popen(spec["argv"])
    except OSError as e:
        write_atomic(os.path.join(run, "exit"), json.dumps({"status": 127, "error": f"{spec['argv'][0]}: {e.strerror}"}))
        child = None
    signal.signal(signal.SIGHUP, lambda *_: sys.exit(0))
    while True:
        report()
        if child is not None and child.poll() is not None:
            write_atomic(os.path.join(run, "exit"), json.dumps({"status": child.returncode}))
            child = None
        time.sleep(0.03)


# ---------------------------------------------------------------------------------------------

class Shot:
    def __init__(self, a: argparse.Namespace):
        self.a = a
        self.id = secrets.token_hex(4)
        base = os.path.join(os.environ.get("XDG_RUNTIME_DIR") or "/tmp", "margin-shot")
        os.makedirs(base, mode=0o700, exist_ok=True)
        self.run = os.path.join(base, self.id)
        self.rt = os.path.join(self.run, "rt")  # the private XDG_RUNTIME_DIR
        os.makedirs(self.rt, mode=0o700)
        os.makedirs(os.path.join(self.run, "tmp"))
        self.deadline = time.monotonic() + a.timeout
        self.t0 = time.monotonic()
        self.procs: list[subprocess.Popen] = []
        self.ghostty: subprocess.Popen | None = None
        self.sway: subprocess.Popen | None = None
        self.cell = (0, 0)       # device pixels
        self.grid = (0, 0)
        self.frames = 0
        self.dirty = True
        self.notes: list[str] = []
        # One fixed name: the tab bar prints it, and a golden image must not change per run.
        # Runs cannot collide on it, each has its own socket directory (zellij_argv).
        self.zellij_session = "shot"

    # -- environment ---------------------------------------------------------------------------

    def tool_env(self) -> dict:
        """Environment of everything the harness itself starts."""
        e = dict(os.environ)
        # nothing started here may find the wall kiosk's compositor, an X server, the user's
        # session bus or a Zellij the caller sits in
        for k in list(e):
            if k in ("WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK", "I3SOCK", "DBUS_SESSION_BUS_ADDRESS", "TMUX", "TERM_PROGRAM", "TERM_PROGRAM_VERSION", "COLORTERM", "NO_COLOR") or k.startswith(("ZELLIJ", "GHOSTTY_")):
                del e[k]
        e["PATH"] = os.environ["MARGIN_SHOT_PATH"] + ":" + e.get("PATH", "")
        # a margin the run starts (the command, or Zellij's copy_command `margin select`) never
        # writes to the caller's real store: without a MARGIN_HOME of the caller's it gets a
        # private one in the run directory (2026-12-16: a probe with none set appended to
        # ~/.local/state/margin/select.log)
        if not e.get("MARGIN_HOME"):
            e["MARGIN_HOME"] = os.path.join(self.run, "margin-home")
        e.update({
            MARK: self.id,
            "XDG_RUNTIME_DIR": self.rt,
            "TMPDIR": os.path.join(self.run, "tmp"),
            "FONTCONFIG_FILE": os.environ["MARGIN_SHOT_FONTCONFIG"],
            # software GL from the flake's Mesa: deterministic, and never the kiosk's GPU
            "__EGL_VENDOR_LIBRARY_DIRS": os.environ["MARGIN_SHOT_EGL"],
            "LIBGL_ALWAYS_SOFTWARE": "1",
            "LP_NUM_THREADS": "4",
            "GDK_BACKEND": "wayland",
            "NO_AT_BRIDGE": "1",
            "WLR_BACKENDS": "headless",
            "WLR_RENDERER": "pixman",
            "WLR_LIBINPUT_NO_DEVICES": "1",
        })
        return e

    def inner_spec(self) -> dict:
        """What the inner process undoes and sets before it runs the command."""
        mine = ["XDG_RUNTIME_DIR", "TMPDIR", "FONTCONFIG_FILE", "__EGL_VENDOR_LIBRARY_DIRS", "LIBGL_ALWAYS_SOFTWARE", "LP_NUM_THREADS",
                "GDK_BACKEND", "NO_AT_BRIDGE", "WLR_BACKENDS", "WLR_RENDERER", "WLR_LIBINPUT_NO_DEVICES", "PATH"]
        restore = {k: os.environ.get(k) for k in mine}
        # the command must not reach any compositor: not this one, not the kiosk's
        for k in ("WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK"):
            restore[k] = None
        # a shot run from inside this command makes a scope of its own
        restore["MARGIN_SHOT_SCOPED"] = None
        argv, extra = list(self.a.cmd), {}
        if self.a.zellij:
            argv, extra = self.zellij_argv()
        return {"restore": restore, "set": extra, "cwd": self.a.cwd or os.getcwd(), "argv": argv}

    # -- zellij --------------------------------------------------------------------------------

    def zellij_argv(self):
        zj = shutil.which("zellij")
        if not zj:
            raise Fail("--zellij: no zellij on PATH (the harness uses the one sulin's sessions run, not a pinned one)")
        src = os.path.join(REPO, "zellij", "margin.kdl")
        kdl = open(src).read()
        q = lambda s: json.dumps(s, ensure_ascii=False)
        args = " ".join(q(x) for x in self.a.cmd[1:])
        pane = f'pane command={q(self.a.cmd[0])} {{\n' + (f"            args {args}\n" if args else "") + "        }"
        new, n = re.subn(r'(tab name="claude"[^{]*\{\s*)pane\b(?=\s*\n)', lambda m: m.group(1) + pane, kdl, count=1)
        if n != 1:
            raise Fail(f"--zellij: {src} no longer has the bare `pane` in tab \"claude\" that the command replaces; update zellij_argv")
        layout = os.path.join(self.run, "layout.kdl")
        open(layout, "w").write(new)
        margin = shutil.which("margin") or "margin"
        # the repo's own config and config dir: sulin's ~/.config/zellij is never read (tools/zellij/config.kdl)
        cfg = os.path.join(REPO, "tools", "zellij")
        argv = [zj, "--config", os.path.join(cfg, "config.kdl"), "--config-dir", cfg,
                "--session", self.zellij_session, "--new-session-with-layout", layout, "options",
                # the session-only options `margin session` passes (host.rs)
                "--copy-command", f"{margin} select", "--copy-on-select", "true", "--mouse-click-through", "true",
                # the harness's own: no tip or release-note popups over the pane, nothing left to resurrect
                "--show-startup-tips", "false", "--show-release-notes", "false", "--session-serialization", "false"]
        # sockets, cache and data in the run dir: the session can never collide with, or show up in, sulin's
        # (his ~/.cache/zellij/*/session_info is what `zellij list-sessions` reads)
        return argv, {"ZELLIJ_SOCKET_DIR": os.path.join(self.run, "zj"), "XDG_CACHE_HOME": os.path.join(self.run, "cache"), "XDG_DATA_HOME": os.path.join(self.run, "data")}

    # -- processes -----------------------------------------------------------------------------

    def left(self, want: float = 1e9) -> float:
        rem = self.deadline - time.monotonic()
        if rem <= 0:
            raise Fail(f"timeout: {self.a.timeout:g}s passed (--timeout)")
        return min(rem, want)

    def wait_for(self, what: str, cond, within: float, log: str | None = None, poll: float = 0.02):
        end = time.monotonic() + self.left(within)
        while True:
            v = cond()
            if v:
                return v
            self.check_alive()
            if time.monotonic() >= end:
                raise Fail(f"{what} within {within:g}s" + (f"; log:\n{tail(log)}" if log else ""))
            time.sleep(poll)

    def check_alive(self):
        if self.sway and self.sway.poll() is not None:
            raise Fail(f"the compositor (sway) exited with status {self.sway.returncode}; log:\n{tail(self.log('sway'))}")
        if self.ghostty and self.ghostty.poll() is not None:
            raise Fail(f"Ghostty exited with status {self.ghostty.returncode}; log:\n{tail(self.log('ghostty'))}")

    def log(self, name: str) -> str:
        return os.path.join(self.run, f"{name}.log")

    def spawn(self, name: str, argv: list[str], env: dict) -> subprocess.Popen:
        p = subprocess.Popen(argv, env=env, stdin=subprocess.DEVNULL, stdout=open(self.log(name), "w"), stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append(p)
        return p

    def swaymsg(self, *args: str, check: bool = True) -> str:
        r = subprocess.run(["swaymsg", "-s", self.swaysock, *args], env=self.env, capture_output=True, text=True, timeout=self.left(10))
        if check and r.returncode != 0:
            raise Fail(f"swaymsg {' '.join(args)}: {(r.stdout + r.stderr).strip()}")
        return r.stdout

    # -- stages --------------------------------------------------------------------------------

    def start_compositor(self):
        a = self.a
        self.env = self.tool_env()
        if a.system_fonts:
            # the pinned set plus whatever this machine has, for glyphs the pinned set lacks
            both = os.path.join(self.run, "fonts.conf")
            system = os.environ.get("FONTCONFIG_FILE", "/etc/fonts/fonts.conf")
            open(both, "w").write('<?xml version="1.0"?>\n<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">\n<fontconfig>\n'
                                  f'  <include>{os.environ["MARGIN_SHOT_FONTCONFIG"]}</include>\n  <include ignore_missing="yes">{system}</include>\n</fontconfig>\n')
            self.env["FONTCONFIG_FILE"] = both
        conf = os.path.join(self.run, "sway.conf")
        # one output, sized to the window once Ghostty has the asked grid; windows float bare at 0,0
        open(conf, "w").write(
            f"output HEADLESS-1 resolution {a.output} scale {a.scale} bg #000000 solid_color\n"
            "default_border none\ndefault_floating_border none\nfocus_follows_mouse no\n"
            "floating_maximum_size -1 x -1\nfloating_minimum_size 1 x 1\n"
            'for_window [app_id=".*"] floating enable, move position 0 0\n'
        )
        self.sway = self.spawn("sway", ["sway", "-c", conf], self.env)

        def up():
            w = [p for p in glob.glob(os.path.join(self.rt, "wayland-*")) if not p.endswith(".lock")]
            s = glob.glob(os.path.join(self.rt, "sway-ipc.*.sock"))
            return (w[0], s[0]) if w and s else None

        try:
            wl, self.swaysock = self.wait_for("the compositor (sway, headless) did not open its sockets", up, 10, self.log("sway"))
        except Fail as e:
            raise Fail(str(e).replace("exited with", "failed to start: exited with"))
        self.env["WAYLAND_DISPLAY"] = os.path.basename(wl)
        self.env["SWAYSOCK"] = self.swaysock
        # A headless seat has no keyboard, so it does not offer one, and Ghostty binds none. The
        # first wtype would add the capability and send its keys before Ghostty had bound the
        # keyboard: those keys were lost. One idle virtual keyboard, held for the whole run and
        # present before Ghostty starts, makes the seat offer a keyboard from the beginning.
        self.spawn("keyboard", ["wtype", "-s", "86400000"], self.env)
        self.mouse = Pointer(wl)
        time.sleep(0.05)

    def start_ghostty(self):
        a = self.a
        src = os.path.expanduser(a.ghostty_config)
        try:
            user = open(src).read()
        except OSError as e:
            raise Fail(f"cannot read the Ghostty config {src}: {e.strerror} (pass --ghostty-config)")
        m = re.search(r"^\s*window-padding-x\s*=\s*(\d+)", user, re.M)
        n = re.search(r"^\s*window-padding-y\s*=\s*(\d+)", user, re.M)
        self.pad = (int(m.group(1)) if m else 2, int(n.group(1)) if n else 2)
        mods, key = DUMP_CHORD
        conf = os.path.join(self.run, "ghostty.conf")
        # sulin's file first, untouched; then only what a harness needs, none of which changes
        # how a cell is drawn: size, no chrome, no prompts, no overlays, the dump chord
        open(conf, "w").write(user.rstrip("\n") + "\n\n# --- tools/shot ---\n" + "\n".join([
            f"window-width = {a.cols}", f"window-height = {a.rows}",
            "window-decoration = none", "gtk-single-instance = false", "confirm-close-surface = false",
            "resize-overlay = never", "app-notifications = false", "linux-cgroup = never",
            "window-inherit-working-directory = false", "shell-integration = none",
            f"keybind = {'+'.join(mods)}+{key.lower()}=write_screen_file:copy",
        ]) + "\n")
        sh = os.path.join(self.run, "inner.sh")
        open(sh, "w").write(f"#!/bin/sh\nexec {sys.executable} {os.path.abspath(__file__)} --inner {self.run}\n")
        os.chmod(sh, 0o755)
        json.dump(self.inner_spec(), open(os.path.join(self.run, "spec.json"), "w"))
        self.ghostty = self.spawn("ghostty", ["ghostty", "--config-default-files=false", f"--config-file={conf}", "-e", sh], self.env)
        self.wait_for("Ghostty did not open a window and start the command", lambda: os.path.exists(os.path.join(self.run, "winsize")), 15, self.log("ghostty"))
        log = open(self.log("ghostty"), errors="replace").read()
        for l in log.splitlines():
            if "unknown field" in l or "config error" in l.lower() or "error(config)" in l:
                self.notes.append("ghostty config: " + l.strip())
        if "loaded OpenGL" not in log:
            self.notes.append("ghostty log has no 'loaded OpenGL' line: renderer state unknown")

    def view(self) -> dict:
        tree = json.loads(self.swaymsg("-t", "get_tree", "-r"))
        found = []

        def walk(n):
            if n.get("pid") == self.ghostty.pid and n.get("rect", {}).get("width"):
                found.append(n)
            for c in n.get("nodes", []) + n.get("floating_nodes", []):
                walk(c)

        walk(tree)
        return found[0] if found else {}

    def read_winsize(self) -> dict:
        try:
            return json.load(open(os.path.join(self.run, "winsize")))
        except (OSError, ValueError):
            return {}

    def set_grid(self, cols: int, rows: int):
        """Bring Ghostty's grid to cols×rows and the output to the window's size."""
        scale = self.a.scale
        sel = f"[pid={self.ghostty.pid}]"
        self.wait_for("Ghostty's window did not appear in the compositor", self.view, 10, self.log("ghostty"))
        ok = lambda w: w.get("cols") == cols and w.get("rows") == rows
        applied, wait = None, 0.5
        for _ in range(12):
            # wait for the grid asked, or for Ghostty's answer to the last resize
            before, end = self.read_winsize(), time.monotonic() + self.left(wait)
            while time.monotonic() < end and not ok(self.read_winsize()) and (applied is None or self.read_winsize() == before):
                self.check_alive()
                time.sleep(0.02)
            if applied is not None and not ok(self.read_winsize()):
                time.sleep(0.1)  # a resize can arrive in two steps (scale, then size)
            ws, r = self.read_winsize(), self.view()["rect"]
            if not ws.get("cols") or not ws.get("xpx"):
                raise Fail(f"Ghostty reports no pixel size for its grid ({ws}); cannot size the window")
            # the cell from Ghostty's own answer when it gave one; else from the grid's pixel size
            self.cell = (ws.get("cw") or ws["xpx"] // ws["cols"], ws.get("ch") or ws["ypx"] // ws["rows"])
            # the pty's pixel size is the surface less the padding (window-padding is in points)
            pad = (r["width"] * scale - ws["xpx"], r["height"] * scale - ws["ypx"])
            if not (0 <= pad[0] < 64 * scale and 0 <= pad[1] < 64 * scale):
                pad = (2 * self.pad[0] * scale, 2 * self.pad[1] * scale)
            if os.environ.get("MARGIN_SHOT_DEBUG"):
                print(f"shot: grid: winsize {ws} window {r} padding {pad} applied {applied}", file=sys.stderr)
            if ok(ws):
                self.grid, self.win, self.pad_px = (cols, rows), (r["width"], r["height"]), (pad[0] // 2, pad[1] // 2)
                self.swaymsg("output", "HEADLESS-1", "resolution", f"{r['width'] * scale}x{r['height'] * scale}")
                self.swaymsg(sel, "move", "position", "0", "0")
                return
            w = -(-(cols * self.cell[0] + pad[0]) // scale)
            h = -(-(rows * self.cell[1] + pad[1]) // scale)
            if (w, h) == applied:  # that size is in force and the grid is still off: step by the cells missing
                w = r["width"] + -(-(cols - ws["cols"]) * self.cell[0] // scale)
                h = r["height"] + -(-(rows - ws["rows"]) * self.cell[1] // scale)
            applied = (w, h)
            self.swaymsg("output", "HEADLESS-1", "resolution", f"{w * scale + 64}x{h * scale + 64}")
            self.swaymsg(sel, "resize", "set", "width", f"{w}", "px", "height", f"{h}", "px")
            wait = 1.5
        ws = self.read_winsize()
        raise Fail(f"could not bring Ghostty to {cols}x{rows}: it stays at {ws.get('cols')}x{ws.get('rows')} (cell {self.cell[0]}x{self.cell[1]} px)")

    def frame(self) -> bytes:
        """The window's pixels now (PPM): what settle compares."""
        r = subprocess.run(["grim", "-t", "ppm", "-"], env=self.env, capture_output=True, timeout=self.left(10))
        if r.returncode != 0 or not r.stdout:
            self.check_alive()
            raise Fail(f"grim could not capture the output: {r.stderr.decode(errors='replace').strip()}")
        self.frames += 1
        return r.stdout

    def exit_state(self):
        try:
            return json.load(open(os.path.join(self.run, "exit")))
        except (OSError, ValueError):
            return None

    def check_command(self):
        ex = self.exit_state()
        if ex and ex.get("error"):
            raise Fail(f"the command could not be run: {ex['error']}")
        if ex and ex["status"] != 0 and not self.a.allow_exit:
            raise Fail(f"the command exited with status {ex['status']} before the capture (--allow-exit captures anyway); screen text:\n{self.dump_text_for_error()}")

    def dump_text_for_error(self) -> str:
        try:
            t = self.screen_text()
            return "\n".join("    " + l for l in t.rstrip().splitlines()[-15:]) if t else "    (no text dump)"
        except Exception:
            return "    (no text dump)"

    def busy(self):
        """CPU time used so far by the command's processes (everything this run started below
        Ghostty: the command, or Zellij's client, server and panes), and which they are."""
        try:
            mine = {p.pid for p in self.procs} | {int(open(os.path.join(self.run, "inner.pid")).read())}
        except (OSError, ValueError):
            mine = {p.pid for p in self.procs}
        pids, ticks = [], 0
        for pid in sorted(self.strays() - mine):
            try:
                f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
                ticks += int(f[11]) + int(f[12])  # utime + stime
                pids.append(pid)
            except (OSError, IndexError, ValueError):
                pass
        return pids, ticks

    def settle(self, what: str = "the screen") -> bytes:
        """Wait until the screen is still: `--settle` consecutive captures, `--settle-ms` apart,
        are identical and the command's processes used no CPU between them.

        Equal captures alone are not enough: a command that is still starting (loading, or
        Zellij not yet having run it) shows the same blank pane twice. A process that has
        drawn and waits for input uses no CPU; one that is starting does. A screen that stays
        identical for four times as long counts as settled whatever the CPU says (a command
        that draws nothing new but computes).
        """
        a = self.a
        self.dirty = False
        need, same, still, prev = a.settle, 1, 1, self.frame()
        work = self.busy()
        start = time.monotonic()
        while not (still >= need or same >= need * 4):
            if time.monotonic() - start > a.settle_timeout:
                path = os.path.splitext(a.out)[0] + ".unsettled.png"
                self.save_png(path)
                raise Fail(f"{what} did not settle in {a.settle_timeout:g}s: it is still changing between captures {a.settle_ms} ms apart "
                           f"(an animation, a spinner, a clock?). Last frame: {path}. Turn the motion off in the app, or use --no-settle with a wait:MS step to capture a moving screen.")
            time.sleep(self.left(a.settle_ms / 1000))
            self.check_alive()
            cur, now = self.frame(), self.busy()
            same = same + 1 if cur == prev else 1
            still = still + 1 if cur == prev and now == work else 1
            prev, work = cur, now
        return prev

    def first_paint(self, blank: bytes):
        """Wait for the command's first drawing: until then, two equal captures prove nothing."""
        end = time.monotonic() + self.left(self.a.first_paint)
        while time.monotonic() < end:
            if self.frame() != blank or self.exit_state():
                return
            self.check_alive()
            time.sleep(0.05)
        self.notes.append(f"the screen never changed from the blank terminal in {self.a.first_paint:g}s: the command drew nothing")

    # -- input ---------------------------------------------------------------------------------

    def wtype(self, *args: str):
        r = subprocess.run(["wtype", *args], env=self.env, capture_output=True, text=True, timeout=self.left(10))
        if r.returncode != 0:
            raise Fail(f"wtype {' '.join(args)}: {(r.stdout + r.stderr).strip()}")

    def press(self, spec: str):
        *mods, key = spec.split("+") if spec != "+" else ["+"]
        args: list[str] = []
        for m in mods:
            if m.lower() not in MOD_ALIASES:
                raise Fail(f"key:{spec}: unknown modifier {m!r} (ctrl, alt, shift, super)")
            args += ["-M", MOD_ALIASES[m.lower()]]
        key = KEY_ALIASES.get(key.lower(), key)
        # one character is typed (any layout position); a name is an XKB keysym (Return, F5, Page_Up)
        args += [key] if len(key) == 1 else ["-k", key]
        for m in reversed(mods):
            args += ["-m", MOD_ALIASES[m.lower()]]
        self.wtype(*args)

    def cell_xy(self, col: int, row: int):
        """The middle of a cell, in the output's logical pixels."""
        s = self.a.scale
        return ((self.pad_px[0] + (col + 0.5) * self.cell[0]) / s, (self.pad_px[1] + (row + 0.5) * self.cell[1]) / s)

    def pointer(self, col: int, row: int):
        x, y = self.cell_xy(col, row)
        self.mouse.move(x, y, self.win)
        time.sleep(0.03)

    def button(self, b: str, times: int = 1):
        for _ in range(times):
            self.mouse.button(b, True)
            time.sleep(0.03)
            self.mouse.button(b, False)
            time.sleep(0.05)

    def step(self, s: str):
        self.dirty = True  # the screen may differ from the last settled one
        kind, _, arg = s.partition(":")
        ints = lambda n: self.ints(s, arg, n)
        if kind == "key":
            self.press(arg)
        elif kind == "type":
            self.wtype("--", arg)
        elif kind in ("click", "rclick", "mclick", "dclick"):
            c, r = ints(2)
            self.pointer(c, r)
            self.button({"rclick": "right", "mclick": "middle"}.get(kind, "left"), 2 if kind == "dclick" else 1)
        elif kind == "move":
            self.pointer(*ints(2))
        elif kind == "drag":
            c1, r1, c2, r2 = ints(4)
            self.pointer(c1, r1)
            self.mouse.button("left", True)
            time.sleep(0.03)
            self.pointer(c2, r2)
            self.mouse.button("left", False)
        elif kind == "scroll":
            c, r, n = ints(3)
            self.pointer(c, r)
            self.mouse.wheel(n)
        elif kind == "resize":
            m = re.fullmatch(r"(\d+)x(\d+)", arg)
            if not m:
                raise Fail(f"{s}: want resize:COLSxROWS")
            self.set_grid(int(m.group(1)), int(m.group(2)))
        elif kind == "wait":
            time.sleep(self.left(int(arg) / 1000))
            return
        elif kind == "shot":
            if not self.a.no_settle:
                self.settle()
            self.save_png(arg)
            return
        elif kind == "clip":
            # what the private compositor's clipboard holds: the text of an OSC 52 that Ghostty
            # (and Zellij before it) let through. An empty file: nothing was ever copied.
            r = subprocess.run(["wl-paste", "--no-newline"], env=self.env, capture_output=True, timeout=self.left(5))
            with open(arg, "wb") as f:
                f.write(r.stdout if r.returncode == 0 else b"")
            return
        else:
            raise Fail(f"unknown step {s!r}: key: type: click: dclick: rclick: mclick: move: drag: scroll: resize: wait: shot: clip:")
        if not self.a.no_settle:
            self.settle(f"the screen after {s!r}")

    @staticmethod
    def ints(s: str, arg: str, n: int):
        try:
            v = [int(x) for x in arg.split(",")]
        except ValueError:
            v = []
        if len(v) != n:
            raise Fail(f"{s}: want {n} comma-separated integers")
        return v

    # -- outputs -------------------------------------------------------------------------------

    def save_png(self, path: str):
        os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        r = subprocess.run(["grim", "-t", "png", path], env=self.env, capture_output=True, text=True, timeout=self.left(15))
        if r.returncode != 0:
            self.check_alive()
            raise Fail(f"grim could not write {path}: {r.stderr.strip()}")

    def screen_text(self) -> str | None:
        """Ghostty's own text of the screen: its write_screen_file action, triggered by a chord."""
        tmp = os.path.join(self.run, "tmp")
        before = set(glob.glob(os.path.join(tmp, "**", "*"), recursive=True))
        mods, key = DUMP_CHORD
        self.wtype(*sum((["-M", m] for m in mods), []), "-k", key, *sum((["-m", m] for m in reversed(mods)), []))
        end = time.monotonic() + 3
        while time.monotonic() < end:
            new = [p for p in set(glob.glob(os.path.join(tmp, "**", "*"), recursive=True)) - before if os.path.isfile(p)]
            if new:
                time.sleep(0.05)  # let Ghostty finish the write
                return open(max(new, key=os.path.getmtime), errors="replace").read()
            time.sleep(0.03)
        return None

    # -- the run -------------------------------------------------------------------------------

    def go(self) -> int:
        a = self.a
        self.start_compositor()
        t_comp = time.monotonic()
        self.start_ghostty()
        self.set_grid(a.cols, a.rows)
        t_term = time.monotonic()
        blank = self.frame()
        open(os.path.join(self.run, "go"), "w").close()
        self.first_paint(blank)
        if not a.no_settle:
            self.settle()
        self.check_command()
        for s in a.do:
            self.step(s)
            self.check_command()
        if not a.no_settle and self.dirty:
            self.settle()
        self.check_command()
        t_ready = time.monotonic()
        self.save_png(a.out)
        text_path = None
        if not a.no_text:
            text = self.screen_text()
            text_path = a.text or os.path.splitext(a.out)[0] + ".txt"
            if text is None:
                # never leave an older run's dump beside a new PNG
                if os.path.exists(text_path):
                    os.remove(text_path)
                text_path = None
                self.notes.append("no text dump: Ghostty wrote no screen file within 3s")
            else:
                open(text_path, "w").write(text)
        px = self.png_size(a.out)
        ex = self.exit_state()
        print(f"shot: {a.out}  {px[0]}x{px[1]} px, grid {self.grid[0]}x{self.grid[1]}, cell {self.cell[0]}x{self.cell[1]} px, scale {a.scale}"
              + (", under zellij" if a.zellij else "") + (f", command exited {ex['status']}" if ex else ""))
        if text_path:
            print(f"shot: text  {text_path}")
        for i, c in enumerate(a.crop, 1):
            print(f"shot: crop  {self.crop(c, i)}")
        now = time.monotonic()
        print(f"shot: {now - self.t0:.1f}s (compositor {t_comp - self.t0:.1f}, ghostty+grid {t_term - t_comp:.1f}, draw+input+settle {t_ready - t_term:.1f}, capture {now - t_ready:.1f}; {self.frames} frames compared)")
        # Ghostty names each face it had to go and find for a codepoint the configured font and
        # its built-ins lack; it says nothing about the ones it found no face for (those draw as �)
        found = re.findall(r"found codepoint 0x([0-9A-Fa-f]+) in fallback face=(.+)", open(self.log("ghostty"), errors="replace").read())
        if found:
            print("shot: fallback fonts: " + ", ".join(f"U+{cp.upper()} from {face.strip()}" for cp, face in dict(found).items()))
        for n in self.notes:
            print(f"shot: note: {n}")
        if a.compare:
            return self.compare()
        return 0

    def crop(self, spec: str, i: int) -> str:
        """A cell rectangle of the PNG, enlarged with whole pixels: a closer look at glyphs."""
        from PIL import Image

        m = re.fullmatch(r"(\d+),(\d+),(\d+)x(\d+)(?:@(\d+))?", spec)
        if not m:
            raise Fail(f"--crop {spec}: want COL,ROW,COLSxROWS or COL,ROW,COLSxROWS@ZOOM")
        c, r, w, h = (int(x) for x in m.groups()[:4])
        k = int(m.group(5) or 3)
        cw, ch = self.cell
        x0, y0 = self.pad_px[0] + c * cw, self.pad_px[1] + r * ch
        im = Image.open(self.a.out).crop((x0, y0, x0 + w * cw, y0 + h * ch))
        path = f"{os.path.splitext(self.a.out)[0]}.crop{i}.png"
        im.resize((im.width * k, im.height * k), Image.NEAREST).save(path)
        return path

    @staticmethod
    def png_size(path: str):
        with open(path, "rb") as f:
            head = f.read(24)
        return struct.unpack(">II", head[16:24])

    def compare(self) -> int:
        from PIL import Image, ImageChops

        a = self.a
        if a.bless or not os.path.exists(a.compare):
            if not a.bless:
                print(f"shot: no golden at {a.compare}; pass --bless to write it from this shot", file=sys.stderr)
                return EXIT_FAIL
            os.makedirs(os.path.dirname(os.path.abspath(a.compare)), exist_ok=True)
            shutil.copyfile(a.out, a.compare)
            print(f"shot: blessed {a.compare}")
            return 0
        new, old = Image.open(a.out).convert("RGB"), Image.open(a.compare).convert("RGB")
        if new.size != old.size:
            print(f"shot: DIFFERS from {a.compare}: size {new.size[0]}x{new.size[1]} against the golden's {old.size[0]}x{old.size[1]}", file=sys.stderr)
            return EXIT_DIFFERS
        # a pixel differs when any channel is off by more than --fuzz
        r, g, b = ImageChops.difference(new, old).split()
        mask = ImageChops.lighter(ImageChops.lighter(r, g), b).point(lambda v: 255 if v > a.fuzz else 0)
        changed = mask.histogram()[255]
        frac = changed / (new.size[0] * new.size[1])
        if frac <= a.threshold:
            print(f"shot: matches {a.compare} ({changed} px differ, {frac:.4%}; threshold {a.threshold:.4%})")
            return 0
        diff = a.diff or os.path.splitext(a.out)[0] + ".diff.png"
        # the golden, dimmed, with every differing pixel in magenta and its bounding box outlined
        out = Image.blend(old, Image.new("RGB", old.size, (0, 0, 0)), 0.6)
        out.paste((255, 0, 255), mask=mask)
        box = mask.getbbox()
        from PIL import ImageDraw

        ImageDraw.Draw(out).rectangle([box[0] - 2, box[1] - 2, box[2] + 1, box[3] + 1], outline=(255, 255, 0))
        out.save(diff)
        (cw, ch), (px, py) = self.cell, self.pad_px
        cells = f", cells col {max(box[0] - px, 0) // cw}-{max(box[2] - 1 - px, 0) // cw} row {max(box[1] - py, 0) // ch}-{max(box[3] - 1 - py, 0) // ch}" if cw and ch else ""
        print(f"shot: DIFFERS from {a.compare}: {changed} px ({frac:.4%}, threshold {a.threshold:.4%}) inside x {box[0]}-{box[2]} y {box[1]}-{box[3]}{cells}; diff image {diff}", file=sys.stderr)
        return EXIT_DIFFERS

    # -- teardown ------------------------------------------------------------------------------

    def strays(self) -> set[int]:
        """Every process this run started: marked in its environment, or in this scope's cgroup."""
        me, pids = os.getpid(), set()
        needle = f"{MARK}={self.id}".encode()
        for d in os.listdir("/proc"):
            if not d.isdigit() or int(d) == me:
                continue
            try:
                if needle in open(f"/proc/{d}/environ", "rb").read().split(b"\0"):
                    pids.add(int(d))
            except OSError:
                pass
        unit = os.environ.get("MARGIN_SHOT_SCOPED")
        if unit:
            try:
                # only the scope the launcher made for this run, never a cgroup shared with anyone
                cg = open("/proc/self/cgroup").read().strip().split("::", 1)[1]
                if cg.endswith(f"/{unit}.scope"):
                    pids |= {int(p) for p in open(f"/sys/fs/cgroup{cg}/cgroup.procs").read().split()} - {me}
            except (OSError, IndexError, ValueError):
                pass
        return pids

    def teardown(self) -> int:
        left = 0
        for sig, wait in ((signal.SIGTERM, 1.5), (signal.SIGKILL, 1.5)):
            pids = self.strays()
            for p in pids:
                try:
                    os.kill(p, sig)
                except OSError:
                    pass
            end = time.monotonic() + wait
            while time.monotonic() < end:
                for p in self.procs:
                    p.poll()  # reap
                if not self.strays():
                    break
                time.sleep(0.03)
            left = len(self.strays())
            if not left:
                break
        if self.a.keep:
            print(f"shot: kept {self.run} (logs, configs)", file=sys.stderr)
        else:
            shutil.rmtree(self.run, ignore_errors=True)
        if left:
            print(f"shot: {left} process(es) of this run survived SIGKILL", file=sys.stderr)
        return left


def parse(argv: list[str]) -> argparse.Namespace:
    p = argparse.ArgumentParser(
        prog="tools/shot",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        description="Render CMD in the real Ghostty on a private headless compositor; write a PNG and a text dump of the screen.",
        epilog="""steps (--do, played in order; the screen settles after each):
  key:NAME         a key, with modifiers: key:Down  key:ctrl+c  key:shift+Tab  key:F5  key:q
  type:TEXT        type text
  click:COL,ROW    left click on a cell (0-based, whole terminal: under --zellij the bars and the
                   pane frame count); also dclick: rclick: mclick: move:
  drag:C1,R1,C2,R2 press at the first cell, release at the second
  scroll:COL,ROW,N wheel N notches down (negative: up) over a cell
  resize:COLSxROWS resize the terminal
  wait:MS          sleep
  shot:PATH        an extra PNG at this point
  clip:PATH        write the compositor's clipboard to PATH (what an OSC 52 copy reached; empty: none)

MARGIN_HOME: when the caller sets none, the command and everything the run starts (Zellij's
copy_command too) get a private one inside the run directory, so no run writes to the real store.

exit status: 0 ok · 1 a stage failed (the message names it) · 2 usage · 3 differs from --compare

examples:
  tools/shot -o /tmp/sheet.png --size 100x38 -- sheet
  tools/shot -o /tmp/sheet-zj.png --size 104x44 --zellij -- sheet
  tools/shot -o /tmp/plan.png --do key:Down --do click:12,6 -- margin view plan
  tools/shot -o /tmp/sheet.png --size 100x38 --compare tests/golden/sheet.png -- sheet""",
    )
    p.add_argument("-o", "--out", required=True, metavar="PNG", help="where the PNG goes")
    p.add_argument("--size", default="100x30", metavar="COLSxROWS", help="terminal grid (default 100x30)")
    p.add_argument("--scale", type=int, default=1, choices=(1, 2, 3), help="output scale; 2 is a HiDPI screen, twice the pixels per cell (default 1)")
    p.add_argument("--zellij", action="store_true", help="run CMD in a Zellij session: the zellij on PATH, the repo's tools/zellij/config.kdl (never sulin's own config) and zellij/margin.kdl layout")
    p.add_argument("--do", action="append", default=[], metavar="STEP", help="a scripted input step (see below); repeat")
    p.add_argument("--text", metavar="PATH", help="where the text dump goes (default: the PNG's name with .txt)")
    p.add_argument("--no-text", action="store_true", help="skip the text dump")
    p.add_argument("--crop", action="append", default=[], metavar="COL,ROW,COLSxROWS[@ZOOM]", help="also write a cell rectangle of the PNG enlarged ZOOM times (default 3) as <png name>.cropN.png; repeat")
    p.add_argument("--compare", metavar="GOLDEN", help="compare the PNG with a golden image; exit 3 and write a diff image when they differ")
    p.add_argument("--bless", action="store_true", help="with --compare: write the golden from this shot")
    p.add_argument("--threshold", type=float, default=0.0, metavar="FRAC", help="fraction of pixels allowed to differ (default 0)")
    p.add_argument("--fuzz", type=int, default=0, metavar="N", help="a pixel differs when a channel is off by more than N of 255 (default 0)")
    p.add_argument("--diff", metavar="PATH", help="where the diff image goes (default: the PNG's name with .diff.png)")
    p.add_argument("--timeout", type=float, default=30, metavar="SECS", help="the whole run (default 30)")
    p.add_argument("--settle", type=int, default=2, metavar="N", help="consecutive captures that must be identical, with the command using no CPU between them, to count as settled (default 2)")
    p.add_argument("--settle-ms", type=int, default=200, metavar="MS", help="time between those captures (default 200)")
    p.add_argument("--settle-timeout", type=float, default=10, metavar="SECS", help="give up on a screen that keeps changing (default 10)")
    p.add_argument("--no-settle", action="store_true", help="never wait for a still screen (use wait:MS steps): for animations")
    p.add_argument("--first-paint", type=float, default=5, metavar="SECS", help="how long to wait for the command's first drawing (default 5)")
    p.add_argument("--allow-exit", action="store_true", help="capture even when CMD exited non-zero")
    p.add_argument("--ghostty-config", default="~/.config/ghostty/config", metavar="PATH", help="the Ghostty config to render with (default: sulin's)")
    p.add_argument("--system-fonts", action="store_true", help="add this machine's fonts to the pinned set (the config's font, Noto emoji, Noto CJK) as fallbacks")
    p.add_argument("--output", default="1920x1200", metavar="WxH", help=argparse.SUPPRESS)
    p.add_argument("--cwd", metavar="DIR", help="directory CMD runs in (default: here)")
    p.add_argument("--keep", action="store_true", help="keep the run directory (logs, generated configs) and print its path")
    p.add_argument("cmd", nargs=argparse.REMAINDER, metavar="-- CMD [ARG...]")
    a = p.parse_args(argv)
    if a.cmd[:1] == ["--"]:
        a.cmd = a.cmd[1:]
    if not a.cmd:
        p.error("no command: put it after --")
    m = re.fullmatch(r"(\d+)x(\d+)", a.size)
    if not m or not (2 <= int(m.group(1)) <= 500 and 2 <= int(m.group(2)) <= 200):
        p.error("--size wants COLSxROWS, at most 500x200")
    a.cols, a.rows = int(m.group(1)), int(m.group(2))
    a.out = os.path.abspath(a.out)
    for k in ("MARGIN_SHOT_PATH", "MARGIN_SHOT_FONTCONFIG", "MARGIN_SHOT_EGL"):
        if not os.environ.get(k):
            p.error(f"{k} is unset: run tools/shot (the launcher), which enters the flake's dev shell")
    return a


def main(argv: list[str]) -> int:
    if argv[:1] == ["--inner"]:
        return inner(argv[1])
    a = parse(argv)
    shot = Shot(a)

    def on_signal(sig, _):
        raise Fail(f"interrupted by signal {sig}")

    for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(s, on_signal)
    rc = EXIT_FAIL
    try:
        rc = shot.go()
    except Fail as e:
        print(f"shot: FAILED: {e}", file=sys.stderr)
    except subprocess.TimeoutExpired as e:
        print(f"shot: FAILED: timeout: {e.cmd[0]} did not return ({a.timeout:g}s --timeout)", file=sys.stderr)
    finally:
        for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(s, signal.SIG_IGN)
        if shot.teardown() and rc == 0:
            rc = EXIT_FAIL
    return rc


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
