//! steve's own tools (run, suggest_command, ask_user, remember, forget,
//! history_search, history_stats, history_output, edit_file, write_file): their schemas, and the MCP
//! JSON-RPC handling shared by the claude control channel and `steve mcp`. Every
//! backend reaches the same list.

use serde_json::{Value, json};
use std::future::Future;
use tokio::sync::{mpsc, oneshot};

pub const SERVER: &str = "steve";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// steve's tool names. Allowlists elsewhere (claude's --allowedTools) are built from it.
pub const NAMES: [&str; 10] = [
    "run",
    "suggest_command",
    "ask_user",
    "remember",
    "forget",
    "history_search",
    "history_stats",
    "history_output",
    "edit_file",
    "write_file",
];

/// Said in suggest_command's description and in the system prompt.
pub const CHECK_FIRST: &str = "Before naming an installed package, version, service or network interface, confirm it with a quick read-only run.";

/// A tool call on its way to the TUI, with the channel for its answer.
pub struct ToolCall {
    pub name: String,
    pub args: Value,
    pub reply: oneshot::Sender<ToolReply>,
}

#[derive(Debug, Clone, Default)]
pub struct ToolReply {
    pub text: String,
    pub is_error: bool,
}

impl ToolReply {
    pub fn ok(text: impl Into<String>) -> Self {
        ToolReply {
            text: text.into(),
            is_error: false,
        }
    }
    pub fn err(text: impl Into<String>) -> Self {
        ToolReply {
            text: text.into(),
            is_error: true,
        }
    }
}

pub type ToolTx = mpsc::UnboundedSender<ToolCall>;
pub type ToolRx = mpsc::UnboundedReceiver<ToolCall>;

/// Send a call to the TUI and wait for its answer.
pub async fn call_ui(tx: &ToolTx, name: &str, args: Value) -> ToolReply {
    let (reply, rx) = oneshot::channel();
    if tx
        .send(ToolCall {
            name: name.to_string(),
            args,
            reply,
        })
        .is_err()
    {
        return ToolReply::err("steve is closing; the tool did not run.");
    }
    rx.await
        .unwrap_or_else(|_| ToolReply::err("steve closed before the tool finished."))
}

