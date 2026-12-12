"""The live area after a finished box, in a real terminal (kitty), with the fake claude.

A long read-only command's box collapses to its first rows, a gap row and its last rows.
The next live area (an approval box, or the spinner and input box) must start below
that box's footer, with one blank row between. It used to be drawn 5 or 6 rows too high,
over the end of the box, when another program had written ESC[6n to the terminal and
never read the answer: steve took that cursor report for its own.

    STEVE_E2E_BIN=<steve binary> STEVE_E2E_TMP=<scratch dir> venv/bin/python -I kitty_overlap.py [names…]

It starts its own kitty (--config NONE, minimized, remote control on a socket in
STEVE_E2E_TMP) and closes it again; it never talks to another kitty window. HOME and
XDG_* point into STEVE_E2E_TMP. Without kitty it prints SKIP and exits 0.
KEEP=1 keeps each case's screen dumps and STEVE_DEBUG_LOG under STEVE_E2E_TMP/kitty-*/.
"""
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

KITTY = shutil.which("kitty") or "/Applications/kitty.app/Contents/MacOS/kitty"
if not os.access(KITTY, os.X_OK):
    print("SKIP kitty_overlap: kitty is not installed (needs a real terminal)")
    sys.exit(0)

import regress as R  # noqa: E402

S = R.S
ROWS, COLS = 40, 100
GAP = re.compile(r"┄ (\d+) more lines \(the agent saw all of them\) ┄")
FOOT = re.compile(r"╰─ [✓⚠] exit 0 · (a part failed · )?41 lines")
PROBE = "\x1b[6n"
LONG = "Here is a fairly long answer that comes after the box. " * 3

# name: (rows of `seq` before steve, stray probe, first command, what comes next, winch)
CASES = {
    "box_fill0_probe": (0, True, "cat", "approval", False),
    "box_fill18_probe_text": (18, True, "cat", "text", False),
    "box_fill22_probe": (22, True, "cat", "approval", False),
    "box_fill200_probe": (200, True, "cat", "approval", False),
    "box_fill18_probe_winch": (18, True, "cat", "approval", True),
    "box_fill18": (18, False, "cat", "approval", False),
    "stream_fill18_probe": (18, True, "read", "approval", False),
    "card_fill0": (0, False, "cat", "card", False),
    "card_fill30_probe": (30, True, "cat", "card", False),
}
CARD_CMD = "brew uninstall --cask thebrowsercompany-dia"
CARD_WHY = ("Removes the Dia browser app installed by Homebrew; the earlier `brew uninstall dia` "
            "failed because Dia is a cask, not a formula.")


class Kitty:
    def __init__(self, d, launcher):
        self.sock = os.path.join(S.TMP, f"kitty-{os.getpid()}.sock")
        if os.path.exists(self.sock):
            os.remove(self.sock)
        self.p = subprocess.Popen([KITTY, "--config", "NONE",
            "-o", "allow_remote_control=socket-only", "-o", "remember_window_size=no",
            "-o", f"initial_window_width={COLS}c", "-o", f"initial_window_height={ROWS}c",
            "-o", "confirm_os_window_close=0", "-o", "macos_quit_when_last_window_closed=yes",
            "-o", "scrollback_lines=5000",
            "--listen-on", f"unix:{self.sock}", "--start-as=minimized", launcher],
            stdout=open(os.path.join(d, "kitty.log"), "w"), stderr=subprocess.STDOUT)
        end = time.time() + 15
        while not os.path.exists(self.sock) and time.time() < end:
            time.sleep(0.1)
        time.sleep(0.5)
        r = self.k("ls")
        if r.returncode:
            raise AssertionError("kitty @ ls failed: " + r.stderr)

    def k(self, *a, inp=None):
        return subprocess.run([KITTY, "@", "--to", f"unix:{self.sock}", *a],
                              capture_output=True, text=True, input=inp, timeout=10)

    def lines(self):
        t = self.k("get-text", "--extent", "screen").stdout
        t = re.sub(r"\x1b\[[0-9;?]*[ -/]*[@-~]", "", t)
        return (t.split("\n") + [""] * ROWS)[:ROWS]

    def wait(self, pat, t=15):
        end = time.time() + t
        while time.time() < end:
            ls = self.lines()
            if re.search(pat, "\n".join(ls)):
                return ls
            time.sleep(0.15)
        raise AssertionError(f"timeout waiting for {pat!r}\n" + show(self.lines()))

    def send(self, s):
        self.k("send-text", "--stdin", inp=s)

    def steve_pids(self):
        w = json.loads(self.k("ls").stdout)[0]["tabs"][0]["windows"][0]
        return [p["pid"] for p in w["foreground_processes"]
                if p["cmdline"] and os.path.basename(p["cmdline"][0]) == "steve"]

    def close(self):
        self.k("close-window")
        time.sleep(0.3)
        self.p.terminate()
        try:
            self.p.wait(3)
        except subprocess.TimeoutExpired:
            self.p.kill()


