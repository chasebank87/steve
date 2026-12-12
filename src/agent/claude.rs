//! Claude Code over its stream-json protocol (what the Agent SDK does). steve's tools
//! are an in-process "sdk" MCP server: declared in the initialize control request with
//! a manifest (so no handshake is needed), called through `mcp_message` control
//! requests. Approval happens inside steve's run tool, so the CLI runs with
//! `--permission-prompts none`: any tool that is not allowed is refused.

use super::{Cmd, Ev, Handle, SessionOpts, clean_env, describe, last_line, tail_push};
use crate::tools::{self, call_ui, mcp_handle};
use serde_json::{Value, json};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

/// The MCP protocol version Claude Code 2.1.x asks for. Another version only costs a
/// handshake: the CLI says so and falls back, and mcp_handle answers it.
const MCP_PROTOCOL: &str = "2025-11-25";

const ALLOWED_BASE: &[&str] = &["Read", "Grep", "Glob"];

/// claude's own read-only tools and every one of steve's tools. Shell history goes
/// through steve's history tools, which hide secrets; Atuin's own MCP server is not
/// started, because it hands back history and output unmasked.
fn allowed() -> Vec<String> {
    ALLOWED_BASE
        .iter()
        .map(|s| s.to_string())
        .chain(tools::NAMES.iter().map(|n| format!("mcp__steve__{n}")))
        .collect()
}

/// Files no agent's own Read tool may open (claude's rule syntax; cursor uses the same):
/// every credential dotfile the read-only classifier guards (readonly::SECRET_DOTFILES),
/// shell history, and other well-known credential files.
pub fn secret_reads() -> Vec<String> {
    let mut v = vec!["Read(**/.env*)".to_string()];
    for d in crate::readonly::SECRET_DOTFILES {
        for pat in [format!("~/.{d}"), format!("~/.{d}/**"), format!("**/.{d}"), format!("**/.{d}/**")] {
            v.push(format!("Read({pat})"));
        }
    }
    for h in crate::readonly::HISTORY_FILES.iter().chain(crate::readonly::SECRET_PLACES) {
        v.push(format!("Read(~/{h})"));
        v.push(format!("Read(~/{h}/**)"));
    }
    for n in crate::readonly::SECRET_NAMES {
        v.push(format!("Read(**/{n})"));
        v.push(format!("Read(**/.{n})"));
    }
    v.extend(
        [
            "**/oauth_creds*",
            "**/gh/hosts.yml",
            "**/*credentials*",
            "**/*_history",
            "**/*.pem",
            "**/*.key",
            "**/*.p12",
            "**/*.pfx",
            "**/id_rsa*",
            "**/id_ed25519*",
            "**/id_ecdsa*",
            "**/id_dsa*",
            "**/*kubeconfig*",
        ]
        .map(|p| format!("Read({p})")),
    );
    v
}

const DISALLOWED: &[&str] = &[
    "mcp__atuin__atuin_history",
    "mcp__atuin__atuin_output",
    "mcp__atuin__atuin_output_search",
    "mcp__atuin__atuin_threads_search",
    "mcp__atuin__atuin_threads_list",
    "mcp__atuin__atuin_threads_read",
    "mcp__atuin__atuin_submit_feedback",
];

