//! Probe 2947: lines typed into `findstr` at the moment it starts its next read, as the wheel test of ngterm-gpui does.
#![cfg(windows)]

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use ngterm_pty::{Actor, ActorConfig, ActorHandle, Child, Command, Size, Spawned};

const KEY_UP: &[u8] = b"\x1b[0;0;0;0;0;1_";

struct Pane {
    actor: ActorHandle,
    reads: Receiver<Vec<u8>>,
    _child: Child,
}

fn pane() -> Pane {
    let command = Command::new("findstr.exe").args(["/R", "^"]);
    let Spawned { master, child } = ngterm_pty::spawn(&command, Size::cells(35, 100)).unwrap();
    let (sends, reads) = mpsc::channel();
    let on_read = Box::new(move |bytes: &[u8]| {
        let _ = sends.send(bytes.to_vec());
        if bytes.windows(4).any(|window| window == b"\x1b[6n") {
            vec![b"\x1b[1;1R".to_vec()]
        } else {
            Vec::new()
        }
    });
    let actor = Actor::spawn(ActorConfig::new("probe", master, on_read)).unwrap();
    Pane {
        actor,
        reads,
        _child: child,
    }
}

/// Reads until `text` comes, or `patience` passes.
fn comes(pane: &Pane, output: &mut String, text: &str, patience: Duration) -> bool {
    let deadline = Instant::now() + patience;
    while !output.contains(text) {
        let left = deadline.saturating_duration_since(Instant::now());
        match pane.reads.recv_timeout(left) {
            Ok(bytes) => output.push_str(&String::from_utf8_lossy(&bytes)),
            Err(_) => return false,
        }
    }
    true
}

#[test]
#[ignore = "a probe"]
fn lines() {
    let seconds: u64 = std::env::var("PROBE_SECONDS").unwrap().parse().unwrap();
    let threads: u64 = std::env::var("PROBE_THREADS").unwrap().parse().unwrap();
    let end = Instant::now() + Duration::from_secs(seconds);
    std::thread::scope(|scope| {
        for thread in 0..threads {
            scope.spawn(move || {
                let (mut panes, mut lines, mut stalls, mut rescued) = (0_u64, 0_u64, 0_u64, 0_u64);
                while Instant::now() < end {
                    panes += 1;
                    let pane = pane();
                    for line in 0..300_u64 {
                        let text = format!("q{line}q");
                        let mut output = String::new();
                        pane.actor.write_input(format!("{text}\r").as_bytes()).unwrap();
                        lines += 1;
                        if !comes(&pane, &mut output, &text, Duration::from_secs(5)) {
                            stalls += 1;
                            pane.actor.write_input(KEY_UP).unwrap();
                            let back = comes(&pane, &mut output, &text, Duration::from_secs(5));
                            rescued += u64::from(back);
                            println!("STALL thread={thread} pane={panes} line={line} rescued={back} output={output:?}");
                            break;
                        }
                        let hold = Instant::now() + Duration::from_micros(line * 37 % 1500);
                        while Instant::now() < hold {
                            std::hint::spin_loop();
                        }
                    }
                }
                println!("LINES panes={panes} lines={lines} stalls={stalls} rescued={rescued}");
            });
        }
    });
}
