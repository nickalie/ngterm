//! The ssh server the user picked for pairing in place of the system's (upstream's `PairingSshd`). The fields hold what
//! was entered; [`PairingSshd::resolved`] checks them.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// See the module docs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PairingSshd {
    pub enabled: bool,
    pub program: String,
    /// Empty for that sshd's own default.
    pub config: String,
    /// Empty for the one the config reports.
    pub port: String,
}

/// A custom sshd whose fields all hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub program: PathBuf,
    pub config: Option<PathBuf>,
    pub port: Option<u16>,
}

/// What the fields name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    System,
    Custom(Selection),
    Invalid(String),
}

impl PairingSshd {
    #[must_use]
    pub fn resolved(&self) -> Resolved {
        if !self.enabled {
            return Resolved::System;
        }
        match self.selection() {
            Ok(selection) => Resolved::Custom(selection),
            Err(problem) => Resolved::Invalid(problem),
        }
    }

    fn selection(&self) -> Result<Selection, String> {
        check_program(&self.program)?;
        let config = (!self.config.is_empty()).then_some(self.config.as_str());
        config.map_or(Ok(()), check_config)?;
        let port = match self.port.trim() {
            "" => None,
            typed => Some(
                typed
                    .parse()
                    .ok()
                    .filter(|&port| port != 0)
                    .ok_or("the port must be 1 to 65535")?,
            ),
        };
        Ok(Selection {
            program: self.program.clone().into(),
            config: config.map(PathBuf::from),
            port,
        })
    }
}

/// Refuses a `path` that cannot be the sshd pairing runs. An absolute path only, so a mistyped name never finds another
/// sshd on `PATH`.
///
/// # Errors
///
/// Why the path cannot be it.
pub fn check_program(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("choose the sshd program".to_owned());
    }
    if !Path::new(path).is_absolute() {
        return Err("the sshd must be an absolute path".to_owned());
    }
    if !is_executable(Path::new(path)) {
        return Err(format!("{path} is not an executable file"));
    }
    Ok(())
}

/// Refuses a `path` that cannot be an sshd's config. An empty file is what a failed `sshd -G > FILE` leaves, and sshd
/// would answer for it with its defaults. A file that this user may not read passes: sshd's own refusal comes with a
/// remedy.
///
/// # Errors
///
/// Why the path cannot be it.
pub fn check_config(path: &str) -> Result<(), String> {
    if !Path::new(path).is_absolute() {
        return Err("the sshd config must be an absolute path".to_owned());
    }
    match std::fs::read(path) {
        Ok(bytes) if bytes.trim_ascii().is_empty() => Err(format!("{path} is empty")),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => Ok(()),
        Err(_) => Err(format!("{path} cannot be read")),
    }
}

pub(super) fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|found| {
        #[cfg(unix)]
        let runs = std::os::unix::fs::PermissionsExt::mode(&found.permissions()) & 0o111 != 0;
        #[cfg(not(unix))]
        let runs = true;
        found.is_file() && runs
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Files {
        _dir: tempfile::TempDir,
        program: String,
        config: String,
        plain: String,
    }

    fn files() -> Files {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        let (program, config, plain) = (path("sshd"), path("sshd_config"), path("plain"));
        ngterm_host::fakes::write_executable(Path::new(&program), "").unwrap();
        std::fs::write(&config, "port 2222\n").unwrap();
        std::fs::write(&plain, "").unwrap();
        Files {
            _dir: dir,
            program,
            config,
            plain,
        }
    }

    fn sshd(program: &str, config: &str, port: &str) -> PairingSshd {
        PairingSshd {
            enabled: true,
            program: program.to_owned(),
            config: config.to_owned(),
            port: port.to_owned(),
        }
    }

    #[test]
    fn disabled_is_the_systems_sshd_whatever_the_fields_hold() {
        assert_eq!(PairingSshd::default().resolved(), Resolved::System);
        let disabled = PairingSshd {
            enabled: false,
            ..sshd("sshd", "", "x")
        };
        assert_eq!(disabled.resolved(), Resolved::System);
    }

    #[test]
    fn empty_optional_fields_take_the_sshds_own_defaults() {
        let files = files();
        let custom = |config: Option<&str>, port| {
            Resolved::Custom(Selection {
                program: files.program.clone().into(),
                config: config.map(PathBuf::from),
                port,
            })
        };
        assert_eq!(sshd(&files.program, "", "").resolved(), custom(None, None));
        assert_eq!(
            sshd(&files.program, &files.config, " 2222 ").resolved(),
            custom(Some(&files.config), Some(2222))
        );
    }

    #[test]
    fn a_field_that_does_not_hold_says_why() {
        let files = files();
        let absent = files.config.clone() + "-absent";
        let program = files.program.as_str();
        for (program, config, port, problem) in [
            ("", "", "", "choose the sshd program".to_owned()),
            ("sshd", "", "", "the sshd must be an absolute path".to_owned()),
            (&absent, "", "", format!("{absent} is not an executable file")),
            (
                program,
                "sshd_config",
                "",
                "the sshd config must be an absolute path".to_owned(),
            ),
            (program, &absent, "", format!("{absent} cannot be read")),
            (program, &files.plain, "", format!("{} is empty", files.plain)),
            (program, "", "0", "the port must be 1 to 65535".to_owned()),
            (program, "", "65536", "the port must be 1 to 65535".to_owned()),
            (program, "", "22a", "the port must be 1 to 65535".to_owned()),
        ] {
            assert_eq!(sshd(program, config, port).resolved(), Resolved::Invalid(problem));
        }
        if cfg!(unix) {
            let refusal = format!("{} is not an executable file", files.plain);
            assert_eq!(check_program(&files.plain), Err(refusal));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_config_that_this_user_may_not_read_is_left_to_sshd() {
        use std::os::unix::fs::PermissionsExt as _;
        let files = files();
        std::fs::set_permissions(&files.config, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(check_config(&files.config), Ok(()));
    }

    #[test]
    fn a_saved_entry_without_every_field_still_reads() {
        let read: PairingSshd = serde_json::from_str(r#"{"enabled":true,"program":"/s"}"#).unwrap();
        assert_eq!(read, sshd("/s", "", ""));
    }
}
