//! The bounded allocator of [`Terminal::bounded`](crate::Terminal::bounded).
//!
//! The library stores at most the image storage limit, but it decodes first: a few hundred kilobytes of zlib become
//! up to 400 MB before the limit is read, and each stored image costs a record that the limit does not count, and a
//! step of each walk over the images. An allocator that refuses a large block and counts the rest bounds them.
//!
//! A decode costs time too, also of an image that is not kept, and one write can hold hundreds of images that are a
//! hundred bytes each and open to the largest size. Each decode takes a block for its pixels, at once or as they come,
//! so what one write may take in new blocks and in larger ones bounds them together.
//!
//! The server of a session and a viewer with little memory both use this terminal, with the same bounds for each image
//! and for each write: an image that only one of them placed would leave their cursors in different rows. Their writes
//! start at different bytes of the output, so one of them can still refuse a very large image that follows another one
//! closely, and the other can take it.

use std::alloc::Layout;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{Error, Terminal, ffi};

/// What a [`Terminal::bounded`](crate::Terminal::bounded) holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allocated {
    pub bytes: usize,
    /// The blocks that the bytes are in: one or more for each image and each frame of an animation, and at most one
    /// for each page of the text.
    pub blocks: usize,
}

/// The Kitty image storage, per screen, of a live session's server and of each viewer in a [`Terminal::bounded`]. A
/// screenshot of a 4K display (32 MiB) fits.
pub const SESSION_IMAGE_STORAGE: u64 = 64 * 1024 * 1024;
/// The size of the slices in which a live session's server feeds a read of the PTY, and a viewer its output. Each
/// slice is one write. Output that the server held behind a clipboard request, or that a client prints, is one write
/// whatever its size.
pub const WRITE_SLICE: usize = 64 * 1024;
/// The most placements a [`Terminal::bounded`] keeps on both screens after [`Terminal::bound_images`]. More than a
/// screen of one-cell icons, and few enough to walk for each new one and to draw at each frame.
pub const MAX_IMAGE_PLACEMENTS: usize = 8 * 1024;
/// The most blocks of memory it then has, at least one for each image, placed or not, and for each frame of an
/// animation. The library walks all images for each one that it lets go, so the time that a full storage can take grows
/// with the square of their number: with four times as many it is seconds.
pub const MAX_IMAGE_BLOCKS: usize = 4 * 1024;

/// The largest block that a terminal with `limit` bytes of image storage may take. An image of the whole limit arrives
/// in a buffer that grows by halves, so the bound is half as much again.
pub(crate) fn largest_block(limit: u64) -> usize {
    const ROOM: u64 = 1024 * 1024;
    usize::try_from(limit.saturating_add(limit / 2).saturating_add(ROOM)).unwrap_or(usize::MAX)
}

/// The most bytes it keeps: the pixels of both screens, and an image on its way.
fn most_bytes(limit: u64) -> usize {
    let screens = usize::try_from(limit.saturating_mul(2)).unwrap_or(usize::MAX);
    screens.saturating_add(largest_block(limit))
}

impl Terminal {
    /// Drops every image of a [`Terminal::bounded`] when a flood of them takes more than the storage limit accounts
    /// for; whether it did. The library counts the pixels that each screen stores, neither the images and placements
    /// nor an upload that does not end. Nothing for any other terminal.
    ///
    /// # Errors
    ///
    /// The library's result when it refuses the limit.
    pub fn bound_images(&mut self) -> Result<bool, Error> {
        let limit = self.kitty_image_storage_limit();
        let Some(allocated) = self.allocated().filter(|_| limit > 0) else {
            return Ok(false);
        };
        if allocated.bytes <= most_bytes(limit)
            && allocated.blocks <= MAX_IMAGE_BLOCKS
            && self.kitty_placements() <= MAX_IMAGE_PLACEMENTS
        {
            return Ok(false);
        }
        self.set_kitty_image_storage_limit(0)?;
        self.set_kitty_image_storage_limit(limit)?;
        Ok(true)
    }
}

