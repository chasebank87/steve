//! Backends that run one CLI process per turn (codex exec, pi -p): spawn, read JSON
//! lines into events, resume the session id on the next turn, SIGINT to interrupt.

use super::{Cmd, Ev, Handle, last_line, tail_push};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::Value;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

pub trait LineParser: Send + 'static {
    /// Events for one JSON line of output. Set `*ended` once the turn is over.
    fn line(&mut self, v: &Value, out: &mut Vec<Ev>, ended: &mut bool);
}

pub fn per_turn<B, P>(
    name: &'static str,
    mut build: B,
    mut parser: P,
    session: Option<String>,
) -> Handle
where
    B: FnMut(&str, Option<&str>) -> Command + Send + 'static,
    P: LineParser,
{
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Ev>();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
    tokio::spawn(async move {
        let mut session = session;
        if let Some(s) = &session {
            let _ = ev_tx.send(Ev::Session(s.clone()));
        }
        while let Some(c) = cmd_rx.recv().await {
            let text = match c {
                Cmd::Send(t) => t,
                Cmd::Interrupt => continue,
                Cmd::Close => break,
            };
            let mut cmd = build(&text, session.as_deref());
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0)
                .kill_on_drop(true);
            let mut child = match crate::atuin::spawn_async(&mut cmd) {
                Ok(c) => c,
                Err(e) => {
                    let _ = ev_tx.send(Ev::TurnEnd {
                        error: Some(format!("cannot start {name}: {e}")),
                        interrupted: false,
                    });
                    continue;
                }
            };
            let pid = child.id().map(|p| Pid::from_raw(p as i32));
            let _group = super::Group::new(child.id());
            let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
            let mut stderr = child.stderr.take().unwrap();
            let errtail = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
            let et = errtail.clone();
            let errtask = tokio::spawn(async move {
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
            let mut ended = false;
            let mut interrupted = false;
            let mut closing = false;
            loop {
                tokio::select! {
                    l = lines.next_line() => {
                        let Ok(Some(l)) = l else { break };
                        let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                        let mut out = vec![];
                        parser.line(&v, &mut out, &mut ended);
                        for e in out {
                            if let Ev::Session(s) = &e {
                                session = Some(s.clone());
                            }
                            let _ = ev_tx.send(e);
                        }
                    }
                    c = cmd_rx.recv() => match c {
                        Some(Cmd::Interrupt) => {
                            interrupted = true;
                            if let Some(p) = pid { let _ = kill(p, Signal::SIGINT); }
                        }
                        Some(Cmd::Send(_)) => {} // one turn at a time; the UI never does this
                        Some(Cmd::Close) | None => {
                            closing = true;
                            if let Some(p) = pid { let _ = kill(p, Signal::SIGTERM); }
                            break;
                        }
                    }
                }
            }
            let status =
                tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await;
            let _ = tokio::time::timeout(std::time::Duration::from_millis(300), errtask).await;
            if closing {
                break;
            }
            if !ended {
                let why = last_line(&errtail.lock().unwrap());
                let error = (!interrupted).then(|| match status {
                    Ok(Ok(s)) if !why.is_empty() => format!("{name} exited ({s}): {why}"),
                    Ok(Ok(s)) => format!("{name} exited ({s}) without finishing the turn"),
                    _ => format!("{name} did not exit"),
                });
                let _ = ev_tx.send(Ev::TurnEnd { error, interrupted });
            }
        }
    });
    Handle {
        tx: cmd_tx,
        rx: ev_rx,
    }
}
