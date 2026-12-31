use std::process::Command;
use std::sync::Mutex;

use super::*;

static LOGS: Mutex<Vec<(LogLevel, String, String)>> = Mutex::new(Vec::new());

fn decoder(bytes: &[u8], output: &mut PngOutput) -> bool {
    match bytes {
        b"empty" => output.start(0, 1),
        b"no image" => !output.push(&[9; 4]),
        b"no pixels" => output.start(1, 1),
        b"cut short" => output.start(2, 1) && output.push(&[9; 4]),
        b"given up" => {
            assert!(output.start(2, 2) && output.push(&[9; 16]));
            false
        }
        b"oversized" => output.oversized(10_001, 1),
        b"panics" => panic!("a fault of the decoder"),
        b"valid" => {
            assert!(output.start(2, 2) && output.push(&[9; 12]));
            // a second image takes the place of the first
            assert!(output.start(2, 1));
            assert!(output.push(&[1, 2, 3, 255]) && !output.push(&[9; 5]));
            output.push(&[4, 5, 6, 255])
        }
        // (2^31 - 2^16 + 1) * (2^31 + 2^16 + 1) * 4 = 2^64 + 4: the size overflows u64 and, wrapped, is 4 bytes.
        b"huge" => output.start((1 << 31) - (1 << 16) + 1, (1 << 31) + (1 << 16) + 1),
        _ => false,
    }
}

fn sink(level: LogLevel, scope: &str, message: &str) {
    LOGS.lock().unwrap().push((level, scope.to_owned(), message.to_owned()));
}

#[test]
fn hooks_validate_images_and_deliver_logs_in_an_isolated_process() {
    const CASE: &str = "T_GVT_SYS_HOOKS_CASE";
    const DONE: &str = "T_GVT_SYS_HOOKS_DONE";
    if let Ok(case) = std::env::var(CASE) {
        assert!(installed().is_none());
        if case == "default" {
            check_default();
            println!("{DONE} {case}");
            return;
        }
        let hooks = if case == "empty" {
            Hooks { png: None, log: None }
        } else {
            Hooks {
                png: Some(decoder),
                log: Some(sink),
            }
        };
        assert!(install(hooks));
        assert!(!install(Hooks { png: None, log: None }));
        if case == "empty" {
            assert!(!decode(b"valid").0);
            emit_logs();
            assert!(LOGS.lock().unwrap().is_empty());
        } else {
            check_images();
            check_logs();
        }
        // The parent's proof that this half ran: an `--exact` filter matching nothing would also exit 0.
        println!("{DONE} {case}");
        return;
    }
    for case in ["empty", "hooks", "default"] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            "sys::tests::hooks_validate_images_and_deliver_logs_in_an_isolated_process",
            "--nocapture",
        ]);
        command.env(CASE, case);
        for (key, _) in std::env::vars_os().filter(|(key, _)| key.to_string_lossy().starts_with("NGTERM_")) {
            command.env_remove(key);
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains(&format!("{DONE} {case}")),
            "{case}: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn decode(bytes: &[u8]) -> (bool, ffi::GhosttySysImage) {
    let mut image = ffi::GhosttySysImage {
        width: 0,
        height: 0,
        data: std::ptr::null_mut(),
        data_len: 0,
    };
    // SAFETY: input bytes and the output image are live; null selects the library's default allocator.
    let ok = unsafe {
        decode_png(
            std::ptr::null_mut(),
            std::ptr::null(),
            bytes.as_ptr(),
            bytes.len(),
            &raw mut image,
        )
    };
    (ok, image)
}

/// A process that installs nothing places a PNG, and the text after it is below it.
fn check_default() {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&[1, 2, 3]).unwrap();
    let mut terminal = crate::Terminal::new(20, 10).unwrap();
    terminal.vt_write(
        format!("\x1b_Ga=T,q=2,i=1,f=100,c=2,r=4;{}\x1b\\", {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(&png)
        })
        .as_bytes(),
    );
    assert_eq!(
        terminal.kitty_graphics().unwrap().image(1).unwrap().pixels.unwrap(),
        [1, 2, 3, 255]
    );
    assert_eq!(terminal.cursor().1, 3);
    assert!(!install(Hooks { png: None, log: None }), "the default hooks stay");
}

fn check_images() {
    for bytes in [
        b"missing".as_slice(),
        b"empty",
        b"no image",
        b"no pixels",
        b"cut short",
        b"given up",
        b"huge",
        b"panics",
    ] {
        let (ok, image) = decode(bytes);
        assert!(!ok);
        assert!(image.data.is_null());
        assert_eq!((image.width, image.height, image.data_len), (0, 0, 0));
    }
    let (ok, image) = decode(b"oversized");
    assert!(ok);
    assert_eq!((image.width, image.height, image.data_len), (10_001, 1, 4));
    // SAFETY: as below.
    unsafe { ffi::ghostty_free(std::ptr::null(), image.data, image.data_len) };
    let (ok, image) = decode(b"valid");
    assert!(ok);
    assert_eq!((image.width, image.height, image.data_len), (2, 1, 8));
    // SAFETY: the successful decoder returned `data_len` bytes allocated by the default allocator.
    let rgba = unsafe { std::slice::from_raw_parts(image.data, image.data_len) };
    assert_eq!(rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
    // SAFETY: this image is owned here and was allocated by the default allocator with `data_len` bytes.
    unsafe { ffi::ghostty_free(std::ptr::null(), image.data, image.data_len) };
}

fn emit_logs() {
    for level in [
        ffi::GHOSTTY_SYS_LOG_LEVEL_ERROR,
        ffi::GHOSTTY_SYS_LOG_LEVEL_WARNING,
        ffi::GHOSTTY_SYS_LOG_LEVEL_INFO,
        ffi::GHOSTTY_SYS_LOG_LEVEL_DEBUG,
    ] {
        // SAFETY: the scope and message bytes are live for this synchronous callback.
        unsafe { log(std::ptr::null_mut(), level, b"vt".as_ptr(), 2, b"bad\xff".as_ptr(), 4) };
    }
}

fn check_logs() {
    emit_logs();
    assert_eq!(
        *LOGS.lock().unwrap(),
        [LogLevel::Error, LogLevel::Warning, LogLevel::Info, LogLevel::Debug].map(|level| (
            level,
            "vt".to_owned(),
            "bad\u{fffd}".to_owned()
        ))
    );
}
