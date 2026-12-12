"""End-to-end checks of steve in a real pty with an interactive zsh that loads the plugin.

    STEVE_E2E_BIN=<steve binary> STEVE_E2E_TMP=<scratch dir> venv/bin/python -I scenarios.py [names…]

Uses STEVE_MODEL=haiku unless set. Prints rendered screens; exits non-zero on failure.
"""
import json
import os
import sys
import time
import traceback

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from term import Term  # noqa: E402

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BIN = os.environ["STEVE_E2E_BIN"]
TMP = os.environ["STEVE_E2E_TMP"]
PROMPT = r"(?m)^%( |$)"


def q(s):
    return "'" + s.replace("'", "'\\''") + "'"


def fake_atuin(name="default", kv=None):
    """A fake atuin (fake_atuin.py) in its own folder; returns (STEVE_ATUIN path, dir).
    `kv` seeds the store; by default the user's name is known, so no name card shows."""
    d = os.path.join(TMP, "atuin-" + name)
    os.makedirs(d, exist_ok=True)
    for f in ("kv.json", "log.jsonl"):
        if os.path.exists(os.path.join(d, f)):
            os.remove(os.path.join(d, f))
    with open(os.path.join(d, "kv.json"), "w") as f:
        json.dump({"steve.name": "Sam"} if kv is None else kv, f)
    exe = os.path.join(d, "atuin")
    with open(exe, "w") as f:
        f.write(f"#!/bin/sh\nFAKE_ATUIN_DIR={q(d)} exec /usr/bin/python3 -I {q(os.path.join(REPO, 'tests/e2e/fake_atuin.py'))} \"$@\"\n")
    os.chmod(exe, 0o755)
    return exe, d


def atuin_log(d):
    p = os.path.join(d, "log.jsonl")
    return [json.loads(l) for l in open(p)] if os.path.exists(p) else []


def shell(cols=100, rows=30, extra_env=None, agent=None):
    zdot = os.path.join(TMP, "zdot")
    os.makedirs(zdot, exist_ok=True)
    with open(os.path.join(zdot, ".zshrc"), "w") as f:
        f.write(f"""PS1='%% '
unsetopt beep
HISTFILE={q(TMP + "/zhist")}
source {q(REPO + "/steve.plugin.zsh")}
cd {q(TMP)}
""")
    env = {
        "ZDOTDIR": zdot,
        "STEVE_BIN": BIN,
        "STEVE_STATE_DIR": os.path.join(TMP, "state"),
        "STEVE_MODEL": os.environ.get("STEVE_MODEL", "haiku"),
        "TERM": "xterm-256color",
    }
    if "XDG_CONFIG_HOME" not in (extra_env or {}):
        # Never the user's config; one exists, so the first-launch setup card stays away.
        xdg = os.path.join(TMP, "xdg-default")
        os.makedirs(os.path.join(xdg, "steve"), exist_ok=True)
        with open(os.path.join(xdg, "steve", "config.toml"), "w") as f:
            f.write('agent = "claude"\n\n[agents.claude]\nmodel = "claude-haiku-5-5"\neffort = "low"\n')
        env["XDG_CONFIG_HOME"] = xdg
    # Never the user's keychain: setup's slow-check fallback asks `security`.
    env["STEVE_SECURITY"] = "off"
    if "STEVE_ATUIN" not in (extra_env or {}):
        # Never the user's real Atuin: commands steve runs would land in their history.
        env["STEVE_ATUIN"] = fake_atuin()[0]
    if agent:
        env["STEVE_AGENT"] = agent
        if "STEVE_MODEL" not in os.environ:
            env.pop("STEVE_MODEL")
    env.update(extra_env or {})
    t = Term(["/bin/zsh", "-i"], env=env, cols=cols, rows=rows)
    t.wait_for(PROMPT, 10)
    t.pump(0.3)
    return t


def open_box(t):
    t0 = time.time()
    t.send("?", delay=0)
    t.wait_for(r"steve · ", 5)
    return time.time() - t0


def ask(t, text):
    t.send(text, delay=0.005)
    t.key("enter", after=0)
    return time.time()


def s1_trigger():
    t = shell()
    dt = open_box(t)
    print(f"box opened in {dt*1000:.0f} ms")
    t.dump("box open")
    t.key("esc", after=0.5)
    t.dump("after Esc")
    assert "steve ·" not in "\n".join(t.lines()), "box should be gone"
    t.send("ls a?b")
    t.pump(0.3)
    t.dump("typed ls a?b")
    assert any(l.startswith("% ls a?b") for l in t.lines()), "? inside text must self-insert"
    t.key("ctrl-c")
    t.close()


