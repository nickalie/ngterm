//! GPUI's Windows clipboard while another program holds it (our `gpui-pre-windows` patch): a paste still reads the text
//! and a copy still lands. The unit test `every_representation_round_trips_through_the_system_clipboard` also uses the
//! real clipboard: it is safe because `cargo test` runs the test binaries one after another.

#![cfg(windows)]

#[path = "support/clipboard_holder.rs"]
mod clipboard_holder;

use clipboard_holder::hold_clipboard;
use gpui_kit::ClipboardItem;

#[test]
fn a_copy_and_a_paste_wait_for_the_program_that_holds_the_clipboard() {
    let platform = gpui_kit::platform::current_platform(true);

    let holder = hold_clipboard();
    platform.write_to_clipboard(ClipboardItem::new_string("copied while held".to_owned()));
    holder.join().unwrap();

    let holder = hold_clipboard();
    let read = platform.read_from_clipboard().and_then(|item| item.text());
    holder.join().unwrap();
    assert_eq!(read.as_deref(), Some("copied while held"));
}
