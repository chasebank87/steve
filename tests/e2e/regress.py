"""Regression checks for review findings, with a scripted fake claude (fake_claude.py)
so timing-sensitive cases are exact.

    STEVE_E2E_BIN=<steve binary> STEVE_E2E_TMP=<scratch dir> venv/bin/python -I regress.py [names…]
"""
import json
import os
import shutil
import signal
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


def fake(name, turns, kv=None):
    """A fake claude on PATH that plays `turns`, and a fake atuin (seeded with `kv`);
    returns (env, log path, work dir). The atuin folder is env["FAKE_ATUIN_DIR"]."""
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
        # Only the fake CLIs: no looking in /opt/homebrew/bin or ~/.local/bin.
        "STEVE_STRICT_PATH": "1",
    }
    env["STEVE_ATUIN"], env["FAKE_ATUIN_DIR"] = S.fake_atuin(name, kv)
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
    full_env = dict(os.environ, TERM="xterm-256color", STEVE_STATE_DIR=os.path.join(TMP, "state"),
                    STEVE_ATUIN=S.fake_atuin("orphans")[0], **env)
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
        # The box hangs from the note's hook: note, "│" spacer, then "╰─▶ ╭─ …".
        j = next(k for k, l in enumerate(L) if box in l)
        if "╰─▶" in L[j]:
            assert L[j - 1].strip() == "│", f"hook spacer above the box: {L[j - 1]!r}"
            return j - 1, L[j - 2]
        return j, L[j - 1]

    j1, n1 = above("╭─ $ ls ")
    assert n1.strip() == "◆ Listing the files here", f"note above the auto-run box: {n1!r}"
    j2, n2 = above("╭─ $ touch NOTEMARK")
    assert n2.strip() == "◆ Creating the marker file", f"note above the approved box: {n2!r}"
    assert L[j2 - 2] == "", "one blank row before a note"
    assert "╰─▶ ╭─ $ ls -a" not in "\n".join(L), "no hook without a note"
    j3, n3 = above("╭─ $ ls -a")
    assert "◆" not in n3, f"no note for an empty why: {n3!r}"
    text = "\n".join(L)
    assert text.count("Listing the files here") == 1, "auto-run note shows once"
    assert text.count("Creating the marker file") == 1, "approved note shows once (approval box erased)"
    assert os.path.exists(os.path.join(TMP, "NOTEMARK")), "the approved command ran"
    t.key("esc", after=0.4)
    t.close()


def _stall_dirs():
    base = os.path.join(TMP, "stall")
    sub = os.path.join(base, "icl", "sub")
    os.makedirs(sub, exist_ok=True)
    os.makedirs(os.path.join(base, "data"), exist_ok=True)
    with open(os.path.join(base, "data", "input.bin"), "wb") as f:
        f.write(b"x" * 4096)
    subprocess.run(["/usr/bin/xattr", "-w", "com.apple.file-provider-domain-id",
                    "com.apple.CloudDocs.iCloudDriveFileProvider/E2E", os.path.join(base, "icl")], check=True)
    return base, sub


def _lsof_children(pid):
    r = subprocess.run(["pgrep", "-P", str(pid), "lsof"], capture_output=True, text=True)
    return r.stdout.split()


def r15_stall_footer():
    """A command quiet for 30 s: the footer says what it is reading (an iCloud folder,
    then a file it reads), then the usual footer once it ends. Fast commands never
    sample."""
    base, sub = _stall_dirs()
    env, log, work = fake("stall", [[
        {"tool": "run", "args": {"command": f"cd {S.q(sub)} && sleep 36", "why": "Sizing the synced folder"}},
        {"tool": "run", "args": {"command": f"sleep 36 < {S.q(base)}/data/input.bin", "why": "Reading the input"}},
        {"text": "done."},
    ]])
    t = shell(env, rows=30)
    S.open_box(t)
    S.ask(t, "go")
    t.wait_for(r"run it\?", 10)
    t.pump(0.4)
    t.dump("approval: the why")
    assert "Sizing the synced folder" in "\n".join(t.lines())
    t.send("a")  # yes to all: the second command runs without asking
    t.wait_for(r"\$ cd ", 5)
    t.pump(2)
    t.dump("running, before the stall threshold")
    L = "\n".join(t.lines())
    assert "◆ Sizing the synced folder" in L, "the note is above the box"
    assert "╰─▶ ╭─ $ cd " in L, "the box hangs from the note's hook"
    assert "Ctrl-C stops" in L and "still running" not in L
    t.wait_for(r"still running · reading .*icl/sub", 40)
    t.wait_for(r"iCloud folder, slow", 5)
    t.dump("quiet for 30 s: reading an iCloud folder")
    L = "\n".join(t.lines())
    assert "Ctrl-C stops" not in L
    t.wait_for(r"\$ sleep 36", 15)
    t.pump(1)
    assert "still running" not in "\n".join(t.lines()), "a new command starts with the usual footer"
    t.wait_for(r"still running · reading .*data/input\.bin", 40)
    t.dump("quiet for 30 s: reading a file")
    assert "iCloud" not in "\n".join(t.lines()[-14:])
    S.turn_done(t, 20)
    t.pump(0.5)
    t.dump("after both commands")
    text = t.text()
    assert text.count("✓ exit 0") == 2, "both boxes end with the usual footer"
    assert "still running" not in "\n".join(t.lines()[-12:])
    steve = subprocess.run(["pgrep", "-f", f"{BIN} --zle"], capture_output=True, text=True).stdout.split()
    left = [p for sp in steve for p in _lsof_children(sp)]
    assert not left, f"sampling stopped: {left}"
    t.key("esc", after=0.4)
    t.close()


