# steve

Press `?` at an empty zsh prompt and ask for something. steve opens a box under the
prompt and hands your request to a coding-agent CLI you already use (Claude Code by
default). For a "how do I…" request the agent suggests one command: Tab puts it on
your prompt, Enter runs it. For a bigger task the agent works in a loop. It runs
read-only commands at once, asks before anything else, shows each command's output in
a box, and keeps the whole transcript in your terminal's scrollback.

```text
% ?
  ╭─ steve · claude · sonnet ─────────────────────────────────────────╮
  │ clear my mac dns cache                                            │
  ╰─ Enter send · ↑ last conversation · ^T agent · Esc cancel ────────╯

  ╭─ suggested command ───────────────────────────────────────────────╮
  │ sudo dscacheutil -flushcache; sudo killall -HUP mDNSResponder     │
  │ Flushes the DNS cache and restarts mDNSResponder.                 │
  ╰───────────────────────────────────────────────────────────────────╯
  ╭─ Tab puts it on your prompt · Enter runs it ──────────────────────╮
```

## Install

With Homebrew (macOS):

```sh
brew install chasebank87/tap/steve
```

Then load the plugin from `~/.zshrc`, after any plugin that rebinds keys (zsh-vi-mode):

```zsh
source "$(brew --prefix)/share/steve/steve.plugin.zsh"
```

You also need at least one agent CLI that is logged in (see Agents).

### From source

You need Rust (cargo 1.85 or newer).

```sh
git clone https://github.com/chasebank87/steve ~/Development/steve
cd ~/Development/steve
cargo build --release
install -m 755 target/release/steve ~/.local/bin/steve   # any folder on PATH
```

Then add `source ~/Development/steve/steve.plugin.zsh` to `~/.zshrc`.
antidote: add `chasebank87/steve` to your plugins file. zinit: `zinit load chasebank87/steve`.
The plugin looks for the binary in `$STEVE_BIN`, then next to the plugin file, then on
PATH.

## Use

| Where | Key | What it does |
|---|---|---|
| empty prompt | `?` | opens steve; anywhere else `?` types a `?` |
| box | Enter | sends; Alt-Enter or Ctrl-J adds a line |
| first box | ↑ | continues this shell's last conversation |
| box | Esc, Ctrl-C or Ctrl-D (empty) | back to the prompt |
| box | Ctrl-T, `/agent NAME` | switches agent; `/model NAME` switches model |
| suggestion | Tab | puts the command on your prompt to edit or run |
| suggestion | Enter | runs it now, in a box; the agent sees the output. A command that deletes files, or one suggested in the middle of a task, gets the approval box first |
| approval | y or Enter, n, e, a | run, refuse (with a reason), edit, yes to all |
| question | ↑ ↓, 1-9, Space, Enter, Esc | move, pick, toggle (multi-select), confirm, skip |
| running command | Ctrl-C | stops the command; a second Ctrl-C kills it |
| agent working | Esc or Ctrl-C | stops the agent's turn |

A card (suggestion, approval, question) ignores keys for a moment after it appears, and
for as long as you keep typing. If you were typing a reply while the agent worked, those
keys stay in the reply box and never answer the card. A command too tall for the screen
is printed whole above the approval box, which then shows its end and the keys.

Commands run with your terminal as their input, so `sudo`, `ssh` and `read` prompts
work. Commands that may prompt (sudo, ssh, read, git push and others) print their
output line by line under a header instead of in a redrawn box. If a command changes
the terminal's settings while it runs (a password prompt does), steve stops redrawing
and continues the same way.

What runs without asking: `ls`, `du`, `df`, `find`, `stat`, `grep`, `head`, `sort` and
similar commands, joined with pipes, `&&` or `;`, with `2>/dev/null`. File reads that
might touch secrets, recursive searches over your home folder, `git status/diff/show`,
`$VARS` other than `$HOME`, `$(...)`, loops and redirections ask first. The rules and
their test cases are in `src/readonly.rs` and `tests/readonly.rs`.

## Agents

