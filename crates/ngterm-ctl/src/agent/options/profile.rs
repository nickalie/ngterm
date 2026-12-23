//! What the profile of a Codex (`-p NAME`, the file `$CODEX_HOME/NAME.config.toml` over `config.toml`) says about its
//! approvals and its sandbox. A pin that repeats the profile gives the agent that access again.

use std::path::Path;

use toml::{Table, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Approvals {
    Asks,
    /// No file names a policy.
    Unnamed,
    /// Never, another policy that does not always ask, or a file that cannot be read.
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Profile {
    pub approvals: Approvals,
    /// `default_permissions` limits what Codex can read and write. Codex ignores it when `-s` is given.
    pub has_permissions: bool,
}

impl Profile {
    pub(super) fn read(codex_home: &Path, name: &str) -> Self {
        let profile = table(&codex_home.join(format!("{name}.config.toml")));
        let base = match std::fs::exists(codex_home.join("config.toml")) {
            Ok(false) => Some(Table::new()),
            _ => table(&codex_home.join("config.toml")),
        };
        let (Some(profile), Some(base)) = (profile, base) else {
            return Self {
                approvals: Approvals::Off,
                has_permissions: false,
            };
        };
        let setting = |key: &str| profile.get(key).or_else(|| base.get(key));
        Self {
            approvals: match setting("approval_policy") {
                None => Approvals::Unnamed,
                Some(Value::String(policy)) if super::asks(policy) => Approvals::Asks,
                Some(_) => Approvals::Off,
            },
            has_permissions: setting("sandbox_mode").is_none()
                && setting("default_permissions")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name != ":danger-full-access"),
        }
    }
}

fn table(file: &Path) -> Option<Table> {
    std::fs::read_to_string(file).ok()?.parse().ok()
}
