# steve

Press `?` at an empty zsh prompt and ask for something. steve opens a box under the
prompt and hands your request to a coding-agent CLI you already use (Claude Code by
default). For a "how do I…" request the agent suggests one command: Tab puts it on
your prompt, and Enter runs it (after the approval box if the command is not
read-only). For a bigger task the agent works in a loop. It runs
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
  │ asks before running: sudo is not on the read-only list           │
  ╰───────────────────────────────────────────────────────────────────╯
  ╭─ Tab puts it on your prompt · Enter asks to run it ───────────────╮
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
logged in (about a second, at most 8 seconds on a busy Mac) and shows them on a card:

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
| box | `/undo` | shows steve's last file edit in this shell in reverse, and restores the file when you say yes (a file steve created is removed) |
| name card (first launch) | Enter, Esc, Ctrl-C | saves your name; skips, and steve does not ask again; leaves, and steve asks next time |
| setup card (first launch, `steve setup`, `/setup`) | ↑ ↓, Enter, Esc, Ctrl-C | move, choose; closes and writes nothing (on the first launch steve does not ask again); leaves |
| remember or forget card | y or Enter, n or Esc | saves (or forgets) the fact the agent proposed; drops it |
| suggestion | Tab | puts the command on your prompt to edit or run |
| suggestion | Enter | runs a read-only command now, in a box; the agent sees the output. Any other command gets the approval box first |
| suggestion | Esc | back to the prompt; the card stays in scrollback, marked "dismissed" |
| approval | y or Enter, n, e, a | run, refuse (with a reason), edit, yes to all |
| file edit (diff box) | y or Enter, n, a | apply, refuse (with a reason), yes to all edits |
| question | ↑ ↓, 1-9, Space, Enter, Esc | move, pick, toggle (multi-select), confirm, skip (the agent is told not to ask again) |
| running command | Ctrl-C | stops the command; a second Ctrl-C kills it. The agent is told you pressed it, even when the command caught it (sudo at its password prompt), and not to run or suggest the command again |
| agent working | Esc or Ctrl-C | stops the agent's turn |

The first time steve opens, it asks what to call you before the request box. This card
is local; no agent starts until you answer or skip. Text that reads like a request
("who am i", "how do I…", anything with a `?`) is sent as your request instead of
saved as a name. When a name is stored but Atuin does not answer when steve reads it
(steve tries twice), steve does not ask again, so the stored name is never overwritten.

A card (suggestion, approval, question) ignores keys for a moment after it appears, and
for as long as you keep typing. If you were typing a reply while the agent worked, those
keys stay in the reply box and never answer the card. A command too tall for the screen
is printed whole above the approval box, which then shows its end and the keys.

Commands you approve run with your terminal as their input, so `sudo`, `ssh` and
`read` prompts work. Read-only commands that run without asking get no input (a stray
`cat` ends at once), keys you type while one runs go to the reply box, and they stop
after 5 minutes unless `STEVE_TIMEOUT` sets a limit. Commands that may prompt (sudo, ssh, read, git push and others) print their
output line by line under a header instead of in a redrawn box. If a command changes
the terminal's settings while it runs (a password prompt does), steve stops redrawing
and continues the same way.

Each command runs in `zsh -f` with `pipefail`, so a pipeline fails when any part fails
(`cat -A file | head` is exit 1, not 0). A part of a pipeline or `;` chain that fails
while the last part succeeds is reported to the agent, and the box shows
`⚠ exit 0 · a part failed`. An earlier stage stopped by SIGPIPE because a later one
finished (`yes | head -1`) is not a failure. zsh's `log` builtin is turned off, so
`log show` runs `/usr/bin/log`; it runs without asking only with `--last` or `--start`.

If you press Esc to stop the agent just as a command finishes, the agent may never
see the result. steve adds it to your next message.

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
similar commands, joined with pipes, `&&` or `;`, with `2>/dev/null`. So do read-only
git queries (`git log`, `git reflog`, `git worktree list`, `git stash list`),
`tmutil currentphase`, `brew services list` and `<tool> --help`. File reads that might
touch secrets or shell history, recursive searches over your home folder,
`git status/diff/show`, `atuin search`, `$VARS` other than `$HOME`, `$(...)`, loops
and redirections ask first. The rules and their test cases are in `src/readonly.rs`
and `tests/readonly.rs`.

## File edits