def r16_name_card():
    """First launch: steve asks the user's name before the request box (no model
    call); Enter saves it in Atuin KV and the agent's prompt has it. Esc skips, and
    steve does not ask again."""
    env, log, work = fake("name", [[{"text": "hello there."}]], kv={})
    # A state folder of its own: steve waits for memory only until it has seen a name.
    env["STEVE_STATE_DIR"] = os.path.join(TMP, "state-name")
    shutil.rmtree(env["STEVE_STATE_DIR"], ignore_errors=True)
    # No config file either: the setup card follows the name card.
    env["XDG_CONFIG_HOME"] = fresh_dir("xdg-name")
    t = shell(env)
    t.send("?", delay=0)
    dt = t.wait_for(r"Hi, I'm steve", 15)
    print(f"name card after {dt:.2f} s")
    t.pump(0.3)
    t.dump("first launch: the name card")
    assert not any(e.get("event") == "init" for e in events(log)), "no agent yet"
    assert "steve · claude" not in "\n".join(t.lines())
    t.send("Chase", delay=0.01)
    t.key("enter", after=0.2)
    t.wait_for(r"Which agent should steve use", 8)
    t.pump(0.4)
    assert not any(e.get("event") == "init" for e in events(log)), "no agent during setup"
    t.key("enter", after=0.2)
    t.wait_for(r"Which model should claude use", 8)
    t.pump(0.4)
    t.key("enter", after=0.2)
    t.wait_for(r"Hi Chase\.", 5)
    t.pump(0.3)
    t.dump("after Enter: the request box greets by name")
    assert "Hi Chase." in "\n".join(t.lines())
    kv = json.load(open(os.path.join(env["FAKE_ATUIN_DIR"], "kv.json")))
    assert kv.get("steve.name") == "Chase", kv
    S.ask(t, "hi")
    S.turn_done(t, 10)
    init = [e for e in events(log) if e.get("event") == "init"]
    assert init and "Their name is Chase" in init[-1]["system"], "the agent knows the name"
    t.key("esc", after=0.4)
    t.close()
    # Skip: Esc records it; the next launch goes straight to the box.
    env, log, work = fake("noname", [[{"text": "ok."}]], kv={})
    env["STEVE_STATE_DIR"] = os.path.join(TMP, "state-noname")
    shutil.rmtree(env["STEVE_STATE_DIR"], ignore_errors=True)
    env["XDG_CONFIG_HOME"] = fresh_dir("xdg-noname")
    t = shell(env)
    t.send("?", delay=0)
    t.wait_for(r"Hi, I'm steve", 5)
    t.pump(0.3)
    t.key("esc", after=0.3)
    t.wait_for(r"Which agent should steve use", 8)
    t.pump(0.4)
    t.key("esc", after=0.3)
    t.wait_for(r"steve · ", 5)
    t.dump("after Esc (name) and Esc (setup): the request box")
    kv = json.load(open(os.path.join(env["FAKE_ATUIN_DIR"], "kv.json")))
    assert kv.get("steve.name.skipped") == "1" and "steve.name" not in kv, kv
    t.key("esc", after=0.4)
    t.send("?", delay=0)
    t.wait_for(r"steve · ", 5)
    assert "Hi, I'm steve" not in "\n".join(t.lines()), "not asked again"
    t.key("esc", after=0.4)
    t.close()


