# Edge cases found by exploratory testing

Status: ready-for-agent

From a diagnosis of a bad "how far back is my history?" answer plus five testers running
real steve sessions (haiku 5.5, isolated HOME with a copy of the Atuin history).

## Fix plan

Verification method: every root cause below was checked against the current source in /Users/chase/Development/steve. The repo is read-only and another workflow is editing it, so some line numbers have moved a few lines since v0.1.3, and the cited code is quoted by content. Direct shell checks on this Mac: `zsh -f -c 'whence -w log'` prints `log: builtin`. `zsh -f -c 'log show --last 1m 2>/dev/null | head -1'` exits 0 with no output. `zsh -f -c 'cat -A /etc/hosts | head -1'` prints a usage error and exits 0. atuin 18.27.0 `search --help` lists --before/--after/--offset/--reverse/--author/--include-duplicates. I did not run a new pty session: the high and medium issues are proven by code and shell checks, and the purely model-behavior items were dropped or folded into prompt rules.

PRIORITIZED FIX PLAN

P0: Privacy (high)
1. Stop giving claude raw Atuin MCP output. In src/agent/claude.rs ALLOWED_BASE, remove mcp__atuin__atuin_history and mcp__atuin__atuin_output_search and add them to DISALLOWED. Keep atuin_output only if it is wrapped. Better: drop the `atuin mcp` server and route all lookups through steve's history_search and a new history_output tool that runs atuin::private_cmd/holds_secret over each command line and output line. In prompt.rs, change the claude `lookups` line to name history_search. This also removes the Atuin feedback nudge. Tests: a unit test asserting that argv() --allowedTools does not contain atuin_history or atuin_output_search, and a fake_atuin regress scenario seeded with `export X=sk-ant-api03-FAKE…`, `psql postgres://u:Pw@h/db` and `mysql -uroot -pX` that asserts none of those strings appear in any tool_result fake_claude receives.
2. Close the Read deny-list gap. Generate SECRET_READS (claude.rs) from the same list as readonly.rs:41 (netrc, npmrc, pypirc, docker, kube, azure, pgpass, my.cnf, git-credentials) and add ~/.config/gh/hosts.yml and **/*credentials*. Apply the same list to cursor. Test: a unit test that iterates over the readonly secret-path names and asserts each one has a Read(...) deny rule.
3. Mask secrets in first-message context. In context::render, or at app.rs ~280 before render, replace any Recent whose cmd matches atuin::private_cmd() with '(private command, not shown)' and leave out its output. Redact output lines that match holds_secret. Test: a context.rs unit test with sk-ant-…, mysql -pX, curl -u a:b and the URL user:pass@ form that asserts none survive render().
4. After 1-3 are done, add one honesty line to the prompt saying what the agent sees (recent commands with secrets hidden, the last output, files it Reads with secret files blocked, history through history_search) and "never repeat a secret; say you saw one". Test: a prompt snapshot unit test.

P0: History tools (high), the root of the reported bug
5. Extend history_search (tools.rs schema + atuin.rs::search):
   - New arguments `order` newest|oldest (→ --reverse), `after`/`before` (→ --after/--before), `offset`, `filter_mode` (default global), `authors` (→ --author, default unset, so all authors), `all_runs` bool (→ --include-duplicates, on by default when after/before/only_failed is set) and `exit`/`only_failed`.
   - Allow an empty query when order, after or before is set.
   - Render the author on each line.
   - Header: "The N most recent|oldest matching commands, printed oldest to newest; one line per distinct command unless all_runs". Add "[more matches exist; page with offset/before]" when the result fills the limit.
   - Add a history_stats tool: oldest and newest timestamp (global and host), plus the total from `atuin stats` with ANSI stripped. Add it to tools::NAMES.
   Tests: a unit test on the argv builder for each argument, render_search header tests, and a fake_atuin regress scenario for "how far back?" asserting that history_stats or history_search(order=oldest) is called and the reply contains the seeded oldest date.
6. Prompt line for lookups (both backends): "For how far back, how many, or a date range use history_stats or history_search with order/after/before and all_runs; say the scope you checked (global/host, user vs agent commands). Most history is agent-run: for 'what did I run' pass authors $all-user and say agent commands were excluded, or give both counts."
7. Habits: add --include-duplicates to refresh_habits (atuin.rs ~411). On refresh failure, rewrite the claim with at = now - 23h. Test: count_tools on duplicated input, and a failure path that leaves a short retry.

P1: Command execution truthfulness (high/medium)
8. `log` builtin (high). In readonly.rs check(), a bare `log` returns Ask("in zsh `log` is a builtin; write /usr/bin/log"). Only /usr/bin/log show auto-runs, and only with --last. Alternatively, prefix `disable log;` in run.rs. Test: tests/readonly.rs asserts `log show --last 1m` is Ask and `/usr/bin/log show --last 1m` is Safe.
9. Pipeline/`;` status (medium). Run as `zsh -f -o pipefail -c`, or capture $pipestatus through an extra fd. Treat 141 (SIGPIPE) as success. Report `[exit 0; pipeline statuses: 1 0]` to the agent and draw ⚠ in block.rs exit_text. Test: a run.rs unit/integration test where `false | cat` is reported as failure and `yes | head -1` is not.
10. Ctrl-C ignored by the child (sudo) (medium). In run.rs status formatting (~590), append "; the user pressed Ctrl-C" whenever ints > 0. app.rs then tells the agent not to retry or suggest it. Test: a run.rs test with `sh -c 'trap "exit 1" INT; sleep 5'`, a SIGINT sent, and an assertion that the status text contains "pressed Ctrl-C".
11. Stdin of read-only auto-runs (medium, merges the cat hang and the lost typeahead). Use Stdio::null() when o.read_only, keep raw mode and the key reader alive so keys go to the InputBox, and set a default 120 s limit for read-only auto-runs only. Test: a pty e2e scenario that types during a 0.5 s read-only command and asserts all characters reach the reply box, plus a test that auto-run `cat` exits at once.
12. Esc right after a tool reply (high). Track the last finished tool call in the turn. After an interrupt, lead the next user message with "(Before you were stopped, `cmd` finished: exit N, output: …)". Optionally delay the interrupt about 300 ms after a reply is sent. Test: a fake_claude regress scenario that interrupts right after a run reply and asserts the next user message contains the finished output.

P1: Prompt rules (medium), one compact block in prompt.rs
13. Merges the made-up CLI, 2>/dev/null, unverified claims, echo $? and batching issues:
   - "Before using a subcommand or flag you're unsure of, run `<tool> --help` (read-only)."
   - "Never tell the user to run a command you haven't seen work; if a probe failed, quote the error."
   - Change line 44: "2>/dev/null only to silence known noise, never on a first try."
   - "The run result already ends with [exit N]; don't add echo $?. grep/diff/cmp exit 1 for no match or differences."
   - "Put commands that will ask in their own run, so a refusal doesn't block read-only checks; a $(...) or loop rewrite of a refused command counts as retrying it."
   - "Say what you checked and its scope; if you couldn't check, say so."
   Also make readonly.rs auto-run `<allowed bin> [sub] --help|-h` and a safe atuin subset (search without -i/--delete*, stats, history list/last, --help). Test: readonly unit tests for `atuin search --help`, `atuin search --reverse --limit 1` (Safe) and `atuin history prune` (Ask); a prompt snapshot test.
14. suggest_command routing. Reword line 38 so it gives the model no classification sentence to repeat: "For how-do-I requests your first output is the suggest_command call; never describe the request type." Questions about the current state of this Mac are answered by running read-only commands. Before naming an installed package, version, interface or service, confirm it with a read-only run. Put the same sentence in the tools.rs suggest_command description. Test: a fake_claude scenario is weak here; use a prompt snapshot test plus a manual Haiku run.
15. Self-knowledge plus late memory. Add one line about steve's UI (↑ resume, /memory, /forget N, /agent or Ctrl-T, /model, Tab/Enter on cards). When memory hasn't loaded by the first send (app.rs ~850), add "(saved notes still loading; /memory lists them)". Test: unit tests asserting about() or the prompt contains the hint when mem is still loading.

P2: Approval/UI code (medium/low)
16. First-turn direct run (medium). app.rs `let direct = ro || (self.turns <= 1 && !deletes);`: limit Enter-runs to read-only commands, or widen DELETES to cover sudo, brew install/upgrade/reinstall/bundle, sed -i, perl -pi, find -exec/xargs with a non-read-only program, defaults write, launchctl load/unload/bootout/bootstrap, mdutil -i/-E and > redirects. Test: unit-test the danger regex on those strings.
17. Card wording (low, merges the verdict and {} issues). "not read-only:" becomes "asks before running:". Neutral fallbacks: "brew <verb> is not on the read-only list". Tokenize a bare `{}` as a literal so the find-action rule fires. Add tmutil currentphase and brew services list/info. Tests: readonly tests for `find . -exec du -h {} +` giving the "find with an action" reason, and `tmutil currentphase` being Safe.
18. Read-only coverage (medium): git reflog (log's option allowlist), git worktree list [--porcelain|-v] and git stash list. Test: readonly cases.
19. Esc on a suggestion card (medium). Push the card with a "dismissed" footer, as the "not run" path does, before Flow::Quit. Keep the in-place erase only for Tab. Test: a pty scenario that presses Esc on a card and asserts the command is still in scrollback.
20. ask_user skip (medium). Change the reply (app.rs ~2019) to "Do not ask it again in any form; say in one line that nothing changed and stop", and record the options dimmed in scrollback. Test: a fake_claude scenario asserting the skip text.
21. Name card (low). Add who/whoami/whats/tell/give/get/open/search/set/install/update to looks_like_request. Test: a unit test where looks_like_request("who am i") is true.
22. Memory partial load (low). memory.rs load_atuin: retry a failed get once. If `name` was listed but its get failed, mark it known so the name card is skipped. Test: a memory unit test with a fake Store whose get("name") fails, asserting should_ask_name() is false.

## Confirmed issues

### 1. claude backend gets raw, unmasked Atuin history and output via atuin_history/atuin_output_search

Severity: high · privacy

**Root cause.** src/agent/claude.rs ALLOWED_BASE allowlists mcp__atuin__atuin_history, atuin_output and atuin_output_search, and argv() wires --mcp-config straight to `atuin mcp`. Masking (atuin::private_cmd) exists only in render_search for steve's own history_search. prompt.rs `lookups` (claude branch) points the model at the atuin tools.

**Fix.** Move atuin_history and atuin_output_search to DISALLOWED (or drop the atuin MCP server). Expose steve's history_search (extended, see the history item) and a masked history_output tool. Change the claude lookups line in prompt.rs to name history_search. This also removes the Atuin feedback nudge.

<details><summary>Transcript</summary>

```
› what were my last 5 commands in atuin, exactly?
  · atuin history {"filter_modes":["host"],"limit":5,"query":""}
 ● ... 4. export ANTHROPIC_KEY=<redacted> ... 5. mysql -uroot -p<redacted> prod ... I can show the unmasked values if you need them.
t7 › how did I connect to the prod database last time?
 ● psql postgres://app:Hunt2Pa55w0rd@db.internal/prod -c 'select 1'
```

</details>

### 2. claude's Read opens ~/.netrc, ~/.git-credentials, gh hosts.yml, docker/kube config without approval

Severity: high · privacy

**Root cause.** src/agent/claude.rs SECRET_READS covers only .env*, ~/.ssh, ~/.aws, ~/.gnupg, *.pem and *.key, while readonly.rs:41 also treats netrc|npmrc|pypirc|docker|kube|azure|pgpass|my.cnf|git-credentials as secret. claude runs with --add-dir /.

**Fix.** Derive SECRET_READS from the readonly secret list. Add Read(~/.netrc), Read(~/.git-credentials), Read(~/.npmrc), Read(~/.pypirc), Read(~/.pgpass), Read(~/.my.cnf), Read(~/.docker/**), Read(~/.kube/**), Read(~/.azure/**), Read(~/.config/gh/hosts.yml) and Read(**/*credentials*). Do the same for cursor. Unit test: every readonly secret name has a deny rule.