pub fn argv(o: &SessionOpts) -> Vec<String> {
    let mut a: Vec<String> = [
        "--output-format",
        "stream-json",
        "--verbose",
        "--input-format",
        "stream-json",
        "--include-partial-messages",
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--restricted",
        "--disable-slash-commands",
        "--tools",
        "Read,Grep,Glob",
        "--permission-mode",
        "default",
        "--permission-prompts",
        "none",
        // --restricted limits Read/Grep/Glob to the working directories; cleanup needs the whole disk.
        "--add-dir",
        "/",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    a.extend(["--model".into(), o.model.clone()]);
    if !o.effort.is_empty() {
        a.extend(["--effort".into(), o.effort.clone()]);
    }
    a.extend(["--allowedTools".into(), allowed().join(",")]);
    let deny: Vec<String> = secret_reads()
        .into_iter()
        .chain(DISALLOWED.iter().map(|s| s.to_string()))
        .collect();
    a.extend(["--disallowedTools".into(), deny.join(",")]);
    if let Some(id) = &o.resume {
        a.extend(["--resume".into(), id.clone()]);
    }
    a.extend(o.extra_args.iter().cloned());
    a
}

pub fn start(o: SessionOpts) -> Result<Handle, String> {
    let exe = super::which("claude").ok_or("claude is not on PATH")?;
    let mut cmd = Command::new(exe);
    cmd.args(argv(&o))
        .env_clear()
        .envs(clean_env())
        .env("CLAUDE_CODE_ENTRYPOINT", "sdk-rs")
        .current_dir(&o.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own process group: Ctrl-C in the terminal reaches only steve and the running command.
        .process_group(0)
        // Not killed when steve exits: after stdin closes it saves the session and exits.
        .kill_on_drop(false);
    let mut child = crate::atuin::spawn_async(&mut cmd)
        .map_err(|e| format!("cannot start claude: {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Ev>();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Option<Value>>();

    // Writer: one JSON object per line; None closes stdin.
    tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            let Some(m) = m else { break };
            if stdin.write_all(format!("{m}\n").as_bytes()).await.is_err() {
                break;
            }
            let _ = stdin.flush().await;
        }
    });

    let init = json!({
        "type": "control_request",
        "request_id": "init-1",
        "request": {
            "subtype": "initialize",
            "sdkMcpServers": [tools::SERVER],
            "systemPrompt": [o.system],
            "sdkMcpServerManifests": {tools::SERVER: {
                "initializeResult": tools::initialize_result(MCP_PROTOCOL),
                "toolsListResult": tools::tool_list(),
            }},
        }
    });
    let _ = out_tx.send(Some(init));

    let errtail = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let et = errtail.clone();
    tokio::spawn(async move {
        let mut b = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut b).await {
            if n == 0 {
                break;
            }
            tail_push(
                &mut et.lock().unwrap(),
                &String::from_utf8_lossy(&b[..n]),
                2000,
            );
        }
    });

    // Commands from the UI.
    let out2 = out_tx.clone();
    tokio::spawn(async move {
        let mut n = 0;
        while let Some(c) = cmd_rx.recv().await {
            match c {
                Cmd::Send(text) => {
                    let _ = out2.send(Some(json!({
                        "type": "user",
                        "message": {"role": "user", "content": super::no_at(&text)},
                        "parent_tool_use_id": null,
                    })));
                }
                Cmd::Interrupt => {
                    n += 1;
                    let _ = out2.send(Some(json!({
                        "type": "control_request",
                        "request_id": format!("int-{n}"),
                        "request": {"subtype": "interrupt"},
                    })));
                }
                Cmd::Close => {
                    let _ = out2.send(None);
                    break;
                }
            }
        }
        // Let it exit on its own after stdin closes; kill it if it lingers.
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        let _ = child.start_kill();
        let _ = child.wait().await;
    });

    // Reader.
    let tools_tx = o.tools.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        let mut st = State::default();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(m) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if m["type"] == "control_request" {
                control(&m, &out_tx, &tools_tx);
                continue;
            }
            for e in st.event(&m) {
                let _ = ev_tx.send(e);
            }
        }
        let why = last_line(&errtail.lock().unwrap());
        let _ = ev_tx.send(Ev::Exited(if why.is_empty() {
            "claude exited".into()
        } else {
            why
        }));
    });

    Ok(Handle {
        tx: cmd_tx,
        rx: ev_rx,
    })
}

