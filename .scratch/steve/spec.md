# steve: spec

Status: ready-for-agent

Press `?` at an empty zsh prompt. An inline box opens under the prompt. The agent
either suggests one command (Tab puts it on the prompt, Enter runs it, after the
approval box unless it is read-only) or works in a
loop: it runs read-only commands at once, asks before anything else, shows the output
in live boxes and talks in short messages. It is a Rust port of the TypeScript
`ask-agent` (`??`) plus the zsh `?` helper, and it can drive several coding-agent CLIs.

## Architecture

```
zsh widget (steve.plugin.zsh)
  └─ steve --zle --result F --context F --state DIR      (the TUI, one process)
       ├─ ui/          ratatui Viewport::Inline; lines printed into scrollback above it
       ├─ tools        run · suggest_command · ask_user · remember · forget ·
       │               history_search · history_stats · history_output
       │               (executed in the TUI)
       ├─ atuin        history records, KV memory, habits, history search
       ├─ stall        what a quiet command is reading (lsof, File Provider xattr)
       ├─ readonly     classifier: which commands run without asking
       ├─ text/        block.rs (command boxes) · message.rs (agent markdown)
       ├─ relay        unix socket server, token auth, ToolCall → UI → reply
       └─ agent/       one adapter per CLI, all behind the same channel API
            claude   stream-json; steve tools over the SDK control channel
            codex    exec --json per turn; steve tools via `steve mcp`
            pi       -p --mode json per turn; steve tools via `steve mcp`
            acp      agy, cursor-agent, opencode, muse; `steve mcp` in session/new
  steve mcp --sock S --token-file T   stdio MCP server the CLIs launch; relays
                                       tools/call over the socket to the TUI
```

### Modules

| module | job |
|---|---|
| `readonly.rs` | 1:1 port of readonly.ts (`classify`) |
| `text/block.rs` | 1:1 port of block.ts: tokens, hold, trunc/fit/wrap, Output, Stream, boxes, mayPrompt |
| `text/message.rs` | 1:1 port of message.ts: streaming-safe light Markdown |
| `text/ansi.rs` | SGR-only strings to ratatui `Line` (everything else was already dropped) |
| `tools.rs` | tool schemas, MCP JSON-RPC handling shared by the control channel and `steve mcp` |
| `relay.rs` | unix socket server for `steve mcp` clients |
| `mcp_server.rs` | `steve mcp` |
| `agent/*.rs` | backends; `Agent` trait: spawn(opts) → handle (send, interrupt, close) + event stream |
| `context.rs` | recent commands from the plugin, last output from `atuin mcp` |
| `atuin.rs` | the atuin binary (STEVE_ATUIN), history start/end on a thread, `history_search`/`history_stats`/`history_output` (secrets masked), habits cache, secret filters, the spawn lock |
| `memory.rs` | memory in Atuin KV (namespace `steve`): keys, caps, secret filter, prompt section, /memory listing |
| `stall.rs` | lsof parsing and picking, path shortening, File Provider detection, the sampler thread |
| `state.rs` | per-shell state dir: last session for ↑, result file, GC of dead shells |
| `config.rs` | `~/.config/steve/config.toml`, env (STEVE_AGENT, STEVE_MODEL, STEVE_EFFORT, STEVE_TIMEOUT) |
| `run.rs` | child commands: tty handoff, live box / append-only stream, Ctrl-C, grace |
| `ui/*.rs` | terminal, input box, cards (suggestion, approval, question), turn loop |

## Protocols