/// A block up to this size is not counted in a write's: the bytes of the command that asks for it bound its work.
const SMALL: usize = 64 * 1024;

#[derive(Debug)]
struct Budget {
    largest: AtomicUsize,
    /// What the write now running may still take.
    left: AtomicUsize,
    bytes: AtomicUsize,
    blocks: AtomicUsize,
}

/// An allocator for the library, at an address that stays while it lives.
#[derive(Debug)]
pub(crate) struct Bounded {
    // the library keeps pointers to both, and writes to the budget through one
    budget: *mut Budget,
    allocator: *mut ffi::GhosttyAllocator,
}

static VTABLE: Vtable = Vtable(ffi::GhosttyAllocatorVtable {
    alloc: Some(alloc),
    resize: None,
    remap: Some(remap),
    free: Some(free),
    reserved: [std::ptr::null_mut(); 4],
});

struct Vtable(ffi::GhosttyAllocatorVtable);

// SAFETY: the table holds function pointers and null slots, and nothing writes to it.
unsafe impl Sync for Vtable {}

impl Bounded {
    /// Refuses each block of more than `largest` bytes.
    pub(crate) fn new(largest: usize) -> Self {
        let budget = Box::into_raw(Box::new(Budget {
            largest: AtomicUsize::new(largest),
            left: AtomicUsize::new(per_write(largest)),
            bytes: AtomicUsize::new(0),
            blocks: AtomicUsize::new(0),
        }));
        let allocator = Box::into_raw(Box::new(ffi::GhosttyAllocator {
            ctx: budget.cast(),
            vtable: &raw const VTABLE.0,
        }));
        Self { budget, allocator }
    }

    pub(crate) fn as_ptr(&self) -> *const ffi::GhosttyAllocator {
        self.allocator
    }

    fn budget(&self) -> &Budget {
        // SAFETY: the budget lives until `self` drops, and is only read through shared references.
        unsafe { &*self.budget }
    }

    /// A new write starts: it may take memory again.
    pub(crate) fn start_write(&self) {
        let budget = self.budget();
        let largest = budget.largest.load(Ordering::Relaxed);
        budget.left.store(per_write(largest), Ordering::Relaxed);
    }

    /// Refuses each new block of more than `largest` bytes from now on.
    pub(crate) fn limit(&self, largest: usize) {
        self.budget().largest.store(largest, Ordering::Relaxed);
        self.start_write();
    }

    pub(crate) fn allocated(&self) -> Allocated {
        let budget = self.budget();
        Allocated {
            bytes: budget.bytes.load(Ordering::Relaxed),
            blocks: budget.blocks.load(Ordering::Relaxed),
        }
    }
}

impl Drop for Bounded {
    fn drop(&mut self) {
        // SAFETY: it came from `Box::into_raw` in `new`, and the owner drops what the library allocated first.
        drop(unsafe { Box::from_raw(self.allocator) });
        // SAFETY: as above; only the allocator's calls read it.
        drop(unsafe { Box::from_raw(self.budget) });
    }
}

/// What one write may take. A PNG takes two and a half times its pixels: the decoder's, and the library's copy in a
/// buffer that is half as much again. One of the whole storage fits, and a second one of that size does not.
fn per_write(largest: usize) -> usize {
    largest.saturating_mul(2)
}

impl Budget {
    /// Whether a block may have `len` bytes, `more` than it had; they are then counted as taken by the write.
    fn takes(&self, len: usize, more: usize) -> bool {
        len <= self.largest.load(Ordering::Relaxed)
            && (len <= SMALL
                || self
                    .left
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(more))
                    .is_ok())
    }
}

fn layout(len: usize, alignment: u8) -> Option<Layout> {
    let align = 1usize.checked_shl(u32::from(alignment))?;
    Layout::from_size_align(len, align)
        .ok()
        .filter(|layout| layout.size() > 0)
}

