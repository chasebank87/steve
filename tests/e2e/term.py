"""A pty driver for end-to-end checks: runs a program in a pseudo-terminal and renders
its output with pyte, with scrollback, cursor-position replies and CSI S/T scrolling.

Run with the Python of a venv that has pyte, in isolated mode:  python -I scenarios.py
"""
import fcntl
import os
import pty
import re
import select
import signal
import struct
import termios
import time

import pyte
from pyte import screens


class Screen(pyte.HistoryScreen):
    master = None

    def write_process_input(self, data):  # answers DSR (cursor position) queries
        if self.master is not None:
            os.write(self.master, data.encode())

    def index(self):
        top, bottom = self.margins or screens.Margins(0, self.lines - 1)
        if self.cursor.y == bottom and top == 0:  # only a top-anchored region feeds scrollback
            self.history.top.append(self.buffer[top])
        pyte.Screen.index(self)

    def scroll_up(self, n=1, *a, **k):  # CSI n S
        y, x = self.cursor.y, self.cursor.x
        top, bottom = self.margins or screens.Margins(0, self.lines - 1)
        self.cursor.y = bottom
        for _ in range(n or 1):
            self.index()
        self.cursor.y, self.cursor.x = y, x

    def scroll_down(self, n=1, *a, **k):  # CSI n T
        y, x = self.cursor.y, self.cursor.x
        top, bottom = self.margins or screens.Margins(0, self.lines - 1)
        self.cursor.y = top
        for _ in range(n or 1):
            pyte.Screen.reverse_index(self)
        self.cursor.y, self.cursor.x = y, x


class Stream(pyte.ByteStream):
    csi = dict(pyte.ByteStream.csi, S="scroll_up", T="scroll_down")
    events = pyte.ByteStream.events | {"scroll_up", "scroll_down"}


def row_text(row, width):
    return "".join(row[x].data if x in row else " " for x in range(width)).rstrip()


KEYS = {
    "enter": "\r", "esc": "\x1b", "tab": "\t", "up": "\x1b[A", "down": "\x1b[B",
    "right": "\x1b[C", "left": "\x1b[D", "ctrl-c": "\x03", "ctrl-d": "\x04", "space": " ",
    "backspace": "\x7f", "ctrl-t": "\x14",
}


class Term:
    def __init__(self, argv, env=None, cols=100, rows=30):
        self.cols, self.rows = cols, rows
        self.scr = Screen(cols, rows, history=5000)
        self.stream = Stream(self.scr)
        self.raw = bytearray()
        pid, fd = pty.fork()
        if pid == 0:
            fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
            e = dict(os.environ)
            e.update(env or {})
            os.execvpe(argv[0], argv, e)
        self.pid, self.fd = pid, fd
        self.scr.master = fd
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        self.t0 = time.time()

    def pump(self, t=0.05):
        end = time.time() + t
        while True:
            r, _, _ = select.select([self.fd], [], [], max(0, end - time.time()))
            if not r:
                if time.time() >= end:
                    return True
                continue
            try:
                d = os.read(self.fd, 65536)
            except OSError:
                return False
            if not d:
                return False
            self.raw.extend(d)
            self.stream.feed(d)

    def send(self, s, delay=0.02):
        for ch in s:
            os.write(self.fd, ch.encode())
            self.pump(delay)

    def key(self, name, after=0.15):
        os.write(self.fd, KEYS[name].encode())
        self.pump(after)

    def lines(self):
        return [row_text(self.scr.buffer[y], self.cols) for y in range(self.rows)]

    def history(self):
        return [row_text(r, self.cols) for r in self.scr.history.top]

    def text(self):
        return "\n".join(self.history() + self.lines())

    def wait_for(self, pattern, timeout=30.0, where="screen"):
        """Pump until the regex shows up; returns seconds waited, raises on timeout."""
        start = time.time()
        rx = re.compile(pattern)
        while time.time() - start < timeout:
            hay = "\n".join(self.lines()) if where == "screen" else self.text()
            if rx.search(hay):
                return time.time() - start
            self.pump(0.05)
        self.dump(f"TIMEOUT waiting for {pattern!r}")
        raise TimeoutError(pattern)

    def dump(self, label=""):
        print(f"----- {label}  cursor=({self.scr.cursor.x},{self.scr.cursor.y}) scrollback={len(self.scr.history.top)}")
        ls = self.lines()
        while ls and not ls[-1]:
            ls.pop()
        for i, l in enumerate(ls):
            print(f"{i:2}|{l}")

    def dump_history(self, n=40, label="scrollback"):
        h = self.history()
        print(f"----- {label} (last {min(n, len(h))} of {len(h)})")
        for l in h[-n:]:
            print(f"  H|{l}")

    def resize(self, cols, rows):
        cy, cx = self.scr.cursor.y, self.scr.cursor.x
        self.scr.resize(rows, cols)
        self.scr.cursor.y, self.scr.cursor.x = min(cy, rows - 1), min(cx, cols - 1)
        self.cols, self.rows = cols, rows
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        # TIOCSWINSZ on the master signals the foreground group, as a real terminal does.
        self.pump(0.3)

    def close(self):
        try:
            os.kill(self.pid, signal.SIGHUP)
        except ProcessLookupError:
            pass
        for _ in range(20):
            try:
                if os.waitpid(self.pid, os.WNOHANG)[0]:
                    return
            except ChildProcessError:
                return
            time.sleep(0.05)
        try:
            os.kill(self.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
