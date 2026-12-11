"""A stand-in for the atuin CLI, so end-to-end checks never touch the user's real
history or KV store. steve finds it through STEVE_ATUIN.

    FAKE_ATUIN_DIR=<dir>   kv.json (the KV store) and log.jsonl (every call: argv,
                           cwd, stdin, whether ATUIN_SESSION was set)

FAKE_ATUIN_DELAY=<s> makes `kv list` slow; FAKE_ATUIN_FAIL=1 makes every call fail.

Supports: kv set/get/list/delete, history start/end, search, stats, mcp (exits).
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
    q = args[-1]
    entries = [
        ("2026-11-02 09:14:00", "0", "3s", "/Users/me/videos", f"ffmpeg -i in.mov -vcodec h264 out.mp4  # {q}"),
        ("2026-11-03 10:00:00", "0", "10ms", "/Users/me", "export GITHUB_TOKEN=ghp_secretsecretsecretsecret"),
    ]
    sys.stdout.write("".join("\t".join(e) + "\n\0" for e in entries))
elif args[:1] == ["stats"]:
    print("[▮▮▮▮▮▮▮▮▮▮] 120 eza\n[▮▮▮▮▮     ]  60 rg\nTotal commands:   180")
elif args[:1] == ["mcp"]:
    sys.exit(0)
