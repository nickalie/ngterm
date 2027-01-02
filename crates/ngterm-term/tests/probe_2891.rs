#![cfg(all(windows, feature = "local"))]
//! Measurements of task 2891, never for main.
#![allow(clippy::all, clippy::pedantic, clippy::unwrap_used, clippy::print_stdout, missing_docs)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ngterm_core::ghostty_config::GhosttyConfig;
use ngterm_host::{CommandLine, ProcessTable as _};
use ngterm_session::job::read_table;
use ngterm_session::process_table::ProcTable;
use ngterm_session::process_table::msys::Consoles;
use ngterm_term::{Host, Launch, Pane, PaneCommand, PaneConfig};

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
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

fn dump(label: &str, what: &str, pane: &Pane) {
    let consoles = Consoles::read();
    println!("PROBE {label} | {what} | consoles {}", consoles.probe());
    let root = i32::try_from(pane.pid().unwrap_or(0)).unwrap();
    let table = read_table().unwrap();
    let job = ngterm_session::job::descendant_job(root, &table);
    for record in job {
        let entry = table.iter().find(|entry| entry.record.pid == record.pid).unwrap();
        println!(
            "PROBE {label} | {what} |   {} parent {} (alive {}) {:?} {}",
            record.pid,
            entry.parent,
            table.iter().any(|other| other.record.pid == entry.parent),
            ProcTable::new().argv(record.pid),
            consoles.probe_pid(u32::try_from(record.pid).unwrap()),
        );
    }
    let fg = pane.foreground_pid();
    println!(
        "PROBE {label} | {what} | shell {:?} foreground {fg:?} {:?}",
        pane.pid(),
        fg.and_then(|pid| ProcTable::new().argv(i32::try_from(pid).unwrap()))
    );
}

#[test]
#[ignore = "a measurement"]
fn probe_msys_facts() {
    let git = PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join("Git");
    let bash = git.join("usr/bin/bash.exe");
    let cases: Vec<(&str, PathBuf, Vec<&str>, Option<String>)> = vec![
        ("git-sh", git.join("bin/sh.exe"), vec![], None),
        ("git-bash", git.join("bin/bash.exe"), vec!["-i", "-l"], None),
        ("msys2", "C:/msys64/usr/bin/bash.exe".into(), vec!["-l", "-i"], None),
        ("cmd-bash", "cmd.exe".into(), vec!["/D", "/K"], Some(format!("\"{}\" -i", bash.display()))),
        ("pwsh-bash", "pwsh.exe".into(), vec!["-NoLogo", "-NoProfile"], Some(format!("& '{}' -i", bash.display()))),
    ];
    for (label, program, args, inner) in cases {
        let command = PaneCommand::new(program.clone()).args(args);
        let Ok(pane) = Pane::spawn(&command, &PaneConfig::new(SIZE)) else {
            println!("PROBE {label} did not start");
            continue;
        };
        if let Some(inner) = inner {
            until(&pane, 30, |text| text.contains('>'));
            dump(label, "outer prompt", &pane);
            pane.write(format!("{inner}\r").as_bytes()).unwrap();
        }
        until(&pane, 30, |text| text.trim_end().ends_with('$'));
        dump(label, "prompt", &pane);
        for line in [
            "sleep 600 &",
            "sleep 700",
            "\x1a",
            "fg",
            "\x03",
            "sleep 701 | cat",
            "\x03",
            "sh -c 'sleep 800; :'",
            "\x03",
            "ping -n 600 127.0.0.9 >/dev/null",
            "\x03",
            "ping -n 600 127.0.0.8 >/dev/null &",
            "(sleep 900 &)",
            "nohup sleep 901 >/dev/null 2>&1 &",
        ] {
            let end = if line.starts_with(['\x1a', '\x03']) { "" } else { "\r" };
            pane.write(format!("{line}{end}").as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(1200));
            dump(label, &format!("{line:?}"), &pane);
        }
        let pid = i32::try_from(pane.pid().unwrap()).unwrap();
        let mut times = Vec::new();
        for _ in 0..40 {
            let start = Instant::now();
            let _ = Consoles::read();
            let read = start.elapsed();
            let start = Instant::now();
            let _ = ProcTable::new().terminal_foreground(pid, &CommandLine::default());
            times.push((read, start.elapsed()));
        }
        times.sort();
        println!("PROBE {label} cost (read of the consoles, whole foreground): median {:?} max {:?}", times[20], times[39]);
        println!("PROBE {label} screen\n{}", screen(&pane));
    }
}

