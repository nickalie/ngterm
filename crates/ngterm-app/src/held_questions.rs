//! What makes a host hold its agents' questions for the paired phones ([`Core::hold_questions`]): the phones of the
//! `authorized_keys` file that this user's sshd reads.

use ngterm_core::Core;
use ngterm_core::held_questions::HeldQuestions;
use ngterm_core::paths::Env;
use ngterm_core::phones::{AuthorizedPhones, HostIdentity};

/// Makes `core` hold questions while a phone is paired. The file is read again at each check, so a phone that the user
/// removes counts no more.
pub fn install(core: &mut Core, env: &dyn Env) {
    let keys = HostIdentity::current(env).keys_file().to_owned();
    core.hold_questions(
        HeldQuestions::default(),
        Box::new(move || AuthorizedPhones::any_paired(keys.clone())),
    );
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ngterm_core::live::support::Inputs;
    use ngterm_core::model::WindowLibrary;
    use ngterm_core::paths::MapEnv;
    use ngterm_core::{CoreConfig, CoreState, LiveInstall};
    use ngterm_host::fakes::FakeSessionHost;
    use ngterm_proto::command::AskCmd;
    use ngterm_proto::{AppIdentity, Command, ControlLiveEndpoint, Request};

    use super::*;

    const KEY: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBB0YWn5nI3/jcOIN+av2gXa399urzWd1fBZRbanwNs2n2UVPMidCTr3W5gIQZZTSQXcqNM7FLTukswiL2udTvGI=";

    #[test]
    fn a_host_holds_questions_only_while_the_users_keys_file_has_a_phone() {
        let home = tempfile::tempdir().unwrap();
        let env = MapEnv::new()
            .with_passwd_home(home.path())
            .with("NGTERM_SSH_FIXTURE", home.path());
        let library = WindowLibrary::seeded("/");
        let window = library.active_window_id().unwrap();
        let session = library.store(window).unwrap().sessions().next().unwrap();
        let (target, pane) = (session.id(), session.pane_identity);
        let mut core = Core::new(
            CoreConfig {
                app: AppIdentity::from_recorded("0.1.0", None),
                capabilities: Vec::new(),
            },
            CoreState {
                library,
                ..CoreState::default()
            },
        );
        let host = Arc::new(FakeSessionHost::new());
        host.set_record(&ngterm_core::live::daemon_name(pane), Some(0), None, None);
        core.set_presenter_only();
        core.install_live_sessions(LiveInstall {
            host,
            endpoint: ControlLiveEndpoint {
                peer: None,
                attach_bridge: None,
                executable: "/bin/false".to_owned(),
                socket_directory: "unused".to_owned(),
            },
            wrap: Inputs::default(),
            state_dir: home.path().to_path_buf(),
            outdated_before: None,
        });
        install(&mut core, &env);
        let mut ask = || {
            let args = serde_json::json!({
                "title": "t", "pane": "left", "buttons": [{"id": "y", "label": "Yes"}],
            });
            core.dispatch(&Request {
                cmd: Command::Ask(AskCmd::Agent),
                target: Some(target.to_string()),
                args: Some(serde_json::from_value(args).unwrap()),
            })
        };
        assert_eq!(ask().error.as_deref(), Some("not presented"));

        let directory = home.path().join(".ssh");
        std::fs::create_dir(&directory).unwrap();
        let line = format!("restrict,pty ecdsa-sha2-nistp256 {KEY} ngterm-phone:{target}:2026-12-01:Pocket\n");
        std::fs::write(directory.join("authorized_keys"), line).unwrap();
        let asked = ask();
        assert!(asked.ok, "{asked:?}");
    }
}