def s2_suggest_tab():
    t = shell()
    open_box(t)
    t0 = ask(t, "clear my mac dns cache")
    t.wait_for(r"suggested command", 30)
    dt = time.time() - t0
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    print(f"time to suggestion: {dt:.2f} s")
    t.dump("suggestion card")
    t.key("tab", after=0.6)
    t.dump("after Tab")
    screen = "\n".join(t.lines())
    assert "% sudo" in screen or "% " in screen and "dscacheutil" in screen, "command should be on the prompt"
    assert "Password" not in screen, "must not run"
    t.key("ctrl-c")
    t.close()
    return dt


def s3_suggest_enter():
    t = shell()
    open_box(t)
    ask(t, "how do I list the files here sorted by size")
    t.wait_for(r"suggested command", 30)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.dump("card")
    t.key("enter", after=0.2)
    t.wait_for(r"✓ exit 0", 20)
    t.wait_for(r"Reply, or press Enter", 30)
    t.dump("after run + comment")
    t.key("esc", after=0.6)
    t.dump("back at prompt")
    t.dump_history(20)
    t.close()


def turn_done(t, timeout=90):
    """Wait until the agent's turn ended and the reply box is up."""
    return t.wait_for(r"Reply, or press Enter", timeout)


def s4_multi_turn():
    t = shell(rows=40)
    open_box(t)
    ask(t, "what are the 3 biggest folders in /usr/share")
    t.wait_for(r"\$ du", 60)
    t.dump("first command box")
    turn_done(t)
    t.dump("first turn done")
    ask(t, "and how big is /usr/share in total?")
    turn_done(t)
    t.dump("second turn done")
    t.key("esc", after=0.6)
    t.dump("left")
    whole = t.text()
    assert "● " in whole and "✓ exit 0" in whole, "message and box stay on screen"
    t.close()


def s5_approval():
    t = shell(rows=40)
    open_box(t)
    target = os.path.join(TMP, "steve-a.txt")
    ask(t, f"use your run tool to create an empty file at {target} with touch")
    t.wait_for(r"run it\?", 60)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.dump("approval box")
    t.send("n", delay=0.3)
    t.wait_for(r"why not", 5)
    t.send("call it steve-b.txt instead, same folder", delay=0.003)
    t.key("enter", after=0.2)
    t.wait_for(r"run it\?", 60)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.dump("second approval (after refusal with reason)")
    assert "steve-b" in "\n".join(t.lines()), "the model was told the reason"
    t.send("e", delay=0.3)
    t.wait_for(r"edit the command", 5)
    t.key("ctrl-u" if False else "backspace", after=0)
    os.write(t.fd, b"\x15")  # Ctrl-U clears the line
    t.pump(0.1)
    edited = os.path.join(TMP, "steve-edited.txt")
    t.send(f"touch '{edited}'", delay=0.003)
    t.key("enter", after=0.2)
    t.wait_for(r"✓ exit 0", 20)
    turn_done(t)
    t.dump("after edited run")
    assert os.path.exists(edited), "the edited command ran"
    assert not os.path.exists(target), "the refused command did not run"
    t.key("esc", after=0.5)
    t.close()


def s6_ctrl_c():
    t = shell(rows=40)
    open_box(t)
    ask(t, "use your run tool to run exactly this command now: sleep 30")
    t.wait_for(r"run it\?", 60)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.send("y", delay=0.2)
    t.wait_for(r"\$ sleep 30", 10)
    t.pump(1.5)
    t.dump("sleep running")
    t0 = time.time()
    t.key("ctrl-c", after=0.1)
    t.wait_for(r"stopped by SIGINT|✗", 5)
    print(f"stopped {time.time() - t0:.2f}s after Ctrl-C")
    turn_done(t)
    t.dump("after Ctrl-C: steve still running")
    t.key("esc", after=0.5)
    t.close()


def s7_resume():
    t = shell()
    open_box(t)
    ask(t, "remember the word PELICAN. just say ok")
    turn_done(t)
    t.key("esc", after=0.5)
    t.pump(0.5)
    open_box(t)
    t.dump("second box (hint shows ↑)")
    t.key("up", after=0.3)
    t.wait_for(r"continuing the last conversation", 5)
    ask(t, "which word did I ask you to remember?")
    turn_done(t)
    t.dump("resumed")
    assert "PELICAN" in t.text().upper().split("WHICH WORD", 1)[-1], "context survived"
    t.key("esc", after=0.5)
    t.close()


