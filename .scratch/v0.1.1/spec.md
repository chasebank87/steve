# steve v0.1.1

Status: ready-for-agent (part shipped in 0.1.1, see Comments)

Follow-ups from the user's first real sessions, on top of the "note line" change
(a one-line `why` above each command box, built in a separate pass).

## Look

- The note line above each command is bright cyan: marker and text both. Agent
  messages stay magenta, approvals yellow, status green/red, borders dim.
- One blank line between consecutive command boxes (today they touch). Note and box
  stay together as one section.
- More room in the input box (and the other cards that use the same frame): a
  blank row above and below the text, and 2 columns between the left border and
  the text/cursor. Today the cursor sits right against the border and the title
  and key-hint borders press on the text. Show the model's short name in the title
  (`haiku 5.5` for `claude-haiku-5-5`), not the full id.

## Long commands

- The run tool gets an optional "this may take a while" hint from the agent
  (e.g. "this can take a few minutes"). It is shown on the note line.
- After about 30 s with no new output, the footer changes from "Ctrl-C stops" to
  "still running · reading <dir>" (the directory the command's process tree is
  reading, found with libproc / open file descriptors), or "no new output for 2m"
  when nothing is being read. If that directory is in an iCloud File Provider
  domain (xattr com.apple.file-provider-domain-id on an ancestor), add
  "iCloud folder, slow".
- System prompt: don't pipe long scans into sort (it hides all progress); size
  folders so results stream; start with a shallow pass; skip or ask about
  iCloud-synced folders (Documents, Desktop, iCloud Drive). Brief.

Context: a `du -sh … | sort -hr` over ~/Documents (iCloud-synced, worktrees full of
node_modules) ran 8m 42s showing one line, and looked frozen.

## Who you are and memory

- The first time steve opens on an account with no memory, it greets the user and
  asks their name before anything else (local card, no model call; skippable).
  The agent then uses the name when it fits, not in every message.