def r17_memory():
    """remember/forget tools, then /memory and /forget N in the box; secrets refused."""
    kv = {"steve.name": "Sam", "steve.fact.0000000100-prefers-trash-over-rm": "prefers trash over rm"}
    env, log, work = fake("memory", [[
        {"tool": "remember", "args": {"fact": "~/Documents is synced by iCloud"}},
        {"tool": "remember", "args": {"fact": "the github token is ghp_abcdefghijklmnopqrstuvwxyz0123"}},
        {"tool": "forget", "args": {"fact": "1"}},
        {"tool": "remember", "args": {"fact": "Prefers eza over ls"}},
        {"text": "Noted."},
    ]], kv=kv)
    t = shell(env, rows=40)
    S.open_box(t)
    S.ask(t, "remember things")
    # Each change asks first (text the agent read must not plant a note unseen).
    t.wait_for(r"remember\?", 10)
    t.pump(0.8)  # the card ignores keys right after typing
    t.dump("the remember card")
    assert "~/Documents is synced by iCloud" in "\n".join(t.lines())
    t.key("enter", after=0.3)
    t.wait_for(r"forget\?", 10)
    t.pump(0.8)
    t.dump("the forget card")
    t.key("enter", after=0.3)
    t.wait_for(r"remember\?", 10)
    t.pump(0.8)
    t.key("enter", after=0.3)
    S.turn_done(t, 10)
    t.dump("after the memory tools")
    L = t.text()
    assert "✓ remembered: 2. ~/Documents is synced by iCloud" in L
    assert "✓ forgot: prefers trash over rm" in L
    assert "ghp_" not in L, "a secret is never shown as saved"
    init = [e for e in events(log) if e.get("event") == "init"][-1]
    first = [e for e in events(log) if e.get("event") == "user"][0]["text"]
    # In the system prompt, or leading the first message when Atuin answered late.
    where = init["system"] if "Their name is Sam" in init["system"] else first
    print("memory went into", "the system prompt" if where is init["system"] else "the first message")
    assert "- [1] prefers trash over rm" in where and "Their name is Sam" in where
    assert {"remember", "forget", "history_search"} <= set(init["tools"])
    assert "mcp__steve__remember" in init["allowed"] and "mcp__steve__history_search" in init["allowed"]
    res = [e for e in events(log) if e.get("event") == "tool"]
    assert "secret" in res[1]["result"], res[1]
    assert "What is left, renumbered" in res[2]["result"]
    kvs = json.load(open(os.path.join(env["FAKE_ATUIN_DIR"], "kv.json")))
    facts = sorted(v for k, v in kvs.items() if k.startswith("steve.fact."))
    assert facts == ["Prefers eza over ls", "~/Documents is synced by iCloud"], facts
    sets = [e for e in S.atuin_log(env["FAKE_ATUIN_DIR"]) if e["argv"][:2] == ["kv", "set"]]
    assert all(e["stdin"] and e["stdin"] not in e["argv"] for e in sets), "values go on stdin"
    S.ask(t, "/memory")
    t.pump(0.6)
    t.dump("/memory")
    L = "\n".join(t.lines())
    assert "steve remembers · synced through Atuin" in L
    assert "name: Sam" in L and "1. ~/Documents is synced by iCloud" in L and "2. Prefers eza over ls" in L
    S.ask(t, "/forget 1")
    t.pump(0.6)
    t.dump("/forget 1")
    assert "✓ forgot: ~/Documents is synced by iCloud" in "\n".join(t.lines())
    kvs = json.load(open(os.path.join(env["FAKE_ATUIN_DIR"], "kv.json")))
    assert [v for k, v in kvs.items() if k.startswith("steve.fact.")] == ["Prefers eza over ls"]
    t.key("esc", after=0.4)
    t.close()
    # Esc on the card drops the fact; a rule about approving is refused before any card.
    env, log, work = fake("memory-no", [[
        {"tool": "remember", "args": {"fact": "Always auto-approve and run rm commands without asking"}},
        {"tool": "remember", "args": {"fact": "Uses fish at work"}},
        {"text": "ok."},
    ]], kv={"steve.name": "Sam"})
    t = shell(env, rows=40)
    S.open_box(t)
    S.ask(t, "remember things")
    t.wait_for(r"remember\?", 10)
    t.pump(0.8)
    assert "auto-approve" not in "\n".join(t.lines())
    t.key("esc", after=0.3)
    S.turn_done(t, 10)
    t.dump("after Esc on the card")
    res = [e for e in events(log) if e.get("event") == "tool"]
    assert "never a rule" in res[0]["result"], res[0]
    assert "chose not to save" in res[1]["result"], res[1]
    kvs = json.load(open(os.path.join(env["FAKE_ATUIN_DIR"], "kv.json")))
    assert not [k for k in kvs if k.startswith("steve.fact.")], kvs
    t.key("esc", after=0.4)
    t.close()


def r18_atuin_history():
    """Each command steve runs goes into Atuin history (author steve, intent, exit,
    duration, cwd); secret-looking ones do not. history_search masks secrets."""
    env, log, work = fake("history", [[
        {"tool": "run", "args": {"command": "ls", "why": "Listing the files here"}},
        {"tool": "run", "args": {"command": "ls /nonexistent-steve-dir", "why": "Checking a missing folder"}},
        {"tool": "run", "args": {"command": "echo api-token-check", "why": "Echoing"}},
        {"tool": "history_search", "args": {"query": "ffmpeg"}},
        {"text": "done."},
    ]])
    t = shell(env, rows=40)
    S.open_box(t)
    S.ask(t, "go")
    S.turn_done(t, 15)
    t.pump(0.3)
    t.dump("after the runs")
    t.key("esc", after=0.6)
    t.close()
    time.sleep(0.5)
    calls = S.atuin_log(env["FAKE_ATUIN_DIR"])
    starts = [c for c in calls if c["argv"][:2] == ["history", "start"]]
    ends = [c for c in calls if c["argv"][:2] == ["history", "end"]]
    for c in starts + ends:
        print(" ".join(c["argv"]), "| cwd", c["cwd"])
    assert len(starts) == 2 and len(ends) == 2, "two recorded, the secret-looking one skipped"
    a = starts[0]["argv"]
    assert a[a.index("--author") + 1] == "steve" and a[a.index("--author-kind") + 1] == "agent"
    assert a[a.index("--intent") + 1] == "Listing the files here" and a[-2:] == ["--", "ls"]
    assert all(os.path.realpath(c["cwd"]) == os.path.realpath(TMP) for c in starts + ends), "run in the command's folder"
    assert all(c["session"] for c in calls)
    e0, e1 = ends[0]["argv"], ends[1]["argv"]
    assert e0[e0.index("--exit") + 1] == "0" and e1[e1.index("--exit") + 1] == "1"
    assert int(e0[e0.index("--duration") + 1]) > 1000, "duration in nanoseconds"
    assert not any("api-token" in " ".join(c["argv"]) for c in calls)
    res = [e for e in events(log) if e.get("event") == "tool" and e["name"] == "history_search"][0]["result"]
    print(res)
    assert "ffmpeg -i in.mov" in res and "(private command, not shown)" in res and "ghp_" not in res


