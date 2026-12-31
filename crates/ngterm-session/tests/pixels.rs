//! The pixels a live session's PTY has (`TIOCGWINSZ`) are its grid times the cell size that answers `CSI 14 t`,
//! whatever changes either, and one change signals the program once. Unix only: `ConPTY` has no pixels.
#![cfg(unix)]

#[expect(dead_code, reason = "the helpers serve every server test")]
mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use ngterm_session::protocol::{GridSize, Managed, ReplyMetadata};
use ngterm_session::server::pane::{Attached, Pane, PaneConfig};
use support::{PATIENCE, SIZE, TestResult, config, size_probe, size_report as report};

fn cell(width: u32, height: u32) -> ReplyMetadata {
    ReplyMetadata {
        cell_width_px: width,
        cell_height_px: height,
        ..ReplyMetadata::default()
    }
}

fn started(dir: &Path, metadata: ReplyMetadata) -> TestResult<(Pane, Attached)> {
    let config = PaneConfig {
        metadata,
        ..config("pixels", dir, size_probe())
    };
    Ok(Pane::spawn(config)?)
}

/// The reports so far.
fn reports(pane: &Pane) -> Vec<String> {
    let text = pane
        .with_terminal(|terminal| ngterm_session::server::api::read_screen(terminal, 0, true).map(|s| s.text))
        .unwrap_or_default();
    text.lines()
        .filter(|line| line.starts_with('<'))
        .map(str::to_owned)
        .collect()
}

/// The reports are `expected` and, a key later, no more: no other SIGWINCH came.
fn expect(pane: &Pane, expected: &mut Vec<String>, grid: GridSize, cell: (u32, u32)) -> TestResult {
    wait(pane, expected)?;
    std::thread::sleep(Duration::from_millis(100));
    pane.write(b"k")?;
    expected.push(report("K", grid, cell));
    wait(pane, expected)
}

fn wait(pane: &Pane, expected: &[String]) -> TestResult {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let got = reports(pane);
        if got == expected {
            return Ok(());
        }
        if got.len() > expected.len() || Instant::now() > deadline {
            return Err(format!("{got:#?}, not {expected:#?}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn managed(nonce: &str, claim: bool) -> Managed {
    Managed {
        nonce: nonce.to_owned(),
        claim,
        reclaim: None,
    }
}

#[test]
fn a_program_starts_with_the_pixels_of_its_creators_cells() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, _creator) = started(dir.path(), cell(9, 18))?;
    expect(&pane, &mut vec![report("S", SIZE, (9, 18))], SIZE, (9, 18))
}

#[test]
fn a_cell_size_learned_after_the_start_signals_the_program_once() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = started(dir.path(), ReplyMetadata::default())?;
    let owner = creator.subscription.id();
    let mut seen = vec![report("S", SIZE, (0, 0))];
    wait(&pane, &seen)?;
    pane.set_metadata(owner, cell(9, 18));
    seen.push(report("W", SIZE, (9, 18)));
    expect(&pane, &mut seen, SIZE, (9, 18))?;
    // the same facts, other facts of the same cell, and an owner that no longer knows it change nothing
    pane.set_metadata(owner, cell(9, 18));
    pane.set_metadata(
        owner,
        ReplyMetadata {
            kitty_graphics: true,
            ..cell(9, 18)
        },
    );
    pane.set_metadata(owner, cell(0, 18));
    pane.resize_client(owner, SIZE);
    expect(&pane, &mut seen, SIZE, (9, 18))
}

#[test]
fn a_new_font_size_signals_the_program_once_for_its_grid_and_its_cell() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = started(dir.path(), cell(8, 16))?;
    let owner = creator.subscription.id();
    let mut seen = vec![report("S", SIZE, (8, 16))];
    wait(&pane, &seen)?;
    for round in 1..=8_u16 {
        let grid = GridSize {
            cols: SIZE.cols + round,
            rows: SIZE.rows,
        };
        let size = (8 + u32::from(round), 16 + u32::from(round));
        pane.resize_client_with(owner, grid, Some(cell(size.0, size.1)), round % 2 == 0);
        seen.push(report("W", grid, size));
        expect(&pane, &mut seen, grid, size)?;
    }
    Ok(())
}

#[test]
fn a_new_leader_brings_its_grid_and_its_cell_in_one_signal_and_leaves_them() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, desktop) = started(dir.path(), cell(8, 16))?;
    let mut seen = vec![report("S", SIZE, (8, 16))];
    wait(&pane, &seen)?;
    let mut clients = vec![desktop];
    for round in 1..=8_u16 {
        let grid = GridSize {
            cols: 40 + round,
            rows: 20,
        };
        let size = (20 + u32::from(round), 40);
        let nonce = format!("phone-{round}");
        let phone = pane.attach_with(grid, Some(&managed(&nonce, true)), cell(size.0, size.1))?;
        seen.push(report("W", grid, size));
        expect(&pane, &mut seen, grid, size)?;
        // no client is left, then one attaches that is the same: nothing changes for the program
        clients.clear();
        assert!(pane.detach(phone.subscription.id()));
        assert_eq!(pane.reply_owner().0, None);
        expect(&pane, &mut seen, grid, size)?;
        clients.push(pane.attach_with(grid, Some(&managed(&nonce, true)), cell(size.0, size.1))?);
        expect(&pane, &mut seen, grid, size)?;
    }
    Ok(())
}

#[test]
fn a_reply_owner_whose_connection_dropped_leaves_the_pty_the_next_owners_cell() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = started(dir.path(), cell(8, 16))?;
    let mut seen = vec![report("S", SIZE, (8, 16))];
    wait(&pane, &seen)?;
    let _next = pane.attach_with(SIZE, Some(&managed("next", false)), cell(10, 20))?;
    expect(&pane, &mut seen, SIZE, (8, 16))?;
    // dropped, not detached: only the pane's own thread can tell the PTY
    drop(creator);
    seen.push(report("W", SIZE, (10, 20)));
    expect(&pane, &mut seen, SIZE, (10, 20))
}
