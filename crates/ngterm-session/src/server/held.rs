//! A held program's runner on Unix: `ngterm-session held -- <program> <argument>...`, the program a session created
//! with a hold ([`crate::protocol::SessionSpec::hold`]) starts as. It waits on its gate ([`ngterm_pty::pass_gate`])
//! until the server lets the program run, then runs it in its own place, under its process id, without the gate's
//! variable. A gate that closes unreleased (the session ended meanwhile) ends it with status 1, the program never run.
//! Windows has no runner: the gate holds the program's own main thread.

/// The runner's command.
pub const COMMAND: &str = "held";

/// Run the held program `argv` once the gate lets it; returns only when it does not run.
#[cfg(unix)]
#[must_use]
pub fn run(argv: &[std::ffi::OsString]) -> std::process::ExitCode {
    use std::os::unix::process::CommandExt as _;
    use std::process::ExitCode;

    let Some((program, arguments)) = argv.split_first() else {
        eprintln!("ngterm-session: {COMMAND} needs a program to run");
        return ExitCode::from(2);
    };
    if ngterm_pty::pass_gate().is_err() {
        return ExitCode::from(1);
    }
    let err = std::process::Command::new(program)
        .args(arguments)
        .env_remove(ngterm_pty::GATE_VARIABLE)
        .exec();
    eprintln!("ngterm-session: {}: {err}", program.to_string_lossy());
    ExitCode::from(if err.kind() == std::io::ErrorKind::NotFound {
        127
    } else {
        126
    })
}