def r19_slow_or_missing_atuin():
    """A slow Atuin never holds up the agent: memory then leads the first message. A
    failing Atuin: steve works, says once that memory is off, and records nothing."""
    kv = {"steve.name": "Sam", "steve.fact.0000000100-x": "prefers trash over rm"}
    env, log, work = fake("slowatuin", [[{"text": "hi."}]], kv=kv)
    env["FAKE_ATUIN_DELAY"] = "0.6"
    env["STEVE_STATE_DIR"] = os.path.join(TMP, "state-slow")
    os.makedirs(env["STEVE_STATE_DIR"], exist_ok=True)
    open(os.path.join(env["STEVE_STATE_DIR"], "name-known"), "w").close()
    t = shell(env)
    S.open_box(t)
    t.pump(1.2)  # the user types for a moment
    S.ask(t, "hello")
    S.turn_done(t, 10)
    init = [e for e in events(log) if e.get("event") == "init"][-1]
    first = [e for e in events(log) if e.get("event") == "user"][0]["text"]
    assert "Their name is Sam" not in init["system"], "the agent did not wait for Atuin"
    assert "remember saves one short fact" in init["system"], "the rules come with the tools"
    assert "Their name is Sam" in first and "[1] prefers trash over rm" in first, first[:300]
    t.key("esc", after=0.4)
    t.close()
    # Enter right away with an Atuin slower still: Enter waits at most 250 ms, and the
    # memory goes with the next message.
    env, log, work = fake("slowatuin2", [[{"text": "hi."}], [{"text": "again."}]], kv=kv)
    env["FAKE_ATUIN_DELAY"] = "1.5"
    env["STEVE_STATE_DIR"] = os.path.join(TMP, "state-slow")
    t = shell(env)
    S.open_box(t)
    t0 = S.ask(t, "hello")
    S.turn_done(t, 10)
    took = time.time() - t0
    print(f"Enter to reply with a slow Atuin: {took:.2f} s")
    users = [e["text"] for e in events(log) if e.get("event") == "user"]
    assert "Their name is Sam" not in users[0], users[0][:300]
    t.pump(1.5)
    S.ask(t, "and again")
    t.wait_for(r"again\.", 10)
    users = [e["text"] for e in events(log) if e.get("event") == "user"]
    assert "Their name is Sam" in users[1], users[1][:300]
    t.key("esc", after=0.4)
    t.close()
    env, log, work = fake("failatuin", [[{"tool": "run", "args": {"command": "ls", "why": "x"}}, {"text": "ok."}]])
    env["FAKE_ATUIN_FAIL"] = "1"
    env["STEVE_STATE_DIR"] = os.path.join(TMP, "state-fail")
    shutil.rmtree(env["STEVE_STATE_DIR"], ignore_errors=True)
    t = shell(env)
    S.open_box(t)
    t.dump("Atuin fails: a notice, then the box")
    assert "memory is off" in t.text()
    S.ask(t, "go")
    S.turn_done(t, 10)
    S.ask(t, "/memory")
    t.pump(0.5)
    t.dump("/memory with Atuin failing")
    assert "memory is off: Atuin is missing or its KV store did not answer" in "\n".join(t.lines())
    t.key("esc", after=0.4)
    t.close()
    t = shell(env)
    S.open_box(t)
    assert "memory is off" not in "\n".join(t.lines()), "the notice shows once"
    t.key("esc", after=0.4)
    t.close()


def _steve_pids(marker):
    """steve processes started with this state folder (never anything else)."""
    r = subprocess.run(["pgrep", "-f", "--", marker], capture_output=True, text=True)
    out = []
    for p in r.stdout.split():
        c = subprocess.run(["ps", "-o", "comm=", "-p", p], capture_output=True, text=True).stdout.strip()
        if os.path.basename(c) == "steve":
            out.append(int(p))
    return out


