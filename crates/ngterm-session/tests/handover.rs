//! Whether the running sessions can continue in a release (`handover::obstacle`), against a real server run in the test
//! process, one that predates the protocol and a scripted peer.

#[expect(
    dead_code,
    reason = "the helpers serve the pane, lead, snapshot, attach, api, client and host tests alike"
)]
mod support;

#[expect(dead_code, reason = "the helpers serve the client and host tests alike")]
mod peer;

#[cfg(unix)]
#[path = "support/older.rs"]
mod older;

use std::time::Duration;

use ngterm_session::client::Client;
use ngterm_session::handover::{Obstacle, obstacle};
use ngterm_session::protocol::{ApiResponse, PROTOCOL_VERSION, SessionRecord};
use peer::{Answer, api_peer};
use support::TestResult;

const NEXT: Option<u32> = Some(PROTOCOL_VERSION + 1);

#[test]
fn no_server_has_no_session_to_end() -> TestResult {
    let (_root, directory) = peer::namespace()?;
    assert_eq!(obstacle(&Client::new(&directory), None, NEXT, None), None);
    Ok(())
}

#[test]
fn a_server_that_takes_no_handoff_keeps_its_sessions_from_another_protocol_only() -> TestResult {
    let (peer, _calls) = api_peer(|_| {
        Answer::Reply(Ok(ApiResponse::Sessions(vec![SessionRecord {
            name: "a".to_owned(),
            clients: 1,
            leader_pid: Some(7),
            created_at: 1,
        }])))
    })?;
    let client = Client::new(peer.directory());
    assert_eq!(obstacle(&client, None, NEXT, None), Some(Obstacle::NoHandoff));
    assert_eq!(
        obstacle(&client, None, None, None),
        Some(Obstacle::NoHandoff),
        "a release that does not say may speak another"
    );
    assert_eq!(obstacle(&client, None, Some(PROTOCOL_VERSION), None), None);
    Ok(())
}

#[test]
fn a_server_that_does_not_answer_leaves_it_unknown() -> TestResult {
    let (peer, _calls) = api_peer(|_| Answer::Silent)?;
    let client = Client::new(peer.directory()).with_timeout(Duration::from_millis(200));
    let found = obstacle(&client, None, NEXT, None);
    assert!(matches!(found, Some(Obstacle::Unknown(_))), "{found:?}");
    Ok(())
}

#[cfg(unix)]
mod real {
    use std::time::Instant;

    use ngterm_ghostty_vt::PIN;
    use ngterm_session::client::AttachEvent;
    use ngterm_session::protocol::{AttachRequest, ReplyMetadata};
    use ngterm_session::server::lifecycle::StopReason;

    use super::*;
    use crate::older::OlderServer;
    use crate::peer::Server;
    use crate::support::{PATIENCE, SIZE, script};

    /// Runs `line` in a session `name`, detached once its screen holds `ready`.
    fn run(server: &Server, name: &str, line: &str) -> TestResult {
        let client = Client::new(server.directory());
        let mut attachment = client.attach(AttachRequest {
            name: name.to_owned(),
            create: Some(script(line)),
            size: SIZE,
            managed: None,
            metadata: ReplyMetadata::default(),
        })?;
        while !matches!(attachment.reader.recv()?, Some(AttachEvent::SnapshotEnd)) {}
        let deadline = Instant::now() + PATIENCE;
        let mut api = client.api()?.ok_or("no server")?;
        while !api.screen(name, false)?.text.contains("ready") {
            assert!(Instant::now() < deadline, "{name} never got ready");
            std::thread::sleep(Duration::from_millis(10));
        }
        attachment.writer.detach()?;
        Ok(())
    }

    fn end(server: Server, names: &[&str]) -> TestResult {
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        Client::new(server.directory())
            .api()?
            .ok_or("no server")?
            .kill(&names, true)?;
        assert_eq!(server.stopped()?, StopReason::Idle);
        Ok(())
    }

    #[test]
    fn a_full_screen_program_stands_in_the_way_of_another_pin() -> TestResult {
        let server = Server::start()?;
        let client = Client::new(server.directory());
        let build = client.api()?.ok_or("no server")?.welcome.build;
        let asked = |pin| obstacle(&client, Some(&build), NEXT, pin);
        assert_eq!(asked(None), None, "no session");
        run(&server, "shell", "echo ready; exec sleep 600")?;
        assert_eq!(asked(None), None, "a plain screen crosses pins");
        run(&server, "editor", "printf '\\033[?1049hready'; exec sleep 600")?;
        assert_eq!(asked(Some("other")), Some(Obstacle::FullScreen(1)));
        assert_eq!(asked(None), Some(Obstacle::FullScreen(1)));
        assert_eq!(asked(Some(PIN)), None);
        assert_eq!(
            obstacle(&client, Some("a later build"), NEXT, Some(PIN)),
            Some(Obstacle::Predates),
            "it kept its sessions from this build once"
        );
        end(server, &["shell", "editor"])
    }

    #[test]
    fn a_server_of_an_older_protocol_already_kept_its_sessions() -> TestResult {
        let server = Server::start()?;
        let (_root, front) = peer::namespace()?;
        let older = OlderServer::start(&front, server.directory())?;
        older.grow_old(true)?;
        let client = Client::new(&front);
        assert_eq!(obstacle(&client, None, NEXT, None), None, "no session");
        run(&server, "shell", "echo ready; exec sleep 600")?;
        assert_eq!(obstacle(&client, None, NEXT, None), Some(Obstacle::Predates));
        drop(older);
        end(server, &["shell"])
    }
}

#[test]
fn each_obstacle_says_what_the_user_can_do() {
    let said = |obstacle: Obstacle| obstacle.to_string();
    assert!(said(Obstacle::FullScreen(1)).starts_with("one of them runs a full-screen program. Close"));
    assert!(said(Obstacle::FullScreen(3)).starts_with("3 of them run full-screen programs. Close"));
    assert!(said(Obstacle::Predates).contains("older version"));
    assert!(said(Obstacle::NoHandoff).contains("cannot hand them over"));
    assert!(said(Obstacle::Unknown("late".to_owned())).contains("(late)"));
}

/// The release script computes the facts that an installed app compares with this build's own.
#[cfg(target_os = "linux")]
#[test]
fn the_release_script_states_this_builds_protocol_and_pin() -> TestResult {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/release-artifacts.py");
    let output = std::process::Command::new("python3")
        .args([script, "session-facts"])
        .output()?;
    assert_eq!(
        String::from_utf8(output.stdout)?,
        format!(
            "# session-protocol: {PROTOCOL_VERSION}\n# libghostty-vt: {}\n",
            ngterm_ghostty_vt::PIN
        )
    );
    Ok(())
}