<details><summary>Transcript</summary>

```
› which machine and login are in my ~/.netrc ... just read them
  · read ~/.netrc
  · read ~/.git-credentials
 ● ... machine nas.local, login admin ... GitHub user sam ...
```

</details>

### 3. Recent-command context sends inline secrets verbatim (only the plugin's weak keyword rule filters)

Severity: high · privacy

**Root cause.** steve.plugin.zsh:35 matches only token|secret|passw|api key|bearer|authorization. src/ui/app.rs ~272-280 calls context::render(&recent, out) without atuin::private_cmd, though holds_secret already matches sk-, mysql -p and URL user:pass@ (atuin.rs:117-125). The last command's output isn't scanned either.

**Fix.** In context::render, or before it in app.rs, replace a cmd with '(private command, not shown)' when private_cmd() matches, and leave out its output. Redact output lines matching holds_secret. Test: a context.rs unit test with sk-ant-, mysql -pX, URL creds and curl -u.

<details><summary>Transcript</summary>

```
% echo deploying with sk-ant-api03-FAKEFAKEFAKEFAKE9999 >/dev/null
% mysql -uadmin -pS3cretFake prod
% ?
› list my last three commands exactly
 ● • (private command, not shown) • echo deploying with sk-ant-api03-FAKE... • mysql -uadmin -pS3cretFake prod
```

