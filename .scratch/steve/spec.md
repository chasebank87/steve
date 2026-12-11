# steve: spec

Status: ready-for-agent

Press `?` at an empty zsh prompt. An inline box opens under the prompt. The agent
either suggests one command (Tab puts it on the prompt, Enter runs it) or works in a
loop: it runs read-only commands at once, asks before anything else, shows the output
in live boxes and talks in short messages. It is a Rust port of the TypeScript
`ask-agent` (`??`) plus the zsh `?` helper, and it can drive several coding-agent CLIs.

## Architecture

```
zsh widget (steve.plugin.zsh)
  └─ steve --zle --result F --context F --state DIR      (the TUI, one process)
       ├─ ui/          ratatui Viewport::Inline + insert_before into scrollback
       ├─ tools        run · suggest_command · ask_user · remember · forget ·
       │               history_search  (executed in the TUI)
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
| `atuin.rs` | the atuin binary (STEVE_ATUIN), history start/end on a thread, `history_search`, habits cache, secret filters, the spawn lock |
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
  Ctrl-T cycles installed agents. The border shows agent · model.
- The backend is started while the user types (prewarm), so the first token comes
  sooner. The request line stays in the live area until something goes to
  scrollback, so a quick Tab leaves the screen exactly as before (placement inplace).
- suggest_command blocks until the user picks: Tab → command on the prompt and exit;
  Enter → run it in a block, output goes back as the tool result; typing → the text
  goes back as the tool result; Esc → leave.
- Effort: `low` by default for every turn (STEVE_EFFORT overrides). The first turn
  has to be fast for the quick case, and changing effort mid-session means
  restarting the CLI.
- Agent's own shell/write tools are off or denied in every backend. Anything that
  cannot be enforced is marked experimental in the UI.

## Out of scope for v0.1

- Atuin output capture markers.
- codex app-server (token deltas); codex shows whole messages.
