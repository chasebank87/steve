"""A stand-in for the claude CLI's stream-json mode, for regression checks that need
exact timing (a tool call right after text, a run call while the user types).

    FAKE_CLAUDE_SCRIPT=<json file>  a list of turns; each turn a list of actions:
        {"text": "..."}                       a streamed text block
        {"tool": "run", "args": {...}}        a call to one of steve's tools (waits)
        {"sleep": 1.0}                        a pause (interrupts still answered)
        {"tty": "\u001b[6n"}                  written to /dev/tty, answer never read
        {"own": "Bash", "args": {...}}        a tool of claude's own (steve shows a · line)
    FAKE_CLAUDE_LOG=<file>              tool results and events, one JSON per line

`--resume missing` behaves like a transcript claude no longer has. `auth status` answers
logged in (FAKE_CLAUDE_LOGGED_OUT=1: logged out; FAKE_CLAUDE_AUTH_SLEEP=<s>: slowly).
"""
import json
import os
import select
import sys

args = sys.argv[1:]
if args[:2] == ["auth", "status"]:
    # steve setup's login check; FAKE_CLAUDE_LOGGED_OUT=1 answers like a logged-out CLI,
    # FAKE_CLAUDE_AUTH_SLEEP=<s> like one on a very busy Mac.
    if os.environ.get("FAKE_CLAUDE_AUTH_SLEEP"):
        import time
        time.sleep(float(os.environ["FAKE_CLAUDE_AUTH_SLEEP"]))
    out_ = os.environ.get("FAKE_CLAUDE_LOGGED_OUT") != "1"
    sys.stdout.write(json.dumps({"loggedIn": out_, "authMethod": "claude.ai" if out_ else "none"}, indent=2) + "\n")
    sys.exit(0 if out_ else 1)
resume = args[args.index("--resume") + 1] if "--resume" in args else None
script = json.load(open(os.environ["FAKE_CLAUDE_SCRIPT"])) if os.environ.get("FAKE_CLAUDE_SCRIPT") else []
log_path = os.environ.get("FAKE_CLAUDE_LOG")
session = resume or "fake-session-1"
buf = b""
n_req = 0


def log(**kw):
    if log_path:
        with open(log_path, "a") as f:
            f.write(json.dumps(kw) + "\n")


def out(m):
    sys.stdout.write(json.dumps(m) + "\n")
    sys.stdout.flush()


def read_line(timeout=None):
    global buf
    while b"\n" not in buf:
        r, _, _ = select.select([0], [], [], timeout)
        if not r:
            return None
        d = os.read(0, 65536)
        if not d:
            sys.exit(0)
        buf += d
    line, buf = buf.split(b"\n", 1)
    return json.loads(line) if line.strip() else {}


class Interrupted(Exception):
    pass


def handle_control(m):
    """Answer a control request; raise Interrupted on an interrupt."""
    req = m.get("request", {})
    if req.get("subtype") == "initialize":
        tl = req.get("sdkMcpServerManifests", {}).get("steve", {}).get("toolsListResult", {})
        allowed = args[args.index("--allowedTools") + 1] if "--allowedTools" in args else ""
        log(event="init", system="\n".join(req.get("systemPrompt") or []),
            tools=[t["name"] for t in tl.get("tools", [])], allowed=allowed)
    out({"type": "control_response", "response": {"subtype": "success", "request_id": m.get("request_id"), "response": {}}})
    if req.get("subtype") == "interrupt":
        log(event="interrupt")
        raise Interrupted()


def wait(seconds):
    import time
    end = time.time() + seconds
    while True:
        left = end - time.time()
        if left <= 0:
            return
        m = read_line(left)
        if m and m.get("type") == "control_request":
            handle_control(m)


def text(t):
    out({"type": "stream_event", "parent_tool_use_id": None, "event": {"type": "content_block_start", "content_block": {"type": "text"}}})
    for i in range(0, len(t), 12):
        out({"type": "stream_event", "parent_tool_use_id": None, "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": t[i:i + 12]}}})
    out({"type": "stream_event", "parent_tool_use_id": None, "event": {"type": "content_block_stop"}})


def tool(name, a):
    global n_req
    n_req += 1
    rid = f"fake-{n_req}"
    out({"type": "control_request", "request_id": rid, "request": {"subtype": "mcp_message", "server_name": "steve", "message": {"jsonrpc": "2.0", "id": n_req, "method": "tools/call", "params": {"name": name, "arguments": a}}}})
    while True:
        m = read_line()
        if m.get("type") == "control_response" and m.get("response", {}).get("request_id") == rid:
            r = m["response"]["response"]["mcp_response"]["result"]
            log(event="tool", name=name, args=a, result=r["content"][0]["text"])
            return
        if m.get("type") == "control_request":
            handle_control(m)


def main():
    turn = 0
    while True:
        m = read_line()
        if m.get("type") == "control_request":
            try:
                handle_control(m)
            except Interrupted:
                pass
            continue
        if m.get("type") != "user":
            continue
        log(event="user", text=m["message"]["content"][-4000:])
        if resume == "missing":
            out({"type": "result", "subtype": "error_during_execution", "session_id": session, "errors": [f"No conversation found with session ID: {resume}"]})
            sys.exit(1)
        out({"type": "system", "subtype": "init", "session_id": session, "tools": []})
        actions = script[turn] if turn < len(script) else [{"text": "ok."}]
        turn += 1
        try:
            for a in actions:
                if "text" in a:
                    text(a["text"])
                elif "tool" in a:
                    tool(a["tool"], a.get("args", {}))
                elif "own" in a:
                    n = f"own-{turn}-{actions.index(a)}"
                    out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": n, "name": a["own"], "input": a.get("args", {})}]}})
                elif "sleep" in a:
                    wait(a["sleep"])
                elif "tty" in a:
                    # Like a CLI (or a tool or hook it runs) that probes its
                    # controlling terminal and never reads the answer.
                    fd = os.open("/dev/tty", os.O_WRONLY | os.O_NOCTTY)
                    os.write(fd, a["tty"].encode())
                    os.close(fd)
                    log(event="tty", sent=a["tty"])
            out({"type": "result", "subtype": "success", "session_id": session})
        except Interrupted:
            out({"type": "result", "subtype": "error_during_execution", "terminal_reason": "aborted_streaming", "session_id": session})


main()