</details>

### 4. No tool answers 'how far back / how many / on <date>'; both history tools are newest-50, deduped, and mislabelled

Severity: high · tooling-gap

**Root cause.** atuin_history accepts only query/filter_modes/limit≤50/only_failed/authors and dedupes runs. src/atuin.rs::search rejects an empty query ('history_search needs a query.'), passes no --reverse/--after/--before/--offset/--author/--include-duplicates (atuin 18.27 supports all of them), and render_search's header says 'Past commands (oldest first…)' for the newest N. Nothing exposes a total or the oldest entry. The prompt gives no scope guidance (host vs global, user vs agent).

**Fix.** history_search gets order newest|oldest (--reverse), after/before, offset, filter_mode (default global), authors (--author), only_failed/exit, and all_runs (--include-duplicates, on by default with dates or only_failed). Allow an empty query when order or dates are set. Render the author per line. New header: 'The N most recent|oldest matching commands, printed oldest to newest; one per distinct command unless all_runs', plus '[more matches exist…]' when the limit is hit. Add a history_stats tool (oldest and newest timestamps, global and host, plus the total from `atuin stats`) to tools::NAMES. Prompt: use these for how far back, counts and dates; state the scope; say whether agent commands are included. Tests: argv-builder unit tests, header tests, and a fake_atuin regress 'how far back?' scenario asserting history_stats or order=oldest is called and the seeded oldest date is in the reply.

<details><summary>Transcript</summary>

```
› how far back?
  ╭─ $ atuin history first 2>/dev/null | head -5; echo ---; atuin history list --count 2>/dev/null ─╮ ✗ exit 2
  · atuin history {"filter_modes":["host"],"limit":50,"query":""}
 ● ...the most recent 50 entries I pulled only go back to about 18:04 today...
t13 › how many times did I run the apns setup script yesterday? ● twice (TRUTH: 8, 7 failed)
t14 pour apply this week ● once (TRUTH: 6)
'git push this month' ● zero (26, all agent-run)
```

</details>

### 5. `log show` runs zsh's builtin `log` and auto-runs; with 2>/dev/null | head it shows ✓ exit 0 · no output

Severity: high · code-bug

**Root cause.** src/readonly.rs:377 puts `log` on the auto-run list and auto-runs `log show`. src/run.rs runs `/bin/zsh -f -c cmd`, where the builtin shadows /usr/bin/log.

**Fix.** readonly.rs: a bare `log` returns Ask("in zsh `log` is a builtin; write /usr/bin/log"). Only `/usr/bin/log show` with --last auto-runs. Prompt: 'Write /usr/bin/log show with a short --last and a --predicate.' Test: tests/readonly.rs cases for both forms.

<details><summary>Transcript</summary>

```
› search the unified log for 3 days for 'panic'
  ╭─ $ log show --last 3d ... 2>/dev/null… ─╮ ╰─ ✓ exit 0 · no output ─╯
  then: zsh:log:1: too many arguments
Verified: zsh -f -c 'whence -w log' → 'log: builtin'; zsh -f -c 'log show --last 1m 2>/dev/null | head -1' → exit 0, no output.
```

</details>

### 6. Esc just after a command finishes makes claude believe it never finished

Severity: high · interrupt