- Backend events (normalized): `Session(id)`, `TextStart`, `Text(delta)`, `TextEnd`,
  `Thinking`, `Tool{name,summary}` (the agent's own tools), `ToolError`, `Denied`,
  `TurnEnd{error, cost}`, `Notice`, `Exited(reason)`.
- Tool calls: `ToolCall{name, args, reply: oneshot}`; the UI answers with text and
  an error flag. The same `tools::mcp_handle` answers initialize / tools/list /
  tools/call / unknown methods (-32601) for both paths.
- Socket: one line `{"token":…}`, then one JSON line per call
  `{"id","name","args"}` → `{"id","text","is_error"}`.
- Result file (steve → widget): line 1 `inplace|below`, line 2 `none|edit|run`,
  rest the command.

## UX decisions

- `?` on an empty buffer (start context, nothing pending) opens steve; otherwise it
  self-inserts. emacs + viins only; isearch keeps `?` literal.
- One box: Enter sends, ↑ on the empty first box resumes the last session of this
  shell, Esc / Ctrl-C / Ctrl-D on empty input leave. `/agent NAME`, `/model NAME`,
  `/setup`, Ctrl-T cycles installed agents. The border shows agent · model.
- The backend is started while the user types (prewarm), so the first token comes
  sooner. The request line stays in the live area until something goes to
  scrollback, so a quick Tab leaves the screen exactly as before (placement inplace).
- suggest_command blocks until the user picks: Tab → command on the prompt and exit;
  Enter → run it in a block (a command that is not read-only gets the approval box
  first), output goes back as the tool result; typing → the text goes back as the tool
  result; Esc → leave, with the card left in scrollback marked "dismissed".
- Effort: `low` by default for every turn (STEVE_EFFORT overrides). The first turn
  has to be fast for the quick case, and changing effort mid-session means
  restarting the CLI.
- Agent's own shell/write tools are off or denied in every backend. Anything that
  cannot be enforced is marked experimental in the UI.

## Setup and login checks

`steve setup`, `/setup` and the first launch with no config file show the setup cards:
which agent, then which model. The choice goes to `config.toml` (`agent` and
`[agents.NAME].model`) through toml_edit, so comments and other keys stay. Esc writes
nothing. On the first launch Esc also leaves a `setup-skipped` marker in the state
folder so steve does not ask again, and Ctrl-C leaves steve and asks next time. A
request typed before or during the check goes first, and setup waits for a later
launch. Only keys that put text in the box count as typing: arrows, Tab or Enter on
an empty box do not cancel the card. When setup waits, a dim line says so. `steve
setup` without a terminal (or with `--check`) prints the detection table and exits 0;
any argument other than `--check` or `--help` exits 2.

The agent card starts on a logged-in agent: the current one, else claude, else the
first logged-in one. With none logged in it starts on the current one, else claude,
else the first installed one. When `STEVE_AGENT` or `STEVE_MODEL` is set, the card,
the saved line and the table say that it overrides config.toml.

Saving takes an flock on the config folder, so two shells saving at once keep both
models. It keeps the file's mode and CRLF line endings.

Login checks run in parallel, each with an 8 s limit (3 s was too short at load
average 44: `claude auth status` and `cursor-agent status`, normally 0.15 s and 0.4 s,
timed out). The progress line shows the seconds after 2 s. Each check closes stdin, runs in
its own process group (killed when it ends, times out or is dropped, so Esc, Ctrl-C
and exit during the check also kill it), and sets
`NO_OPEN_BROWSER=1` and `BROWSER=/usr/bin/false`. steve keeps only the verdict. It
never prints or stores the output, which can hold an account email. No check sends a
model request. Observed on macOS, 2026-12-11:

| agent | command | logged in | logged out |
|---|---|---|---|
| claude 2.1.332 | `claude auth status --json` | exit 0, JSON `"loggedIn": true` | exit 1, `"loggedIn": false` |
| codex 0.176.0 | `codex login status` | exit 0, `Logged in using ChatGPT` | exit 1, `Not logged in` |
| cursor-agent 2026.12.10 | `cursor-agent status --format json` | exit 0, `"isAuthenticated": true` | exit 0, `"isAuthenticated": false` (text mode: `Not logged in`) |
| agy 1.5.28 | `agy login --status` | exit 0, `Signed in as … (Google OAuth).` | exit 1, stderr `Error: not signed in; run 'antigravity login' to sign in` |
| pi 1.9.0 | `pi auth check --json --no-refresh --model MODEL` | exit 0, `{"status":"ready",…}` | exit 1, `{"status":"not_ready","reason":"credentials_not_configured"}`; exit 2 `invalid` |
| opencode 2.5.1 | `opencode auth list --standalone` | exit 0, one line per integration | exit 0, `No authenticated integrations` (shown as "free tier only") |
| muse 1.4.28 | `muse usage --json` | exit 0, an allowance JSON | exit 1, stderr ``muse usage: not logged in: run `muse login` first`` |

Notes:

- `opencode auth list` without `--standalone` starts opencode's background service
  when none runs, and with no service it took 20 s. `--standalone` uses a private
  server that ends with the command (0.5 to 1.5 s).
- pi has no general status command. `pi auth check` needs `--provider` or `--model`,
  so steve checks the provider of the model it would use. `--credentials` would print
  the key, and steve never passes it.
- muse has no status command. `muse usage` is the cheapest call that needs a login
  ("no model turn" in its help).
- `codex login status` creates its state databases in CODEX_HOME on first run.
- When a check times out or cannot start, steve checks whether the login exists
  without reading it, with a 3 s limit: claude `~/.claude/.credentials.json` (or
  `$CLAUDE_CONFIG_DIR`) or the keychain item `Claude Code-credentials`; cursor-agent
  the keychain item `cursor-access-token`; codex `~/.codex/auth.json` (or
  `$CODEX_HOME`). The keychain check is `security find-generic-password -s <service>`
  with no `-w` or `-g`; its output (the item's attributes, which can name the account)
  is dropped. Found: "probably logged in", which counts as logged in for the default
  row. `STEVE_SECURITY` picks the `security` binary (`off` skips the check; tests use a
  fake).
- Model lists come from `codex debug models` (visibility `list`, by priority),
  `cursor-agent models`, `agy models` and `opencode models --standalone`, each limited
  to 8 s. Without `--standalone`, `opencode models` starts a background service that
  outlives steve.
  Claude uses a fixed list (haiku 5.5, sonnet 5.5, opus 5.5). pi and muse offer
  steve's default and "type a model id".
- `STEVE_STRICT_PATH=1` stops `which` from also looking in `~/.local/bin`,
  `/opt/homebrew/bin` and `/usr/local/bin`, so tests see only their fake CLIs.

## Out of scope for v0.1

- Atuin output capture markers.
- codex app-server (token deltas); codex shows whole messages.

## Comments

- 2026-12-11 (v0.1.4): first-run setup. steve checks which agent CLIs are installed
  and logged in, then asks for the agent and model and writes them to config.toml.
  It runs on the first launch without a config file, as `steve setup` (a table
  without a terminal) and as `/setup`. See "Setup and login checks".
- 2026-12-11 (v0.1.4, review fixes): `opencode models` gets `--standalone`. A
  cancelled check kills its process group. Stray keys no longer cancel the first-launch
  card. The default row prefers a logged-in agent. Env overrides are shown. Saving
  keeps the mode and CRLF and locks the folder. The free-tier and unknown wording no
  longer says "log in … first". `steve setup` rejects unknown arguments. Regress r27
  covers the cancel, stray-key, env-note and bad-argument cases.
- 2026-12-11 (v0.1.5, part 1): privacy, history tools, prompt rules, classifier and
  slow setup checks from `.scratch/edge-cases/issues.md` (see its Comments). claude
  no longer gets Atuin's MCP server; every agent uses `history_search` (order, dates,
  offset, scope, authors, all runs, exit filters), `history_stats` and
  `history_output`, all masked. The first-message context masks private commands and
  secret-looking output lines. Login checks wait 8 s and fall back to an existence
  check of the CLI's login. Regress r28 to r30 cover these.
- 2026-12-11 (v0.1.5, part 2): run and card bugs from `.scratch/edge-cases/issues.md`
  (see its Comments). Each command runs after a one-line prelude: zsh's `log` builtin
  off, pipefail on, and a ZERR trap that records failing parts, so the agent hears
  about a failed part of a pipeline or `;` chain (⚠ in the box) and `yes | head -1`
  still counts as success. A Ctrl-C is reported even when the command caught it.
  Read-only runs get /dev/null as stdin, keep typed keys for the reply box and stop
  after 5 minutes by default. A result the agent may have lost to an Esc is carried
  into the next message. Enter on a suggestion runs only read-only commands directly;
  Esc keeps the card in scrollback. A skipped question tells the agent not to ask
  again in any form. The name card treats "who am i" and similar as a request, and an
  unreadable stored name is never asked for again. Regress r31 to r36 cover these.
- 2026-12-11 (v0.1.5, part 3): file edits from `.scratch/file-edits/spec.md` (see its
  Comments). Two new tools, `edit_file` (exact find and replace) and `write_file`,
  reach every backend. Each edit shows a git-style diff under the note's hook, and
  steve writes nothing until the user approves it. Secret, binary, large and special
  files are refused. Writes are atomic and keep the mode and owner. A file that changed
  on disk since the diff is refused. Backups go to the shell's state folder for
  `/undo`. The prompt tells the agent to use these tools instead of `sed -i`, `>`,
  `>>` or `tee`. Regress r37 to r43 cover these.
- 2026-12-11 (v0.1.5, review fixes): one list of secret places behind the classifier,
  the Read deny lists and the edit refusals, now including the agent CLIs' login
  files. The classifier follows links and globs. History commands show with only
  their secrets cut out, and matches on hidden parts are never shown. `history_stats`
  counts with filters. A search with no matches is 0, not an error. The diff box
  shows whitespace and hidden characters, keeps CRLF, and `/undo` and apply check the
  path again. Regress r44 covers counts. See the Comments in
  `.scratch/edge-cases/issues.md` and `.scratch/file-edits/spec.md`.
