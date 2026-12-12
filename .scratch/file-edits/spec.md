# File edits with a git-style diff

Status: ready-for-agent

The user wants to see changes to a file in a git diff style whenever steve edits one.
Today steve has no edit tool: the agent changes files through `run` (`sed -i`, `>`,
`tee`), so the user never sees what changed.

## Tools

- `edit_file {path, edits: [{old, new}]}`: exact find-and-replace; each `old` must match
  exactly once (error back to the agent otherwise, like a str_replace tool).
- `write_file {path, content}`: a new file, or a whole rewrite when edits would be
  larger than the file.
- Both reach every backend like steve's other tools (claude control channel and
  `steve mcp`, allowlists included).
- The system prompt tells the agent to use these instead of `sed -i`, `>`, `>>` or
  `tee` for files, and to read the file first.

## The diff box

- Same look as a run box, under the note's hook when there is a note:
  header `✎ <path ~-abbreviated>  +N −M`, unified hunks with 3 lines of context,
  `@@ -a,b +c,d @@` headers (dim), a line-number gutter, removed lines red with `-`,
  added lines green with `+`, context dim. Optional: word-level highlight of the
  changed part of a line pair.
- Long diffs: the first hunks up to about 30 rows, then a `┄ N more lines ┄` row.
- A new file shows as all `+` lines with `new file` in the header.
- Wide chars, tabs, escapes and control characters in file contents are handled like
  command output (sanitized for display, never for writing).

## Approval

- Every edit asks; nothing is auto-applied, read-only or not. Keys as for commands:
  y/Enter apply, n refuse (optional reason back to the agent), a yes to all edits for
  this session (separate from yes-to-all for commands, or shared: decide and say).
- Refused outright, with a reason to the agent: secret files (the same list claude may
  not read: `.env*`, `~/.ssh`, `~/.aws`, `~/.gnupg`, `*.pem`, `*.key`), binary files,
  files over ~1 MB, paths that are directories or devices.
- Type-ahead guard as for other cards.

## Writing

- Atomic (write a temp file in the same folder, fsync, rename); keep mode and owner;
  follow a symlink to its target (say so in the header) rather than replacing it.
- If the file changed on disk since the agent read it (mtime/size or content hash at
  preview time vs. at apply time), refuse and tell the agent to re-read.
- Backup of the old contents in steve's state folder (per shell, last ~20 edits, 0600).
  `/undo` restores the last edit (with its own diff and a confirm).
- After applying, the diff box stays in scrollback with `✓ applied` in the footer;
  refused: `✗ not applied`.
- Atuin history: record as an agent action (`edit <path>`), never the contents.

## Later

- After an approved `run` command inside a git repo, show `git diff --stat` of what it
  changed, so edits made by commands are visible too.

## Tests

Unit tests for the diff layout (hunks, gutters, widths, wide chars, new file, long
diff collapse), the edit matching (zero/many matches), refusal rules, atomic write with
mode kept, changed-on-disk refusal and undo. Fake-claude regress scenarios for
approve, refuse with reason, yes-to-all, `/undo`.

## Comments
