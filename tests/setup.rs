//! Setup: login checks (the CLIs' real outputs on a Mac, account details replaced),
//! model listings, and writing config.toml without losing what is there.

use std::time::Duration;
use steve::agent::Kind;
use steve::setup::{
    Found, Login, assemble, default_pick, list_args, parse_login, parse_models, save, status_args, table,
    warning,
};

fn login(k: Kind, code: i32, out: &str, err: &str) -> Login {
    parse_login(k, Some(code), out, err)
}

#[test]
fn claude_auth_status() {
    let yes = r#"{
  "loggedIn": true,
  "authMethod": "claude.ai",
  "apiProvider": "firstParty",
  "email": "someone@example.com",
  "subscriptionType": "max"
}"#;
    let no = r#"{
  "loggedIn": false,
  "authMethod": "none",
  "apiProvider": "firstParty",
  "loginExpiresAt": null
}"#;
    assert_eq!(login(Kind::Claude, 0, yes, ""), Login::Yes);
    assert_eq!(login(Kind::Claude, 1, no, ""), Login::No);
    assert_eq!(login(Kind::Claude, 1, "", "error"), Login::No);
    assert!(matches!(login(Kind::Claude, 127, "", "boom"), Login::Unknown(_)));
    assert_eq!(status_args(Kind::Claude, "sonnet"), ["auth", "status", "--json"]);
}

#[test]
fn codex_login_status() {
    assert_eq!(login(Kind::Codex, 0, "Logged in using ChatGPT\n", ""), Login::Yes);
    assert_eq!(login(Kind::Codex, 0, "Logged in using an API key - sk-***\n", ""), Login::Yes);
    assert_eq!(login(Kind::Codex, 1, "Not logged in\n", ""), Login::No);
    assert_eq!(login(Kind::Codex, 1, "", "Not logged in\n"), Login::No);
}

#[test]
fn cursor_status() {
    let yes = r#"{"status":"authenticated","isAuthenticated":true,"hasAccessToken":true,"hasRefreshToken":true,"userInfo":{"email":"someone@example.com","userId":1}}"#;
    let no = r#"{"status":"unauthenticated","isAuthenticated":false,"hasAccessToken":false,"hasRefreshToken":false}"#;
    assert_eq!(login(Kind::Cursor, 0, yes, ""), Login::Yes);
    // cursor-agent exits 0 either way.
    assert_eq!(login(Kind::Cursor, 0, no, ""), Login::No);
    assert_eq!(login(Kind::Cursor, 0, "Not logged in\n", ""), Login::No);
    assert_eq!(login(Kind::Cursor, 0, "✓ Logged in as someone@example.com\n", ""), Login::Yes);
}

#[test]
fn agy_login_status() {
    assert_eq!(login(Kind::Agy, 0, "Signed in as someone@example.com (Google OAuth).\n", ""), Login::Yes);
    assert_eq!(
        login(Kind::Agy, 1, "", "Error: not signed in; run 'antigravity login' to sign in\n"),
        Login::No
    );
}