def show(ls):
    return "\n".join(f"{i:3d}|{l}" for i, l in enumerate(ls))


def launcher(d, env, work):
    """A login-free zsh with the plugin, like S.shell(), and everything in `d`."""
    zdot = os.path.join(d, "zdot")
    xdg = os.path.join(d, "xdg")
    for p in (zdot, os.path.join(xdg, "steve"), os.path.join(d, "home")):
        os.makedirs(p, exist_ok=True)
    with open(os.path.join(zdot, ".zshrc"), "w") as f:
        f.write(f"PS1='%% '\nunsetopt beep\nHISTFILE={S.q(d + '/zhist')}\n"
                f"source {S.q(S.REPO + '/steve.plugin.zsh')}\ncd {S.q(work)}\n")
    with open(os.path.join(xdg, "steve", "config.toml"), "w") as f:
        f.write('agent = "claude"\n\n[agents.claude]\nmodel = "claude-haiku-5-5"\neffort = "low"\n')
    full = {
        "HOME": os.path.join(d, "home"), "ZDOTDIR": zdot, "STEVE_BIN": S.BIN,
        "STEVE_STATE_DIR": os.path.join(d, "state"), "STEVE_MODEL": "haiku",
        "TERM": "xterm-kitty", "XDG_CONFIG_HOME": xdg,
        "XDG_STATE_HOME": os.path.join(d, "xstate"), "XDG_DATA_HOME": os.path.join(d, "xdata"),
        "XDG_CACHE_HOME": os.path.join(d, "xcache"), "LANG": "en_US.UTF-8",
        # Short: steve's socket path must fit in sun_path.
        "TMPDIR": S.TMP,
        "STEVE_DEBUG_LOG": os.path.join(d, "debug.log"),
    }
    full.update(env)
    p = os.path.join(d, "launch.sh")
    with open(p, "w") as f:
        f.write("#!/bin/sh\nexec env -i " + " ".join(
            shlex.quote(f"{k}={v}") for k, v in full.items()) + " /bin/zsh -i\n")
    os.chmod(p, 0o755)
    return p


def check(ls, nxt, boxed):
    """The finished box is whole and the next live area starts below its footer."""
    foot = [i for i, l in enumerate(ls) if FOOT.search(l)]
    assert len(foot) == 1, f"footer {FOOT.pattern!r} on rows {foot}, want one"
    f = foot[0]
    gaps = [i for i, l in enumerate(ls) if GAP.search(l)]
    if boxed:
        # A redrawn box ends collapsed: first rows, a gap row, the last 3 rows.
        assert len(gaps) == 1 and gaps[0] < f, f"gap row on rows {gaps}, footer on {f}"
    else:
        # A streamed box shows every row.
        assert not gaps, f"gap row on rows {gaps} in a streamed box"
    # Above the footer only the box's own rows.
    for i in range(gaps[0] if gaps else f - 6, f):
        # (A streamed box has no right border.)
        assert ls[i].lstrip().startswith("│") and (ls[i].rstrip().endswith("│") or not boxed), \
            f"row {i} is not a box row: {ls[i]!r}"
    assert ls[f].rstrip().endswith("╯"), f"footer row cut: {ls[f]!r}"
    assert ls[f + 1].strip() == "", f"no blank row under the footer: {ls[f + 1]!r}"
    if nxt == "approval":
        top = [i for i, l in enumerate(ls) if "╭─ $ touch OVERLAPMARK" in l]
        assert top == [f + 2], f"approval box on rows {top}, footer on {f}"
    elif nxt == "card":
        # The suggestion card under the box, whole: every row between its top and
        # bottom is a clean card row (nothing of the box or note under it shows).
        top = [i for i, l in enumerate(ls) if "╭─ suggested command" in l]
        assert top == [f + 2], f"card on rows {top}, footer on {f}"
        end = next(i for i in range(top[0], len(ls)) if ls[i].lstrip().startswith("╰"))
        body = ls[top[0] + 1:end]
        for l in body:
            assert l.startswith("  │") and l.rstrip().endswith("│"), f"card row {l!r}"
        text = " ".join(l.strip(" │") for l in body)
        assert CARD_CMD in text and "deletes files" in text, text
        for junk in ("$ ", "◆", "╰─▶", "exit 0"):
            assert junk not in text, f"{junk!r} shows through the card: {text!r}"
        assert ls[end + 1].strip() == "" and "Tab puts it on your prompt" in ls[end + 2], \
            f"reply box not under the card: {ls[end + 1]!r} / {ls[end + 2]!r}"
    else:
        spin = [i for i, l in enumerate(ls) if "thinking" in l]
        assert spin and spin[0] > f + 1, f"spinner on rows {spin}, footer on {f}"
        assert not any("more lines" in ls[i] for i in spin), "spinner drawn over the gap row"
        boxtop = [i for i, l in enumerate(ls) if "╭─ " in l and "steve" in l]
        assert boxtop and boxtop[-1] > f, f"input box on rows {boxtop}, footer on {f}"
    if not boxed:
        return  # the streamed box is taller than the screen: its note scrolled off
    # The note above the box, hooked into it.
    hook = [i for i, l in enumerate(ls) if "╰─▶ ╭─ $" in l]
    assert hook, "note hook row missing"
    h = hook[0]
    assert ls[h - 1].strip() == "│" and "◆" in ls[h - 2], \
        f"note rows above the hook: {ls[h - 2]!r} / {ls[h - 1]!r}"


