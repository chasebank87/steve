//! OpenAI Codex CLI: `codex exec --json`, one process per turn, `exec resume <thread>`
//! for the next. steve's tools come from `steve mcp` (given with -c, approved up
//! front); codex's own shell tools are turned off and its sandbox is read-only, and its
//! approval requests are refused because exec mode cannot ask (fails closed).
//!
//! CODEX_HOME is steve's own folder holding only a link to the user's auth.json, so
//! the user's config and global AGENTS.md do not load. exec --json gives whole
//! messages, not deltas.

use super::turns::{LineParser, per_turn};
use super::{Ev, Handle, SessionOpts, clean_env, describe};
use serde_json::Value;
use tokio::process::Command;

fn toml_str(s: &str) -> String {
    // A JSON string is a valid TOML basic string.
    serde_json::to_string(s).unwrap()
}

pub fn start(o: SessionOpts) -> Result<Handle, String> {
    let exe = super::which("codex").ok_or("codex is not on PATH")?;
    let home = o.home.join("codex-home");
    let work = o.home.join("work");
    std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let auth = home.join("auth.json");
    if !auth.exists()
        && let Some(h) = std::env::var_os("HOME")
    {
        let _ =
            std::os::unix::fs::symlink(std::path::PathBuf::from(h).join(".codex/auth.json"), &auth);
    }
    let mut common: Vec<String> = vec!["--json".into(), "--skip-git-repo-check".into()];
    for f in [
        "shell_tool",
        "unified_exec",
        "apps",
        "plugins",
        "multi_agent",
    ] {
        common.extend(["--disable".into(), f.into()]);
    }
    let cfg = |k: &str, v: String| vec!["-c".to_string(), format!("{k}={v}")];
    common.extend(cfg("sandbox_mode", toml_str("read-only")));
    common.extend(cfg("developer_instructions", toml_str(&o.system)));
    if !o.effort.is_empty() {
        common.extend(cfg("model_reasoning_effort", toml_str(&o.effort)));
    }
    common.extend(cfg("mcp_servers.steve.command", toml_str(&o.mcp.exe)));
    common.extend(cfg(
        "mcp_servers.steve.args",
        serde_json::to_string(&o.mcp.args()).unwrap(),
    ));
    // A call waits for the user's approval and then the command: no short timeout.
    common.extend(cfg("mcp_servers.steve.tool_timeout_sec", "86400".into()));
    common.extend(cfg(
        "mcp_servers.steve.default_tools_approval_mode",
        toml_str("approve"),
    ));
    if !o.model.is_empty() {
        common.extend(["-m".into(), o.model.clone()]);
    }
    common.extend(o.extra_args.iter().cloned());
    let env = clean_env();
    let build = move |text: &str, session: Option<&str>| {
        let mut c = Command::new(&exe);
        c.arg("exec");
        if let Some(s) = session {
            c.arg("resume").args(&common).arg(s);
        } else {
            c.args(&common);
        }
        c.arg("--").arg(text);
        c.env_clear()
            .envs(env.clone())
            .env("CODEX_HOME", &home)
            .current_dir(&work);
        c
    };
    Ok(per_turn("codex", build, Parser, o.resume.clone()))
}

struct Parser;

impl LineParser for Parser {
    fn line(&mut self, v: &Value, out: &mut Vec<Ev>, ended: &mut bool) {
        match v["type"].as_str().unwrap_or("") {
            "thread.started" => {
                if let Some(id) = v["thread_id"].as_str() {
                    out.push(Ev::Session(id.into()));
                }
            }
            "item.started" | "item.completed" | "item.updated" => {
                let done = v["type"] == "item.completed";
                let it = &v["item"];
                match it["type"].as_str().unwrap_or("") {
                    "agent_message" if done => {
                        let t = it["text"].as_str().unwrap_or("");
                        if !t.trim().is_empty() {
                            out.push(Ev::TextStart);
                            out.push(Ev::Text(t.to_string()));
                            out.push(Ev::TextEnd);
                        }
                    }
                    "reasoning" => out.push(Ev::Thinking),
                    "mcp_tool_call" => {
                        let server = it["server"].as_str().unwrap_or("");
                        if server == "steve" {
                            return;
                        }
                        let name = format!("{server}.{}", it["tool"].as_str().unwrap_or(""));
                        if !done {
                            out.push(Ev::Tool(describe(&name, &it["arguments"])));
                        } else if let Some(e) = it["error"]["message"].as_str() {
                            out.push(Ev::ToolFailed(e.chars().take(150).collect()));
                        }
                    }
                    "command_execution" if !done => {
                        out.push(Ev::Denied(format!(
                            "codex shell: {}",
                            it["command"].as_str().unwrap_or("")
                        )));
                    }
                    "file_change" if !done => out.push(Ev::Denied("codex file change".into())),
                    "error" if done => {
                        let m = it["message"].as_str().unwrap_or("");
                        // A known, harmless notice when code mode has no host.
                        if !m.contains("Code Mode") {
                            out.push(Ev::Notice(format!(
                                "codex: {}",
                                m.chars().take(200).collect::<String>()
                            )));
                        }
                    }
                    _ => {}
                }
            }
            "turn.completed" => {
                *ended = true;
                out.push(Ev::TurnEnd {
                    error: None,
                    interrupted: false,
                });
            }
            "turn.failed" => {
                *ended = true;
                let m = v["error"]["message"]
                    .as_str()
                    .unwrap_or("turn failed")
                    .to_string();
                out.push(Ev::TurnEnd {
                    error: Some(m),
                    interrupted: false,
                });
            }
            "error" => {
                let m = v["message"].as_str().unwrap_or("");
                if m.contains("Reconnecting") || m.contains("retry") {
                    out.push(Ev::Retry(m.chars().take(80).collect()));
                } else {
                    out.push(Ev::Notice(format!(
                        "codex: {}",
                        m.chars().take(200).collect::<String>()
                    )));
                }
            }
            _ => {}
        }
    }
}