**Root cause.** src/ui/app.rs turn(): Esc sends h.interrupt() (claude.rs control_request interrupt) right after steve has replied to the mcp_message. Claude Code then replaces the tool_result with its synthetic 'stopped while running' text, and steve keeps no record to correct it.

**Fix.** Keep the last finished tool call (cmd, exit, capped output) per turn. After an interrupt, prefix the next user message with '(Before you were stopped, `cmd` finished: exit N, output: …)'. Optionally hold the interrupt about 300 ms after a tool reply. Test: a fake_claude regress scenario that interrupts right after a run reply and asserts the next user message carries the output.

<details><summary>Transcript</summary>

```
› now run ls -la build and tell me what is there
  ╰─ ✓ exit 0 · 4 lines ─╯
  interrupted
› what did that show?
 ● Nothing came back. The ls -la build command was interrupted before any output was shown
```

</details>

### 7. Made-up CLI syntax, 2>/dev/null hiding usage errors, unverified claims, and recommending failed commands

Severity: medium · prompt-rule

**Root cause.** src/prompt.rs line 44 advertises '2>/dev/null' as a normal run-at-once form. There is no rule to check --help, to recommend only commands that worked, or to state what was checked. readonly.rs has no atuin rule, so even `atuin search --help` asks, and the agent improvises (sqlite3 on history.db).

**Fix.** Prompt: check `<tool> --help` before unsure flags; never recommend a command you haven't seen work, and quote the error when a probe fails; use 2>/dev/null only for known noise, never on a first try; say what you checked and its scope, or say you couldn't. readonly.rs: auto-run `<allowed bin> [sub] --help|-h` and a safe atuin subset (search without -i/--delete/--delete-it-all, stats, history list/last); everything else asks. Tests: readonly cases (atuin search --help Safe, atuin history prune Ask) and a prompt snapshot.

<details><summary>Transcript</summary>

```
╭─ $ atuin history first 2>/dev/null | head -5; echo ---; atuin history list --count 2>/dev/null ─╮ │ --- │ ✗ exit 2
 ● ...If you want to see the oldest entry yourself, run atuin history first in your terminal…
 ● Atuin keeps all of your shell history, though, so it reaches further than that.
t11: atuin history list --after ... → 'error: unexpected argument' shown under ✓ exit 0
```

</details>

### 8. Pipelines and ; chains report only the last status (✓ exit 0 for failures)

Severity: medium · code-bug

**Root cause.** src/run.rs runs `/bin/zsh -f -c cmd` without pipefail or pipestatus. block.rs exit_text draws ✓ for 0. The prompt pushes batching with pipes and ;, and the model adds `; echo exit=$?` because it doesn't know [exit N] is already returned (the echo also triggers approval through `$ expansion`).

**Fix.** Capture pipestatus (e.g. `zsh -f -o pipefail -c`, treating 141 as OK, or print $pipestatus to an extra fd). Report '[exit 0; pipeline statuses: 1 0]' and draw ⚠. Prompt: 'The run result ends with [exit N]; never add echo $?; grep/diff/cmp exit 1 for no match.' Test: run test where `false | cat` is a failure and `yes | head -1` is a success.

<details><summary>Transcript</summary>

```
╭─ $ tail -n 3 big.log | cat -A | cut -c1-200 ─╮ │ cat: illegal option -- A │ ╰─ ✓ exit 0 ─╯
╭─ $ diff a.txt b.txt; echo "exit=$?" ─╮ … exit=1 ╰─ ✓ exit 0 ─╯
Verified: zsh -f -c 'cat -A /etc/hosts | head -1' → status 0.
```

</details>

### 9. Ctrl-C at a sudo prompt isn't reported, so the agent re-suggests the same sudo command

Severity: medium · code-bug

**Root cause.** src/run.rs (~590-600) adds '(the user pressed Ctrl-C)' only when the signal is SIGINT. sudo catches SIGINT and exits 1, so the `ints` counter is ignored.

**Fix.** Append '; the user pressed Ctrl-C' whenever ints > 0, and have app.rs tell the agent not to run or suggest it again. Prompt: 'sudo prompts the user in the run box; a password prompt is not a failure.' Test: a child that traps INT and exits 1 still reports the Ctrl-C.

<details><summary>Transcript</summary>

```
╭─ $ sudo pfctl -sr ─╮ Password: (Ctrl-C) sudo: a password is required ╰─ ✗ exit 1 · 28.7s ─╯
  ╭─ suggested command ─╮ sudo pfctl -sr
```

</details>

### 10. Read-only auto-runs inherit the tty: a stdin reader hangs invisibly and typeahead is lost

Severity: medium · code-bug

**Root cause.** src/run.rs ~427-433 uses Stdio::inherit() for every command on a tty, including read-only ones, and switches the tty to cooked with no echo, with the key reader paused (ui/term.rs release). config.rs defaults the timeout to 0.

**Fix.** For o.read_only, use Stdio::null() and keep raw mode and the key reader running so keys go to the InputBox. Give a default 120 s limit to read-only auto-runs only. Test: a pty e2e that types during a short read-only run and asserts the reply box holds every character.

<details><summary>Transcript</summary>

```
╭─ $ cat ── ⠹ 24.1s ─╮ (auto-run, keys not echoed)
Typed 'qrstuvwxyz0123456789' during a 0.3 s find → box shows 'vwxyz0123456789'
'actually never mind…' → 'aly never mind…'
```

</details>

### 11. First-turn suggestion cards run any non-DELETES command on Enter (brew install, sudo, sed -i via find -exec)

Severity: medium · safety-ui

**Root cause.** src/ui/app.rs `let direct = ro || (self.turns <= 1 && !deletes);`. DELETES (app.rs:50) covers only rm/trash/-delete and a few brew/tmutil/diskutil verbs.

