#![cfg(all(windows, feature = "local"))]
//! Measurements of task 2891, never for main.
#![allow(clippy::all, clippy::pedantic, clippy::unwrap_used, clippy::print_stdout, missing_docs, dead_code)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ngterm_host::ProcessTable as _;
use ngterm_session::job::read_table;
use ngterm_session::process_table::ProcTable;
use ngterm_session::process_table::msys::{Consoles, probe};
use ngterm_term::{Pane, PaneCommand, PaneConfig};

mod support;
use support::SIZE;

fn screen(pane: &Pane) -> String {
    pane.frame().frame.lines().join("\n").trim_end().to_owned()
}

fn until(pane: &Pane, seconds: u64, wanted: impl Fn(&str) -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        if wanted(&screen(pane)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

fn dump(what: &str, pane: &Pane) {
    println!("\n== {what}");
    let consoles = Consoles::read();
    for entry in read_table().unwrap() {
        let Some(argv) = ProcTable::new().argv(entry.record.pid) else { continue };
        let image = argv[0].to_lowercase();
        if ["bash", "sleep", "sh.exe", "nohup", "ping", "cat", "pwsh", "less"].iter().any(|name| image.contains(name)) {
            println!(
                "  process {} parent {} foreground {} {argv:?}",
                entry.record.pid,
                entry.parent,
                consoles.is_in_foreground(entry.record.pid as u32)
            );
        }
    }
    let fg = pane.foreground_pid();
    println!("  shell {:?} foreground {fg:?} {:?}", pane.pid(), fg.and_then(|pid| ProcTable::new().argv(pid as i32)));
}

#[test]
#[ignore = "a measurement"]
fn probe_msys_facts() {
    let git = PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join("Git");
    let bash = git.join("usr/bin/bash.exe");
    let out = tempfile::tempdir().unwrap();
    let cases: Vec<(&str, PathBuf, Vec<&str>, Option<String>)> = vec![
        ("git-sh", git.join("bin/sh.exe"), vec![], None),
        ("git-bash", git.join("bin/bash.exe"), vec!["-i", "-l"], None),
        ("msys2", "C:/msys64/usr/bin/bash.exe".into(), vec!["-l", "-i"], None),
        ("pwsh-bash", "pwsh.exe".into(), vec!["-NoLogo", "-NoProfile"], Some(format!("& '{}' -i", bash.display()))),
    ];
    for (label, program, args, inner) in cases {
        println!("\n######## {label}");
        let pane = Pane::spawn(&PaneCommand::new(program).args(args), &PaneConfig::new(SIZE)).unwrap();
        if let Some(inner) = inner {
            until(&pane, 30, |text| text.contains('>'));
            pane.write(format!("{inner}\r").as_bytes()).unwrap();
        }
        until(&pane, 30, |text| text.trim_end().ends_with('$'));
        let file = out.path().join(format!("{label}.txt")).display().to_string().replace('\\', "/");
        let facts = format!(
            "{{ tty; uname -a; echo pid $$; cat /proc/$$/ctty /proc/$$/stat; ls -l /proc/$$/fd; ps -ef; set -o; }} > '{file}' 2>&1\r"
        );
        pane.write(facts.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_secs(3));
        println!("== what bash says\n{}", std::fs::read_to_string(&file).unwrap_or_default());
        for line in [
            "sleep 600 &", "sleep 700", "\x1a", "fg", "\x03", "sleep 701 | cat", "\x03",
            "ping -n 600 127.0.0.9 >/dev/null", "\x03", "nohup ping -n 600 127.0.0.7 >/dev/null 2>&1 &", "sleep 702", "\x03",
        ] {
            let end = if line.starts_with(['\x1a', '\x03']) { "" } else { "\r" };
            pane.write(format!("{line}{end}").as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(1000));
            dump(&format!("{label} {line:?}"), &pane);
            if line.starts_with("sleep 70") {
                println!("{}", probe::report());
            }
        }
        println!("== screen\n{}", screen(&pane));
    }
}