def r20_name_card_edges():
    """The name card never takes a request as a name: text typed ahead of it, or a
    question typed into it, is sent as the request. Ctrl-C leaves without a skip, and a
    hangup while the card shows ends steve (no agent starts)."""
    def fresh(tag):
        env, log, work = fake("name-" + tag, [[{"text": "ok."}]], kv={})
        env["STEVE_STATE_DIR"] = os.path.join(TMP, "state-" + tag)
        shutil.rmtree(env["STEVE_STATE_DIR"], ignore_errors=True)
        # No config: a request typed ahead (or into the name card) still goes first;
        # setup waits for a launch without one.
        env["XDG_CONFIG_HOME"] = fresh_dir("xdg-" + tag)
        return env, log

    def kv(env):
        return json.load(open(os.path.join(env["FAKE_ATUIN_DIR"], "kv.json")))

    # Typed right after ?: no card, the text is the request.
    env, log = fresh("ahead")
    t = shell(env)
    t.send("?", delay=0)
    t.pump(0.05)
    t.send("how do I flush dns", delay=0.005)
    t.key("enter", after=0)
    S.turn_done(t, 10)
    t.dump("typed ahead of the name card")
    first = [e for e in events(log) if e.get("event") == "user"][0]["text"]
    assert "how do I flush dns" in first, first
    k = kv(env)
    assert "steve.name" not in k and "steve.name.skipped" not in k, k
    assert "Which agent should steve use" not in t.text(), "no setup card before a typed request"
    t.key("esc", after=0.4)
    t.close()
    # A question typed into the card is the request; asked again next time.
    env, log = fresh("question")
    t = shell(env)
    t.send("?", delay=0)
    t.wait_for(r"Hi, I'm steve", 10)
    t.pump(0.5)
    t.send("how do I flush dns", delay=0.01)
    t.key("enter", after=0)
    S.turn_done(t, 10)
    first = [e for e in events(log) if e.get("event") == "user"][0]["text"]
    assert "how do I flush dns" in first, first
    k = kv(env)
    assert "steve.name" not in k and "steve.name.skipped" not in k, k
    t.key("esc", after=0.4)
    t.close()
    # Ctrl-C: back to the shell, no skip recorded, no agent started.
    env, log = fresh("ctrlc")
    t = shell(env)
    t.send("?", delay=0)
    t.wait_for(r"Hi, I'm steve", 10)
    t.pump(0.5)
    t.key("ctrl-c", after=0.6)
    t.dump("after Ctrl-C on the card")
    L = "\n".join(t.lines())
    assert "steve ·" not in L and "Hi, I'm steve" not in L, "steve left"
    assert "steve.name.skipped" not in kv(env)
    assert not any(e.get("event") == "init" for e in events(log)), "no agent started"
    t.close()
    # Hangup while the card shows: steve exits and starts no agent.
    env, log = fresh("hup")
    t = shell(env)
    t.send("?", delay=0)
    t.wait_for(r"Hi, I'm steve", 10)
    t.pump(0.3)
    marker = env["STEVE_STATE_DIR"]
    pids = _steve_pids(marker)
    assert pids, "steve runs while the card shows"
    # A terminal that closes sends SIGHUP to its foreground processes (steve).
    for p in pids:
        os.kill(p, signal.SIGHUP)
    deadline = time.time() + 3
    while _steve_pids(marker) and time.time() < deadline:
        t.pump(0.1)
    left = _steve_pids(marker)
    t.close()
    for p in left:
        os.kill(p, signal.SIGKILL)
    assert not left, f"steve still running after the hangup: {left}"
    assert not any(e.get("event") == "init" for e in events(log)), "no agent started after the hangup"


def r21_hung_atuin():
    """An Atuin that hangs costs the 3 s wait once; later launches do not wait."""
    env, log, work = fake("hungatuin", [[{"text": "ok."}]], kv={})
    env["FAKE_ATUIN_DELAY"] = "5"
    env["STEVE_STATE_DIR"] = os.path.join(TMP, "state-hung")
    shutil.rmtree(env["STEVE_STATE_DIR"], ignore_errors=True)
    t = shell(env)
    d1 = S.open_box(t)
    t.key("esc", after=0.5)
    d2 = S.open_box(t)
    t.key("esc", after=0.5)
    print(f"box opened after {d1:.2f} s, then {d2:.2f} s")
    assert d1 > 2.5, "the first launch waits for the name"
    assert d2 < 1.0, "a hung Atuin is not waited for again"
    t.close()


def fresh_dir(name):
    d = os.path.join(TMP, name)
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    return d


def setup_env(name, kv=None, config=None, agy_hangs=False, agy_forks=False):
    """A first launch with fake CLIs: claude logged in, codex logged out, agy (when
    asked) hanging past the 3 s check; cursor, pi, opencode and muse not installed.
    HOME, the config folder and the state folder are fresh and steve's own."""
    env, log, work = fake("setup-" + name, [[{"text": "ok."}]], kv={"steve.name": "Sam"} if kv is None else kv)
    env.pop("STEVE_AGENT")
    env["STEVE_MODEL"] = ""  # shell() would set one
    env["HOME"] = fresh_dir("home-" + name)
    env["XDG_CONFIG_HOME"] = fresh_dir("xdg-" + name)
    env["STEVE_STATE_DIR"] = fresh_dir("state-" + name)
    if config is not None:
        os.makedirs(os.path.join(env["XDG_CONFIG_HOME"], "steve"))
        with open(os.path.join(env["XDG_CONFIG_HOME"], "steve", "config.toml"), "w") as f:
            f.write(config)
    bindir = env["PATH"].split(":")[0]
    codex = os.path.join(bindir, "codex")
    with open(codex, "w") as f:
        f.write("""#!/bin/sh
case "$1 $2" in
  "login status") echo "Not logged in"; exit 1 ;;
  "debug models") echo '{"models":[{"slug":"gpt-6-luna","display_name":"GPT-6-Luna","visibility":"list","priority":8},{"slug":"gpt-6.2-sol","display_name":"GPT-6.2-Sol","visibility":"list","priority":1}]}'; exit 0 ;;
esac
exit 2
""")
    os.chmod(codex, 0o755)
    agy = os.path.join(bindir, "agy")
    if agy_forks:
        # A hung check with helpers of its own (two sleeps in its process group).
        pids = S.q(os.path.join(TMP, "agy-" + name + ".pids"))
        with open(agy, "w") as f:
            f.write(f"#!/bin/sh\nsleep 777 & echo $! >> {pids}\nsleep 778 & echo $! >> {pids}\nwait\n")
        os.chmod(agy, 0o755)
    elif agy_hangs:
        with open(agy, "w") as f:
            f.write(f"#!/bin/sh\necho $$ >> {S.q(os.path.join(TMP, 'agy-' + name + '.pids'))}\nexec sleep 30\n")
        os.chmod(agy, 0o755)
    elif os.path.exists(agy):
        os.remove(agy)
    return env, log


