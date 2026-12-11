//! The TUI side of `steve mcp`: a unix socket in the session's private folder. A client
//! first sends `{"token": …}`, then one JSON line per tool call
//! `{"id", "name", "args"}`, and gets `{"id", "text", "is_error"}` back.

use crate::tools::{ToolTx, call_ui};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

pub struct Relay {
    pub sock: PathBuf,
    pub token_file: PathBuf,
    /// A short folder made for the socket when `dir` was too deep; removed on exit.
    pub extra_dir: Option<PathBuf>,
}

pub fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .is_err()
    {
        // Not expected on macOS; still unique enough for a socket in a 0700 folder.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        b = t.to_le_bytes().iter().cycle().take(n).copied().collect();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Constant-time comparison, so the token cannot be guessed byte by byte.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Listen in `dir` (a folder only this user can open) and hand calls to the UI.
pub fn start(dir: &Path, tools: ToolTx) -> io::Result<Relay> {
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    // A unix socket path must fit in 104 bytes on macOS; a deep state folder goes to
    // a private folder under TMPDIR instead.
    let mut sock = dir.join("mcp.sock");
    let mut extra_dir = None;
    if sock.as_os_str().len() > 100 {
        let d =
            std::env::temp_dir().join(format!("steve-{}-{}", std::process::id(), random_hex(4)));
        std::fs::create_dir_all(&d)?;
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700))?;
        sock = d.join("mcp.sock");
        extra_dir = Some(d);
    }
    let _ = std::fs::remove_file(&sock);
    let token = random_hex(32);
    let token_file = dir.join("mcp.token");
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&token_file)?;
        std::io::Write::write_all(&mut f, token.as_bytes())?;
    }
    let listener = UnixListener::bind(&sock)?;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let tools = tools.clone();
            let token = token.clone();
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                let Ok(Some(first)) = lines.next_line().await else {
                    return;
                };
                let ok = serde_json::from_str::<Value>(&first)
                    .ok()
                    .and_then(|v| {
                        v.get("token")
                            .and_then(Value::as_str)
                            .map(|t| same(t, &token))
                    })
                    .unwrap_or(false);
                if !ok {
                    let _ = w.write_all(b"{\"error\":\"bad token\"}\n").await;
                    return;
                }
                // Calls run side by side; answers go out through one writer. A
                // `{"cancel": id}` line drops that call: the TUI sees its reply
                // channel close, removes the card and runs nothing.
                let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
                let writer = tokio::spawn(async move {
                    while let Some(v) = out_rx.recv().await {
                        if w.write_all(format!("{v}\n").as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
                let mut calls: HashMap<u64, tokio::task::AbortHandle> = HashMap::new();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Ok(v) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    calls.retain(|_, h| !h.is_finished());
                    if let Some(id) = v.get("cancel").and_then(Value::as_u64) {
                        if let Some(h) = calls.remove(&id) {
                            h.abort();
                        }
                        continue;
                    }
                    let name = v
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let args = v.get("args").cloned().unwrap_or(json!({}));
                    let id = v.get("id").cloned().unwrap_or(Value::Null);
                    let (tools, out) = (tools.clone(), out_tx.clone());
                    let t = tokio::spawn(async move {
                        let r = call_ui(&tools, &name, args).await;
                        let _ = out.send(json!({"id": id, "text": r.text, "is_error": r.is_error}));
                    });
                    if let Some(id) = v.get("id").and_then(Value::as_u64) {
                        calls.insert(id, t.abort_handle());
                    }
                }
                // The client went away: its pending calls are dropped too.
                for (_, h) in calls {
                    h.abort();
                }
                drop(out_tx);
                let _ = writer.await;
            });
        }
    });
    Ok(Relay {
        sock,
        token_file,
        extra_dir,
    })
}
