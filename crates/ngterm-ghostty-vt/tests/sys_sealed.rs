//! A terminal created before any hook install seals the process-global hooks to the default ones, so a later install
//! cannot write the native globals while terminals may be reading them (its own test binary: the hooks are
//! process-wide).

use base64::Engine as _;
use ngterm_ghostty_vt::Terminal;
use ngterm_ghostty_vt::sys::{self, Hooks, PngOutput};

fn refuse(_: &[u8], _: &mut PngOutput) -> bool {
    false
}

#[test]
fn a_terminal_first_seals_the_default_hooks() {
    let mut terminal = Terminal::new(10, 2).unwrap();
    assert!(!sys::install(Hooks {
        png: Some(refuse),
        log: None,
    }));
    let mut png = Vec::new();
    let writer = png::Encoder::new(&mut png, 1, 1).write_header();
    writer.unwrap().write_image_data(&[0x80]).unwrap();
    let png = base64::engine::general_purpose::STANDARD.encode(png);
    terminal.vt_write(format!("\x1b_Ga=t,q=2,f=100,i=7;{png}\x1b\\").as_bytes());
    assert!(terminal.kitty_graphics().unwrap().image(7).is_some());
}