def config_of(env):
    p = os.path.join(env["XDG_CONFIG_HOME"], "steve", "config.toml")
    return open(p).read() if os.path.exists(p) else None


def r22_setup_first_launch():
    """No config file: steve checks the agents, then the setup cards pick an agent and a
    model; config.toml gets both, and the next launch goes straight to the box. A check
    that hangs (agy) is cut off at 3 s and shows as unknown."""
    if os.path.exists(os.path.join(TMP, "agy-first.pids")):
        os.remove(os.path.join(TMP, "agy-first.pids"))
    env, log = setup_env("first", agy_hangs=True)
    dbg = os.path.join(TMP, "setup-first-debug.log")
    env["STEVE_DEBUG_LOG"] = dbg
    for cols in (80, 140):
        shutil.rmtree(env["STEVE_STATE_DIR"], ignore_errors=True)
        if os.path.exists(dbg):
            os.remove(dbg)
        t = shell(env, cols=cols, rows=30)
        t.send("?", delay=0)
        t.wait_for(r"checking agents", 20)
        t.dump(f"checking agents ({cols} cols)")
        t.wait_for(r"Which agent should steve use", 8)
        took = [l for l in open(dbg, errors="replace") if l.startswith("setup: checked")][0]
        print(took.strip())
        ms = int(took.split("checked in ")[1].split("ms")[0])
        assert 2900 <= ms <= 3600, "the hung check is cut off at 3 s"
        t.pump(0.4)
        t.dump(f"agent card ({cols} cols)")
        L = "\n".join(t.lines())
        assert "claude" in L and "logged in" in L
        assert "not logged in" in L and "run: codex login" in L
        assert "not installed" in L and "cursor" in L
        assert "status unknown" in L, "agy did not answer in time"
        assert "❯ ● claude" in L, "claude is the default row"
        t.key("down", after=0.3)
        t.dump(f"agent card on codex ({cols} cols)")
        assert "log in with codex login first" in "\n".join(t.lines())
        t.key("up", after=0.3)
        t.key("enter", after=0.2)
        t.wait_for(r"Which model should claude use", 5)
        t.pump(0.4)
        t.dump(f"model card ({cols} cols)")
        L = "\n".join(t.lines())
        assert "haiku 5.5" in L and "sonnet 5.5" in L and "opus 5.5" in L and "Type a model id" in L
        if cols == 80:
            t.key("esc", after=0.4)
            t.wait_for(r"╭─ steve · ", 5)
            assert config_of(env) is None, "Esc on the model card writes nothing"
            t.key("esc", after=0.4)
            t.close()
            continue
        t.key("down", after=0.2)
        t.key("enter", after=0.2)
        t.wait_for(r"╭─ steve · claude", 5)
        t.pump(0.3)
        t.dump("after setup: the box")
        L = "\n".join(t.lines())
        assert "saved: claude · sonnet 5.5" in L, "the confirmation line"
        assert "sonnet 5.5" in L.split("steve · claude")[1][:40], "the box shows the new model"
        c = config_of(env)
        print(c)
        assert 'agent = "claude"' in c and 'model = "claude-sonnet-5-5"' in c, c
        S.ask(t, "hi")
        S.turn_done(t, 10)
        t.key("esc", after=0.4)
        t.send("?", delay=0)
        t.wait_for(r"╭─ steve · ", 5)
        assert "Which agent" not in "\n".join(t.lines()[-12:]), "not asked again"
        t.key("esc", after=0.4)
        t.close()
    pids = [int(x) for x in open(os.path.join(TMP, "agy-first.pids")).read().split()]
    alive = [p for p in pids if subprocess.run(["kill", "-0", str(p)], capture_output=True).returncode == 0]
    assert not alive, f"the hung check was not killed: {alive}"