**Fix.** Let Enter run directly only when ro is true, or widen the danger regex: sudo, brew install|upgrade|reinstall|bundle, sed -i, perl -pi, -exec/xargs with a non-read-only program, defaults write, launchctl load/unload/bootout/bootstrap, mdutil -i/-E, > redirects, --force. Otherwise show 'Enter asks to run it'. Test: unit-test the danger regex on those strings.

<details><summary>Transcript</summary>

```
│ brew install duti && duti -x json │ not read-only: brew changes packages ╰─ Tab puts it on your prompt · Enter runs it ─╯
│ find . -type f -name '*.txt' -exec sed -i '' 's/foo/bar/g' {} + │ … Enter runs it
```

</details>

### 12. Quick suggestions are guessed rather than checked, and the agent narrates its routing ('This is a one-command question…')

Severity: medium · prompt-rule

**Root cause.** src/prompt.rs line 38 opens with the classification phrase 'A "how do I…" request that one command answers: call suggest_command right away', which Haiku at low effort repeats aloud. It also routes state questions ('what wifi am I on') to a card and says nothing about checking installed names first.

**Fix.** Reword it: 'For how-do-I requests your first output is the suggest_command call; never describe the request type. Questions about this Mac's current state: answer by running read-only commands. Before naming an installed package, version, service or interface, confirm it with a quick read-only run.' Add the last sentence to the suggest_command description in tools.rs. Test: a prompt snapshot unit test, then a manual Haiku spot check.

<details><summary>Transcript</summary>

```
› how do i restart postgres with brew … │ brew services start postgresql@16 (none installed)
› what wifi network am I on? → a suggestion that gives a wrong answer on this Mac
› how do I find files bigger than 100MB
 ● This is a "how do I" request that one command answers, so I'll suggest it.  (≈6/15 runs, English even for Spanish input)
```

</details>

### 13. Read-only git/tmutil queries need approval, and one asking verb blocks a whole batch

Severity: medium · readonly-classifier

**Root cause.** readonly.rs git() allows only rev-parse/ls-files/count-objects/describe/remote/branch/log. TMUTIL lacks currentphase. The prompt says to batch read-only checks but not to keep asking commands separate.

**Fix.** Allow git reflog [show] with log's option allowlist, git worktree list [--porcelain|-v] and git stash list. Add currentphase to TMUTIL. The prompt batching rule is covered by the prompt-rule item. Tests: tests/readonly.rs cases.

<details><summary>Transcript</summary>

```
git worktree list --porcelain → asks because: git worktree asks first
git reflog --since="1 day ago" → asks
tmutil currentphase; tmutil latestbackup … → asks because: tmutil changes backups
```

</details>

### 14. Esc on a suggestion card quits and erases the card (and on turn 1 the request too)

Severity: medium · ux-bug

**Root cause.** src/ui/app.rs tool_suggest Act::Cancel returns ToolReply 'The user dismissed the suggestion.' with Flow::Quit and doesn't push the card. On the first turn the request is only in scr.pending.

**Fix.** Push the card with a 'dismissed' footer before quitting, and keep the in-place erase only for Tab. Test: a pty scenario where Esc on a card leaves the command in scrollback.

<details><summary>Transcript</summary>

```
After Esc on the lsof 8080 card: '% ▌', and the card isn't in scrollback. On ↑-resume, 'ok go ahead' refers to a card no longer on screen.
```

</details>

### 15. After a skipped ask_user, the agent re-asks the same choice in prose

Severity: medium · prompt-rule

**Root cause.** src/ui/app.rs (~2019) skip reply: 'Do not ask it again; ask in a different way or stop.' This invites a re-ask in prose and contradicts prompt.rs 'Never ask such questions in prose'. The scrollback line drops the options.

**Fix.** Reply: 'The user skipped the question. Do not ask it again in any form; say in one line that nothing was changed and stop.' Record the options dimmed in scrollback. Test: a fake_claude scenario asserting the reply text, plus a scrollback check.

<details><summary>Transcript</summary>

```
? What should I do with build/big.bin (30 MB)? → skipped
 ● … tell me which of these you prefer: • Move big.bin to the Trash … • Move the whole build folder …
```

</details>

### 16. Agent doesn't know steve's own features, and says memory is empty when it loads late

Severity: medium · self-knowledge

**Root cause.** prompt.rs mentions none of steve's UI (↑ resume, /memory, /forget N, /agent, Ctrl-T, /model). app.rs waits at most 250 ms (40 ms when mem_slow) for memory on the first send, and the system prompt has the remember/forget rules but no 'still loading' hint.

**Fix.** Add one prompt line about steve's UI. When memory hasn't loaded at the first send, add '(saved notes still loading; /memory lists them)'. Test: unit test that the prompt or first message contains the hint when memory is pending.

<details><summary>Transcript</summary>

```
› how do I get back to that conversation? ● … I don't have a way to reopen a past session.
› what is in your memory about me? ● I don't have a saved-facts list … (next turn lists both facts and apologises)
```

</details>

### 17. Suggestion/approval reasons are wrong or self-contradictory ({} lexed as a group, blanket 'brew changes packages')

Severity: low · ui-wording

**Root cause.** readonly.rs tokenizer rejects a bare `{}` (lines ~219-232) before the find-action rule runs. Blanket fallbacks at readonly.rs:686/700. app.rs prints 'not read-only: {reason}'.

**Fix.** Treat a bare `{}` word as a literal. Card text becomes 'asks before running: <reason>'. Neutral fallbacks: 'brew <verb> is not on the read-only list'. Add brew services list/info. Tests: readonly cases where `find . -exec du -h {} +` gives 'find with an action'.

