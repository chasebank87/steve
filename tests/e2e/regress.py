"""Regression checks for review findings, with a scripted fake claude (fake_claude.py)
so timing-sensitive cases are exact.

    STEVE_E2E_BIN=<steve binary> STEVE_E2E_TMP=<scratch dir> venv/bin/python -I regress.py [names…]
"""
import json
import os
import subprocess
import sys
import time
import traceback

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from term import Term  # noqa: E402
import scenarios as S  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
TMP = S.TMP
BIN = S.BIN


def fake(name, turns):
    """A fake claude on PATH that plays `turns`; returns (env, log path, work dir)."""
    d = os.path.join(TMP, "fake-" + name)
    os.makedirs(os.path.join(d, "bin"), exist_ok=True)
    work = os.path.join(d, "work")
    os.makedirs(work, exist_ok=True)
    sp = os.path.join(d, "script.json")
    with open(sp, "w") as f:
        json.dump(turns, f)
    log = os.path.join(d, "log.jsonl")
    if os.path.exists(log):
        os.remove(log)
    exe = os.path.join(d, "bin", "claude")
    with open(exe, "w") as f:
        f.write(f"#!/bin/sh\nexec /usr/bin/python3 -I {S.q(os.path.join(HERE, 'fake_claude.py'))} \"$@\"\n")
    os.chmod(exe, 0o755)
    env = {
        "PATH": os.path.join(d, "bin") + ":/usr/bin:/bin:/usr/sbin:/sbin",
        "FAKE_CLAUDE_SCRIPT": sp,
        "FAKE_CLAUDE_LOG": log,
        "STEVE_AGENT": "claude",
    }
    return env, log, work


def events(log):
    if not os.path.exists(log):
        return []
    return [json.loads(l) for l in open(log) if l.strip()]


def shell(env, rows=30, cols=100):
    return S.shell(cols=cols, rows=rows, extra_env=env)


def r1_typeahead():
    """Typing ahead while the agent works must not answer the approval box."""
    work = os.path.join(TMP, "fake-marks")
    os.makedirs(work, exist_ok=True)
    for m in ("MARK1", "MARK2"):
        if os.path.exists(f"{work}/{m}"):
            os.remove(f"{work}/{m}")
    env, log, _ = fake("typeahead", [
        [{"sleep": 1.0}, {"tool": "run", "args": {"command": f"touch {S.q(work)}/MARK1", "why": "mark"}}, {"text": "done."}],
        [{"tool": "run", "args": {"command": f"touch {S.q(work)}/MARK2", "why": "mark"}}],
    ])
    t = shell(env)
    S.open_box(t)
    S.ask(t, "go")
    t.send("and add a note, also make it bigger", delay=0.06)
    t.pump(1.2)
    t.dump("approval box after typing ahead")
    lines = "\n".join(t.lines())
    assert "run it?" in lines, "the approval box is still waiting"
    assert "yes to all" not in t.text().split("run it?")[0], "no yes-to-all from typed keys"
    assert not os.path.exists(f"{work}/MARK1"), "typed keys did not approve"
    assert "edit the command" not in lines, "typed 'e' did not open the editor"
    t.send("n")
    t.wait_for(r"why not", 5)
    t.key("enter", after=0.3)
    t.wait_for(r"empty Enter or Esc leaves", 10)
    t.dump("after refusing: the typed text waits in the reply box")
    assert "add a note" in "\n".join(t.lines())
    assert not os.path.exists(f"{work}/MARK1")
    t.key("esc", after=0.5)
    t.close()


def r2_tall_approval():
    """A command taller than the screen: its end and the keys stay visible."""
    cmd = "\n".join([f"echo step {i}" for i in range(1, 40)] + ["touch ./TALLPWN"])
    env, log, work = fake("tall", [[{"tool": "run", "args": {"command": cmd, "why": "many steps"}}, {"text": "ok."}]])
    t = shell(env, rows=24)
    S.open_box(t)
    S.ask(t, "go")
    t.wait_for(r"run it\?", 10)
    t.pump(0.4)
    t.dump("tall approval")
    lines = "\n".join(t.lines())
    assert "TALLPWN" in lines, "the command's last line is on screen"
    assert "asks because" in lines, "the reason is on screen"
    assert "step 1\n" in t.text() or "echo step 1 " in t.text() or "│ echo step 1" in t.text(), "the whole command is in scrollback"
    t.send("n")
    t.wait_for(r"why not", 5)
    t.key("enter", after=0.3)
    S.turn_done(t, 10)
    t.key("esc", after=0.5)
    t.close()