The agent changes files with two of steve's tools, `edit_file` (exact find and
replace, each old text must match once) and `write_file` (a new file, or the whole
contents). It is told to use them instead of `sed -i`, `>`, `>>` or `tee`. Each edit
shows a git-style diff under the agent's note, and nothing is written until you say
yes:

```
  ◆ Changing the port and workers
  │
  ╰─▶ ╭─ ✎ ~/project/app.conf ───────────────────────── +3 −2 ─╮
      │ @@ -2,7 +2,8 @@                                        │
      │  2   line 2                                            │
      │  5 - port = 8080                                       │
      │  5 + port = 9090                                       │
      │  6 + host = "0.0.0.0"                                  │
      │ @@ -27,7 +28,7 @@                                      │
      │ 30 - workers = 4                                       │
      │ 31 + workers = 8                                       │
      ╰─ ✓ applied ──────────────────────── /undo restores it ─╯
```

Removed lines are red, added lines green, and the words that changed in a line pair
are in reverse video. A hunk has 3 lines of context, and the gutter shows the old line
number for a removed line and the new one otherwise. A new file is all `+` lines with
`new file` in the header. File text is shown safely: control characters and escapes
appear as `^[`, invisible marks, Unicode tag characters and unusual spaces (such as a
no-break space) as `<U+…>`, and a tab as 4 spaces. In a changed line a tab is `→` and
trailing spaces are `·`, so a change of whitespace alone never looks like two
identical lines. The file itself gets exactly what the agent wrote. In a file whose
lines all end in CRLF, an edit keeps CRLF on every line it adds.

A diff longer than 30 rows, or taller than the screen, is printed whole above the box
first, and the box then shows its first hunks and a `┄ N more lines ┄` row. With "yes to
all edits" (a), later edits in the conversation apply without asking and stay in
scrollback whole. This setting is separate from yes to all for
commands, and neither turns on the other. Switching the agent turns both off.

steve refuses some files outright and tells the agent why. It refuses the secret files
that claude may not read (`.env*`, `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.netrc`, keys and
certificates, credential files, the agent CLIs' login files such as
`~/.codex/auth.json`, shell history), also when the path leads there through a
symlink or a linked folder. It also refuses steve's own settings and state folders, so
an edit can neither widen what the agent may do nor plant a backup for `/undo`. Just
before writing, steve checks the path again, and `/undo` checks the file a backup
names the same way. It also refuses binary or non-UTF-8 files, files over 1 MB,
folders and devices, and a new file in a folder that does not exist.

steve writes a temp file in the same folder, syncs it and renames it over the old one,
keeping the mode and owner. A symlink stays a symlink and its target changes. A file
with other hard links, or one whose owner steve cannot keep, is written in place. If
the file changed on disk after steve showed the diff, steve writes nothing and tells
the agent to read it again. Before each write steve keeps the old contents in the
shell's state folder (the last 20 edits, mode 600) for `/undo`. Atuin records an
applied edit as `edit <path>`, never the contents.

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
`history_search`, `history_stats`, `history_output`, `edit_file`, `write_file`) reach
every agent as MCP tools.
Claude gets them in-process; the others start `steve mcp`, a small stdio server that
passes each call to the steve window over a private unix socket with a random token.
A call can wait a long time for your answer or a long command, so steve raises the
tool timeout where the CLI allows it (codex, pi) and sends MCP progress while a call
waits. If an agent still gives up on a call (cursor stops waiting after about a
minute), steve drops the card and runs nothing.
Each agent's own shell and edit tools are switched off or refused, so every command
goes through steve's classifier and approval box:

- claude: `--tools Read,Grep,Glob`, an allowlist, `--permission-prompts none`, no
  settings, plugins or MCP servers of yours. Atuin's own MCP server is not started,
  because it returns history and output with secrets in them; claude uses steve's
  history tools like every other agent. Its Read tool may not open credential files:
  `.env*`, `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.netrc`, `~/.npmrc`, `~/.pypirc`,
  `~/.pgpass`, `~/.my.cnf`, `~/.git-credentials`, `~/.docker`, `~/.kube`, `~/.azure`,
  `~/.config/gh`, `*credentials*`, keys and certificates, and shell history files.
- codex: shell tools disabled, read-only sandbox, approvals fail closed, a CODEX_HOME
  of steve's own that holds only a link to your `auth.json`.
