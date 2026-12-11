//! steve's own tools (run, suggest_command, ask_user): their schemas, and the MCP
//! JSON-RPC handling shared by the claude control channel and `steve mcp`.

use serde_json::{Value, json};
use std::future::Future;
use tokio::sync::{mpsc, oneshot};

pub const SERVER: &str = "steve";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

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
            "description": "Offer the user ONE zsh command line for a 'how do I…' request. The user sees it in a card and can put it on their shell prompt (Tab), run it now (Enter) or reply. The result tells you what they did. Use this instead of writing the command in prose.",
            "inputSchema": {"type": "object", "properties": {
                "command": {"type": "string", "description": "The command line, ready to run in zsh on macOS."},
                "explanation": {"type": "string", "description": "One short sentence: what it does, and any risk."}
            }, "required": ["command", "explanation"], "additionalProperties": false}
        },
        {
            "name": "run",
            "description": "Run one zsh command line on the user's Mac, in the current directory, and get its output (stdout and stderr together, then the exit status; long output is cut in the middle). Read-only commands run at once. Anything else is shown to the user, who can run it, edit it or refuse with a reason. Commands run non-interactively: no pagers, editors or full-screen programs. Each call is a fresh shell, so cd does not carry over.",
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
            if !matches!(name.as_str(), "run" | "suggest_command" | "ask_user") {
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
    s != name && matches!(s, "run" | "suggest_command" | "ask_user")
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
    fn names() {
        assert!(is_steve_tool("mcp__steve__run"));
        assert!(is_steve_tool("steve-ask_user"));
        assert!(!is_steve_tool("run"));
        assert!(!is_steve_tool("mcp__other__run"));
    }
}