unsafe extern "C" fn alloc(ctx: *mut c_void, len: usize, alignment: u8, _ret_addr: usize) -> *mut c_void {
    // SAFETY: the context is the live budget that `Bounded::new` put there.
    let budget = unsafe { &*ctx.cast::<Budget>() };
    let Some(layout) = layout(len, alignment).filter(|_| budget.takes(len, len)) else {
        return std::ptr::null_mut();
    };
    // SAFETY: the layout is not empty.
    let block = unsafe { std::alloc::alloc(layout) };
    if !block.is_null() {
        budget.bytes.fetch_add(len, Ordering::Relaxed);
        budget.blocks.fetch_add(1, Ordering::Relaxed);
    }
    block.cast()
}

unsafe extern "C" fn remap(
    ctx: *mut c_void,
    memory: *mut c_void,
    memory_len: usize,
    alignment: u8,
    new_len: usize,
    _ret_addr: usize,
) -> *mut c_void {
    // SAFETY: as in `alloc`.
    let budget = unsafe { &*ctx.cast::<Budget>() };
    let (Some(old), Some(_)) = (
        layout(memory_len, alignment),
        layout(new_len, alignment).filter(|_| budget.takes(new_len, new_len.saturating_sub(memory_len))),
    ) else {
        return std::ptr::null_mut();
    };
    // SAFETY: the library passes a block of this allocator with its length and alignment, and the new length is
    // valid for that alignment and not zero.
    let block = unsafe { std::alloc::realloc(memory.cast(), old, new_len) };
    if !block.is_null() {
        budget.bytes.fetch_add(new_len, Ordering::Relaxed);
        budget.bytes.fetch_sub(memory_len, Ordering::Relaxed);
    }
    block.cast()
}