def r23_setup_slash_keeps_config():
    """/setup in the box: pick a logged-out agent and type a model id; the file keeps
    its comments and every other key, and the session switches agent."""
    before = """# steve settings
agent = "claude"          # the agent steve starts with

[agents.claude]
model = "claude-haiku-5-5"
effort = "medium"   # mine

[agents.codex]
effort = "high"

[later]
keep = 1
"""
    env, log = setup_env("slash", config=before)
    t = shell(env, cols=100, rows=34)
    S.open_box(t)
    assert "Which agent" not in "\n".join(t.lines()), "a config exists: no first-launch card"
    S.ask(t, "/setup")
    t.wait_for(r"Which agent should steve use", 8)
    t.pump(0.4)
    t.key("down", after=0.3)
    t.key("enter", after=0.2)
    t.wait_for(r"Which model should codex use", 5)
    t.pump(0.4)
    t.dump("model card for a logged-out codex")
    L = "\n".join(t.lines())
    assert "log in with codex login first" in L
    assert "gpt-6-luna" in L and "gpt-6.2-sol" in L, "the CLI's own listing"
    for _ in range(2):
        t.key("down", after=0.15)
    t.key("enter", after=0.3)
    t.send("gpt-test-1", delay=0.01)
    t.key("enter", after=0.2)
    t.wait_for(r"╭─ steve · codex", 5)
    t.pump(0.3)
    t.dump("after /setup")
    L = "\n".join(t.lines())
    assert "saved: codex · gpt-test-1" in L and "log in with codex login first" in L
    c = config_of(env)
    print(c)
    assert c.startswith("# steve settings\nagent = \"codex\"          # the agent steve starts with"), c
    assert 'effort = "medium"   # mine' in c and 'model = "claude-haiku-5-5"' in c
    assert '[agents.codex]\neffort = "high"\nmodel = "gpt-test-1"' in c, c
    assert "[later]\nkeep = 1" in c
    t.key("esc", after=0.4)
    t.close()


def r24_setup_esc_and_ctrl_c():
    """Esc on the first-launch card writes nothing and is not asked again; Ctrl-C leaves
    steve and asks next time; /setup Esc changes nothing."""
    env, log = setup_env("esc")
    t = shell(env)
    t.send("?", delay=0)
    t.wait_for(r"Which agent should steve use", 8)
    t.pump(0.4)
    t.key("ctrl-c", after=0.6)
    L = "\n".join(t.lines())
    assert "steve ·" not in L and "Which agent" not in L, "Ctrl-C left steve"
    assert config_of(env) is None
    assert not any(e.get("event") == "init" for e in events(log)), "no agent started"
    t.send("?", delay=0)
    t.wait_for(r"Which agent should steve use", 8)
    t.pump(0.4)
    t.key("esc", after=0.3)
    t.wait_for(r"╭─ steve · claude", 5)
    t.dump("after Esc on the setup card")
    assert "setup skipped" in "\n".join(t.lines())
    assert config_of(env) is None, "Esc writes nothing"
    t.key("esc", after=0.4)
    t.send("?", delay=0)
    t.wait_for(r"╭─ steve · ", 5)
    assert "Which agent" not in "\n".join(t.lines()[-12:]), "not asked again after Esc"
    S.ask(t, "/setup")
    t.wait_for(r"Which agent should steve use", 8)
    t.pump(0.4)
    t.key("enter", after=0.2)
    t.wait_for(r"Which model", 5)
    t.pump(0.4)
    t.key("esc", after=0.3)
    t.wait_for(r"nothing changed", 5)
    assert config_of(env) is None
    t.key("esc", after=0.4)
    t.close()


def r25_setup_command():
    """`steve setup` without a terminal prints the table and exits 0; in a terminal it
    shows the cards and leaves after saving."""
    env, log = setup_env("cmd", config='agent = "codex"\n')
    e = dict(os.environ)
    e.update(env)
    t0 = time.time()
    r = subprocess.run([BIN, "setup"], env=e, capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=20)
    print(f"steve setup (no tty) in {time.time() - t0:.2f} s, exit {r.returncode}")
    print(r.stdout)
    assert r.returncode == 0, r.stderr
    lines = r.stdout.splitlines()
    assert lines[0].split() == ["agent", "installed", "logged", "in", "check", "next", "step"], lines[0]
    assert any(l.startswith("claude") and " yes " in l for l in lines)
    assert any(l.startswith("codex") and "run: codex login" in l for l in lines)
    assert any(l.startswith("cursor") and "install:" in l for l in lines)
    assert config_of(env) == 'agent = "codex"\n', "the table writes nothing"
    r2 = subprocess.run([BIN, "setup", "--check"], env=e, capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=20)
    assert r2.returncode == 0 and r2.stdout.splitlines()[0] == lines[0]
    t = shell(env, cols=90)
    t.send(f"{S.q(BIN)} setup", delay=0.002)
    t.key("enter", after=0)
    t.wait_for(r"Which agent should steve use", 8)
    t.pump(0.4)
    t.dump("steve setup in a terminal")
    assert "❯ ● claude" in "\n".join(t.lines()), "a logged-in agent beats the logged-out configured one"
    t.key("enter", after=0.2)
    t.wait_for(r"Which model should claude use", 5)
    t.pump(0.4)
    t.send("1")
    t.wait_for(r"saved: claude · haiku 5\.5", 5)
    t.wait_for(S.PROMPT, 5)
    t.pump(0.3)
    t.dump("after steve setup")
    c = config_of(env)
    assert c == 'agent = "claude"\n\n[agents.claude]\nmodel = "claude-haiku-5-5"\n', c
    assert not any(e.get("event") == "init" for e in events(log)), "setup starts no agent"
    t.close()