def ran(log, t=20):
    """Wait until the fake claude has the first command's result."""
    end = time.time() + t
    while time.time() < end:
        if any(e.get("event") == "tool" for e in R.events(log)):
            return
        time.sleep(0.15)
    raise AssertionError("the first command did not finish")


def case(name, fill, probe, first, nxt, winch):
    d = os.path.join(S.TMP, "kitty-" + name)
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    help_txt = os.path.join(d, "help.txt")
    with open(help_txt, "w") as f:
        f.write("\n".join(["PourOver is a declarative macOS environment manager.", "",
                           "Usage:", "  pourover [flags]", "", "Available Commands:"]
                          + [f"  cmd{i:02d}      Description number {i}" for i in range(35)]) + "\n")
    cmd = f"cat {S.q(help_txt)}"
    if first == "read":
        cmd = f"read -t 0.1 x; {cmd}"
    a1 = {"command": cmd, "why": "Checking what pour can do for updating packages"}
    a2 = {"command": "touch OVERLAPMARK; echo hi",
          "why": "Checking upgrade options and whether firefox is in your config"}
    turn = [{"tty": PROBE}] if probe else []
    if nxt == "card":
        # A tool of the agent's own: a · line goes to scrollback while it thinks.
        turn += [{"own": "Bash", "args": {"command": "brew info --cask dia 2>/dev/null"}}, {"sleep": 0.4}]
    turn += [{"tool": "run", "args": a1}, {"sleep": 1.0}]
    if nxt == "card":
        turn += [{"tool": "suggest_command", "args": {"command": CARD_CMD, "explanation": CARD_WHY}}]
    elif nxt == "approval":
        turn += [{"tool": "run", "args": a2}, {"text": "ok."}]
    else:
        turn += [{"sleep": 4.0}, {"text": LONG}]
    env, log, work = R.fake("kitty-" + name, [turn])
    kt = Kitty(d, launcher(d, env, work))
    try:
        kt.wait(r"(?m)^%")
        if fill:
            kt.send(f"seq {fill}\r")
            time.sleep(0.6)
        kt.send("?")
        kt.wait(r"steve · ")
        kt.send("update my packages\r")
        if first == "read":
            # Not read-only: it asks first.
            kt.wait(r"run it\?")
            time.sleep(0.6)
            kt.send("y")
        ran(log)
        if winch:
            time.sleep(0.3)
            for pid in kt.steve_pids():
                os.kill(pid, 28)
        kt.wait({"approval": r"touch OVERLAPMARK[^\n]*\n(.*\n)*.*run it\?",
                 "card": r"Esc dismisses"}.get(nxt, r"thinking"))
        time.sleep(0.8)
        ls = kt.lines()
        with open(os.path.join(d, "screen.txt"), "w") as f:
            f.write(show(ls) + "\n")
        try:
            check(ls, nxt, first != "read")
        except AssertionError as e:
            raise AssertionError(f"{e}\n{show(ls)}") from None
        if nxt == "card":
            # The request is still on screen (or scrolled off whole), never drawn over.
            req = [i for i, l in enumerate(ls) if "update my packages" in l]
            assert not req or ls[req[0]].startswith("› update my packages"), show(ls)
            kt.send("\x1b")
            kt.wait(r"dismissed", 10)
        elif nxt == "approval":
            time.sleep(0.4)
            kt.send("\r")
            kt.wait(r"ok\.", 15)
        else:
            kt.wait(r"long answer", 15)
        kt.send("\x1b")
        time.sleep(0.4)
        if probe:
            assert any(e.get("event") == "tty" for e in R.events(log)), "the probe was not sent"
    finally:
        kt.close()
    if not os.environ.get("KEEP"):
        shutil.rmtree(d, ignore_errors=True)


def main():
    names = sys.argv[1:] or list(CASES)
    bad = 0
    for n in names:
        try:
            case(n, *CASES[n])
            print(f"PASS {n}")
        except AssertionError as e:
            bad += 1
            print(f"FAIL {n}: {e}")
    print(f"{len(names) - bad}/{len(names)} passed")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