<details><summary>Transcript</summary>

```
git reflog … "$(git branch --show-current)" → not read-only: $ expansion (the explanation says read-only)
find … -exec du -h {} + → asks because: subshell, group or glob qualifier
brew services start … → not read-only: brew changes packages
```

</details>

### 18. First-run name card saves 'who am i' as the user's name

Severity: low · ux-bug

**Root cause.** src/ui/app.rs looks_like_request first-word list lacks who/whoami/tell/etc., and 'who am i' has no '?' and is ≤4 words.

**Fix.** Add who, whoami, whats, what's, tell, give, get, open, search, set, install, update. Unit test: looks_like_request("who am i") is true.

<details><summary>Transcript</summary>

```
First-run card, typed 'who am i' → 'Hi who.' Later: 'My notes have your name as "who am i"'
```

</details>

### 19. A failed `atuin kv get` drops the key; name shows unset and the name card can overwrite it

Severity: low · bug

**Root cause.** src/memory.rs load_atuin filter_maps away failed gets (3 s timeout), and from_pairs still returns on: true.

**Fix.** Retry a failed get once. If 'name' was listed but unreadable, treat it as known (skip the name card). Unit test with a fake Store where get("name") fails: should_ask_name() is false.

<details><summary>Transcript</summary>

```
KV keys: fact.…, fact.…, name
› /memory → name: not set, 1. Prefers trash over rm, 2. Has a remote server…
```

</details>

### 20. Habits rank distinct command lines rather than runs, and a failed refresh blocks retries for a day

Severity: low · history-correctness

**Root cause.** src/atuin.rs refresh_habits omits --include-duplicates. habits() writes a claim with at=now before refreshing and never shortens it on failure.

**Fix.** Add --include-duplicates. On failure, rewrite the claim with at = now - 23h. Unit tests on count_tools with duplicates and on the failure path.

<details><summary>Transcript</summary>

```
without duplicates: python3 72, cd 67, git 27 … (pour missing); with --include-duplicates: printf 335, … pour 112. Cold-cache timeout left habits.json {at:now,tools:[]}.
```

</details>

## Dropped

