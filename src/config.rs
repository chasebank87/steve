//! Settings: ~/.config/steve/config.toml, then the environment.
//!
//! ```toml
//! agent = "claude"            # default agent
//! [agents.claude]
//! model = "sonnet"
//! effort = "low"
//! args = []                   # extra CLI arguments
//! ```
//!
//! STEVE_AGENT, STEVE_MODEL and STEVE_EFFORT override the file for the starting agent;
//! STEVE_TIMEOUT (seconds, 0 = none) limits each command.

use crate::agent::Kind;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Deserialize, Default, Clone, Debug)]
pub struct AgentCfg {
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Deserialize, Default, Clone, Debug)]
pub struct File {
    pub agent: Option<String>,
    #[serde(default)]
    pub agents: HashMap<String, AgentCfg>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub file: File,
    pub start: Kind,
    pub env_model: Option<String>,
    pub env_effort: Option<String>,
    pub timeout: u64,
    pub error: Option<String>,
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    base.join("steve/config.toml")
}

fn env(k: &str) -> Option<String> {
    std::env::var(k)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

impl Config {
    pub fn load() -> Config {
        let mut error = None;
        let file = match std::fs::read_to_string(config_path()) {
            Ok(s) => toml::from_str::<File>(&s).unwrap_or_else(|e| {
                error = Some(format!("config.toml: {}", e.message()));
                File::default()
            }),
            Err(_) => File::default(),
        };
        let wanted = env("STEVE_AGENT").or_else(|| file.agent.clone());
        let start = match wanted.as_deref() {
            Some(a) => Kind::parse(a).unwrap_or_else(|| {
                error = Some(format!("unknown agent {a:?}; using claude"));
                Kind::Claude
            }),
            None => Kind::Claude,
        };
        Config {
            file,
            start,
            env_model: env("STEVE_MODEL"),
            env_effort: env("STEVE_EFFORT"),
            timeout: env("STEVE_TIMEOUT")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            error,
        }
    }

    fn agent(&self, k: Kind) -> AgentCfg {
        self.file.agents.get(k.name()).cloned().unwrap_or_default()
    }

    /// The model for an agent: STEVE_MODEL for the starting agent, then the file, then the default.
    pub fn model(&self, k: Kind) -> String {
        if k == self.start
            && let Some(m) = &self.env_model
        {
            return m.clone();
        }
        self.agent(k)
            .model
            .unwrap_or_else(|| k.default_model().to_string())
    }

    /// Effort is low unless set: the first turn decides between a quick suggestion and a
    /// longer task, and it has to be fast; switching effort mid-session would mean
    /// restarting the CLI.
    pub fn effort(&self, k: Kind) -> String {
        if k == self.start
            && let Some(e) = &self.env_effort
        {
            return e.clone();
        }
        self.agent(k).effort.unwrap_or_else(|| {
            if k == Kind::Muse || k == Kind::Opencode {
                String::new()
            } else {
                "low".into()
            }
        })
    }

    pub fn args(&self, k: Kind) -> Vec<String> {
        self.agent(k).args
    }
}