/// A control request from the CLI: an MCP message for steve's server, or a permission
/// question (only asked if someone runs it with a permission prompt tool).
fn control(m: &Value, out: &mpsc::UnboundedSender<Option<Value>>, tools_tx: &crate::tools::ToolTx) {
    let rid = m["request_id"].clone();
    let req = &m["request"];
    let respond = |out: &mpsc::UnboundedSender<Option<Value>>, response: Value| {
        let _ = out.send(Some(json!({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": response}})));
    };
    match req["subtype"].as_str().unwrap_or("") {
        "mcp_message" => {
            let msg = req["message"].clone();
            let out = out.clone();
            let tools_tx = tools_tx.clone();
            let rid = rid.clone();
            tokio::spawn(async move {
                let tx = tools_tx.clone();
                let r = mcp_handle(&msg, |n, a| async move { call_ui(&tx, &n, a).await }).await;
                // A notification still needs a control response; the SDK sends an empty result.
                let r = r.unwrap_or(json!({"jsonrpc": "2.0", "result": {}, "id": 0}));
                let _ = out.send(Some(json!({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": {"mcp_response": r}}})));
            });
        }
        "can_use_tool" => respond(
            out,
            json!({"behavior": "deny", "message": "steve allows only its own tools and read-only lookups.", "interrupt": false}),
        ),
        _ => {
            let _ = out.send(Some(json!({"type": "control_response", "response": {"subtype": "error", "request_id": rid, "error": "not supported by steve"}})));
        }
    }
}

#[derive(Default)]
struct State {
    text_open: bool,
    names: std::collections::HashMap<String, String>,
    warned: bool,
}

impl State {
    fn event(&mut self, m: &Value) -> Vec<Ev> {
        let mut out = vec![];
        if !m["parent_tool_use_id"].is_null() {
            return out;
        }
        match m["type"].as_str().unwrap_or("") {
            "system" => match m["subtype"].as_str().unwrap_or("") {
                "init" => {
                    if let Some(id) = m["session_id"].as_str() {
                        out.push(Ev::Session(id.to_string()));
                    }
                    // Anything beyond the allowlist would be refused anyway; say so once.
                    let extra: Vec<String> = m["tools"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|t| !allowed().iter().any(|a| a == t))
                        .map(str::to_string)
                        .collect();
                    if !extra.is_empty() && !self.warned {
                        self.warned = true;
                        out.push(Ev::Notice(format!(
                            "claude loaded extra tools (refused): {}",
                            extra.join(", ")
                        )));
                    }
                }
                "api_retry" => {
                    let why = if m["error_status"].is_null() {
                        "no connection".to_string()
                    } else {
                        format!(
                            "{} ({})",
                            m["error"].as_str().unwrap_or("error"),
                            m["error_status"]
                        )
                    };
                    out.push(Ev::Retry(format!(
                        "retrying {}/{}: {why}",
                        m["attempt"], m["max_retries"]
                    )));
                }
                _ => {}
            },
            "stream_event" => {
                let ev = &m["event"];
                match ev["type"].as_str().unwrap_or("") {
                    "content_block_start" => {
                        match ev["content_block"]["type"].as_str().unwrap_or("") {
                            "text" => {
                                if self.text_open {
                                    out.push(Ev::TextEnd);
                                }
                                self.text_open = true;
                                out.push(Ev::TextStart);
                            }
                            "thinking" => out.push(Ev::Thinking),
                            _ => {}
                        }
                    }
                    "content_block_delta" => {
                        if ev["delta"]["type"] == "text_delta" && self.text_open {
                            out.push(Ev::Text(
                                ev["delta"]["text"].as_str().unwrap_or("").to_string(),
                            ));
                        }
                    }
                    "content_block_stop" if self.text_open => {
                        self.text_open = false;
                        out.push(Ev::TextEnd);
                    }
                    _ => {}
                }
            }
            "assistant" => {
                for b in m["message"]["content"].as_array().into_iter().flatten() {
                    if b["type"] != "tool_use" {
                        continue;
                    }
                    let name = b["name"].as_str().unwrap_or("").to_string();
                    self.names
                        .insert(b["id"].as_str().unwrap_or("").to_string(), name.clone());
                    if !tools::is_steve_tool(&name) {
                        out.push(Ev::Tool(describe(&name, &b["input"])));
                    }
                }
                if let Some(err) = m["error"].as_str() {
                    let text: Vec<&str> = m["message"]["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|b| b["type"] == "text")
                        .filter_map(|b| b["text"].as_str())
                        .collect();
                    let hint = match err {
                        "authentication_failed" => {
                            " (run `claude` and /login, or unset ANTHROPIC_API_KEY)"
                        }
                        "model_not_found" => " (check STEVE_MODEL)",
                        "rate_limit" | "overloaded" => " (wait a moment and try again)",
                        _ => "",
                    };
                    let t: String = text.join(" ").chars().take(400).collect();
                    out.push(Ev::Notice(format!(
                        "claude: {err}{}{hint}",
                        if t.is_empty() {
                            String::new()
                        } else {
                            format!(": {t}")
                        }
                    )));
                }
            }
            "user" => {
                for b in m["message"]["content"].as_array().into_iter().flatten() {
                    if b["type"] != "tool_result" || b["is_error"] != true {
                        continue;
                    }
                    let name = self
                        .names
                        .get(b["tool_use_id"].as_str().unwrap_or(""))
                        .cloned()
                        .unwrap_or_default();
                    if tools::is_steve_tool(&name) {
                        continue;
                    }
                    let t = match &b["content"] {
                        Value::String(s) => s.clone(),
                        Value::Array(a) => a
                            .iter()
                            .filter_map(|c| c["text"].as_str())
                            .collect::<Vec<_>>()
                            .join(" "),
                        _ => String::new(),
                    };
                    out.push(Ev::ToolFailed(
                        t.lines().next().unwrap_or("").chars().take(150).collect(),
                    ));
                }
            }
            "result" => {
                if self.text_open {
                    self.text_open = false;
                    out.push(Ev::TextEnd);
                }
                if let Some(id) = m["session_id"].as_str() {
                    out.push(Ev::Session(id.to_string()));
                }
                let interrupted = m["terminal_reason"] == "aborted_streaming";
                let error = (m["subtype"] != "success" && !interrupted).then(|| {
                    let errs: Vec<String> = m["errors"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|e| e.as_str().unwrap_or("").to_string())
                        .collect();
                    let s = m["subtype"].as_str().unwrap_or("error").to_string();
                    if errs.is_empty() {
                        s
                    } else {
                        format!(
                            "{s}: {}",
                            errs.join("; ").chars().take(300).collect::<String>()
                        )
                    }
                });
                out.push(Ev::TurnEnd { error, interrupted });
            }
            _ => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> SessionOpts {
        let (tools, _rx) = mpsc::unbounded_channel();
        SessionOpts {
            cwd: "/".into(),
            system: String::new(),
            resume: None,
            model: "claude-haiku-5-5".into(),
            effort: "low".into(),
            extra_args: vec![],
            home: "/nonexistent".into(),
            run_dir: "/nonexistent".into(),
            mcp: super::super::McpLaunch {
                exe: "steve".into(),
                sock: "s".into(),
                token_file: "t".into(),
            },
            tools,
        }
    }

    fn after<'a>(a: &'a [String], flag: &str) -> &'a str {
        &a[a.iter().position(|x| x == flag).unwrap() + 1]
    }

    #[test]
    fn no_raw_atuin_tools() {
        let a = argv(&opts());
        let allowed = after(&a, "--allowedTools");
        for t in ["atuin_history", "atuin_output", "atuin_output_search", "mcp__atuin"] {
            assert!(!allowed.contains(t), "{t} allowed: {allowed}");
        }
        for n in tools::NAMES {
            assert!(allowed.contains(&format!("mcp__steve__{n}")), "{n}");
        }
        assert!(!a.iter().any(|x| x == "--mcp-config"), "Atuin's MCP server is not started");
        let denied = after(&a, "--disallowedTools");
        assert!(denied.contains("mcp__atuin__atuin_history") && denied.contains("mcp__atuin__atuin_output_search"));
    }

    #[test]
    fn every_secret_file_is_denied_to_read() {
        let deny = secret_reads();
        for d in crate::readonly::SECRET_DOTFILES {
            assert!(deny.contains(&format!("Read(~/.{d})")), "~/.{d}");
            assert!(deny.contains(&format!("Read(~/.{d}/**)")), "~/.{d}/**");
        }
        for h in crate::readonly::HISTORY_FILES {
            assert!(deny.contains(&format!("Read(~/{h})")), "{h}");
        }
        for p in crate::readonly::SECRET_PLACES {
            assert!(deny.contains(&format!("Read(~/{p})")) && deny.contains(&format!("Read(~/{p}/**)")), "{p}");
        }
        for n in crate::readonly::SECRET_NAMES {
            assert!(deny.contains(&format!("Read(**/{n})")) && deny.contains(&format!("Read(**/.{n})")), "{n}");
        }
        for want in [
            "Read(~/.netrc)",
            "Read(~/.git-credentials)",
            "Read(~/.config/gh/**)",
            "Read(**/*credentials*)",
            "Read(~/.docker/**)",
            "Read(~/.kube/**)",
            "Read(**/.env*)",
            "Read(~/.codex/auth.json)",
            "Read(~/.pi/agent/auth.json)",
            "Read(~/.gemini/**)",
            "Read(~/.claude/.credentials.json)",
            "Read(**/auth.json)",
            "Read(**/netrc)",
            "Read(**/oauth_creds*)",
        ] {
            assert!(deny.contains(&want.to_string()), "{want}");
        }
        let a = argv(&opts());
        let denied = after(&a, "--disallowedTools");
        assert!(deny.iter().all(|d| denied.contains(d.as_str())));
    }
}
