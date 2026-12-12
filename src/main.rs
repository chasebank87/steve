//! steve: press ? at an empty zsh prompt.
//!
//!   steve [--zle] [--result F] [--context F] [--state DIR] [--agent NAME] [request…]
//!   steve setup [--check]                   (pick the agent and model; without a terminal, a table)
//!   steve mcp --sock S --token-file T      (started by agent CLIs, not by people)

use std::path::PathBuf;
use steve::ui::app::{App, Args};

const USAGE: &str = "usage: steve [--agent NAME] [request…]
       steve setup            pick the agent and model (installed and logged-in check)
       steve setup --check    print which agents are installed and logged in
       steve --version
Press ? at an empty zsh prompt once steve.plugin.zsh is loaded.
Settings: ~/.config/steve/config.toml, STEVE_AGENT, STEVE_MODEL, STEVE_EFFORT, STEVE_TIMEOUT.";

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    if argv.first().map(String::as_str) == Some("reap") {
        let n = |i: usize| argv.get(i).and_then(|s| s.parse().ok()).unwrap_or(0);
        std::process::exit(steve::agent::reap(n(1), n(2)));
    }
    if argv.first().map(String::as_str) == Some("mcp") {
        let get = |k: &str| {
            argv.iter()
                .position(|a| a == k)
                .and_then(|i| argv.get(i + 1))
                .cloned()
                .unwrap_or_default()
        };
        std::process::exit(
            rt.block_on(steve::mcp_server::serve(get("--sock"), get("--token-file"))),
        );
    }
    let mut setup = false;
    if argv.first().map(String::as_str) == Some("setup") {
        let tty = crossterm::tty::IsTty::is_tty(&std::io::stdout())
            && crossterm::tty::IsTty::is_tty(&std::io::stdin());
        if argv.iter().any(|a| a == "-h" || a == "--help") {
            println!("{USAGE}");
            return;
        }
        if let Some(bad) = argv[1..].iter().find(|a| *a != "--check") {
            eprintln!("steve setup: unknown argument {bad:?}\n{USAGE}");
            std::process::exit(2);
        }
        if !tty || argv.iter().any(|a| a == "--check") {
            let cfg = steve::config::Config::load();
            let found = rt.block_on(steve::setup::detect(&cfg));
            print!("{}", steve::setup::table(&found));
            if let Some(e) = steve::setup::env_note() {
                println!("note: {e}");
            }
            let path = steve::config::config_path();
            println!(
                "config: {}{}",
                steve::setup::tilde(&path),
                if path.exists() { "" } else { " (not written yet; run steve setup in a terminal)" }
            );
            rt.shutdown_timeout(std::time::Duration::from_millis(100));
            std::process::exit(0);
        }
        setup = true;
    }
    let mut a = Args {
        zle: false,
        result: None,
        context: None,
        state: None,
        request: None,
        agent: None,
        setup,
    };
    let mut words = vec![];
    let mut it = argv.into_iter().skip(usize::from(setup));
    while let Some(x) = it.next() {
        match x.as_str() {
            "--zle" => a.zle = true,
            "--result" => a.result = it.next().map(PathBuf::from),
            "--context" => a.context = it.next().map(PathBuf::from),
            "--state" => a.state = it.next().map(PathBuf::from),
            "--agent" => a.agent = it.next(),
            "--atuin-capture" => {}
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            "-V" | "--version" => {
                println!("steve {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--" => words.extend(it.by_ref()),
            _ => words.push(x),
        }
    }
    if !words.is_empty() {
        a.request = Some(words.join(" "));
    }
    // Restore the terminal on a panic, so the shell is usable afterwards.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::event::DisableBracketedPaste,
            crossterm::cursor::Show
        );
        eprint!("\r\n");
        hook(info);
    }));
    let code = rt.block_on(async {
        match App::new(a).await {
            Ok(mut app) => app.run().await,
            Err(e) => {
                let _ = crossterm::terminal::disable_raw_mode();
                eprintln!("steve: {e}");
                1
            }
        }
    });
    rt.shutdown_timeout(std::time::Duration::from_millis(100));
    std::process::exit(code);
}
