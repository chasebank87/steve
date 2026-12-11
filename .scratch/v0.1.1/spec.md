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