#[test]
#[ignore = "a measurement"]
fn probe_start_times() {
    let root = tempfile::tempdir().unwrap();
    let script = root.path().join("share/ngterm/shell-integration/pwsh/ngterm.ps1");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../resources/shell-integration/pwsh/ngterm.ps1"),
        &script,
    )
    .unwrap();
    for shell in ["pwsh.exe -NoLogo", "powershell.exe -NoLogo"] {
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..22 {
            for with in [round % 2 == 0, round % 2 != 0] {
                let bin = with.then(|| root.path().join("bin"));
                let host = Host::new(&GhosttyConfig::default(), Some(shell.to_owned()), None, bin);
                let launch = Launch {
                    working_directory: Some(root.path().to_owned()),
                    ..Launch::default()
                };
                let start = Instant::now();
                let pane = Pane::launch(&launch, &host, &PaneConfig::new(SIZE)).unwrap();
                assert!(until(&pane, 60, |text| text.contains("PS ")), "{}", screen(&pane));
                // the first two rounds fill the caches
                if round > 1 {
                    times[usize::from(with)].push(start.elapsed());
                }
            }
        }
        for (with, list) in times.iter_mut().enumerate() {
            list.sort();
            println!(
                "PROBE start {shell} with {with}: n {} min {:?} median {:?} max {:?}",
                list.len(),
                list[0],
                (list[9] + list[10]) / 2,
                list[19]
            );
        }
        let median = |list: &[Duration]| (list[9] + list[10]) / 2;
        println!("PROBE start {shell} difference {:?} ms", median(&times[1]).as_secs_f64() * 1e3 - median(&times[0]).as_secs_f64() * 1e3);
    }
}

#[test]
#[ignore = "a measurement"]
fn probe_rewrap_cost() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../resources/shell-integration/pwsh/ngterm.ps1");
    for shell in ["pwsh.exe", "powershell.exe"] {
        let line = format!(
            "Import-Module PSReadLine; . ([scriptblock]::Create([IO.File]::ReadAllText('{script}'))); \
             $s = $global:__NgtermIntegration; 1..200 | % {{ & $s.Rewrap }}; \
             'own ' + [bool]$s.OwnReader; \
             $t = [Diagnostics.Stopwatch]::StartNew(); foreach ($i in 1..2000) {{ & $s.Rewrap }}; \
             'each check, us: ' + ($t.Elapsed.TotalMilliseconds / 2); \
             $sum = 0.0; foreach ($i in 1..50) {{ Import-Module PSReadLine -Force; \
             $wrapped = [object]::ReferenceEquals((& $s.ActiveReader), $s.OwnReader); \
             $t = [Diagnostics.Stopwatch]::StartNew(); & $s.Rewrap; $sum += $t.Elapsed.TotalMilliseconds; \
             if ($wrapped -or -not [object]::ReferenceEquals((& $s.ActiveReader), $s.OwnReader)) {{ 'WRONG' }} }}; \
             'each rewrap, ms: ' + ($sum / 50)"
        );
        let output = std::process::Command::new(shell)
            .args(["-NoLogo", "-NoProfile", "-Command", &line])
            .output()
            .unwrap();
        println!("PROBE rewrap {shell}: {} {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    }
}