/// The tool list, as MCP `tools/list` returns it.
pub fn tool_list() -> Value {
    json!({"tools": [
        {
            "name": "suggest_command",
            "description": format!("Offer the user ONE zsh command line for a 'how do I…' request. The user sees it in a card and can put it on their shell prompt (Tab), run it now (Enter) or reply. The result tells you what they did. Use this instead of writing the command in prose. {CHECK_FIRST}"),
            "inputSchema": {"type": "object", "properties": {
                "command": {"type": "string", "description": "The command line, ready to run in zsh on macOS."},
                "explanation": {"type": "string", "description": "One short sentence: what it does, and any risk."}
            }, "required": ["command", "explanation"], "additionalProperties": false}
        },
        {
            "name": "run",
            "description": "Run one zsh command line on the user's Mac, in the current directory, and get its output (stdout and stderr together, then the exit status; long output is cut in the middle). Read-only commands run at once. Anything else is shown to the user, who can run it, edit it or refuse with a reason, so while working on a task, run commands yourself instead of asking the user to run them (how-do-I answers still go to suggest_command). Commands run non-interactively: no pagers, editors or full-screen programs. Each call is a fresh shell, so cd does not carry over.",
            "inputSchema": {"type": "object", "properties": {
                "command": {"type": "string", "description": "The command line. Combine steps with pipes or &&."},
                "why": {"type": "string", "description": "Shown to the user on one line above the command: what you are doing, present tense, 4-10 words, no trailing period (e.g. Checking which folders use the most space)."}
            }, "required": ["command", "why"], "additionalProperties": false}
        },
        {
            "name": "ask_user",
            "description": "Ask the user a question with 2-6 options and get their answer. Use it whenever you need the user's choice (which items to delete, which option to take) instead of asking in prose. Put sizes or other facts in the descriptions. The user may also type their own answer, or skip.",
            "inputSchema": {"type": "object", "properties": {
                "question": {"type": "string", "description": "The question, one sentence."},
                "options": {"type": "array", "minItems": 2, "maxItems": 6, "items": {"type": "object", "properties": {
                    "label": {"type": "string", "description": "Short answer text."},
                    "description": {"type": "string", "description": "Optional detail: size, risk, what it is."}
                }, "required": ["label"], "additionalProperties": false}},
                "multi_select": {"type": "boolean", "description": "True when the user may pick several options."},
                "allow_custom": {"type": "boolean", "description": "Offer a 'type something else' answer. Default true."}
            }, "required": ["question", "options"], "additionalProperties": false}
        },
        {
            "name": "remember",
            "description": "Save one short fact about the user for later sessions (synced across their Macs): a preference (prefers trash over rm), a fact about their machine (~/Documents is synced by iCloud), what they call themselves. Only what will help later; never secrets, tokens, passwords, file contents or command output. The user sees what you saved.",
            "inputSchema": {"type": "object", "properties": {
                "fact": {"type": "string", "description": "One line, at most 200 characters, written about the user (e.g. Prefers eza over ls). With kind name: just the name."},
                "kind": {"type": "string", "enum": ["fact", "name"], "description": "name when the user tells you what to call them. Default fact."}
            }, "required": ["fact"], "additionalProperties": false}
        },
        {
            "name": "forget",
            "description": "Delete a saved fact when the user asks, or when it is wrong or out of date.",
            "inputSchema": {"type": "object", "properties": {
                "fact": {"type": "string", "description": "The fact's number from your memory list (e.g. 3), words from its text, or name to forget the user's name."}
            }, "required": ["fact"], "additionalProperties": false}
        },
        {
            "name": "history_search",
            "description": "Search the user's shell history (Atuin) for past commands: how did I do X last time, what did I run on a date, how often. Returns matching commands with local time, history id, exit status, duration, folder and author (the user's name, or an agent such as steve). Secrets in commands are replaced (user:***@, -p***, TOKEN=***, [hidden]); a command that may hold one elsewhere shows only its first word. Lists at most 50 rows: for how many, use history_stats with the same filters. Read-only.",
            "inputSchema": {"type": "object", "properties": {
                "query": {"type": "string", "description": "Words the command contains, e.g. ffmpeg or docker compose. May be empty when order is oldest or after/before is set."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 50, "description": "How many results. Default 20."},
                "order": {"type": "string", "enum": ["newest", "oldest"], "description": "newest (default): the most recent matches. oldest: the first matches ever recorded."},
                "after": {"type": "string", "description": "Only commands after this date or time, e.g. 2026-12-01, yesterday, \"3 days ago\". Local time."},
                "before": {"type": "string", "description": "Only commands before this date or time."},
                "offset": {"type": "integer", "minimum": 0, "description": "Skip this many matches, to page through more."},
                "filter_mode": {"type": "string", "enum": ["global", "host", "session", "directory", "workspace"], "description": "global (default): every Mac the history syncs from; host: this Mac only."},
                "authors": {"type": "array", "items": {"type": "string"}, "description": "Only these authors: $all-user (commands the user typed), $all-agent (agent-run), or names such as steve. Default: everyone."},
                "all_runs": {"type": "boolean", "description": "List every run of a command, not one line per distinct command. Default on with order oldest, after, before, only_failed or exit; use it for counts."},
                "only_failed": {"type": "boolean", "description": "Only commands that exited non-zero."},
                "exit": {"type": "integer", "description": "Only commands with this exit status."}
            }, "additionalProperties": false}
        },
        {
            "name": "history_stats",
            "description": "How far back the user's shell history (Atuin) goes and how many commands it holds. With no arguments: the oldest and newest command times for every host, for this Mac, and for commands the user typed (no agents), plus the total. With any filter (query, after, before, authors, only_failed, exit, filter_mode): counts every matching run, with no row limit, and says how many failed and how many the user typed versus agents. Use it for how far back and for every how many / how often question; history_search lists at most 50 rows and cannot count. Read-only; shows no commands.",
            "inputSchema": {"type": "object", "properties": {
                "query": {"type": "string", "description": "Count only commands containing these words, e.g. git push."},
                "after": {"type": "string", "description": "Only runs after this date or time, e.g. 2026-12-01, yesterday. Local time."},
                "before": {"type": "string", "description": "Only runs before this date or time."},
                "filter_mode": {"type": "string", "enum": ["global", "host", "session", "directory", "workspace"], "description": "global (default): every Mac the history syncs from; host: this Mac only."},
                "authors": {"type": "array", "items": {"type": "string"}, "description": "Only these authors: $all-user, $all-agent or names. Default: everyone, counted separately for the user and agents."},
                "only_failed": {"type": "boolean", "description": "Only runs that exited non-zero."},
                "exit": {"type": "integer", "description": "Only runs with this exit status."}
            }, "additionalProperties": false}
        },
        {
            "name": "history_output",
            "description": "The output Atuin captured for one past command, by the history id that history_search shows. Lines that look like secrets are hidden. Read-only.",
            "inputSchema": {"type": "object", "properties": {
                "id": {"type": "string", "description": "The history id from history_search."}
            }, "required": ["id"], "additionalProperties": false}
        },
        {
            "name": "edit_file",
            "description": "Change a text file by exact find-and-replace. Read the file first. Each old must match the file's text exactly once (whitespace and indentation included); edits apply in order. The user sees a diff and approves it (nothing is changed until they do); they can refuse with a reason. Secret files (.env, ~/.ssh, ~/.aws, keys and other credentials), binary files and files over 1 MB are refused. Use this, never sed -i, a redirect or tee, to change a file.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string", "description": "The file: absolute, ~/…, or relative to the current directory."},
                "edits": {"type": "array", "minItems": 1, "items": {"type": "object", "properties": {
                    "old": {"type": "string", "description": "The exact text to replace, with enough surrounding lines to match once."},
                    "new": {"type": "string", "description": "The text that replaces it."}
                }, "required": ["old", "new"], "additionalProperties": false}},
                "why": {"type": "string", "description": "Shown above the diff: what the change does, present tense, 4-10 words, no trailing period."}
            }, "required": ["path", "edits", "why"], "additionalProperties": false}
        },
        {
            "name": "write_file",
            "description": "Create a new text file, or replace a whole file when edit_file would change most of it (read it first). The user sees a diff and approves it; nothing is written until they do. The folder must exist. Secret files, binary files and files over 1 MB are refused. Use this, never > , >> or tee, to write a file.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string", "description": "The file: absolute, ~/…, or relative to the current directory."},
                "content": {"type": "string", "description": "The whole new contents."},
                "why": {"type": "string", "description": "Shown above the diff: what the file is for, present tense, 4-10 words, no trailing period."}
            }, "required": ["path", "content", "why"], "additionalProperties": false}
        }
    ]})
}