#[test]
fn pi_auth_check() {
    assert_eq!(login(Kind::Pi, 0, r#"{"status":"ready","provider":"openrouter","authType":"oauth"}"#, ""), Login::Yes);
    assert_eq!(
        login(Kind::Pi, 1, r#"{"status":"not_ready","provider":"openrouter","reason":"credentials_not_configured"}"#, ""),
        Login::No
    );
    assert_eq!(login(Kind::Pi, 2, r#"{"status":"invalid","provider":"openrouter"}"#, ""), Login::No);
    let a = status_args(Kind::Pi, "openrouter/google/gemini-2.5-flash-lite");
    assert_eq!(a, ["auth", "check", "--json", "--no-refresh", "--model", "openrouter/google/gemini-2.5-flash-lite"]);
    assert!(!a.iter().any(|x| x == "--credentials"), "never asks pi for the credential");
    assert_eq!(steve::setup::login_cmd(Kind::Pi, "openrouter/x"), "pi auth login openrouter");
}

#[test]
fn opencode_auth_list() {
    assert_eq!(login(Kind::Opencode, 0, "No authenticated integrations\n", ""), Login::No);
    assert_eq!(login(Kind::Opencode, 0, "anthropic  oauth\n", ""), Login::Yes);
    assert!(matches!(login(Kind::Opencode, 1, "", "Server process exited with code 1"), Login::Unknown(_)));
    assert!(status_args(Kind::Opencode, "").contains(&"--standalone".to_string()));
}

#[test]
fn muse_usage() {
    let yes = r#"{"allowance":null,"hint":"the server sent no usage data for this subscription","reason":"server_sent_no_usage","schemaVersion":1}"#;
    assert_eq!(login(Kind::Muse, 0, yes, ""), Login::Yes);
    assert_eq!(login(Kind::Muse, 1, "", "muse usage: not logged in: run `muse login` first\n"), Login::No);
    assert!(matches!(login(Kind::Muse, 1, "", "network down"), Login::Unknown(_)));
}

#[test]
fn unknown_never_shows_an_email() {
    let Login::Unknown(why) = login(Kind::Agy, 3, "Signed in as someone@example.com, but", "") else {
        panic!("unknown")
    };
    assert!(!why.contains("someone@"), "{why}");
}

#[test]
fn model_listings() {
    let codex = r#"{"models":[
        {"slug":"gpt-6.2-sol","display_name":"GPT-6.2-Sol","visibility":"list","priority":1},
        {"slug":"gpt-reserve","display_name":"GPT-Reserve","visibility":"hide","priority":3},
        {"slug":"gpt-6-luna","display_name":"GPT-6-Luna","visibility":"list","priority":8},
        {"slug":"gpt-6.2-astra","display_name":"GPT-6.2-Astra","visibility":"list","priority":2}]}"#;
    let ids: Vec<String> = parse_models(Kind::Codex, codex).into_iter().map(|m| m.0).collect();
    assert_eq!(ids, ["gpt-6.2-sol", "gpt-6.2-astra", "gpt-6-luna"]);
    let cursor = "Available models\n\nauto - Auto (default)\ngpt-5.3-codex-low - Codex 5.3 Low\ngrok-4.7-low-fast - Grok 4.7 Low Fast\u{200b}\u{200b}\n";
    let c = parse_models(Kind::Cursor, cursor);
    assert_eq!(c[0], ("auto".to_string(), "Auto (default)".to_string()));
    assert_eq!(c[2].1, "Grok 4.7 Low Fast");
    let agy = "gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\ngemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\n";
    assert_eq!(parse_models(Kind::Agy, agy).len(), 2);
    let oc = "opencode/big-pickle\nopencode/flint-v1.1-free\n\n";
    assert_eq!(parse_models(Kind::Opencode, oc)[1].0, "opencode/flint-v1.1-free");

    // The default first, then the listing (no duplicates), at most 4 before the current one.
    let live = parse_models(Kind::Codex, codex);
    let v = assemble(Kind::Codex, None, &live);
    let ids: Vec<&str> = v.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gpt-6-luna", "gpt-6.2-sol", "gpt-6.2-astra"]);
    let v = assemble(Kind::Claude, Some("claude-opus-4-8"), &[]);
    assert_eq!(v[0].id, "claude-opus-4-8");
    assert_eq!(v[1].id, "claude-haiku-5-5");
    assert_eq!(v.len(), 4);
    let v = assemble(Kind::Claude, Some("claude-sonnet-5-5"), &[]);
    assert_eq!(v.len(), 3, "a configured model in the list is not repeated");
    assert_eq!(assemble(Kind::Opencode, None, &[])[0].id, "", "opencode's own default");
}

fn found(k: Kind, login: Option<Login>) -> Found {
    Found {
        kind: k,
        path: login.as_ref().map(|_| "/bin/true".into()),
        login,
        model: k.default_model().into(),
        took: Duration::from_millis(10),
    }
}

#[test]
fn default_row_and_table() {
    let f = vec![
        found(Kind::Claude, None),
        found(Kind::Codex, Some(Login::No)),
        found(Kind::Cursor, Some(Login::Yes)),
        found(Kind::Opencode, Some(Login::No)),
    ];
    assert_eq!(default_pick(&f, Kind::Cursor), Some(2), "the current agent, logged in");
    assert_eq!(default_pick(&f, Kind::Codex), Some(2), "a logged-in agent beats a logged-out current one");
    assert_eq!(default_pick(&f, Kind::Claude), Some(2), "claude is missing: the first logged-in one");
    let out = vec![
        found(Kind::Claude, Some(Login::No)),
        found(Kind::Codex, Some(Login::Yes)),
    ];
    assert_eq!(default_pick(&out, Kind::Claude), Some(1), "claude logged out, codex logged in");
    let both = vec![
        found(Kind::Claude, Some(Login::Yes)),
        found(Kind::Codex, Some(Login::Yes)),
    ];
    assert_eq!(default_pick(&both, Kind::Codex), Some(1), "the current agent first");
    assert_eq!(default_pick(&both, Kind::Pi), Some(0), "else claude");
    let nobody = vec![
        found(Kind::Claude, Some(Login::No)),
        found(Kind::Codex, Some(Login::No)),
    ];
    assert_eq!(default_pick(&nobody, Kind::Codex), Some(1), "none logged in: the current one");
    let none = vec![found(Kind::Claude, None)];
    assert_eq!(default_pick(&none, Kind::Claude), None);
    let t = table(&f);
    assert!(t.lines().next().unwrap().starts_with("agent"));
    assert!(t.contains("claude    no         -"), "{t}");
    assert!(t.contains("install: brew install --cask claude-code"), "{t}");
    assert!(t.contains("run: codex login"), "{t}");
    assert!(t.contains("cursor    yes        yes"), "{t}");
    assert!(t.contains("no (free tier)"), "{t}");
}

fn tmp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("steve-setup-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn save_keeps_everything_else() {
    let d = tmp("keep");
    let p = d.join("steve/config.toml");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let before = r#"# my steve settings
agent = "codex"   # the agent steve starts with

[agents.claude]
effort = "medium" # think harder
args = ["--verbose"]

[agents.codex]
model = "gpt-6-luna"
effort = "low"

[extra]
keep = true
"#;
    std::fs::write(&p, before).unwrap();
    save(&p, Kind::Claude, "claude-haiku-5-5").unwrap();
    let after = std::fs::read_to_string(&p).unwrap();
    assert!(after.contains("# my steve settings"), "{after}");
    assert!(after.contains("agent = \"claude\"   # the agent steve starts with"), "{after}");
    assert!(after.contains("effort = \"medium\" # think harder"), "{after}");
    assert!(after.contains("args = [\"--verbose\"]"), "{after}");
    assert!(after.contains("model = \"gpt-6-luna\""), "{after}");
    assert!(after.contains("[extra]\nkeep = true"), "{after}");
    let v: toml::Value = toml::from_str(&after).unwrap();
    assert_eq!(v["agent"].as_str(), Some("claude"));
    assert_eq!(v["agents"]["claude"]["model"].as_str(), Some("claude-haiku-5-5"));
    assert_eq!(v["agents"]["claude"]["effort"].as_str(), Some("medium"));
    assert_eq!(v["agents"]["codex"]["model"].as_str(), Some("gpt-6-luna"));

    // Again: replaces the model in place.
    save(&p, Kind::Claude, "claude-sonnet-5-5").unwrap();
    let again = std::fs::read_to_string(&p).unwrap();
    assert_eq!(again.matches("[agents.claude]").count(), 1, "{again}");
    assert!(again.contains("model = \"claude-sonnet-5-5\""), "{again}");

    // An inline table works too; an empty model removes the key.
    std::fs::write(&p, "agents = { opencode = { model = \"x/y\", effort = \"\" } }\n").unwrap();
    save(&p, Kind::Opencode, "").unwrap();
    let v: toml::Value = toml::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    assert_eq!(v["agent"].as_str(), Some("opencode"));
    assert!(v["agents"]["opencode"].get("model").is_none());
    assert_eq!(v["agents"]["opencode"]["effort"].as_str(), Some(""));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn save_new_file_and_bad_file() {
    let d = tmp("new");
    let p = d.join("steve/config.toml");
    save(&p, Kind::Codex, "gpt-6-luna").unwrap();
    let s = std::fs::read_to_string(&p).unwrap();
    assert_eq!(s, "agent = \"codex\"\n\n[agents.codex]\nmodel = \"gpt-6-luna\"\n");
    // Not TOML: refused, and the file stays as it was.
    std::fs::write(&p, "agent = \n[[[").unwrap();
    assert!(save(&p, Kind::Claude, "x").is_err());
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "agent = \n[[[");
    // Through a symlink: the link stays, its target changes.
    let real = d.join("real.toml");
    std::fs::write(&real, "agent = \"pi\"\n").unwrap();
    let link = d.join("link.toml");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    save(&link, Kind::Claude, "claude-haiku-5-5").unwrap();
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert!(std::fs::read_to_string(&real).unwrap().contains("agent = \"claude\""));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn warnings_and_listing_args() {
    let w = |k, l| warning(&found(k, Some(l)));
    assert_eq!(w(Kind::Claude, Login::Yes), None);
    assert_eq!(
        w(Kind::Codex, Login::No).unwrap(),
        "codex is not logged in: log in with codex login first"
    );
    let oc = w(Kind::Opencode, Login::No).unwrap();
    assert!(oc.starts_with("the free tier works"), "{oc}");
    assert!(!oc.contains("first"), "{oc}");
    let un = w(Kind::Agy, Login::Unknown("no answer in 3 s".into())).unwrap();
    assert_eq!(un, "steve could not check agy (no answer in 3 s); if it fails, try agy login");
    // opencode without --standalone starts a background service that outlives steve.
    assert!(list_args(Kind::Opencode).unwrap().contains(&"--standalone"));
    assert!(status_args(Kind::Opencode, "").contains(&"--standalone".to_string()));
}

#[test]
fn save_keeps_mode_and_line_endings() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp("mode");
    let p = d.join("config.toml");
    std::fs::write(&p, "# c\r\nagent = \"codex\" # x\r\n\r\n[extra]\r\nkeep = true\r\n").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    save(&p, Kind::Claude, "claude-haiku-5-5").unwrap();
    let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let s = std::fs::read_to_string(&p).unwrap();
    assert!(s.contains("agent = \"claude\" # x\r\n"), "{s:?}");
    assert_eq!(s.matches('\n').count(), s.matches("\r\n").count(), "{s:?}");
    let v: toml::Value = toml::from_str(&s).unwrap();
    assert_eq!(v["agents"]["claude"]["model"].as_str(), Some("claude-haiku-5-5"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn save_from_two_threads_keeps_both() {
    let d = tmp("race");
    let p = d.join("config.toml");
    let ts: Vec<_> = [(Kind::Claude, "claude-haiku-5-5"), (Kind::Codex, "gpt-6-luna")]
        .into_iter()
        .map(|(k, m)| {
            let p = p.clone();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    save(&p, k, m).unwrap();
                }
            })
        })
        .collect();
    for t in ts {
        t.join().unwrap();
    }
    let v: toml::Value = toml::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    assert_eq!(v["agents"]["claude"]["model"].as_str(), Some("claude-haiku-5-5"));
    assert_eq!(v["agents"]["codex"]["model"].as_str(), Some("gpt-6-luna"));
    let _ = std::fs::remove_dir_all(&d);
}

/// A busy Mac: a status check that times out falls back to checking that the login
/// exists, and says "probably".
#[test]
fn slow_check_falls_back_to_existence() {
    use steve::setup::{LIMIT, login_places};
    assert!(LIMIT >= Duration::from_secs(8), "room for a Node CLI on a loaded Mac");
    let home = std::path::Path::new("/Users/someone");
    let (files, svc) = login_places(Kind::Claude, home);
    assert_eq!(svc, Some("Claude Code-credentials"));
    assert!(files.iter().any(|f| f.ends_with(".credentials.json")));
    assert_eq!(login_places(Kind::Cursor, home).1, Some("cursor-access-token"));
    assert!(login_places(Kind::Codex, home).0.iter().any(|f| f.ends_with("auth.json")));
    assert_eq!(login_places(Kind::Agy, home), (vec![], None));

    let p = Login::Probably("slow check (no answer in 8 s); its login is in the keychain".into());
    let f = found(Kind::Claude, Some(p.clone()));
    assert!(f.logged_in(), "a probable login is a fine default row");
    assert_eq!(f.status(), "probably logged in");
    let w = warning(&f).unwrap();
    assert!(w.starts_with("claude is probably logged in: slow check"), "{w}");
    let t = table(&[f]);
    let row = t.lines().nth(1).unwrap();
    assert!(row.contains(" probably ") && row.contains("its login is in the keychain") && row.contains("claude auth login"), "{row}");
    let f = vec![found(Kind::Codex, Some(Login::No)), found(Kind::Claude, Some(p))];
    assert_eq!(default_pick(&f, Kind::Codex), Some(1));
}
