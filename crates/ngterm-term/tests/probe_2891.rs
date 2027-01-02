#![cfg(all(windows, feature = "local"))]
//! Measurements of task 2891, never for main.
#![allow(clippy::all, clippy::pedantic, clippy::unwrap_used, clippy::print_stdout, missing_docs, dead_code)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ngterm_host::ProcessTable as _;
use ngterm_session::process_table::ProcTable;
use ngterm_session::process_table::msys::Consoles;
use ngterm_term::{Pane, PaneCommand, PaneConfig};

mod support;
use support::SIZE;

fn until(pane: &Pane, seconds: u64, wanted: impl Fn(&str) -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end && !wanted(pane.frame().frame.lines().join("\n").trim_end()) {
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "a measurement"]
fn probe_foreground() {
    let git = PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join("Git");
    let bash = git.join("usr/bin/bash.exe");
    let cases: Vec<(&str, PathBuf, Vec<&str>, Option<String>)> = vec![
        ("git-sh", git.join("bin/sh.exe"), vec![], None),
        ("git-bash", git.join("bin/bash.exe"), vec!["-i", "-l"], None),
        ("msys2", "C:/msys64/usr/bin/bash.exe".into(), vec!["-l", "-i"], None),
        ("cmd-bash", "cmd.exe".into(), vec!["/D", "/K"], Some(format!("\"{}\" -i", bash.display()))),
        ("pwsh-bash", "pwsh.exe".into(), vec!["-NoLogo", "-NoProfile"], Some(format!("& '{}' -i", bash.display()))),
    ];
    // all at one time: each has a console of its own in the same installation
    let mut panes = Vec::new();
    for (label, program, args, inner) in cases {
        let pane = Pane::spawn(&PaneCommand::new(program).args(args), &PaneConfig::new(SIZE)).unwrap();
        if let Some(inner) = inner {
            until(&pane, 30, |text| text.contains('>'));
            pane.write(format!("{inner}\r").as_bytes()).unwrap();
        }
        until(&pane, 30, |text| text.ends_with('$') || text.ends_with('#'));
        std::thread::sleep(Duration::from_millis(500));
        panes.push((label, pane));
    }
    for line in [
        "sleep 600 &", "sleep 700", "\x1a", "fg", "\x03", "sleep 701 | cat", "\x03", "ping -n 600 127.0.0.9", "\x03",
        "ping -n 600 127.0.0.8 >/dev/null &", "(sleep 900 &)", "nohup ping -n 600 127.0.0.7 >/dev/null 2>&1 &",
        "nohup ping -n 600 127.0.0.6 >/dev/null 2>&1", "\x03", "env sleep 703", "\x03", "less /etc/profile", "q",
        "sh -c 'sleep 704; :'", "\x03", "sh -c 'ping -n 600 127.0.0.5; :'", "\x03",
    ] {
        for (_, pane) in &panes {
            let end = if line.len() == 1 { "" } else { "\r" };
            pane.write(format!("{line}{end}").as_bytes()).unwrap();
        }
        std::thread::sleep(Duration::from_millis(1800));
        for (label, pane) in &panes {
            let argv = pane.foreground_pid().and_then(|pid| ProcTable::new().argv(pid as i32)).unwrap_or_default();
            let is_shell = pane.foreground_pid() == pane.pid();
            println!("PROBE {line:<50?} {label:<10} {}", if is_shell { "the shell".to_owned() } else { argv.join(" ") });
        }
    }
    for (label, pane) in &panes {
        let (mut reads, mut wholes) = (Vec::new(), Vec::new());
        for _ in 0..40 {
            let start = Instant::now();
            let _ = Consoles::read();
            reads.push(start.elapsed());
            let start = Instant::now();
            let _ = pane.foreground_pid();
            wholes.push(start.elapsed());
        }
        reads.sort();
        wholes.sort();
        println!("PROBE cost {label}: consoles median {:?} max {:?}, foreground median {:?} max {:?}", reads[20], reads[39], wholes[20], wholes[39]);
    }
}