pub fn initialize_result(protocol: &str) -> Value {
    json!({
        "protocolVersion": protocol,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": SERVER, "version": VERSION}
    })
}

fn rpc_result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Answer one MCP JSON-RPC message. `call` runs a tool. Returns None for notifications.
/// Unknown methods get -32601, which codex's `server/discover` relies on.
pub async fn mcp_handle<F, Fut>(msg: &Value, call: F) -> Option<Value>
where
    F: FnOnce(String, Value) -> Fut,
    Fut: Future<Output = ToolReply>,
{
    let id = msg.get("id")?.clone();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            let v = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2025-06-18");
            rpc_result(&id, initialize_result(v))
        }
        "ping" => rpc_result(&id, json!({})),
        "tools/list" => rpc_result(&id, tool_list()),
        "resources/list" => rpc_result(&id, json!({"resources": []})),
        "prompts/list" => rpc_result(&id, json!({"prompts": []})),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            if !NAMES.contains(&name.as_str()) {
                return Some(rpc_error(&id, -32602, &format!("unknown tool {name}")));
            }
            let r = call(name, args).await;
            rpc_result(
                &id,
                json!({"content": [{"type": "text", "text": r.text}], "isError": r.is_error}),
            )
        }
        _ => rpc_error(&id, -32601, &format!("method not found: {method}")),
    })
}

/// Strip an `mcp__steve__` style prefix (each CLI names tools its own way).
pub fn short_name(name: &str) -> &str {
    for p in [
        "mcp__steve__",
        "steve__",
        "steve_",
        "steve-",
        "steve.",
        "steve:",
    ] {
        if let Some(r) = name.strip_prefix(p) {
            return r;
        }
    }
    name
}

/// True for a tool name that is one of steve's own tools, however the CLI spells it.
pub fn is_steve_tool(name: &str) -> bool {
    let s = short_name(name);
    s != name && NAMES.contains(&s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn unknown_methods_and_notifications() {
        let call = |_: String, _: Value| async { ToolReply::ok("x") };
        let r = block(mcp_handle(
            &json!({"jsonrpc":"2.0","id":1,"method":"server/discover"}),
            call,
        ))
        .unwrap();
        assert_eq!(r["error"]["code"], -32601);
        assert!(
            block(mcp_handle(
                &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                call
            ))
            .is_none()
        );
        let r = block(mcp_handle(&json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}), call)).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
    }

    #[test]
    fn tool_call_round_trip() {
        let call =
            |n: String, a: Value| async move { ToolReply::ok(format!("{n}:{}", a["command"])) };
        let m = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run","arguments":{"command":"ls"}}});
        let r = block(mcp_handle(&m, call)).unwrap();
        assert_eq!(r["result"]["content"][0]["text"], "run:\"ls\"");
        assert_eq!(r["result"]["isError"], false);
    }

    #[test]
    fn every_listed_tool_is_allowed() {
        let list = tool_list();
        let mut names: Vec<&str> = list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        let mut want = NAMES.to_vec();
        want.sort_unstable();
        assert_eq!(names, want);
        let call = |n: String, _: Value| async move { ToolReply::ok(n) };
        for n in NAMES {
            let m = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":n,"arguments":{}}});
            let r = block(mcp_handle(&m, call)).unwrap();
            assert_eq!(r["result"]["content"][0]["text"], n);
        }
        let m = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"Bash","arguments":{}}});
        assert!(block(mcp_handle(&m, call)).unwrap()["error"].is_object());
    }

    #[test]
    fn names() {
        assert!(is_steve_tool("mcp__steve__run"));
        assert!(is_steve_tool("steve-ask_user"));
        assert!(is_steve_tool("mcp__steve__remember"));
        assert!(is_steve_tool("steve_history_search"));
        assert!(is_steve_tool("mcp__steve__edit_file"));
        assert!(is_steve_tool("steve-write_file"));
        assert!(!is_steve_tool("run"));
        assert!(!is_steve_tool("mcp__other__run"));
    }
}