def r3_ctrl_c_only_command():
    """One Ctrl-C stops the command, never the agent's turn (repeat: it was a race)."""
    bad = 0
    for i in range(5):
        env, log, work = fake(f"ctrlc{i}", [[{"tool": "run", "args": {"command": "sleep 30", "why": "wait"}}, {"text": "after the command."}]])
        t = shell(env, rows=30)
        S.open_box(t)
        S.ask(t, "go")
        t.wait_for(r"run it\?", 10)
        t.pump(0.4)
        t.send("y")
        t.wait_for(r"\$ sleep 30", 5)
        t.pump(0.8)
        t.key("ctrl-c", after=0.1)
        S.turn_done(t, 10)
        ev = events(log)
        interrupted = any(e.get("event") == "interrupt" for e in ev)
        shown = "after the command." in t.text()
        print(f"run {i}: interrupt sent={interrupted} follow-up shown={shown}")
        if interrupted or not shown:
            bad += 1
            t.dump("bad run")
        t.key("esc", after=0.4)
        t.close()
    assert bad == 0, f"{bad}/5 runs interrupted the agent"


def r4_text_then_tool():
    """Text streamed right before a tool call is shown whole, before the card."""
    msg = "First a message with **bold** and `code` that is long enough to wrap over the line, then the tool comes right after it, ending here."
    env, log, work = fake("order", [[{"text": msg}, {"tool": "run", "args": {"command": "touch ./ORD", "why": "x"}}, {"text": "ok."}]])
    t = shell(env)
    S.open_box(t)
    S.ask(t, "go")
    t.wait_for(r"run it\?", 10)
    t.pump(0.4)
    t.dump("message then approval")
    assert "ending here." in "\n".join(t.lines()), "the whole message shows"
    t.send("n")
    t.wait_for(r"why not", 5)
    t.key("enter", after=0.3)
    S.turn_done(t, 10)
    t.key("esc", after=0.4)
    t.close()


def r5_bad_resume():
    """↑ to a conversation claude no longer has: a notice, then a new conversation."""
    env, log, work = fake("resume", [[{"text": "fresh answer."}]])
    state = os.path.join(TMP, "resume-state")
    os.makedirs(state, exist_ok=True)
    with open(os.path.join(state, "session.json"), "w") as f:
        json.dump({"agent": "claude", "model": "haiku", "session": "missing", "cwd": work}, f)
    full_env = dict(os.environ, TERM="xterm-256color", STEVE_STATE_DIR=os.path.join(TMP, "state"), **env)
    t = Term([BIN, "--state", state], env=full_env, cols=100, rows=30)
    t.wait_for(r"steve · ", 5)
    t.key("up", after=0.3)
    t.wait_for(r"continuing the last conversation", 5)
    t.send("hello", delay=0.01)
    t.key("enter", after=0.2)
    t.wait_for(r"fresh answer", 10, where="all")
    t.dump("after a failed resume")
    assert "could not continue that conversation" in t.text()
    saved = json.load(open(os.path.join(state, "session.json")))
    assert saved["session"] != "missing", "the bad id is not kept"
    t.key("esc", after=0.4)
    t.close()


def r6_suggest_rm_mid_task():
    """Enter on a mid-conversation suggestion that deletes goes through the approval box."""
    keep = os.path.join(TMP, "fake-keep")
    env, log, work = fake("suggest", [
        [{"text": "hi."}],
        [{"tool": "suggest_command", "args": {"command": f"rm -rf {keep}", "explanation": "cleans up"}}, {"text": "ok."}],
    ])
    os.makedirs(keep, exist_ok=True)
    t = shell(env)
    S.open_box(t)
    S.ask(t, "hello")
    S.turn_done(t, 10)
    S.ask(t, "clean up")
    t.wait_for(r"suggested command", 10)
    t.pump(0.4)
    t.dump("mid-task suggestion")
    assert "deletes files" in "\n".join(t.lines())
    t.key("enter", after=0.6)
    t.dump("after Enter")
    assert "run it?" in "\n".join(t.lines()), "Enter asks first"
    assert os.path.isdir(keep)
    t.send("n")
    t.wait_for(r"why not", 5)
    t.key("enter", after=0.3)
    S.turn_done(t, 10)
    assert os.path.isdir(keep)
    t.key("esc", after=0.4)
    t.close()


