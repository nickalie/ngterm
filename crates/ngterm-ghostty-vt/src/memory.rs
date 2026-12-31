//! The bounded allocator of [`Terminal::bounded`](crate::Terminal::bounded).
//!
//! The library stores at most the image storage limit, but it decodes first: a few hundred kilobytes of zlib become
//! up to 400 MB before the limit is read, and each stored image costs a record that the limit does not count, and a
//! step of each walk over the images. An allocator that refuses a large block and counts the rest bounds them.
//!
//! A decode costs time too, also of an image that is not kept, and one write can hold hundreds of images that are a
//! hundred bytes each and open to the largest size. Each decode takes a block for its pixels, at once or as they come,
//! so what one write may take in new blocks and in larger ones bounds them together.

use std::alloc::Layout;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::ffi;

/// What a [`Terminal::bounded`](crate::Terminal::bounded) holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allocated {
    pub bytes: usize,
    /// The blocks that the bytes are in: one or more for each image and each frame of an animation, and at most one
    /// for each page of the text.
    pub blocks: usize,
}

/// A block up to this size is not counted in a write's: the bytes of the command that asks for it bound its work.
const SMALL: usize = 64 * 1024;

#[derive(Debug)]
struct Budget {
    largest: usize,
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
            largest,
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
        budget.left.store(per_write(budget.largest), Ordering::Relaxed);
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

/// What one write may take: the largest image, which a PNG takes twice, as the decoder's pixels and as
/// the library's copy.
fn per_write(largest: usize) -> usize {
    largest.saturating_mul(2)
}

impl Budget {
    /// Whether a block may have `len` bytes, `more` than it had; they are then counted as taken by the write.
    fn takes(&self, len: usize, more: usize) -> bool {
        len <= self.largest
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
        let mut terminal = Terminal::bounded(20, 5, LARGEST).unwrap();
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
