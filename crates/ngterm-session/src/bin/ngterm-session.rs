//! `ngterm-session`: ngterm's live-session server, `ngterm-session server <namespace directory>`, which the client that
//! finds no server runs (`ngterm_session::server::spawn::connect_or_start`), detached from itself, or an update
//! handoff's replacement, `server <namespace directory> --handoff-import <channel> <token>`, or a launchd job's server
//! on macOS 27 and later, `server <namespace directory> --launchd-job <label>` (all
//! [`ngterm_session::server::command`]); and its clients' commands (`attach`, `list`, `kill`, `screen`, `type`,
//! `print`, `version`: [`ngterm_session::cli`]), which also say what is wrong with any other `server` line.
//!
//! The server's exit status: 0 once it stopped by itself (or handed its sessions over), 1 when it failed, 2 for a
//! command line it does not take, 3 when another server holds the namespace. The other commands' are
//! [`ngterm_session::cli`]'s.

use std::ffi::OsString;
use std::process::ExitCode;

use ngterm_session::cli;
use ngterm_session::server::spawn::job;
use ngterm_session::server::{self, handoff};

fn main() -> ExitCode {
    ngterm_core::coverage::own_profile_in_killing_job();
    // an instrumented build's coverage profile, written before a termination signal ends the process (an attach client
    // on an ssh login's pty ends by the hangup when the viewer goes)
    ngterm_session::coverage::write_profile_on_termination();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, rest @ ..] if command == "server" && is_server_line(rest) => server::command(rest),
        #[cfg(unix)]
        [command, separator, program @ ..] if command == server::held::COMMAND && separator == "--" => {
            server::held::run(program)
        }
        _ => cli::run(&args),
    }
}

/// Whether `rest`, what follows `server`, is a line [`server::command`] runs: the namespace directory, alone, with
/// a handoff's import or with its launchd job.
fn is_server_line(rest: &[OsString]) -> bool {
    match rest {
        [_] => true,
        [_, flag, _] => flag == job::JOB_FLAG,
        [_, flag, _, _] => flag == handoff::IMPORT_FLAG,
        _ => false,
    }
}