def s8_read_prompt():
    t = shell(rows=40)
    open_box(t)
    ask(t, "use your run tool to run exactly this command, do not change it: read 'x?your name? ' && echo hello $x")
    t.wait_for(r"run it\?", 60)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.send("y", delay=0.2)
    t.wait_for(r"your name\?", 10)
    t.dump("prompt from the command")
    t.send("bob", delay=0.05)
    t.key("enter", after=0.2)
    t.wait_for(r"hello bob", 10)
    t.wait_for(r"exit 0", 10)
    turn_done(t)
    t.dump("after read")
    t.key("esc", after=0.5)
    t.close()


def s9_resize():
    t = shell(cols=100, rows=40)
    open_box(t)
    ask(t, "use your run tool to run exactly this command: for i in 1 2 3 4 5 6; do echo line $i; sleep 1; done")
    t.wait_for(r"run it\?", 60)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.send("y", delay=0.2)
    t.wait_for(r"line 2", 10)
    t.dump("before resize")
    t.resize(70, 40)
    t.wait_for(r"line 4", 10)
    t.dump("after resize to 70 columns")
    t.wait_for(r"exit 0", 10)
    turn_done(t)
    t.dump("done")
    t.key("esc", after=0.5)
    t.close()


def s10_non_tty():
    import subprocess
    env = dict(os.environ, STEVE_MODEL=os.environ.get("STEVE_MODEL", "haiku"), STEVE_STATE_DIR=os.path.join(TMP, "state"))
    t0 = time.time()
    r = subprocess.run([BIN, "how many files are in /usr/share/firmware? count them"], capture_output=True, text=True, env=env, timeout=120, stdin=subprocess.DEVNULL, cwd=TMP)
    print(f"exit {r.returncode} in {time.time() - t0:.1f}s; stdout:")
    print(r.stdout)
    assert "\x1b" not in r.stdout, "no escape codes without a terminal"
    assert r.returncode == 0


def s11_ask_user():
    t = shell(rows=40)
    open_box(t)
    ask(t, "use ask_user to ask me which of /usr/share's 3 biggest folders to describe; let me pick several. Find them first.")
    t.wait_for(r"─ question ─", 90)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.dump("question card")
    t.key("space", after=0.2)
    t.key("down", after=0.2)
    t.key("space", after=0.2)
    t.dump("two picked")
    t.key("enter", after=0.3)
    t.wait_for(r"\? .*→", 5, where="all")
    turn_done(t, 120)
    t.dump("after multi-select answer")
    ask(t, "ask me again with ask_user which single one matters most")
    t.wait_for(r"─ question ─", 90)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.key("up", after=0.2)  # wraps to "Type something else…"
    t.key("enter", after=0.3)
    t.wait_for(r"your answer", 5)
    t.send("none of them, thanks", delay=0.003)
    t.key("enter", after=0.3)
    t.wait_for(r"none of them, thanks", 5, where="all")
    turn_done(t, 120)
    ask(t, "ask me one more time with ask_user whether to continue")
    t.wait_for(r"─ question ─", 90)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.key("esc", after=0.3)
    t.wait_for(r"skipped", 5, where="all")
    turn_done(t, 120)
    t.dump("after skip")
    t.dump_history(30)
    t.key("esc", after=0.5)
    t.close()


def s12_timing():
    """Time to open the box and time to suggestion, three runs, with the model in STEVE_MODEL."""
    opens, sugg = [], []
    for i in range(3):
        t = shell()
        opens.append(open_box(t))
        t0 = ask(t, "clear my mac dns cache")
        t.wait_for(r"suggested command", 60)
        sugg.append(time.time() - t0)
        t.pump(0.4)  # a card ignores keys for a moment after it appears
        t.key("esc", after=0.5)
        t.close()
    print("open box (s):", ", ".join(f"{x:.3f}" for x in opens))
    print("Enter → suggestion card (s):", ", ".join(f"{x:.2f}" for x in sugg))