- Memory is stored in Atuin KV (`atuin kv`, namespace `steve`), which the user's
  Atuin sync already carries to their other Macs. Keys hold small facts: the name,
  preferences ("prefers trash over rm"), machine facts ("~/Documents is
  iCloud-synced"), recent cleanups.
- The agent gets `remember` and `forget` tools. Memory is loaded into the system
  prompt at session start (kept small; oldest or least useful facts dropped past a
  size cap). It never stores secrets, tokens, or command output.
- `/memory` in the box lists what steve remembers; `/forget <n>` removes one.
- If Atuin is missing or KV fails, steve still works and says memory is off.

## Atuin

- Commands steve runs are recorded in Atuin history with exit code, duration and
  cwd, so Ctrl-R and `atuin search` find them.
- History as memory: the agent can search past commands ("how did I do X last
  time?") with the existing atuin MCP tools or `atuin search`.
- Stats for context: a short summary from `atuin stats` (most-used tools) goes into
  the system prompt so suggestions match the user's habits (eza, rg, …). Cached,
  refreshed at most daily, kept to a few lines.

## Release

Bump to 0.1.1, tag, update Formula/steve.rb in chasebank87/homebrew-tap (url +
sha256), `brew upgrade steve`.

## Comments

- 2026-12-11: shipped in 0.1.1: note line (cyan), blank line between boxes, input
  box padding, short model names, the "don't pipe slow scans into sort" and iCloud
  prompt rules. Still open, moving to 0.1.2: the run tool's slow hint, the
  still-running footer (reading <dir>, iCloud flag), name on first launch, memory in
  Atuin KV, recording runs in Atuin history, Atuin stats context.
- 2026-12-11: built for 0.1.2 (not yet released):
  - run's `slow` field: shown after the why on the note line and in the approval box.
  - Quiet footer: after 30 s without output (STEVE_STALL_SECS), a thread samples
    `lsof -g <steve's pgid>` every 3 s (or `-p` over the child's tree when steve does
    not lead its group). It picks the newest open DIR, then REG, then a cwd other than
    steve's own. iCloud: xattr com.apple.file-provider-domain-id on an ancestor,
    cached; "iCloud folder, slow" sits on the footer's right, or on a line under the
    box when the box is narrow. Stream mode is unchanged.
  - Name card before the first box when memory has neither `name` nor
    `name.skipped`. It shows only when Atuin KV works.
  - Memory in Atuin KV: `name`, `name.skipped`, `fact.<10-digit unix time>-<slug>`.
    At most 40 facts and 200 characters each. The prompt section is capped at 1,500
    characters and keeps the newest facts. Values go on stdin. The memory loads in
    parallel threads. The agent waits for it at most 40 ms; when it is late, it
    leads the first message instead of the system prompt. Until this Mac has seen
    a name or a skip (marker `name-known` in the state folder), steve waits up to
    3 s so the name card can come first.
  - History: `atuin history start --author steve --author-kind agent --intent <why>`
    and `history end --exit --duration <ns>`, on a thread, in steve's cwd. Commands
    that look secret are skipped. Waits at most 1 s at exit for pending records.
  - history_search tool for every backend (claude also has Atuin's MCP tools).
  - Habits: the count comes from `atuin search --author '$all-user' --cmd-only` over
    the last 3,000 commands, not from `atuin stats`. On this Mac, stats is dominated
    by agent-run commands (cd, head, grep) and takes 4-7 s. stats remains the
    fallback for an Atuin without --author. Cached daily in habits.json.
  - Found while testing: macOS has no pipe2, so a process started on another thread
    could inherit a command's output pipe and hold the box open (`ls` took 0.9 s).
    All spawns now take one lock (atuin::SPAWN).
  - Test isolation: ATUIN_CONFIG_DIR/ATUIN_DATA_DIR alone did not isolate
    `atuin kv set` on 18.27 (a test write reached the real store and was deleted).
    Isolating HOME, TMPDIR and XDG_* did. The e2e tests use a fake atuin through
    STEVE_ATUIN.
- 2026-12-11: review fixes for 0.1.2:
  - remember and forget from the agent now ask first: a one-key card (Enter saves,
    Esc drops). Facts that read as rules about approving or running commands are
    refused, and the prompt calls facts notes that never change the asking,
    deleting or secrets rules. Reason: text the agent reads (output, files, history)
    could otherwise plant a note that every later session, on every Mac, sees.
  - Secret filters: history recording and history_search use the plugin rule plus
    token shapes and inline passwords (URL user:pass@, mysql -p…, sshpass -p,
    curl -u user:pass, --password=…, Slack and Discord webhooks). remember also
    refuses "pw/pin/login is …". 1Password, "credential helper" and UUID paths are
    no longer taken for secrets.
  - The quiet footer samples only the command's own process tree (`lsof -p`), never
    steve's whole group, which also holds the agent CLI and steve's Atuin helpers.
  - Name card: Ctrl-C or a hangup leaves steve (no agent starts, no skip saved).
    Keys typed before the card, or within 300 ms of it, and text that reads as a
    request ("how do I…", a "?", more than 4 words) go to the agent as the request.
    The greeting uses the first word of the name and drops to a shorter text when
    the box is narrow.
  - A hung Atuin costs the 3 s wait once: marker `memory-slow` in the state folder
    makes later waits 40 ms for a day; the exit wait for history records drops to
    200 ms.
  - The remember/forget prompt rules go with the tools even when the memory loads
    late; only the facts move to the first message.
  - The note line cuts the why first, so the slow hint stays visible.
- 2026-12-11 (0.1.3): dropped the run tool's `slow` hint; the still-running footer
  already shows that a long command is working. The note wraps to two lines (cut
  with … after that) and hangs its box from a cyan hook (`│` … `╰─▶`), option A of
  the four the user compared.
