//! The commands of v0.46 and v0.47 whose feature is not in this build yet: each refuses by name, whatever its target and
//! arguments (Swift's `everyCommandIsAnsweredWhateverItsArguments`), and changes nothing.

use ngterm_proto::command::{AskCmd, EventsCmd, QuestionCmd, RemoteCmd, SidebarCmd};

use super::*;

const AHEAD: [Command; 7] = [
    Command::Session(SessionCmd::CloseChecked),
    Command::Session(SessionCmd::Progress),
    Command::Sidebar(SidebarCmd::WorkspaceWeight),
    Command::Ask(AskCmd::Agent),
    Command::Remote(RemoteCmd::List),
    Command::Question(QuestionCmd::Answer),
    Command::Question(QuestionCmd::Presence),
];

#[test]
fn each_command_of_a_later_feature_refuses_by_name_and_changes_nothing() {
    let mut fixture = Fixture::new(1);
    let session = wire(fixture.sessions[0]);
    let observed = |fixture: &mut Fixture| {
        [Command::Tree, Command::Events(EventsCmd::Read)].map(|cmd| fixture.send(cmd, None, Args::default()))
    };
    let before = observed(&mut fixture);
    let full = args(|a| {
        a.mode = Some("set".into());
        a.percent = Some(42);
        a.window = Some(wire(fixture.window));
        a.expect_companions = Some(Vec::new());
        a.pane_id = Some("p".into());
        a.question = Some("q".into());
        a.button = Some("send".into());
        a.viewer = Some("v".into());
        a.title = Some("t".into());
    });
    for cmd in AHEAD {
        for target in [None, Some("active"), Some(session.as_str()), Some(UNKNOWN)] {
            for args in [Args::default(), full.clone()] {
                assert_eq!(
                    fixture.send(cmd, target, args),
                    failure(&format!("{cmd} is not supported by this host")),
                    "{cmd} {target:?}"
                );
            }
        }
    }
    assert_eq!(observed(&mut fixture), before);
}
