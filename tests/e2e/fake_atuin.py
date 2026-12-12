"""A stand-in for the atuin CLI, so end-to-end checks never touch the user's real
history or KV store. steve finds it through STEVE_ATUIN.

    FAKE_ATUIN_DIR=<dir>   kv.json (the KV store) and log.jsonl (every call: argv,
                           cwd, stdin, whether ATUIN_SESSION was set)

FAKE_ATUIN_DELAY=<s> makes `kv list` slow; FAKE_ATUIN_FAIL=1 makes every call fail.

Supports: kv set/get/list/delete, history start/end, search (history.json seeds a
history for --style ndjson searches with the filters steve passes), stats, and mcp
(atuin_output from output.json).
"""
import json
import os
import sys
import time

D = os.environ["FAKE_ATUIN_DIR"]
os.makedirs(D, exist_ok=True)
KV = os.path.join(D, "kv.json")
args = sys.argv[1:]


def opt(name, default=None):
    if name in args:
        return args[args.index(name) + 1]
    return default


def load():
    try:
        return json.load(open(KV))
    except (OSError, ValueError):
        return {}


def save(kv):
    tmp = KV + ".tmp"
    json.dump(kv, open(tmp, "w"))
    os.replace(tmp, KV)


stdin = ""
if args[:2] == ["kv", "set"] and len([a for a in args[2:] if not a.startswith("-")]) == 2:
    stdin = sys.stdin.read()

with open(os.path.join(D, "log.jsonl"), "a") as f:
    f.write(json.dumps({"argv": args, "cwd": os.getcwd(), "stdin": stdin,
                        "session": bool(os.environ.get("ATUIN_SESSION")), "t": time.time()}) + "\n")

if os.environ.get("FAKE_ATUIN_FAIL"):
    sys.exit(1)
if args[:2] == ["kv", "list"] and os.environ.get("FAKE_ATUIN_DELAY"):
    time.sleep(float(os.environ["FAKE_ATUIN_DELAY"]))

if args[:1] == ["kv"]:
    ns = opt("-n", "default")
    kv = load()
    sub = args[1]
    if sub == "set":
        key = opt("-k")
        rest = [a for a in args[2:] if a not in ("-n", ns, "-k", key)]
        kv[f"{ns}.{key}"] = rest[0] if rest else stdin
        save(kv)
    elif sub == "get":
        key = args[-1]
        v = kv.get(f"{ns}.{key}")
        if v is not None:
            print(v)
    elif sub == "list":
        for k in sorted(kv):
            if k.startswith(ns + "."):
                print(k[len(ns) + 1:])
    elif sub == "delete":
        for key in [a for a in args[2:] if a not in ("-n", ns)]:
            kv.pop(f"{ns}.{key}", None)
        save(kv)
elif args[:2] == ["history", "start"]:
    print("01fa4e" + "%026x" % int(time.time() * 1e6))
elif args[:2] == ["history", "end"]:
    pass
elif args[:1] == ["search"]:
    hist_path = os.path.join(D, "history.json")
    if os.path.exists(hist_path):
        # Seeded history: [{"id","timestamp","exit","command","author","agent"}], any order.
        hist = json.load(open(hist_path))
        words = args[args.index("--") + 1:] if "--" in args else []
        # fulltext: every word, in any order (a word with a capital matches case)
        q = " ".join(words)
        def has_words(c):
            return all((w in c) if any(ch.isupper() for ch in w) else (w.lower() in c.lower()) for w in q.split())
        rows = [h for h in hist if has_words(h["command"])]
        authors = [args[i + 1] for i, a in enumerate(args) if a == "--author"]
        if authors:
            def ok(h):
                return any((a == "$all-user" and not h.get("agent")) or (a == "$all-agent" and h.get("agent"))
                           or a == h.get("author") for a in authors)
            rows = [h for h in rows if ok(h)]
        if opt("--exit") is not None:
            rows = [h for h in rows if str(h["exit"]) == opt("--exit")]
        if opt("--exclude-exit") is not None:
            rows = [h for h in rows if str(h["exit"]) != opt("--exclude-exit")]
        if opt("--after"):
            rows = [h for h in rows if h["timestamp"] > opt("--after")]
        if opt("--before"):
            rows = [h for h in rows if h["timestamp"] < opt("--before")]
        rows.sort(key=lambda h: h["timestamp"], reverse=True)  # newest first
        if "--include-duplicates" not in args:
            seen, kept = set(), []
            for h in rows:
                if h["command"] not in seen:
                    seen.add(h["command"])
                    kept.append(h)
            rows = kept
        if "--reverse" in args:
            rows = rows[::-1]
        off = int(opt("--offset", "0"))
        rows = rows[off:off + int(opt("--limit", "100000"))]
        if not rows:
            sys.exit(1)  # real atuin: no matches prints nothing and exits 1
        if "--cmd-only" in args:
            sys.stdout.write("".join(h["command"] + "\0" for h in rows))
        elif opt("--format") == "{exit}":
            end = "\0" if "--print0" in args else "\n"
            sys.stdout.write("".join(str(h["exit"]) + end for h in rows))
        else:
            for h in rows:
                print(json.dumps({"id": h["id"], "timestamp": h["timestamp"], "duration_ns": 1500000000,
                                  "exit": h["exit"], "command": h["command"], "cwd": "/Users/me",
                                  "session": "s", "hostname": "fake-host:me", "author": h.get("author", "me"),
                                  "intent": None, "deleted_at": None, "shell": "zsh",
                                  "author_kind": "agent" if h.get("agent") else "human"}))
    else:
        q = args[-1]
        entries = [
            ("01a1", "2026-11-02T09:14:00Z", 0, "/Users/me/videos", f"ffmpeg -i in.mov -vcodec h264 out.mp4  # {q}"),
            ("01a2", "2026-11-03T10:00:00Z", 0, "/Users/me", "export GITHUB_TOKEN=ghp_secretsecretsecretsecret"),
        ]
        for (i, ts, ex, cwd, cmd) in entries:
            print(json.dumps({"id": i, "timestamp": ts, "duration_ns": 3000000000, "exit": ex, "command": cmd,
                              "cwd": cwd, "author": "me", "author_kind": "human"}))
elif args[:1] == ["stats"]:
    hist_path = os.path.join(D, "history.json")
    n = len(json.load(open(hist_path))) if os.path.exists(hist_path) else 180
    print(f"[▮▮▮▮▮▮▮▮▮▮] 120 eza\n[▮▮▮▮▮     ]  60 rg\nTotal commands:   {n}\nUnique commands:  {n}")
elif args[:1] == ["mcp"]:
    # Answers atuin_output from output.json ({history id: text}); exits on EOF.
    outs_path = os.path.join(D, "output.json")
    outs = json.load(open(outs_path)) if os.path.exists(outs_path) else {}
    for line in sys.stdin:
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if "id" not in m:
            continue
        if m.get("method") == "initialize":
            r = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "atuin", "version": "0"}}
        elif m.get("method") == "tools/call" and m["params"]["name"] == "atuin_output":
            hid = m["params"]["arguments"].get("history_id")
            if hid in outs:
                r = {"content": [{"type": "text", "text": "Selected output:\n" + outs[hid]}], "isError": False}
            else:
                r = {"content": [{"type": "text", "text": "no output captured"}], "isError": True}
        else:
            r = {}
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}) + "\n")
        sys.stdout.flush()