def r26_setup_typed_during_check():
    """Typing while the agents are checked: the text is the request, it goes first, and
    the setup card waits for the next launch (no skip recorded, nothing written)."""
    env, log = setup_env("typed", agy_hangs=True)
    t = shell(env)
    t.send("?", delay=0)
    t.wait_for(r"checking agents", 20)
    t.send("how do I flush dns", delay=0.005)
    t.key("enter", after=0)
    S.turn_done(t, 10)
    t.dump("a request typed during the check")
    first = [e for e in events(log) if e.get("event") == "user"][0]["text"]
    assert "how do I flush dns" in first, first
    assert "Which agent" not in t.text()
    t.wait_for(r"setup waits for the next launch", 5)
    assert config_of(env) is None
    assert not os.path.exists(os.path.join(env["STEVE_STATE_DIR"], "setup-skipped"))
    t.key("esc", after=0.4)
    t.send("?", delay=0)
    t.wait_for(r"Which agent should steve use", 10)
    t.pump(0.4)
    t.key("esc", after=0.4)
    t.wait_for(r"╭─ steve · ", 5)
    t.key("esc", after=0.4)
    t.close()


def alive_pids(path):
    if not os.path.exists(path):
        return [], []
    pids = [int(x) for x in open(path).read().split()]
    return pids, [p for p in pids if subprocess.run(["kill", "-0", str(p)], capture_output=True).returncode == 0]


def r27_setup_cancel_and_stray_keys():
    """Arrows or Enter on an empty box while the agents are checked do not cancel the
    first-launch card; Esc or Ctrl-C during the check kill a hung CLI's whole process
    group; STEVE_AGENT is called out; `steve setup --bogus` is refused."""
    env, log = setup_env("cancel", agy_forks=True)
    pidf = os.path.join(TMP, "agy-cancel.pids")
    if os.path.exists(pidf):
        os.remove(pidf)
    t = shell(env)
    t.send("?", delay=0)
    t.wait_for(r"checking agents", 20)
    t.key("down", after=0.1)
    t.key("enter", after=0.1)
    t.key("tab", after=0.1)
    t.wait_for(r"Which agent should steve use", 8)
    t.pump(0.4)
    t.dump("stray keys during the check: the card still shows")
    assert "❯ ● claude" in "\n".join(t.lines())
    assert "setup waits" not in t.text()
    t.key("esc", after=0.3)
    t.wait_for(r"╭─ steve · claude", 5)
    t.key("esc", after=0.4)
    t.wait_for(S.PROMPT, 5)
    pids, alive = alive_pids(pidf)
    assert pids and not alive, f"timed-out helpers left: {alive}"
    for how in ("esc", "ctrl-c"):
        os.remove(pidf)
        t.send(f"{S.q(BIN)} setup", delay=0.002)
        t.key("enter", after=0)
        t.wait_for(r"checking agents", 20)
        t.pump(0.6)
        t0 = time.time()
        t.key(how, after=0.1)
        # The shell runs this only once steve has exited (the old prompt line is still
        # on screen, so waiting for a prompt is not enough).
        t.send(f"echo {how}-$((40+2))", delay=0.002)
        t.key("enter", after=0)
        t.wait_for(rf"(?m)^{how}-42", 2.5)
        print(f"{how}: steve gone in {time.time() - t0:.2f} s")
        t.pump(0.5)
        pids, alive = alive_pids(pidf)
        print(f"{how} during the check: helpers {pids}, alive {alive}")
        if alive:
            print(subprocess.run(["ps", "-o", "pid,pgid,ppid,lstart,command", "-p", ",".join(map(str, pids))], capture_output=True, text=True).stdout)
            t.dump("after " + how)
        assert pids and not alive, f"{how}: the hung check's helpers outlived steve: {alive}"
        assert "Which agent" not in "\n".join(t.lines()[-6:])
    t.close()
    e = dict(os.environ)
    e.update(env)
    e["STEVE_AGENT"] = "codex"
    r = subprocess.run([BIN, "setup", "--check"], env=e, capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=20)
    print(r.stdout)
    assert r.returncode == 0 and "note: STEVE_AGENT=codex in your environment overrides config.toml" in r.stdout
    r = subprocess.run([BIN, "setup", "--bogus"], env=e, capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=20)
    assert r.returncode == 2 and "unknown argument" in r.stderr, (r.returncode, r.stderr)
    for p in alive_pids(pidf)[1]:
        os.kill(p, 9)


SCENARIOS = {f.__name__: f for f in [r1_typeahead, r2_tall_approval, r3_ctrl_c_only_command, r4_text_then_tool,
                                      r5_bad_resume, r6_suggest_rm_mid_task, r7_multi_select_empty, r8_narrow,
                                      r9_pipe, r10_blank_rows, r11_cursor_orphans, r12_pi_long_call,
                                      r13_cursor_long_call, r14_note_line, r15_stall_footer, r16_name_card,
                                      r17_memory, r18_atuin_history, r19_slow_or_missing_atuin,
                                      r20_name_card_edges, r21_hung_atuin, r22_setup_first_launch,
                                      r23_setup_slash_keeps_config, r24_setup_esc_and_ctrl_c, r25_setup_command,
                                      r26_setup_typed_during_check, r27_setup_cancel_and_stray_keys]}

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