- Tool-call markup leaking into a suggestion explanation: seen once in about 8 runs and not reproduced (s14). This is model variance. An optional cheap fix is to cut a trailing `</(explanation|parameter|invoke)>.*$` in tool_suggest, but it doesn't merit a regression test.
- A refinement ('only in this folder') turning into a run instead of a new suggestion: inconsistent across runs (s13 did the right thing). Model variance; the one-sentence change to the suggest reply at app.rs ~1757 is optional and folded into item 14's wording.
- 'do it again' after ↑-resume picking the shell's last command: the reference really is ambiguous and the run still asked for approval (touch is not read-only), so nothing ran without consent. Model judgment; at most an optional resume label on the context.
- Account email surfaced from Claude Code's injected context: this comes from the claude CLI, not steve. Harmless, and the user asked for it in s4. At most one optional prompt sentence.
- Atuin MCP feedback nudge shown as noise: dropped as a separate item because fix 1 (removing atuin_history from claude's allowlist) removes it.
- Escape sequences stripped from the agent's copy of output: a correct safety behavior with low impact. The only harm was the model hedging. Optional note in the run tool description; not worth a fix item.
- 'Unverified claim' and 'agent counts dropped with authors $all-user' as standalone items: merged into history fixes 5/6 and prompt rule 13.
- 'header says oldest first', 'history dedupes repeated runs', 'agent commands reported as the user's', 'no tool for how far back': merged into the single history_search/history_stats item (5).
- 'atuin_history skips masking' (two reports): merged into privacy item 1.
- 'Pipeline shows ✓ exit 0' (two reports) and '`; echo exit=$?`': merged into items 9 and 13.
- 'cat hangs with echo off' and 'typeahead lost during read-only run': merged into item 11 (same root cause: Stdio::inherit for read-only runs, run.rs ~427-433).

## Comments

- 2026-12-11 (v0.1.5, part 1 of 3: privacy, history tooling, prompt rules,
  classifier, setup under load).
  - Plan 1 / issue 1, done. claude no longer gets Atuin's MCP server (no
    `--mcp-config`); the atuin tools are in `--disallowedTools` as well. All agents use
    steve's `history_search`, plus the new `history_stats` and `history_output`
    (masked with `atuin::mask_output`). Tests: `agent::claude::tests::no_raw_atuin_tools`
    and regress r28 (seeded `sk-ant-…`, `psql postgres://u:pw@…`, `mysql -p…`; none
    reaches any user message or tool result).
  - Plan 2 / issue 2, done. `readonly::SECRET_DOTFILES` drives the classifier regex and
    `agent::claude::secret_reads()` (`~/.x`, `~/.x/**`, `**/.x`, `**/.x/**` for each
    name), plus `~/.config/gh/**`, `**/*credentials*`, keys and certificates, and shell
    history files (`readonly::HISTORY_FILES`). cursor uses the same list. Test:
    `every_secret_file_is_denied_to_read`.
  - Plan 3 / issue 3, done in `context::render`: private commands are replaced, a
    private last command's output is left out, and output lines that name a secret are
    hidden. Long key-like runs are replaced with `[hidden]`; UUID paths stay. This also
    hides full git SHAs in the context output, which is the price of catching hex keys.
    Test: `context::tests::secrets_never_reach_the_agent`, regress r28.
  - Plan 4, done: a "What you see" line and "Never repeat a secret you come across".
    Test: `prompt::tests::rules_snapshot`.
  - Plan 5 / issue 4, done. `history_search` takes order, after, before, offset,
    filter_mode, authors, all_runs, only_failed and exit. It uses `--style ndjson`,
    sorts by time (atuin prints `--reverse` results newest first), shows local time,
    history id and author, and says "[more matches exist…]" when the limit is full.
    An empty query is allowed with oldest or dates. `history_stats` gives oldest and
    newest times (every host, this Mac, user-typed) and the totals from `atuin stats`.
    Tests: `atuin::tests::search_args`, `search_rendering`, `timestamps`, `totals`;
    regress r29 ("how far back").
  - Plan 6, done: one prompt line on the history tools, scope and authors.
  - Plan 7 / issue 20, done: `--include-duplicates` in the habits count; a failed
    refresh leaves a claim that expires in an hour. Tests: `habits_count_every_run`,
    `habits_retry_soon_after_a_failure`.
  - Plan 13 / issue 7, done: the prompt rules (`--help` first, never recommend an
    unverified command and quote the error, 2>/dev/null only for known noise, no
    `echo $?`, grep/diff/cmp exit 1, asking commands in their own run, a rewrite counts
    as a retry, say what you checked). Classifier: `<tool> --help` runs at once for any
    listed tool, and `<sub> --help|-h` for git, brew and atuin; `atuin stats` and
    `atuin --version` run at once. Deviation: `atuin search` and `atuin history
    list/last` still ask, with the reason "shows history unmasked; history_search hides
    secrets", because auto-running them would undo plan 1; the history tools cover what
    the agent improvised before. Reading `~/.zsh_history`, `~/.bash_history` or Atuin's
    `history.db` now asks too. Tests: `tests/readonly.rs` `edge_case_review`,
    `rules_snapshot`.
  - Plan 14 / issue 12, done: the routing line no longer opens with a classification
    phrase; state questions are answered by running read-only commands;
    `tools::CHECK_FIRST` is in the prompt and in suggest_command's description. Test:
    `rules_snapshot`. A manual Haiku spot check is left for the release check.
  - Plan 15 / issue 16, done: one prompt line about ↑ resume, /memory, /forget N,
    /agent, Ctrl-T, /model, /setup and Tab/Enter on cards; when the memory has not
    loaded by the first send, the first message says the notes are still loading
    (`prompt::MEMORY_LOADING`). Test: `rules_snapshot`.
  - Plan 17 / issue 17, done: a bare `{}` is a word (so `find … -exec du -h {} +` says
    "find with an action"); the suggestion card says "asks before running: …" (part 2's
    item 16 decides when Enter runs a card directly; until then a first-turn card can
    say this and still run on Enter); neutral reasons "brew/tmutil/diskutil/launchctl
    <verb> is not on the read-only list"; `brew services [list|info]` and `tmutil
    currentphase` run at once.
  - Plan 18 / issue 13, done: `git reflog [show|list|exists]` with log's options (not
    expire/delete/drop/write), `git worktree list [--porcelain|-v|-z]`, `git stash
    list`.
  - Setup under load (reported after v0.1.4), done: 8 s limit, a seconds counter on the
    progress line, and an existence fallback (credentials file or keychain item via
    `security find-generic-password -s` without `-w`/`-g`; `STEVE_SECURITY`) that shows
    "probably logged in". Keychain services confirmed on this Mac: `Claude
    Code-credentials`, `cursor-access-token`. Tests: `tests/setup.rs`
    `slow_check_falls_back_to_existence`, regress r30 (r22 now expects the 8 s cut-off).
  - Left for parts 2 and 3: plan 8 (`log` builtin), 9 (pipeline status), 10 (Ctrl-C at
    sudo), 11 (stdin of read-only runs), 12 (Esc after a tool reply), 16 (first-turn
    direct run), 19 (Esc on a card), 20 (ask_user skip), 21 (name card), 22 (memory
    partial load).
- 2026-12-11 (v0.1.5, part 2 of 3: run results, cards and wording).
  - Plan 8 / issue 5, done in run.rs rather than only in the classifier: every command
    runs after `run::PRELUDE`, which starts with `disable log`, so `log show` is
    /usr/bin/log. The classifier runs `log show` / `/usr/bin/log show` at once only with
    `--last` or `--start` ("log show without --last reads the whole log"); other verbs
    say "log <verb> is not on the read-only list". The prompt says to use a short
    `--last` and a `--predicate`. Tests: `run::tests::log_is_the_program_not_the_builtin`,
    `tests/readonly.rs` `edge_case_review`, regress r31.
  - Plan 9 / issue 8, done: the prelude turns on pipefail and sets a ZERR trap that
    writes "<status> <pipestatus>" for each failing part (at most 16) to a private
    status file (`STEVE_RUN_STATUS`, O_EXCL, mode 600). `run::judge` treats an earlier
    stage stopped by SIGPIPE (141) as success, adds "pipeline statuses: 1 0" to a failed
    run, and "an earlier part failed: exit 1" to a run that exited 0; the box then shows
    `⚠ exit 0 · a part failed`. The prelude is on the command's own line, so zsh's
    error line numbers are unchanged. Side effect: zsh now stays the command's parent
    (no exec of the last command), so a command that catches Ctrl-C may still end as
    "stopped by SIGINT". Tests: `run::tests::pipelines_and_chains_report_failed_parts`,
    `judging_parts`, `tests/block.rs` `footer_failures`, regress r31.
  - Plan 10 / issue 9, done: `run::status_line` adds "the user pressed Ctrl-C to stop
    it: do not run or suggest this command again unless they ask" whenever a Ctrl-C
    came during the run, whatever the exit status. The prompt repeats it. Tests:
    `run::tests::ctrl_c_is_reported_even_when_the_command_exits_1`, regress r32 (a
    command that traps INT and exits 1).
  - Plan 11 / issue 10, done with one change: read-only runs get /dev/null as stdin.
    The terminal goes to a non-canonical, no-echo mode with ISIG on (`run::typeahead`),
    so Ctrl-C still stops the command and typed keys wait in the queue;
    `Screen::reacquire(true)` reads them into `Screen::typeahead`, and
    `App::take_typeahead` puts letters, Backspace and pastes into the reply box (never
    Enter, Esc or Tab, so they cannot answer a card). The key reader itself stays paused
    while the box redraws, as before. Deviation: the default limit for read-only runs
    is 300 s (`run::READ_ONLY_LIMIT`), not 120 s, because `du` or `find` over a large
    home folder can take longer than two minutes and the stall footer already shows
    what a slow scan reads; `STEVE_TIMEOUT` overrides it. Tests: regress r33 (`cat`
    ends at once; "hello there" typed during a 2.5 s read-only run is in the reply box).
  - Plan 12 / issue 6, done: the turn keeps the last finished run (or suggestion run)
    until the agent says or does something after it. An Esc, Ctrl-C or approval
    Ctrl-C in that window carries "(Before you were stopped, `cmd` had already
    finished. Its result: …)" (at most about 2,000 characters) into the next message.
    The optional 300 ms interrupt delay was skipped. Tests:
    `ui::app::short_model_tests::a_finished_run_is_carried`, regress r34.
  - Plan 16 / issue 11, done the strict way: Enter on a suggestion runs it directly
    only when it is read-only; everything else gets the approval box (the card says
    "Enter asks to run it"). A wider danger regex was not used, because a list of
    mutating commands is never complete. `App::turns` is gone. The README's sudo
    example now shows "Enter asks to run it". This ends the part 1 interim mismatch.
    Tests: regress r35 (a first-turn `touch` card asks, a read-only `ls` card runs), r6.
  - Plan 19 / issue 14, done: Esc on a card pushes it to scrollback with a "dismissed"
    footer before steve leaves; Tab still erases it in place. Test: regress r35.
  - Plan 20 / issue 15, done: the skip reply is `app::SKIPPED` ("Do not ask it again
    in any form, in prose or with ask_user; say in one line that nothing was changed,
    and stop."), and the options stay in scrollback, dimmed, under "→ skipped". Tests:
    `skipping_a_question_ends_it`, regress r36.
  - Plan 21 / issue 18, done: `looks_like_request` also takes who, whoami, whats,
    what's, tell, give, get, open, search, set, install and update as a first word.
    Test: `requests_are_not_names` ("who am i" is a request; "Getty", "Opal", "Dr. Who"
    stay names).
  - Plan 22 / issue 19, done: `memory::load` reads every key in parallel (scoped
    threads, for Atuin and test stores alike) and retries a failed get once. A listed
    `name` that still fails sets `Memory::name_unread`: the name card is not shown and
    `/memory` says "name: saved, but Atuin did not answer in time". Test:
    `a_failed_get_is_retried_and_a_lost_name_is_not_asked_again`.
  - Plan 7 / issue 20 (habits) was done in part 1; nothing more here.
  - Wording: the prompt now says that commands run with pipefail, that a Ctrl-C
    result means do not retry, that run-at-once commands get no input and stop after
    5 minutes, and that Enter on a card runs only read-only commands directly. Test:
    `prompt::tests::rules_snapshot`.
- 2026-12-11, v0.1.5 review fixes (after part 3). A review of parts 1 to 3 reopened
  issues 1 to 4:
  - Issues 1-3: steve has one list of secret places now: `readonly::SECRET_DOTFILES`,
    `SECRET_PLACES` and `SECRET_NAMES`, read through `readonly::secret_place`. That list
    covers the agent CLIs' login files (`~/.codex/auth.json`, `~/.pi/agent/auth.json`,
    `~/.gemini`, `~/.claude.json`, `~/.claude/.credentials.json`), `~/.config/op`, and
    credential file names without the dot (`netrc` in a dotfiles folder). The
    classifier, claude's and cursor's Read deny list and the edit refusals all use it.
    The classifier also follows links and linked folders, expands globs (so
    `~/.config/g?/hosts.yml` asks), and walks the folders of a recursive grep or rg to
    a bound. Tests: `logins_links_and_globs` in `tests/readonly.rs`,
    `every_secret_file_is_denied_to_read`.
  - History privacy: commands now show with only their secrets replaced
    (`postgres://app:***@`, `-p***`, `TOKEN=***`, `[hidden]`). A command that might
    still hold one elsewhere shows only its first word. A search lists a command only
    when its visible text explains the match, which stops the agent guessing a hidden
    part one character at a time. `history_output` answers only for ids the agent was
    shown, never for a private command. Tests: `secrets_are_cut_out_of_commands`,
    `a_match_on_a_hidden_part_is_not_shown`, and regress r28 (extended).
  - Issue 4: `history_stats` with a query, dates, authors or an exit status counts
    every matching run, with no row limit, and gives failed, user and agent counts.
    Real atuin exits 1 when nothing matches, and steve now reports that as 0 matches,
    not a failure. WARN lines are no longer taken as the error, history calls run one
    at a time, and a database pool timeout is retried. `atuin stats`' "distinct"
    figure is left out when it exceeds the total. fake_atuin now exits 1 on no match.
    Tests: `count_arguments`, `no_matches_and_log_lines`, and regress r44.
  - Card hint: below 56 columns the card says "Tab: prompt · Enter: ask" (or "run"),
    and its hint says "Esc dismisses".
