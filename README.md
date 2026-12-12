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

### First run

The first time you press `?`, steve asks what to call you. If there is no
`~/.config/steve/config.toml` yet, it then checks which agent CLIs are installed and
logged in (about a second) and shows them on a card:

```text
  ╭─ set up steve ────────────────────────────────────────────────────────────╮
  │ Which agent should steve use?                                             │
  │                                                                           │
  │ ❯ ● claude    logged in      haiku 5.5 · fastest for quick commands       │
  │   ○ codex     not logged in  run: codex login                             │
  │   – cursor    not installed  curl https://cursor.com/install -fsS | bash  │
  ╰─ ↑↓ move · Enter choose · Esc skip ───────────────────────────────────────╯
```

Pick an agent, then a model on the next card. steve writes both to `config.toml` and
starts with them. Esc skips setup and writes nothing, and steve does not ask again.
Run `steve setup` or type `/setup` in the box to change the agent and model later.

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
| box | `/setup` | the setup cards: checks which agents are installed and logged in, then saves the agent and model you pick |
| box | `/memory`, `/forget N` | lists what steve remembers; removes fact N |
| name card (first launch) | Enter, Esc, Ctrl-C | saves your name; skips, and steve does not ask again; leaves, and steve asks next time |
| setup card (first launch, `steve setup`, `/setup`) | ↑ ↓, Enter, Esc, Ctrl-C | move, choose; closes and writes nothing (on the first launch steve does not ask again); leaves |
| remember or forget card | y or Enter, n or Esc | saves (or forgets) the fact the agent proposed; drops it |
| suggestion | Tab | puts the command on your prompt to edit or run |
| suggestion | Enter | runs it now, in a box; the agent sees the output. A command that deletes files, or one suggested in the middle of a task, gets the approval box first |
| approval | y or Enter, n, e, a | run, refuse (with a reason), edit, yes to all |
| question | ↑ ↓, 1-9, Space, Enter, Esc | move, pick, toggle (multi-select), confirm, skip |
| running command | Ctrl-C | stops the command; a second Ctrl-C kills it |
| agent working | Esc or Ctrl-C | stops the agent's turn |

The first time steve opens, it asks what to call you before the request box. This card
is local; no agent starts until you answer or skip.

A card (suggestion, approval, question) ignores keys for a moment after it appears, and
for as long as you keep typing. If you were typing a reply while the agent worked, those
keys stay in the reply box and never answer the card. A command too tall for the screen
is printed whole above the approval box, which then shows its end and the keys.

Commands run with your terminal as their input, so `sudo`, `ssh` and `read` prompts
work. Commands that may prompt (sudo, ssh, read, git push and others) print their
output line by line under a header instead of in a redrawn box. If a command changes
the terminal's settings while it runs (a password prompt does), steve stops redrawing
and continues the same way.

When a command prints nothing for 30 seconds, the footer of its box changes from
"Ctrl-C stops" to "still running · reading ~/Documents/work", the folder or file the
command has open at that moment. steve checks with `lsof` every 3 seconds, and only
after those 30 seconds. If no folder or file is open, the footer says "still running ·
no new output for 2m". A folder that iCloud syncs (Desktop, Documents, iCloud Drive)
adds "iCloud folder, slow" in yellow.

Each box has a cyan note above it in the agent's words, up to two lines, with a hook
that runs into the box so you can see which command it explains:

```
  ◆ Checking which folders in your home use the most space
  │ right now, starting with Library
  │
  ╰─▶ ╭─ $ du -sh ~/Library/* ──────────────── ⠹ 4.2s ─╮
      │ 152G   ~/Library/Developer                     │
      ╰─ ✓ exit 0 · 12 lines · 41.2s ──────────────────╯
```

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

steve's tools (`run`, `suggest_command`, `ask_user`, `remember`, `forget`,
`history_search`) reach every agent as MCP tools.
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

`steve setup` checks every agent at once and lets you pick one and its model. Without
a terminal, or with `--check`, it prints a table instead and exits 0:

```text
% steve setup --check
agent     installed  logged in       check   next step
claude    yes        yes             0.15s
codex     yes        no              0.02s   run: codex login
cursor    no         -               -       install: curl https://cursor.com/install -fsS | bash
opencode  yes        no (free tier)  0.46s   free tier works; optional: opencode auth login
config: ~/.config/steve/config.toml
```

