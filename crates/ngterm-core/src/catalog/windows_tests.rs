use std::cell::RefCell;

use super::super::fixture::{session, snapshot, workspace};
use super::super::frames::{CatalogChunks, CatalogSnapshot};
use super::*;
use crate::remote::frames::MAX_FRAME_BYTES;

#[derive(Default)]
struct Lines(RefCell<Vec<Vec<u8>>>);

impl LineChannel for Lines {
    fn send(&self, line: Vec<u8>) -> bool {
        self.0.borrow_mut().push(line);
        true
    }

    fn shutdown(&self) {}
}

/// A snapshot whose own frame is `short` bytes under the cap.
fn sized(short: usize) -> CatalogSnapshot {
    let mut large = snapshot(vec![workspace(Uuid::new_v4(), "w", vec![session("")])]);
    let bare = frames::encode(&CatalogFrame::Snapshot(large.clone())).unwrap().len();
    large.workspaces[0].sessions[0].fields.name = "x".repeat(MAX_FRAME_BYTES - bare - short);
    large
}

/// Upstream's `aWindowSnapshotTheWrapperPushesPastTheCapGoesAsChunks` and
/// `aWrappedChunkFitsTheCapAndAWrappedSnapshotAtTheCapDoesNot`.
#[test]
fn a_window_snapshot_the_wrapper_pushes_past_the_cap_goes_as_chunks() {
    let large = sized(10);
    assert_eq!(frames::snapshot_frames(&large).unwrap().len(), 1);
    let window = Uuid::new_v4();
    let lines = Rc::new(Lines::default());
    let sink = WindowSink {
        window,
        channel: Rc::clone(&lines) as Rc<dyn LineChannel>,
    };
    assert!(sink.offer(&CatalogFrame::Snapshot(large.clone())));
    let mut chunks = CatalogChunks::default();
    let mut whole = None;
    for line in lines.0.borrow().iter() {
        let CatalogFrame::Window { window: from, frame } = frames::decode(line).unwrap() else {
            panic!("an unwrapped frame")
        };
        assert_eq!(from, window);
        match *frame {
            CatalogFrame::Chunk { index, data } => chunks.add(index, &data).unwrap(),
            CatalogFrame::Commit {
                epoch,
                rev,
                chunks: count,
            } => {
                whole = Some(chunks.commit(&epoch, rev, count).unwrap());
            }
            other => panic!("unexpected frame {other:?}"),
        }
    }
    assert_eq!(whole, Some(large));
    let oversized = CatalogFrame::Refused {
        reason: "x".repeat(MAX_FRAME_BYTES),
        r#final: true,
    };
    assert!(!sink.offer(&oversized), "only a snapshot can go in chunks");
}