def r7_multi_select_empty():
    env, log, work = fake("multi", [[{"tool": "ask_user", "args": {"question": "Which caches should I trash?", "multi_select": True, "options": [{"label": "Xcode DerivedData", "description": "41 GB"}, {"label": "npm cache", "description": "3 GB"}]}}, {"text": "ok."}]])
    t = shell(env)
    S.open_box(t)
    S.ask(t, "go")
    t.wait_for(r"─ question ─", 10)
    t.pump(0.4)
    t.key("enter", after=0.3)
    t.dump("Enter with nothing selected")
    assert "Enter again answers none" in "\n".join(t.lines())
    t.key("enter", after=0.3)
    S.turn_done(t, 10)
    res = [e for e in events(log) if e.get("event") == "tool"]
    print("result:", res[-1]["result"])
    assert "none" in res[-1]["result"].lower() and "Xcode" not in res[-1]["result"]
    t.key("esc", after=0.4)
    t.close()


def r8_narrow():
    env, log, work = fake("narrow", [[{"tool": "run", "args": {"command": "touch zz; echo hi", "why": "x"}}, {"text": "ok."}]])
    t = shell(env, cols=24, rows=30)
    S.open_box(t)
    t.dump("input box at 24 columns")
    assert any(l.rstrip().endswith("╮") for l in t.lines()), "the box's right edge shows"
    S.ask(t, "go")
    t.wait_for(r"run it\?", 10)
    t.pump(0.4)
    t.dump("approval at 24 columns")
    assert any(l.rstrip().endswith("╮") for l in t.lines()), "approval box fits"
    t.send("n")
    t.wait_for(r"why not", 5)
    t.key("enter", after=0.3)
    t.wait_for(r"Reply", 10)
    t.key("esc", after=0.4)
    t.close()


def r9_pipe():
    env, log, work = fake("pipe", [[{"text": "line one\n\nline two"}]])
    full_env = dict(os.environ, STEVE_STATE_DIR=os.path.join(TMP, "state"), **env)
    r = subprocess.run(f"{S.q(BIN)} 'do it' </dev/null | head -1; echo \"status=${{pipestatus[1]}}\"",
                       shell=True, executable="/bin/zsh", capture_output=True, text=True, env=full_env, timeout=30)
    print(r.stdout, r.stderr[-300:])
    assert "panicked" not in r.stderr
    assert "status=101" not in r.stdout


def r10_blank_rows():
    env, log, work = fake("blank", [[{"text": "First message."}, {"tool": "run", "args": {"command": "touch zz", "why": "x"}}, {"text": "ok."}]])
    t = shell(env)
    S.open_box(t)
    S.ask(t, "go")
    t.wait_for(r"run it\?", 10)
    t.pump(0.4)
    L = t.lines()
    i = next(k for k, l in enumerate(L) if "First message." in l)
    j = next(k for k, l in enumerate(L) if "╭─ $ touch zz" in l)
    t.dump("one blank row")
    assert j - i == 2, f"exactly one blank row between message and box (got {j - i - 1})"
    t.send("n")
    t.wait_for(r"why not", 5)
    t.key("enter", after=0.3)
    S.turn_done(t, 10)
    t.key("esc", after=0.4)
    t.close()


def _cursor_pids():
    r = subprocess.run(["pgrep", "-f", "cursor-agent|index.js work|steve mcp"], capture_output=True, text=True)
    return {int(x) for x in r.stdout.split()}


def r11_cursor_orphans():
    """cursor-agent and its forked worker stop with steve, also when steve is killed."""
    import signal
    before = _cursor_pids()
    env = {"STEVE_AGENT": "cursor"}
    t = S.shell(extra_env=env)
    S.open_box(t)
    t.pump(8)  # cursor-agent acp starts while the box is open
    during = _cursor_pids() - before
    print("started:", sorted(during))
    assert during, "cursor-agent was started"
    t.key("esc", after=0.5)
    t.pump(3)
    left = _cursor_pids() - before
    print("left after Esc:", sorted(left))
    t.close()
    assert not left, f"processes left after Esc: {left}"
    # steve killed with SIGKILL: the watchdog stops the group.
    state = os.path.join(TMP, "orphan-state")
    os.makedirs(state, exist_ok=True)
    full_env = dict(os.environ, TERM="xterm-256color", STEVE_STATE_DIR=os.path.join(TMP, "state"), **env)
    t = Term([BIN, "--state", state], env=full_env, cols=100, rows=30)
    t.wait_for(r"steve · ", 5)
    t.pump(8)
    during = _cursor_pids() - before
    assert during, "cursor-agent was started"
    os.kill(t.pid, signal.SIGKILL)
    time.sleep(4)  # pump() returns at once: the pty closed with steve
    left = _cursor_pids() - before
    print("left after kill -9:", sorted(left))
    t.close()
    assert not left, f"processes left after kill -9: {left}"