- ACP agents: steve answers every permission request and allows only its own tools.
  cursor also gets a config folder that denies Shell, Write and Delete, and denies its
  Read tool the same credential files claude may not read. muse's read tool cannot be
  restricted this way, which is one reason it is experimental.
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
a model request. steve keeps only the verdict. Checks run in parallel with an 8 second
limit, and the progress line counts the seconds when they are slow. When the claude,
cursor or codex check runs out of time or cannot start, steve checks whether the CLI's
login exists without reading it: a credentials file (`~/.claude/.credentials.json`,
`~/.codex/auth.json`) or a keychain item (`security find-generic-password -s "Claude
Code-credentials"` or `-s cursor-access-token`, without `-w`, so no secret is
printed). If it finds one, the row says "probably logged in"; otherwise "status
unknown".

If the claude row often says "probably logged in (slow check)" and claude's first reply
takes about a minute, the claude CLI itself may be slow to start: on some Macs it
spends that minute loading the system's CA certificates. Run `time claude auth status`
to check; if it is slow outside steve too, the cause is in the claude CLI or the
macOS trust settings, not in steve. The card starts on a logged-in agent when there is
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
| `STEVE_TIMEOUT` | `0` | seconds before a command is stopped; 0 means no limit for approved commands and 5 minutes for read-only ones |
| `STEVE_BIN` | | the binary the plugin runs |
| `STEVE_STATE_DIR` | `~/.local/state/steve` | per-shell state, agent folders, the habits cache |
| `STEVE_ATUIN` | `atuin` on PATH | the Atuin binary; `off` turns off history, memory and habits |
| `STEVE_SECURITY` | `/usr/bin/security` | the binary for setup's keychain existence check; `off` skips it |
| `STEVE_STALL_SECS` | `30` | seconds without output before a command's footer says what it is reading |
| `STEVE_DEBUG_LOG` | | file for a layout and protocol trace (it holds conversation text) |

Effort is `low` by default. The first turn decides between a quick suggestion and a
longer task, so it has to be fast, and changing effort mid-session means restarting
the CLI. Set `STEVE_EFFORT=medium` for harder tasks.

## Context

The plugin records the commands you run in this shell (exit status and Atuin history
ID). steve sends the recent ones with your first message, plus the last command's
output when Atuin captured it. Commands that start with a space or look like they hold
a secret are sent only as "(private command, not shown)". That covers words such as
token, secret, password, api key, bearer and authorization, and inline credentials
such as `sk-…` keys, `mysql -p…`, `curl -u user:pass` and `user:pass@` in a URL. The
output of a private command is left out, and an output line that looks like it holds
a secret is replaced with "[line hidden …]". The system prompt tells the agent what
it can see and never to repeat a secret it comes across.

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

**Past commands.** Every agent looks up your history with steve's tools. They cut
secrets out of commands (`postgres://app:***@db/prod`, `mysql -p***`, `TOKEN=***`,
`[hidden]` for key-like strings), and a command that might still hold one elsewhere
shows only its first word. A search only lists a command when the visible text
explains the match, so the agent cannot guess a hidden part one letter at a time:

| tool | what it answers |
|---|---|
| `history_search` | past commands: words, newest or oldest first, `after`/`before` a date, `offset` for paging, `filter_mode` (every host or this Mac), `authors` (`$all-user` for what you typed), `all_runs` for counts, failed runs or one exit status. Each line has the local time, history id, exit status, duration, folder and author. |
| `history_stats` | with no arguments: how far back the history goes (every host, this Mac, what you typed) and the total. With a query, dates, authors or an exit status: how many runs match (no row limit), how many failed, and how many you typed versus agents. It shows no commands. |
| `history_output` | the output Atuin captured for one history id that a search or the recent commands showed, with lines that look like secrets hidden. It refuses ids of commands that look private. |

The agent is told to say which scope it checked and whether agent-run commands were
counted.

**Habits.** Once a day, steve counts the first word of your last 3,000 commands in
Atuin (every run of the ones you typed, not an agent's) and keeps the 10 most used in `habits.json` in
`STEVE_STATE_DIR`. The system prompt lists them ("The user often uses: eza, rg, …"),
so suggestions use your tools. The count runs in the background and is used from the
next session on. An Atuin without `search --author` falls back to `atuin stats`. If the
count fails (a cold or slow Atuin), steve tries again an hour later instead of the
next day.

## Without a terminal

`steve "request"` with stdout that is not a terminal prints plain text and runs only
read-only commands; anything that needs approval is reported, not run. File edits are
shown as a diff and not applied.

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
