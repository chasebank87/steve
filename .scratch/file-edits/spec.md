# File edits with a git-style diff

Status: done (v0.1.5, except "Later")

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

- 2026-12-11 (v0.1.5, part 3): done, except the "Later" item. Decisions and details:
  - Code: `src/edit.rs` (plans, refusals, atomic write, changed-on-disk check, backups,
    undo), `src/text/diff.rs` (the diff layout, using the `similar` crate), and
    `tool_edit`, `approve_edit` and `undo_cmd` in `src/ui/app.rs`. Both tools are in
    `tools::NAMES`, so claude's `--allowedTools`, the `steve mcp` relay, codex's
    up-front approval and the ACP and pi checks all include them.
  - Both tools take a `why` as well, shown as the note above the diff, like `run`.
  - Edits in one `edit_file` call apply in order, each to the text the ones before it
    left. Zero matches, several matches, an empty `old`, `old` equal to `new`, and a
    result equal to the file each give the agent an error that says what to do next.
  - Yes to all edits (a) is separate from yes to all for commands, and neither turns
    on the other. Switching the agent turns both off. Refusals and the changed-on-disk
    check still apply under yes to all edits.
  - Long diffs: a diff over 30 rows, or one taller than the screen, goes to scrollback
    whole before the question, so the user never approves rows they could not see. The
    live box then shows the first hunks and `┄ N more lines ┄ (the whole diff is
    above)`, and the record afterwards is one line. Under yes to all edits the record
    is the box collapsed to 30 rows.
  - Refusals use the same list claude may not read (claude::secret_reads), with
    symlinks and linked folders resolved first. Binary means a NUL byte or invalid
    UTF-8. A new file in a missing folder is refused, so steve never makes folders
    the user did not see.
  - Changed on disk: steve compares the whole contents (at most 1 MB) at apply time with
    what the diff was made from, which is stricter than mtime and size.
  - Writing: steve writes a temp file in the same folder, syncs it, renames it and
    syncs the folder. The file keeps its mode, and its owner through fchown. A file with
    other hard links, or one whose owner steve cannot set, is written in place so the
    links and owner stay.
  - Backups: `<shell state folder>/edits/NNNNNN.json` and `.old`, mode 600 in a 700
    folder, the last 20. Without the plugin they go to steve's own state folder.
    `/undo` shows the change from the current file back to the backup, asks, writes it
    with the same checks, and drops that backup, so a second `/undo` goes one edit
    further back. Undoing a file steve created removes it. The agent's next message
    says the user undid the edit.
  - Display: control characters show as ^X and invisible marks as <U+XXXX>; a tab is
    4 spaces. A changed last line without a newline gets a dim `\ no newline at end
    of file` row. Changed words in a line pair are in reverse video (pairs of up to 8
    lines that share at least half their words).
  - Atuin gets `edit <path>` with the note as its intent, only for an applied edit.
  - Not done: the "Later" item (`git diff --stat` after an approved run). CRLF files
    show without the `\r`, so a change of line endings alone shows as an identical
    line pair.
  - Tests: unit tests in `src/text/diff.rs` (hunks, gutter, widths, wide characters,
    escapes, new file, long-diff collapse, missing newline, word marks, long paths) and
    `src/edit.rs` (zero or many matches, refusals including linked folders, atomic
    write keeping the mode, symlinks and hard links, changed on disk, backups and undo).
    Regress r37 approve, r38 refuse with a reason, r39 yes to all edits (commands still
    ask), r40 `/undo` twice, r41 secret, binary and folder refusals, r42 changed on
    disk, r43 the screens at 80 and 140 columns.
- 2026-12-11, review fixes:
  - `/undo` checks the file a backup names like any edit path, so a planted backup
    record cannot write a secret file. steve's own config and state folders are
    refused too.
  - `apply` checks the path again just before writing, in case a folder was swapped
    for a link while the box was open.
  - A write that fails removes its backup, so the next `/undo` reaches the edit
    before. The footer gives the reason first ("permission denied; could not write
    …").
  - A path through a linked folder gets the "↪ follows the link" row (macOS's own
    /private links excepted), with the target cut in the middle. Backups keep the
    edit's `link` flag for `/undo`.
  - Whitespace-only changes are visible: in changed lines a tab shows as `→` and
    trailing spaces as `·`, and the whitespace marks stay. No-break and other unusual
    spaces, Unicode tag characters, Hangul fillers, U+061C and variation selectors
    show as `<U+…>`.
  - In files whose lines all end in CRLF, edits keep CRLF, so no mixed endings.
  - The diff's row count uses the width under the note's hook. The scrollback record
    is always the whole box, under yes to all edits too.
  - Still open: a change of line endings alone shows as identical lines, and the
    "Later" item is not done.
  - Tests: `review_fixes` in `src/edit.rs`, and `whitespace_only_changes_are_visible`
    and `hidden_text_is_shown` in `src/text/diff.rs`.
