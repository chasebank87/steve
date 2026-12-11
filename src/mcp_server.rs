//! `steve mcp --sock S --token-file T`: the stdio MCP server an agent CLI launches.
//! It answers the MCP handshake itself and relays each tools/call to the running TUI
//! over its unix socket. Unknown methods get -32601.
//!
//! A call can wait a long time (an approval box, a long command), so while one is
//! pending the server sends progress notifications when the client asked for them
//! (pi and others reset their timeout on progress), and a `notifications/cancelled`
//! from the client is relayed, so the TUI drops the card and never runs the command.

use crate::tools::{ToolReply, mcp_handle};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::{Mutex, mpsc, oneshot};

type Waiters = Arc<StdMutex<HashMap<u64, oneshot::Sender<ToolReply>>>>;

struct Conn {
    w: OwnedWriteHalf,
    waiters: Waiters,
}

struct Remote {
    sock: String,
    token_file: String,
    conn: Mutex<Option<Conn>>,
    next: std::sync::atomic::AtomicU64,
}

impl Remote {
    /// Connect (once) and start the reader that hands each answer to its caller.
    async fn connect(&self) -> Result<(), String> {
        let mut g = self.conn.lock().await;
        if g.is_some() {
            return Ok(());
        }
        let token = std::fs::read_to_string(&self.token_file)
            .map_err(|e| format!("steve is not running ({e})"))?;
        let s = UnixStream::connect(&self.sock)
            .await
            .map_err(|e| format!("steve is not running ({e})"))?;
        let (r, mut w) = s.into_split();
        w.write_all(format!("{}\n", json!({"token": token.trim()})).as_bytes())
            .await
            .map_err(|_| "steve closed the connection".to_string())?;
        let waiters: Waiters = Arc::default();
        let ws = waiters.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let v: Value = serde_json::from_str(&l).unwrap_or(json!({}));
                let reply = if let Some(e) = v.get("error").and_then(Value::as_str) {
                    // A refused connection answers nothing else.
                    let e = format!("steve refused the call: {e}");
                    for (_, tx) in ws.lock().unwrap().drain() {
                        let _ = tx.send(ToolReply::err(e.clone()));
                    }
                    break;
                } else {
                    ToolReply {
                        text: v.get("text").and_then(Value::as_str).unwrap_or("").into(),
                        is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                    }
                };
                let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
                if let Some(tx) = ws.lock().unwrap().remove(&id) {
                    let _ = tx.send(reply);
                }
            }
            // Dropping the senders tells every waiting call that steve went away.
            ws.lock().unwrap().clear();
        });
        *g = Some(Conn { w, waiters });
        Ok(())
    }

    async fn send(&self, v: Value) -> bool {
        let mut g = self.conn.lock().await;
        let Some(c) = g.as_mut() else { return false };
        if c.w.write_all(format!("{v}\n").as_bytes()).await.is_err() {
            *g = None;
            return false;
        }
        true
    }

    /// Run one tool in the TUI. `id` is this call's relay id (for a cancel).
    async fn call(&self, id: u64, name: String, args: Value) -> ToolReply {
        if let Err(e) = self.connect().await {
            return ToolReply::err(e);
        }
        let (tx, rx) = oneshot::channel();
        {
            let g = self.conn.lock().await;
            match g.as_ref() {
                Some(c) => c.waiters.lock().unwrap().insert(id, tx),
                None => return ToolReply::err("steve closed the connection"),
            };
        }
        if !self
            .send(json!({"id": id, "name": name, "args": args}))
            .await
        {
            return ToolReply::err("steve closed the connection");
        }
        rx.await
            .unwrap_or_else(|_| ToolReply::err("steve closed before the tool finished"))
    }
}

pub async fn serve(sock: String, token_file: String) -> i32 {
    let remote = Arc::new(Remote {
        sock,
        token_file,
        conn: Mutex::new(None),
        next: 1.into(),
    });
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(v) = out_rx.recv().await {
            if stdout.write_all(format!("{v}\n").as_bytes()).await.is_err()
                || stdout.flush().await.is_err()
            {
                return;
            }
        }
    });
    // The client's request id (as JSON text) -> this call's relay id.
    let inflight: Arc<StdMutex<HashMap<String, u64>>> = Arc::default();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if msg["method"] == "notifications/cancelled" {
            let key = msg["params"]["requestId"].to_string();
            let rid = inflight.lock().unwrap().remove(&key);
            if let Some(rid) = rid {
                remote.send(json!({"cancel": rid})).await;
            }
            continue;
        }
        let is_call = msg["method"] == "tools/call";
        let key = msg["id"].to_string();
        let rid = remote
            .next
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // Known before the next line is read, so a cancel right behind it finds it.
        if is_call {
            inflight.lock().unwrap().insert(key.clone(), rid);
        }
        let remote = remote.clone();
        let out = out_tx.clone();
        let inflight = inflight.clone();
        // Each request runs on its own, so a ping is answered while a command runs.
        tokio::spawn(async move {
            let ticker = match (is_call, msg["params"]["_meta"].get("progressToken")) {
                (true, Some(tok)) => {
                    let (tok, out) = (tok.clone(), out.clone());
                    Some(tokio::spawn(async move {
                        let mut n = 0u64;
                        loop {
                            tokio::time::sleep(Duration::from_secs(15)).await;
                            n += 1;
                            let _ = out.send(json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": tok, "progress": n, "message": "waiting for the user or the command"}}));
                        }
                    }))
                }
                _ => None,
            };
            let r = mcp_handle(&msg, |n, a| {
                let remote = remote.clone();
                async move { remote.call(rid, n, a).await }
            })
            .await;
            if let Some(t) = ticker {
                t.abort();
            }
            let cancelled = is_call && inflight.lock().unwrap().remove(&key).is_none();
            // A cancelled request gets no response (MCP says the client ignores it).
            if let Some(r) = r
                && !cancelled
            {
                let _ = out.send(r);
            }
        });
    }
    drop(out_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    0
}
