//! Agent Client Protocol (JSON-RPC over stdio) for agy, cursor-agent, opencode and
//! muse. steve is the client: it starts `steve mcp` in session/new, streams
//! session/update notifications as events, and answers session/request_permission
//! itself: only steve's own tools are allowed, everything else is refused, so the
//! agent's built-in shell and edit tools never run.

use super::{Cmd, Ev, Handle, Kind, SessionOpts, clean_env, last_line, tail_push};
use crate::tools::is_steve_tool;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct Rpc {
    out: mpsc::UnboundedSender<Value>,
    pending: Pending,
    next: Mutex<u64>,
}

impl Rpc {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = {
            let mut n = self.next.lock().unwrap();
            *n += 1;
            *n
        };
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let _ = self
            .out
            .send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        rx.await.unwrap_or_else(|_| Err("the agent exited".into()))
    }
    fn notify(&self, method: &str, params: Value) {
        let _ = self
            .out
            .send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }
}

/// How to start one ACP agent: program, arguments, environment, workspace.
type Launch = (PathBuf, Vec<String>, Vec<(String, String)>, PathBuf);

/// The program, arguments and environment for one ACP agent, plus its workspace.
fn launch(kind: Kind, o: &SessionOpts) -> Result<Launch, String> {
    let exe = kind
        .path()
        .ok_or(format!("{} is not on PATH", kind.binary()))?;
    let work = o.home.join("work");
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let mut env = clean_env();
    let mut args = vec!["acp".to_string()];
    match kind {
        Kind::Agy => env.push(("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "1".into())),
        Kind::Cursor => {
            // Its own config dir: allow only steve's MCP tools, refuse shell, write and
            // delete outright (this also overrides any global allow such as Shell(ls)),
            // and keep its Read tool off the secrets claude may not read either.
            let cfg = o.home.join("config");
            std::fs::create_dir_all(&cfg).map_err(|e| e.to_string())?;
            let mut deny: Vec<String> =
                ["Shell(*)", "Write(**)", "Delete(**)"].map(String::from).to_vec();
            deny.extend(super::claude::secret_reads());
            let c = json!({"version": 1, "permissions": {
                "allow": ["Mcp(steve:*)"],
                "deny": deny},
                "approvalMode": "allowlist", "sandbox": {"mode": "disabled"}});
            std::fs::write(cfg.join("cli-config.json"), c.to_string())
                .map_err(|e| e.to_string())?;
            env.push(("CURSOR_CONFIG_DIR".into(), cfg.to_string_lossy().into()));
            disable_cursor_global_mcp(&exe, &work, &o.home);
        }
        Kind::Opencode => {
            let cfg = o.home.join("config");
            std::fs::create_dir_all(&cfg).map_err(|e| e.to_string())?;
            let c = json!({"permission": {"*": "deny", "steve_*": "allow"}, "autoupdate": false, "share": "disabled"});
            env.extend([
                ("OPENCODE_CONFIG_CONTENT".into(), c.to_string()),
                ("OPENCODE_CONFIG_DIR".into(), cfg.to_string_lossy().into()),
                ("OPENCODE_DISABLE_CLAUDE_CODE".into(), "1".into()),
                ("OPENCODE_DISABLE_PROJECT_CONFIG".into(), "1".into()),
                ("OPENCODE_DISABLE_AUTOUPDATE".into(), "1".into()),
            ]);
        }
        Kind::Muse => {
            // muse ignores MCP servers from session/new; it reads them from a trusted
            // workspace's .mcp.json, which steve owns.
            if !work.join(".git").exists() {
                let _ = std::process::Command::new("git")
                    .args(["init", "-q"])
                    .current_dir(&work)
                    .status();
            }
            let m = json!({"mcpServers": {"steve": {"command": o.mcp.exe, "args": o.mcp.args()}}});
            std::fs::write(work.join(".mcp.json"), m.to_string()).map_err(|e| e.to_string())?;
            args.extend(
                [
                    "--contributor-mode",
                    "off",
                    "--disable-shell",
                    "--disable-write",
                    "--trust-workspace",
                ]
                .map(String::from),
            );
            if !o.model.is_empty() {
                args.extend(["--model".into(), o.model.clone()]);
            }
        }
        _ => {}
    }
    args.extend(o.extra_args.iter().cloned());
    Ok((exe, args, env, work))
}

/// cursor-agent starts the user's global MCP servers (~/.cursor/mcp.json) and one of
/// them can hang a turn forever. Disable each for steve's workspace, once.
fn disable_cursor_global_mcp(exe: &Path, work: &Path, home: &Path) {
    let Some(h) = std::env::var_os("HOME") else {
        return;
    };
    let Ok(raw) = std::fs::read_to_string(PathBuf::from(h).join(".cursor/mcp.json")) else {
        return;
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    let names: Vec<String> = v["mcpServers"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let marker = home.join("mcp-disabled");
    let done = std::fs::read_to_string(&marker).unwrap_or_default();
    let mut ok = vec![];
    for n in &names {
        if done.lines().any(|l| l == n) {
            ok.push(n.clone());
            continue;
        }
        // Names only: never log the servers' command lines, they can hold tokens.
        let st = std::process::Command::new(exe)
            .args(["mcp", "disable", n])
            .current_dir(work)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if st.map(|s| s.success()).unwrap_or(false) {
            ok.push(n.clone());
        }
    }
    let _ = std::fs::write(marker, ok.join("\n"));
}

/// Whether a permission request is for one of steve's own tools.
pub fn allowed(tool_call: &Value) -> bool {
    if tool_call["name"].as_str().is_some_and(is_steve_tool) {
        return true;
    }
    let raw = &tool_call["rawInput"];
    let to_steve = ["ServerName", "serverName", "server", "server_name", "providerIdentifier"]
        .iter()
        .any(|k| raw[*k].as_str() == Some("steve"));
    // An MCP call (agy: call_mcp_tool, which it files under "execute") to steve's server.
    let mcp_call = tool_call["name"].as_str().is_some_and(|n| n.to_ascii_lowercase().contains("mcp"))
        || tool_call["title"].as_str().is_some_and(|t| t.starts_with("MCP"));
    if to_steve && mcp_call {
        return true;
    }
    // Anything else that runs, edits or deletes is never steve's, whatever its input says.
    if matches!(tool_call["kind"].as_str(), Some("execute" | "edit" | "delete" | "move")) {
        return false;
    }
    to_steve || tool_call["kind"] == "think"
}

fn pick(options: &Value, allow: bool) -> Option<String> {
    let opts = options.as_array()?;
    let want: &[&str] = if allow {
        &["allow_once", "allow_always"]
    } else {
        &["reject_once", "reject_always"]
    };
    for w in want {
        if let Some(o) = opts.iter().find(|o| o["kind"] == *w) {
            return o["optionId"].as_str().map(str::to_string);
        }
    }
    None
}

fn title_of(tc: &Value) -> String {
    let t = tc["title"]
        .as_str()
        .or(tc["name"].as_str())
        .unwrap_or("a tool");
    t.chars().take(120).collect()
}

pub fn start(kind: Kind, o: SessionOpts) -> Result<Handle, String> {
    let (exe, args, env, work) = launch(kind, &o)?;
    let mut cmd = Command::new(&exe);
    cmd.args(&args)
        .env_clear()
        .envs(env)
        .current_dir(&work)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = crate::atuin::spawn_async(&mut cmd)
        .map_err(|e| format!("cannot start {}: {e}", kind.binary()))?;
    let group = super::Group::new(child.id());
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Ev>();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            if stdin.write_all(format!("{m}\n").as_bytes()).await.is_err() {
                break;
            }
            let _ = stdin.flush().await;
        }
    });
    let errtail = Arc::new(Mutex::new(String::new()));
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
                3000,
            );
        }
    });
    let rpc = Arc::new(Rpc {
        out: out_tx.clone(),
        pending: Arc::new(Mutex::new(HashMap::new())),
        next: Mutex::new(0),
    });
    // While a session/load replays old messages, updates are not shown.
    let replaying = Arc::new(std::sync::atomic::AtomicBool::new(false));

    // Reader: responses, notifications, and requests from the agent.
    {
        let rpc = rpc.clone();
        let ev_tx = ev_tx.clone();
        let replaying = replaying.clone();
        let errtail = errtail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            let mut text_open = false;
            let mut noted = std::collections::HashSet::<String>::new();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(m) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                crate::ui::term::debug(|| {
                    format!("acp< {}", line.chars().take(1500).collect::<String>())
                });
                let method = m["method"].as_str().unwrap_or("");
                if !method.is_empty() && !m["id"].is_null() {
                    let id = m["id"].clone();
                    if method == "session/request_permission" {
                        let tc = &m["params"]["toolCall"];
                        let ok = allowed(tc);
                        if !ok {
                            let _ = ev_tx.send(Ev::Denied(title_of(tc)));
                        }
                        let result = match pick(&m["params"]["options"], ok) {
                            Some(opt) => {
                                json!({"outcome": {"outcome": "selected", "optionId": opt}})
                            }
                            None => json!({"outcome": {"outcome": "cancelled"}}),
                        };
                        let _ = rpc
                            .out
                            .send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
                    } else {
                        let _ = rpc.out.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not supported by steve"}}));
                    }
                    continue;
                }
                if method == "session/update" {
                    if replaying.load(std::sync::atomic::Ordering::SeqCst) {
                        continue;
                    }
                    let u = &m["params"]["update"];
                    match u["sessionUpdate"].as_str().unwrap_or("") {
                        "agent_message_chunk" => {
                            let t = u["content"]["text"].as_str().unwrap_or("");
                            if !text_open {
                                text_open = true;
                                let _ = ev_tx.send(Ev::TextStart);
                            }
                            let _ = ev_tx.send(Ev::Text(t.to_string()));
                        }
                        "agent_thought_chunk" => {
                            let _ = ev_tx.send(Ev::Thinking);
                        }
                        "tool_call" | "tool_call_update" => {
                            if text_open {
                                text_open = false;
                                let _ = ev_tx.send(Ev::TextEnd);
                            }
                            // Some agents (cursor) first send a bare "MCP: tool" and name
                            // the server only in a later update: note a tool once it is known.
                            let id = u["toolCallId"].as_str().unwrap_or("").to_string();
                            let known = !u["rawInput"].as_object().is_none_or(|m| m.is_empty())
                                || !u["title"].as_str().unwrap_or("MCP:").starts_with("MCP:");
                            if known
                                && !allowed(u)
                                && !noted.contains(&id)
                                && u["title"].is_string()
                            {
                                noted.insert(id.clone());
                                let _ = ev_tx.send(Ev::Tool(title_of(u)));
                            }
                            if u["status"] == "failed" && noted.contains(&id) {
                                let _ = ev_tx.send(Ev::ToolFailed(title_of(u)));
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                if method.is_empty() {
                    if text_open && m["result"]["stopReason"].is_string() {
                        text_open = false;
                        let _ = ev_tx.send(Ev::TextEnd);
                    }
                    let Some(id) = m["id"].as_u64() else { continue };
                    let tx = rpc.pending.lock().unwrap().remove(&id);
                    if let Some(tx) = tx {
                        let r = if m["error"].is_object() {
                            Err(m["error"]["message"]
                                .as_str()
                                .unwrap_or("error")
                                .to_string())
                        } else {
                            Ok(m["result"].clone())
                        };
                        let _ = tx.send(r);
                    }
                }
            }
            let why = last_line(&errtail.lock().unwrap());
            rpc.pending.lock().unwrap().clear();
            let _ = ev_tx.send(Ev::Exited(if why.is_empty() {
                "the agent exited".into()
            } else {
                why
            }));
        });
    }

    // Session setup and turns.
    let cwd = work.to_string_lossy().to_string();
    // muse loads steve from the workspace's .mcp.json and refuses a second "steve".
    let mcp_servers = if kind == Kind::Muse {
        json!([])
    } else {
        json!([{"name": "steve", "command": o.mcp.exe, "args": o.mcp.args(), "env": []}])
    };
    let (model, effort, system, resume) = (
        o.model.clone(),
        o.effort.clone(),
        o.system.clone(),
        o.resume.clone(),
    );
    tokio::spawn(async move {
        // Owned here: when this task ends (Close, or steve shutting down) the whole
        // process group is stopped.
        let _group = group;
        let fail = |e: String| {
            let _ = ev_tx.send(Ev::Exited(e));
        };
        let init = match rpc
            .call("initialize", json!({"protocolVersion": 1, "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false}}))
            .await
        {
            Ok(v) => v,
            Err(e) => return fail(format!("initialize failed: {e}")),
        };
        let caps = &init["agentCapabilities"];
        let mut sid: Option<String> = None;
        let mut fresh = true;
        if let Some(r) = &resume {
            let p = json!({"sessionId": r, "cwd": cwd, "mcpServers": mcp_servers});
            if caps["sessionCapabilities"]["resume"].is_object()
                && rpc.call("session/resume", p.clone()).await.is_ok()
            {
                sid = Some(r.clone());
            } else if caps["loadSession"] == true {
                replaying.store(true, std::sync::atomic::Ordering::SeqCst);
                if rpc.call("session/load", p).await.is_ok() {
                    sid = Some(r.clone());
                }
                replaying.store(false, std::sync::atomic::Ordering::SeqCst);
            }
            if sid.is_some() {
                fresh = false;
            } else {
                let _ = ev_tx.send(Ev::Notice(
                    "could not resume that session; starting a new one".into(),
                ));
            }
        }
        let mut setup = Value::Null;
        if sid.is_none() {
            match rpc
                .call(
                    "session/new",
                    json!({"cwd": cwd, "mcpServers": mcp_servers}),
                )
                .await
            {
                Ok(v) => {
                    sid = v["sessionId"].as_str().map(str::to_string);
                    setup = v;
                }
                Err(e) => return fail(format!("session/new failed: {e}")),
            }
        }
        let Some(sid) = sid else {
            return fail("the agent gave no session id".into());
        };
        let _ = ev_tx.send(Ev::Session(sid.clone()));
        if !model.is_empty()
            && kind != Kind::Muse
            && rpc
                .call(
                    "session/set_model",
                    json!({"sessionId": sid, "modelId": model}),
                )
                .await
                .is_err()
        {
            let _ = ev_tx.send(Ev::Notice(format!(
                "{} did not accept model {model}",
                kind.name()
            )));
        }
        // muse decides on its own (an LLM judge) unless told to ask: then every action
        // no rule covers comes to steve as a permission request.
        if kind == Kind::Muse {
            let _ = rpc
                .call(
                    "session/set_mode",
                    json!({"sessionId": sid, "modeId": "promptUnmatched"}),
                )
                .await;
        }
        // Effort, where the agent offers it as a config option (agy: thought_level).
        if !effort.is_empty() {
            for opt in setup["configOptions"].as_array().into_iter().flatten() {
                let id = opt["id"].as_str().unwrap_or("");
                if id.contains("thought") || id.contains("effort") || id.contains("reasoning") {
                    let _ = rpc
                        .call(
                            "session/set_config_option",
                            json!({"sessionId": sid, "configId": id, "value": effort}),
                        )
                        .await;
                }
            }
        }
        let mut first = fresh;
        while let Some(c) = cmd_rx.recv().await {
            let text = match c {
                Cmd::Send(t) => t,
                Cmd::Interrupt => continue,
                Cmd::Close => break,
            };
            // ACP has no system prompt: steve's instructions lead the first message.
            let text = if first {
                format!("<instructions>\n{system}\n</instructions>\n\n{text}")
            } else {
                text
            };
            first = false;
            let rpc2 = rpc.clone();
            let sid2 = sid.clone();
            let call = tokio::spawn(async move {
                rpc2.call(
                    "session/prompt",
                    json!({"sessionId": sid2, "prompt": [{"type": "text", "text": text}]}),
                )
                .await
            });
            tokio::pin!(call);
            let mut interrupted = false;
            let r = loop {
                tokio::select! {
                    r = &mut call => break r.unwrap_or_else(|e| Err(e.to_string())),
                    c = cmd_rx.recv() => match c {
                        Some(Cmd::Interrupt) => {
                            interrupted = true;
                            rpc.notify("session/cancel", json!({"sessionId": sid}));
                        }
                        Some(Cmd::Send(_)) => {}
                        Some(Cmd::Close) | None => return,
                    }
                }
            };
            let ev = match r {
                Ok(v) => Ev::TurnEnd {
                    error: None,
                    interrupted: interrupted || v["stopReason"] == "cancelled",
                },
                Err(e) => Ev::TurnEnd {
                    error: (!interrupted).then_some(e),
                    interrupted,
                },
            };
            let _ = ev_tx.send(ev);
        }
        drop(child);
    });
    Ok(Handle {
        tx: cmd_tx,
        rx: ev_rx,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_only_for_steve_tools() {
        assert!(allowed(
            &json!({"name": "call_mcp_tool", "rawInput": {"ServerName": "steve", "ToolName": "run"}})
        ));
        assert!(allowed(&json!({"name": "mcp__steve__run"})));
        assert!(!allowed(
            &json!({"title": "mcp__steve__run", "kind": "execute"})
        ));
        assert!(!allowed(
            &json!({"name": "run_command", "rawInput": {"CommandLine": "touch steve"}, "title": "touch steve"})
        ));
        assert!(!allowed(
            &json!({"name": "call_mcp_tool", "rawInput": {"ServerName": "other"}})
        ));
        assert!(!allowed(&json!({"kind": "execute", "title": "steve run"})));
        assert!(!allowed(&json!({"kind": "execute", "rawInput": {"server": "steve"}})));
        // steve's file tools, which a CLI may file under "edit"; the CLI's own edits stay refused.
        assert!(allowed(&json!({"name": "mcp__steve__edit_file", "kind": "edit"})));
        assert!(allowed(
            &json!({"name": "call_mcp_tool", "kind": "edit", "rawInput": {"ServerName": "steve", "ToolName": "write_file"}})
        ));
        assert!(!allowed(&json!({"kind": "edit", "title": "Edit steve.txt", "rawInput": {"server": "steve"}})));
        assert!(!allowed(&json!({"name": "edit_file", "kind": "edit"})));
    }
}