| agent | CLI | how steve drives it | state |
|---|---|---|---|
| claude | Claude Code | `--input-format stream-json`; steve's tools on the SDK control channel | default |
| codex | OpenAI Codex | `codex exec --json` per turn, `exec resume` | first-class, whole messages only |
| cursor | cursor-agent | ACP (`cursor-agent acp`) | first-class |
| agy | Antigravity | ACP (`agy acp`); never `-p`, which runs commands without asking | first-class |
| pi | pi | `pi -p --mode json` per turn, `--no-builtin-tools` | first-class |
| opencode | OpenCode | ACP | experimental: needs a logged-in provider |
| muse | Muse Code | ACP, steve's MCP server from a trusted workspace | experimental: slow; its own read tool can open any file |

steve's tools (`run`, `suggest_command`, `ask_user`) reach every agent as MCP tools.
Claude gets them in-process; the others start `steve mcp`, a small stdio server that
passes each call to the steve window over a private unix socket with a random token.
A call can wait a long time for your answer or a long command, so steve raises the
tool timeout where the CLI allows it (codex, pi) and sends MCP progress while a call
waits. If an agent still gives up on a call (cursor stops waiting after about a
minute), steve drops the card and runs nothing.
Each agent's own shell and edit tools are switched off or refused, so every command
goes through steve's classifier and approval box:

- claude: `--tools Read,Grep,Glob`, an allowlist, `--permission-prompts none`, no
  settings, plugins or MCP servers of yours (Atuin's MCP server is added for history
  lookups).
- codex: shell tools disabled, read-only sandbox, approvals fail closed, a CODEX_HOME
  of steve's own that holds only a link to your `auth.json`.
- ACP agents: steve answers every permission request and allows only its own tools.
  cursor also gets a config folder that denies Shell, Write and Delete, and denies its
  Read tool the same secret files claude may not read (`.env*`, `~/.ssh`, `~/.aws`,
  `~/.gnupg`, `*.pem`, `*.key`). muse's read tool cannot be restricted this way, which
  is one reason it is experimental.
- pi: no built-in tools, and an agent folder of steve's own.

Each CLI uses its own login; steve never reads API keys.

## Settings

`~/.config/steve/config.toml`:

```toml
agent = "claude"          # the agent steve starts with

[agents.claude]
model = "sonnet"
effort = "low"
args = []                 # extra arguments for the CLI

[agents.codex]
model = "gpt-6-luna"
```

| variable | default | meaning |
|---|---|---|
| `STEVE_AGENT` | `claude` | starting agent (overrides the file) |
| `STEVE_MODEL` | per agent | model for the starting agent |
| `STEVE_EFFORT` | `low` | reasoning effort for the starting agent |
| `STEVE_TIMEOUT` | `0` | seconds before a command is stopped; 0 means no limit |
| `STEVE_BIN` | | the binary the plugin runs |
| `STEVE_STATE_DIR` | `~/.local/state/steve` | per-shell state and agent folders |
| `STEVE_DEBUG_LOG` | | file for a layout and protocol trace (it holds conversation text) |

Effort is `low` by default. The first turn decides between a quick suggestion and a
longer task, so it has to be fast, and changing effort mid-session means restarting
the CLI. Set `STEVE_EFFORT=medium` for harder tasks.

## Context

The plugin records the commands you run in this shell (exit status and Atuin history
ID). steve sends the recent ones with your first message, plus the last command's
output when Atuin captured it. Commands that start with a space or look like they hold
a secret (token, secret, password, api key, bearer, authorization) are sent only as
"(private command, not shown)".

## Without a terminal

`steve "request"` with stdout that is not a terminal prints plain text and runs only
read-only commands; anything that needs approval is reported, not run.

## Development

```sh
cargo test                     # classifier, box and message layout, protocol pieces
cargo clippy --all-targets
```

The end-to-end checks drive a real interactive zsh in a pty and render the screen with
pyte. They need a Python with `pyte` installed:

```sh
STEVE_E2E_BIN=target/release/steve STEVE_E2E_TMP=/some/scratch/dir \
  python -I tests/e2e/scenarios.py            # or name scenarios: s2 s4 s11
```

`.scratch/steve/spec.md` describes the architecture and the decisions behind it.
