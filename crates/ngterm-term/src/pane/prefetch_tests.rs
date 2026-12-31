use super::*;

const SIZE: GridSize = GridSize {
    cols: 80,
    rows: 24,
    cell_width: 10,
    cell_height: 20,
};

fn picture(id: usize) -> Vec<u8> {
    format!("\x1b_Ga=T,q=2,f=24,i={id},s=1,v=1,c=1,r=1;/wAA\x1b\\").into_bytes()
}

/// Runs the IO worker over `outputs`, all of them in its mailbox before it starts, each with the barrier that follows
/// a Kitty command in a live pane.
fn run(outputs: impl IntoIterator<Item = Vec<u8>>) -> Result<Arc<Shared>, PaneError> {
    crate::init();
    let (events, _) = mpsc::channel();
    let mailbox = Arc::new(Mailbox::new(ReadPause::new()));
    let shared = Arc::new(shared(&PaneConfig::new(SIZE), events, mailbox)?);
    for (id, output) in (0..).zip(outputs) {
        shared.mailbox.deliver(&output);
        let barrier = ngterm_session::client::Barrier { id, epoch: 0 };
        shared
            .mailbox
            .deliver_live(session_io::LiveMail::Barrier { barrier, connection: 0 });
    }
    let worker = Worker {
        shared: Arc::clone(&shared),
        reads: Reads::Painted,
        bridge_decoder: ngterm_core::attach_bridge::Decoder::default(),
        scanner: Scanner::default(),
        next_read: 0,
        child_exited: false,
        unfetched: 0,
    };
    let running = std::thread::spawn(move || worker.run());
    while !shared.mailbox.idle() {
        assert!(!running.is_finished(), "the worker ended before its mailbox was empty");
        std::thread::yield_now();
    }
    shared.mailbox.shutdown();
    assert!(running.join().is_ok());
    Ok(shared)
}

#[test]
fn queued_pictures_are_prefetched_together_and_none_is_left() {
    let shared = run((1..=500).map(picture)).unwrap();
    let vt = lock(&shared.vt);
    assert_eq!(vt.kitty.walks, 1, "500 small outputs that wait together are one walk");
    assert_eq!(vt.kitty.len(), 500);
}

#[test]
fn a_long_queue_is_prefetched_once_for_each_write_slice() {
    let padding = vec![b' '; VT_SLICE / 4];
    let shared = run((1..=16).map(|id| [picture(id), padding.clone()].concat())).unwrap();
    let vt = lock(&shared.vt);
    assert_eq!(vt.kitty.walks, 4);
    assert_eq!(vt.kitty.len(), 16);
}
