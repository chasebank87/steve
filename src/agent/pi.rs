//! pi coding agent: `pi -p --mode json`, one process per turn, the same session id each
//! time. pi has no permission prompts, so its built-in tools are always off
//! (--no-builtin-tools) and only steve's MCP tools remain. The agent folder is steve's
//! own per run: mcp.json for `steve mcp` and a link to the user's auth.json, so the
//! user's extensions, skills and context files do not load. Sessions live in steve's
//! folder. The zsh `pi` function's Doppler token is never read or printed.

use super::turns::{LineParser, per_turn};
use super::{Ev, Handle, SessionOpts, clean_env, describe};
use crate::tools::is_steve_tool;
use serde_json::{Value, json};
use tokio::process::Command;

pub fn start(o: SessionOpts) -> Result<Handle, String> {
    let exe = super::which("pi").ok_or("pi is not on PATH")?;
    let agent_dir = o.run_dir.join("pi-agent");
    let sessions = o.home.join("sessions");
    let work = o.home.join("work");
    for d in [&agent_dir, &sessions, &work] {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    if let Some(h) = std::env::var_os("HOME") {
        let _ = std::os::unix::fs::symlink(
            std::path::PathBuf::from(h).join(".pi/agent/auth.json"),
            agent_dir.join("auth.json"),
        );
    }
    // An approval or a long command can take far longer than pi's 60 s default; steve
    // also sends progress while a call waits, which resets pi's timer.
    let mcp = json!({"mcpServers": {"steve": {"command": o.mcp.exe, "args": o.mcp.args(), "exposure": "direct", "timeout": 86400}}});
    std::fs::write(agent_dir.join("mcp.json"), mcp.to_string()).map_err(|e| e.to_string())?;
    let session = o.resume.clone().unwrap_or_else(uuid4);
    let (model, effort, system, extra) = (
        o.model.clone(),
        o.effort.clone(),
        o.system.clone(),
        o.extra_args.clone(),
    );
    let env = clean_env();
    let build = move |text: &str, session: Option<&str>| {
        let mut c = Command::new(&exe);
        c.arg("--agent-dir")
            .arg(&agent_dir)
            .arg("--session-dir")
            .arg(&sessions);
        c.args([
            "-p",
            "--mode",
            "json",
            "--no-skills",
            "--no-context-files",
            "--no-prompt-templates",
            "--no-builtin-tools",
        ]);
        if let Some(s) = session {
            c.args(["--session-id", s]);
        }
        if !model.is_empty() {
            c.args(["--model", &model]);
        }
        if !effort.is_empty() {
            c.args(["--thinking", &effort]);
        }
        c.args(["--system-prompt", &system]).args(&extra).arg(text);
        c.env_clear().envs(env.clone()).current_dir(&work);
        c
    };
    Ok(per_turn("pi", build, Parser { open: false }, Some(session)))
}

/// A random UUID v4 for a new pi session.
pub fn uuid4() -> String {
    let h = crate::relay::random_hex(16);
    let mut b: Vec<char> = h.chars().collect();
    b[12] = '4';
    b[16] = ['8', '9', 'a', 'b'][(b[16].to_digit(16).unwrap_or(0) % 4) as usize];
    let s: String = b.into_iter().collect();
    format!(
        "{}-{}-{}-{}-{}",
        &s[0..8],
        &s[8..12],
        &s[12..16],
        &s[16..20],
        &s[20..32]
    )
}

struct Parser {
    open: bool,
}

impl LineParser for Parser {
    fn line(&mut self, v: &Value, out: &mut Vec<Ev>, ended: &mut bool) {
        match v["type"].as_str().unwrap_or("") {
            "message_update" => {
                let e = &v["assistantMessageEvent"];
                match e["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        if !self.open {
                            self.open = true;
                            out.push(Ev::TextStart);
                        }
                        out.push(Ev::Text(e["delta"].as_str().unwrap_or("").to_string()));
                    }
                    "thinking_delta" | "thinking_start" => out.push(Ev::Thinking),
                    "text_end" if self.open => {
                        self.open = false;
                        out.push(Ev::TextEnd);
                    }
                    _ => {}
                }
            }
            "message_end" | "turn_end" => {
                if self.open {
                    self.open = false;
                    out.push(Ev::TextEnd);
                }
            }
            "tool_execution_start" => {
                let n = v["toolName"].as_str().unwrap_or("");
                if !is_steve_tool(n) {
                    out.push(Ev::Tool(describe(n, &v["args"])));
                }
            }
            "tool_execution_end" => {
                let n = v["toolName"].as_str().unwrap_or("");
                if v["isError"] == true && !is_steve_tool(n) {
                    let t = v["result"]["content"][0]["text"]
                        .as_str()
                        .unwrap_or("failed");
                    out.push(Ev::ToolFailed(t.chars().take(150).collect()));
                }
            }
            "agent_end" | "agent_settled" => {
                if *ended {
                    return;
                }
                if self.open {
                    self.open = false;
                    out.push(Ev::TextEnd);
                }
                *ended = true;
                let interrupted = v["aborted"] == true;
                let error = v["error"].as_str().map(str::to_string).or_else(|| {
                    // A failed model call shows up as an assistant message with an error.
                    v["messages"]
                        .as_array()
                        .and_then(|m| m.last())
                        .and_then(|m| m["errorMessage"].as_str())
                        .map(str::to_string)
                });
                out.push(Ev::TurnEnd { error, interrupted });
            }
            _ => {}
        }
    }
}