def r12_pi_long_call(agent="pi"):
    """A tool call longer than pi's 60 s MCP default still returns its output."""
    t = S.shell(rows=40, agent=agent)
    S.open_box(t)
    S.ask(t, "use your run tool to run exactly this command, unchanged: sleep 70; echo finished-xyz")
    t.wait_for(r"run it\?", 90)
    t.pump(0.4)
    t.send("y")
    t.wait_for(r"exit 0", 100)
    S.turn_done(t, 60)
    t.dump("after a 70 s command")
    after = t.text().split("exit 0", 1)[-1].lower()
    assert "timed out" not in after and "timeout" not in after, "the agent got the result"
    t.key("esc", after=0.4)
    t.close()


def r13_cursor_long_call():
    r12_pi_long_call("cursor")


def r14_note_line():
    """The run's why shows once, as a note right above its box: auto-run, approved, empty."""
    env, log, work = fake("note", [[
        {"text": "Looking."},
        {"tool": "run", "args": {"command": "ls", "why": "Listing the files here"}},
        {"tool": "run", "args": {"command": "touch NOTEMARK", "why": "Creating the marker file"}},
        {"tool": "run", "args": {"command": "ls -a", "why": "  "}},
        {"text": "ok."},
    ]])
    if os.path.exists(os.path.join(TMP, "NOTEMARK")):
        os.remove(os.path.join(TMP, "NOTEMARK"))
    t = shell(env, rows=40)
    S.open_box(t)
    S.ask(t, "go")
    t.wait_for(r"run it\?", 10)
    t.pump(0.4)
    t.dump("approval box: the why is inside it")
    assert "Creating the marker file" in "\n".join(t.lines())
    t.send("y")
    S.turn_done(t, 15)
    t.pump(0.3)
    t.dump("after approving")
    L = [l.rstrip() for l in t.text().split("\n")]

    def above(box):
        j = next(k for k, l in enumerate(L) if box in l)
        return j, L[j - 1]

    j1, n1 = above("╭─ $ ls ")
    assert n1.strip() == "◆ Listing the files here", f"note above the auto-run box: {n1!r}"
    j2, n2 = above("╭─ $ touch NOTEMARK")
    assert n2.strip() == "◆ Creating the marker file", f"note above the approved box: {n2!r}"
    assert L[j2 - 2] == "", "one blank row before a note"
    j3, n3 = above("╭─ $ ls -a")
    assert "◆" not in n3, f"no note for an empty why: {n3!r}"
    text = "\n".join(L)
    assert text.count("Listing the files here") == 1, "auto-run note shows once"
    assert text.count("Creating the marker file") == 1, "approved note shows once (approval box erased)"
    assert os.path.exists(os.path.join(TMP, "NOTEMARK")), "the approved command ran"
    t.key("esc", after=0.4)
    t.close()


SCENARIOS = {f.__name__: f for f in [r1_typeahead, r2_tall_approval, r3_ctrl_c_only_command, r4_text_then_tool,
                                      r5_bad_resume, r6_suggest_rm_mid_task, r7_multi_select_empty, r8_narrow,
                                      r9_pipe, r10_blank_rows, r11_cursor_orphans, r12_pi_long_call,
                                      r13_cursor_long_call, r14_note_line]}

if __name__ == "__main__":
    names = sys.argv[1:] or list(SCENARIOS)
    failed = []
    for n in names:
        print(f"===== {n}")
        try:
            SCENARIOS[n]()
            print(f"PASS {n}")
        except Exception:
            traceback.print_exc()
            print(f"FAIL {n}")
            failed.append(n)
    print("failed:", failed or "none")
    sys.exit(1 if failed else 0)
