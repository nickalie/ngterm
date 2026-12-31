//! The memory of a PNG that a bounded terminal refuses. In a process of its own, whose allocator it counts.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use base64::Engine as _;
use ngterm_ghostty_vt::Terminal;

struct Counted;

static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: each call goes to the system's allocator as it is.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        PEAK.fetch_max(NOW.fetch_add(layout.size(), SeqCst) + layout.size(), SeqCst);
        // SAFETY: as above.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), SeqCst);
        // SAFETY: as above.
        unsafe { System.dealloc(block, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

fn chunks(mut png: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    png = &png[8..];
    std::iter::from_fn(move || {
        let (length, rest) = png.split_first_chunk::<4>()?;
        let (kind, rest) = rest.split_at(4);
        let (data, rest) = rest.split_at(u32::from_be_bytes(*length) as usize);
        png = &rest[4..];
        Some((kind, data))
    })
}

fn zeros(width: u32, height: u32) -> Result<Vec<u8>, png::EncodingError> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_filter(png::Filter::NoFilter);
    let pixels = vec![0; width as usize * height as usize];
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(png)
}

/// The encoder writes no passes, so the data is that of a gray image with as many zeros, or some more.
fn interlaced(side: u32) -> Result<Vec<u8>, png::EncodingError> {
    let mut info = png::Info::with_size(side, side);
    info.color_type = png::ColorType::Rgba;
    info.interlaced = true;
    let mut png = Vec::new();
    let mut writer = png::Encoder::with_info(&mut png, info)?.write_header()?;
    let donor = zeros(4 * side + 8, side)?;
    for (_, data) in chunks(&donor).filter(|(kind, _)| kind == b"IDAT") {
        writer.write_chunk(png::chunk::IDAT, data)?;
    }
    drop(writer);
    Ok(png)
}

#[test]
fn an_interlaced_png_takes_no_memory_beside_the_image_that_the_terminal_counts() {
    const SIDE: u32 = 512;
    const PIXELS: usize = (SIDE * SIDE * 4) as usize;
    let print = |png: &[u8]| {
        let png = base64::engine::general_purpose::STANDARD.encode(png);
        format!("\x1b_Ga=T,q=2,i=1,f=100,c=2,r=2;{png}\x1b\\")
    };
    let command = print(&interlaced(SIDE).unwrap());

    let mut room = Terminal::new(20, 5).unwrap();
    room.vt_write(command.as_bytes());
    assert!(room.kitty_graphics().unwrap().image(1).is_some(), "a PNG that decodes");
    drop(room);

    // the decoder's pixels fit into its largest block, and the library's copy does not
    let mut terminal = Terminal::bounded(20, 5, 64 * 1024).unwrap();
    let before = NOW.load(SeqCst);
    PEAK.store(before, SeqCst);
    terminal.vt_write(command.as_bytes());
    let peak = PEAK.load(SeqCst) - before;
    assert!(terminal.kitty_graphics().unwrap().image(1).is_none());
    assert!((PIXELS..PIXELS * 3 / 2).contains(&peak), "{peak} bytes for {PIXELS}");
}