unsafe extern "C" fn free(ctx: *mut c_void, memory: *mut c_void, memory_len: usize, alignment: u8, _ret_addr: usize) {
    // SAFETY: as in `alloc`.
    let budget = unsafe { &*ctx.cast::<Budget>() };
    if let Some(layout) = layout(memory_len, alignment) {
        // SAFETY: the library passes a block of this allocator with its length and alignment, once.
        unsafe { std::alloc::dealloc(memory.cast(), layout) };
        budget.bytes.fetch_sub(memory_len, Ordering::Relaxed);
        budget.blocks.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::Bounded;
    use crate::{Effects, Terminal};
    use std::sync::{Arc, Mutex};

    const LARGEST: usize = 1 << 20;
    /// In zlib.
    const HUNDRED_THOUSAND_ZEROS: &str = concat!(
        "eNrtwTEBAAAAwqD1T20ND6AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACAVwOGrwAB",
    );

    struct Replies(Arc<Mutex<Vec<u8>>>);

    impl Effects for Replies {
        fn write_pty(&mut self, data: &[u8]) {
            self.0.lock().unwrap().extend_from_slice(data);
        }
    }

    fn terminal(limit: u64) -> (Terminal, Arc<Mutex<Vec<u8>>>) {
        let mut terminal = Terminal::create(20, 5, Some(Bounded::new(LARGEST))).unwrap();
        let replies = Arc::default();
        terminal.set_effects(Box::new(Replies(Arc::clone(&replies)))).unwrap();
        terminal.set_kitty_image_storage_limit(limit).unwrap();
        (terminal, replies)
    }

    fn replied(replies: &Mutex<Vec<u8>>) -> String {
        String::from_utf8(std::mem::take(&mut *replies.lock().unwrap())).unwrap()
    }

    #[test]
    fn a_block_over_the_bound_is_refused_and_the_terminal_goes_on() {
        let (mut terminal, replies) = terminal(100 * 1024 * 1024);
        // 600 x 600 RGBA is more than the largest block; its size is wrong too, which is found only after a decode
        terminal.vt_write(b"\x1b_Ga=t,i=1,s=600,v=600,f=32,o=z;eNpjAAAAAQAB\x1b\\");
        let refused = replied(&replies);
        assert!(refused.contains("i=1;ENOMEM"), "{refused:?}");
        terminal.vt_write(b"\x1b_Ga=t,i=2,s=1,v=1,f=32;AQIDBA==\x1b\\after");
        assert!(replied(&replies).contains("i=2;OK"));
    }

    #[test]
    fn the_images_of_one_write_are_decoded_only_while_they_fit_together() {
        let (mut terminal, replies) = terminal(100 * 1024 * 1024);
        // a wrong size, which is found only after the decode: more than the data, whose block is large at once, and
        // less, whose block doubles from 64 KiB to 128
        for (size, data, fit) in [(500, "eNpjAAAAAQAB", 2), (1, HUNDRED_THOUSAND_ZEROS, 32)] {
            let query = |id: u32| format!("\x1b_Ga=q,i={id},s={size},v={size},f=32,o=z;{data}\x1b\\");
            let flood = (1..=40).map(query).collect::<String>() + "\x1b";
            for _ in 0..2 {
                terminal.vt_write(flood.as_bytes());
                let answers = replied(&replies);
                let refused = |id: u32| answers.contains(&format!("i={id};ENOMEM"));
                assert_eq!(
                    [1, fit, fit + 1, 40].map(refused),
                    [false, false, true, true],
                    "{answers:?}"
                );
                // the flood ends with the first byte of this one
                assert!(terminal.vt_write_until_ground(&query(50).as_bytes()[1..]).is_some());
                let answer = replied(&replies);
                assert!(answer.contains("i=50;EINVAL"), "{answer:?}");
            }
        }
    }

    #[test]
    fn output_fed_in_parts_is_one_write() {
        let (mut terminal, replies) = terminal(100 * 1024 * 1024);
        let query = |id: u32| format!("\x1b_Ga=q,i={id},s=500,v=500,f=32,o=z;eNpjAAAAAQAB\x1b\\");
        let refused = |terminal: &mut Terminal, id: u32| {
            let stop = terminal
                .vt_write_more_until(query(id).as_bytes(), crate::Boundaries::DCS_START)
                .unwrap();
            assert_eq!(stop.consumed, query(id).len());
            replied(&replies).contains(&format!("i={id};ENOMEM"))
        };
        for _ in 0..2 {
            terminal.start_write();
            assert_eq!([1, 2, 3].map(|id| refused(&mut terminal, id)), [false, false, true]);
        }
    }

    #[test]
    fn a_flood_drops_the_images_and_the_next_one_stays() {
        const LIMIT: u64 = 1 << 20;
        let mut terminal = Terminal::bounded(20, 5, LIMIT).unwrap();
        let image = |id: usize| format!("\x1b_Ga=t,q=2,i={id},s=1,v=1,f=32;AQIDBA==\x1b\\");
        for id in 1..=super::MAX_IMAGE_BLOCKS / 4 {
            terminal.vt_write(image(id).as_bytes());
        }
        assert!(!terminal.bound_images().unwrap());
        assert!(terminal.kitty_graphics().unwrap().image(1).is_some());
        for id in 1..=super::MAX_IMAGE_BLOCKS + 1 {
            terminal.vt_write(image(id).as_bytes());
        }
        assert!(terminal.bound_images().unwrap());
        assert!(terminal.kitty_graphics().unwrap().image(1).is_none());

        terminal.vt_write(image(1).as_bytes());
        terminal.vt_write(
            "\x1b_Ga=p,q=2,i=1,C=1\x1b\\"
                .repeat(super::MAX_IMAGE_PLACEMENTS + 1)
                .as_bytes(),
        );
        assert!(terminal.bound_images().unwrap());
        assert_eq!(terminal.kitty_placements(), 0);
        terminal.vt_write(image(2).as_bytes());
        assert!(!terminal.bound_images().unwrap());
        assert!(terminal.kitty_graphics().unwrap().image(2).is_some());
        assert!(!Terminal::new(2, 2).unwrap().bound_images().unwrap());
    }

    #[test]
    fn a_decoded_snapshot_keeps_what_it_has_and_takes_no_more_than_the_bounds() {
        const LIMIT: u64 = 64 * 1024;
        // an upload that did not end, larger than the bounds: 4 MiB
        let part = "AQID".repeat(1024);
        let mut source = Terminal::new(20, 5).unwrap();
        source.vt_write(b"\x1b_Ga=t,q=2,i=1,s=1,v=1,f=32;AQIDBA==\x1b\\");
        source.vt_write(format!("\x1b_Ga=t,q=2,i=2,s=1024,v=1024,f=32,m=1;{part}\x1b\\").as_bytes());
        source.vt_write(format!("\x1b_Gm=1;{part}\x1b\\").repeat(1365).as_bytes());
        let snapshot = source.encode_snapshot().unwrap();
        let mut terminal =
            Terminal::restore_bounded_snapshot(snapshot, crate::SnapshotOptions::default(), LIMIT).unwrap();
        assert!(terminal.history_pending());
        while terminal.restore_history_page().unwrap().is_some() {}
        assert_eq!(terminal.kitty_image_storage_limit(), LIMIT);
        assert!(terminal.kitty_graphics().unwrap().image(1).is_some());
        assert!(terminal.bound_images().unwrap(), "{:?}", terminal.allocated());
        assert!(terminal.allocated().unwrap().bytes < 1 << 20);
        let replies = Arc::default();
        terminal.set_effects(Box::new(Replies(Arc::clone(&replies)))).unwrap();
        terminal.vt_write(b"\x1b_Ga=t,i=3,s=600,v=600,f=32,o=z;eNpjAAAAAQAB\x1b\\");
        let refused = replied(&replies);
        assert!(refused.contains("i=3;ENOMEM"), "{refused:?}");
    }

    #[test]
    fn what_the_images_take_is_counted_and_given_back() {
        let (mut terminal, _) = terminal(100 * 1024 * 1024);
        let before = terminal.allocated().unwrap();
        for id in 1..=5_000 {
            terminal.vt_write(format!("\x1b_Ga=t,q=2,i={id},s=1,v=1,f=32;AQIDBA==\x1b\\").as_bytes());
        }
        let full = terminal.allocated().unwrap();
        assert!(
            full.bytes - before.bytes > 5_000 * 8,
            "the records count, not the pixels alone: {before:?} to {full:?}"
        );
        assert!(full.blocks - before.blocks >= 5_000, "{before:?} to {full:?}");
        terminal.set_kitty_image_storage_limit(0).unwrap();
        let empty = terminal.allocated().unwrap();
        assert!(empty.bytes < full.bytes / 4 && empty.blocks < 100, "{empty:?}");
        assert!(Terminal::new(2, 2).unwrap().allocated().is_none());
    }

    #[test]
    fn an_image_that_grows_part_by_part_keeps_its_bytes() {
        const PARTS: usize = 100;
        let (mut terminal, _) = terminal(100 * 1024 * 1024);
        let part = "AQID".repeat(1024);
        for index in 0..PARTS {
            let keys = if index == 0 {
                "a=t,q=2,i=1,f=24,s=1024,v=100,"
            } else {
                ""
            };
            let more = u8::from(index + 1 < PARTS);
            terminal.vt_write(format!("\x1b_G{keys}m={more};{part}\x1b\\").as_bytes());
        }
        let graphics = terminal.kitty_graphics().unwrap();
        let pixels = graphics.image(1).unwrap().pixels.unwrap();
        assert_eq!(pixels.len(), 1024 * PARTS * 3);
        assert!(pixels.chunks(3).all(|pixel| pixel == [1, 2, 3]));
    }
}