Each check is the CLI's own status command (`claude auth status`, `codex login
status`, `cursor-agent status`, `agy login --status`, `pi auth check`, `opencode auth
list`, `muse usage`). A check never logs you in, never opens a browser and never sends
a model request. steve keeps only the verdict, and a check that takes more than 3
seconds shows as "status unknown". The card starts on a logged-in agent when there is
one. `STEVE_AGENT` and `STEVE_MODEL` still override what setup saves, and the card,
the saved line and the table say so when either is set. `steve setup` accepts only
`--check` and `--help`.

## Settings

`~/.config/steve/config.toml` (`$XDG_CONFIG_HOME/steve/config.toml` when that is
set). `steve setup` writes `agent` and the model and keeps everything else in the
file, comments included:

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
| `STEVE_STATE_DIR` | `~/.local/state/steve` | per-shell state, agent folders, the habits cache |
| `STEVE_ATUIN` | `atuin` on PATH | the Atuin binary; `off` turns off history, memory and habits |
| `STEVE_STALL_SECS` | `30` | seconds without output before a command's footer says what it is reading |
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

## Atuin and memory

steve uses [Atuin](https://atuin.sh) when it is installed. Without it, steve works the
same, with no memory. If Atuin is installed but its KV store fails, steve says once
that memory is off. If Atuin hangs, steve waits for it once (3 s, on a first launch)
and then does not wait again for a day.

**History.** Every command steve runs goes into your Atuin history with
`--author steve --author-kind agent`, the agent's note as the intent, the exit status,
the duration and the folder it ran in. Ctrl-R and `atuin search` find them, and
`atuin search --author steve` lists only those. steve skips commands that start with a
space or look like they hold a secret: the plugin's rule for context, plus inline
passwords (`user:pass@` in a URL, `mysql -p…`, `sshpass -p`, `curl -u user:pass`),
webhook URLs and token shapes. A failed Atuin call never holds up the command.

**Memory.** steve keeps short facts about you in Atuin's KV store, namespace `steve`.
If Atuin sync is on, the facts reach your other Macs. The agent saves a fact with its
`remember` tool ("prefers trash over rm", "~/Documents is synced by iCloud") and
deletes one with `forget`. Each one asks you first in a small card (Enter saves, Esc
drops), so text the agent read in a file or in command output cannot leave a note
behind on its own. `/memory` lists the facts and `/forget N` removes one.

| key | holds |
|---|---|
| `name` | what to call you |
| `name.skipped` | you skipped the name card |
| `fact.<unix time>-<words>` | one fact, at most 200 characters |

steve keeps at most 40 facts and deletes the oldest past that. The system prompt gets
the newest ones that fit in 1,500 characters, as notes that never change the rules on
asking, deleting or secrets. `remember` refuses text that looks like a secret
(passwords, PINs, tokens, keys, long random strings), command output (more than one
line), and rules about approving or running commands ("always run … without asking"). To look at or edit the store yourself, run
`atuin kv list -n steve` and `atuin kv get -n steve <key>`.

**Past commands.** When you ask "how did I do X last time", claude looks it up with
Atuin's MCP tools. The other agents use steve's `history_search` tool, which runs
`atuin search` and masks commands that look like they hold a secret.

**Habits.** Once a day, steve counts the first word of your last 3,000 commands in
Atuin (yours, not an agent's) and keeps the 10 most used in `habits.json` in
`STEVE_STATE_DIR`. The system prompt lists them ("The user often uses: eza, rg, …"),
so suggestions use your tools. The count runs in the background and is used from the
next session on. An Atuin without `search --author` falls back to `atuin stats`.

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

`tests/e2e/regress.py` plays scripted turns with a fake claude (`fake_claude.py`) and a
fake atuin (`fake_atuin.py`), so the checks never touch your real Atuin history or KV
store. Both scripts point steve at a config folder of their own, so your
`config.toml` stays as it is. The setup checks (r22 to r27) add fake `codex` and `agy`
CLIs and set `STEVE_STRICT_PATH=1`, so steve finds only the fake CLIs on PATH:

```sh
STEVE_E2E_BIN=target/release/steve STEVE_E2E_TMP=/some/scratch/dir \
  python -I tests/e2e/regress.py r15_stall_footer r16_name_card
```

`.scratch/steve/spec.md` describes the architecture and the decisions behind it.