def backend(agent, rows=40):
    """Scenarios 2, 4 and an approval through another agent, switched in the box."""
    t = shell(rows=rows)
    open_box(t)
    ask(t, f"/agent {agent}")
    t.wait_for(rf"steve · {agent}", 10)
    t0 = ask(t, "clear my mac dns cache")
    t.wait_for(r"suggested command", 120)
    print(f"{agent}: time to suggestion {time.time() - t0:.2f}s")
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.dump(f"{agent}: suggestion")
    t.key("tab", after=0.6)
    assert "dscacheutil" in "\n".join(t.lines()) or "mDNSResponder" in "\n".join(t.lines()), "on the prompt"
    t.dump(f"{agent}: after Tab")
    t.key("ctrl-c", after=0.3)
    open_box(t)
    ask(t, f"/agent {agent}")
    t.wait_for(rf"steve · {agent}", 10)
    t0 = ask(t, "what are the 3 biggest folders in /usr/share")
    t.wait_for(r"✓ exit 0", 120)
    turn_done(t, 120)
    print(f"{agent}: multi-turn first answer {time.time() - t0:.1f}s")
    target = os.path.join(TMP, f"steve-{agent}.txt")
    ask(t, f"now use your run tool to create an empty file at {target} with touch")
    t.wait_for(r"run it\?", 120)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.dump(f"{agent}: approval")
    t.send("n", delay=0.3)
    t.wait_for(r"why not", 5)
    t.send("not today", delay=0.005)
    t.key("enter", after=0.2)
    turn_done(t, 120)
    t.dump(f"{agent}: after refusal")
    assert not os.path.exists(target), "refused command must not run"
    t.key("esc", after=0.5)
    t.dump_history(60, f"{agent}: scrollback")
    t.close()


def s13_codex():
    backend("codex")


def s14_cursor():
    backend("cursor")


def s15_agy():
    backend("agy")


def s16_pi():
    backend("pi")


def s17_opencode():
    backend("opencode")


def s18_muse():
    backend("muse")


def s19_freeze():
    """A command that changes the terminal's settings mid-run (like a password prompt):
    the box stops redrawing and output continues below it."""
    t = shell(rows=40)
    open_box(t)
    ask(t, "use your run tool to run exactly this command: echo before; stty -icanon; sleep 1; echo after; stty icanon")
    t.wait_for(r"run it\?", 60)
    t.pump(0.4)  # a card ignores keys for a moment after it appears
    t.send("y", delay=0.2)
    t.wait_for(r"exit 0", 15)
    t.dump("after a settings change mid-run")
    turn_done(t)
    t.key("esc", after=0.5)
    t.close()


def s20_real_zshrc():
    """The user's own ~/.zshrc (starship, atuin pty-proxy, fzf-tab), with Atuin's data
    isolated in the scratch folder. Checks ? opens steve and that the last command's
    output reaches the agent through Atuin."""
    zdot = os.path.join(TMP, "zdot-real")
    os.makedirs(zdot, exist_ok=True)
    data = os.path.join(TMP, "xdgdata")
    cfg = os.environ.get("STEVE_E2E_ATUIN_CFG", os.path.join(TMP, "atuincfg"))
    with open(os.path.join(zdot, ".zshrc"), "w") as f:
        f.write(f"export XDG_DATA_HOME={q(data)} ATUIN_CONFIG_DIR={q(cfg)}\nsource ~/.zshrc\n")
    env = {"ZDOTDIR": zdot, "STEVE_STATE_DIR": os.path.join(TMP, "state-real"), "STEVE_MODEL": os.environ.get("STEVE_MODEL", "haiku"), "TERM": "xterm-256color"}
    t = Term(["/bin/zsh", "-i"], env=env, cols=100, rows=40)
    t.pump(4)
    t.dump("real zshrc prompt")
    t.send("echo hello-out-42", delay=0.01)
    t.key("enter", after=1.5)
    t.send("?", delay=0)
    t.wait_for(r"steve · ", 8)
    t.dump("steve open under the real prompt")
    ask(t, "what exactly did my last command print? answer in one line")
    turn_done(t, 60)
    t.dump("answer")
    assert "hello-out-42" in t.text().split("what exactly", 1)[-1]
    t.key("esc", after=1.0)
    t.dump("back at the real prompt")
    t.close()


SCENARIOS = {k: v for k, v in globals().items() if k.startswith("s") and k[1:2].isdigit()}

if __name__ == "__main__":
    names = sys.argv[1:] or list(SCENARIOS)
    failed = []
    for n in names:
        fn = SCENARIOS[n] if n in SCENARIOS else next(v for k, v in SCENARIOS.items() if k.startswith(n + "_"))
        print(f"\n===== {fn.__name__}")
        try:
            fn()
            print(f"PASS {fn.__name__}")
        except Exception:
            traceback.print_exc()
            print(f"FAIL {fn.__name__}")
            failed.append(fn.__name__)
    print("\nfailed:", failed or "none")
    sys.exit(1 if failed else 0)
