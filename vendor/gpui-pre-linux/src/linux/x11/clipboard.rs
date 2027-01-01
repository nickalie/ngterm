/*
 * Copyright 2022 - 2025 Zed Industries, Inc.
 * License: Apache-2.0
 * See LICENSE-APACHE for complete license terms
 *
 * Adapted from the x11 submodule of the arboard project https://github.com/1Password/arboard
 *
 * SPDX-License-Identifier: Apache-2.0 OR MIT
 *
 * Copyright 2022 The Arboard contributors
 *
 * The project to which this file belongs is licensed under either of
 * the Apache 2.0 or the MIT license at the licensee's choice. The terms
 * and conditions of the chosen license apply to this file.
 */

// More info about using the clipboard on X11:
// https://tronche.com/gui/x/icccm/sec-2.html#s-2.6
// https://freedesktop.org/wiki/ClipboardManager/

use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{HashMap, hash_map::Entry},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    thread_local,
    time::{Duration, Instant},
};

use parking_lot::{Condvar, Mutex, MutexGuard, RwLock};
use x11rb::{
    COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, NONE,
    connection::{Connection, RequestConnection},
    protocol::{
        Event,
        xproto::{
            Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property,
            PropertyNotifyEvent, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent,
            SelectionRequestEvent, Time, WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat, hash};
use strum::IntoEnumIterator;

type Result<T, E = Error> = std::result::Result<T, E>;

static CLIPBOARD: Mutex<Option<GlobalClipboard>> = parking_lot::const_mutex(None);

x11rb::atom_manager! {
    pub Atoms: AtomCookies {
        CLIPBOARD,
        PRIMARY,
        SECONDARY,

        CLIPBOARD_MANAGER,
        SAVE_TARGETS,
        TARGETS,
        MULTIPLE,
        ATOM,
        ATOM_PAIR,
        INCR,

        UTF8_STRING,
        UTF8_MIME_0: b"text/plain;charset=utf-8",
        UTF8_MIME_1: b"text/plain;charset=UTF-8",
        // Text in ISO Latin-1 encoding
        // See: https://tronche.com/gui/x/icccm/sec-2.html#s-2.6.2
        STRING,
        // Text in unknown encoding
        // See: https://tronche.com/gui/x/icccm/sec-2.html#s-2.6.2
        TEXT,
        TEXT_MIME_UNKNOWN: b"text/plain",

        // HTML: b"text/html",
        // URI_LIST: b"text/uri-list",

        PNG__MIME: ImageFormat::mime_type(ImageFormat::Png ).as_bytes(),
        JPEG_MIME: ImageFormat::mime_type(ImageFormat::Jpeg).as_bytes(),
        WEBP_MIME: ImageFormat::mime_type(ImageFormat::Webp).as_bytes(),
        GIF__MIME: ImageFormat::mime_type(ImageFormat::Gif ).as_bytes(),
        SVG__MIME: ImageFormat::mime_type(ImageFormat::Svg ).as_bytes(),
        BMP__MIME: ImageFormat::mime_type(ImageFormat::Bmp ).as_bytes(),
        TIFF_MIME: ImageFormat::mime_type(ImageFormat::Tiff).as_bytes(),
        ICO__MIME: ImageFormat::mime_type(ImageFormat::Ico ).as_bytes(),
        PNM__MIME: ImageFormat::mime_type(ImageFormat::Pnm ).as_bytes(),
        // This is just some random name for the property on our window, into which
        // the clipboard owner writes the data we requested.
        ARBOARD_CLIPBOARD,
    }
}

thread_local! {
    static ATOM_NAME_CACHE: RefCell<HashMap<Atom, &'static str>> = Default::default();
}

// Some clipboard items, like images, may take a very long time to produce a
// `SelectionNotify`. Multiple seconds long.
const LONG_TIMEOUT_DUR: Duration = Duration::from_millis(4000);
const SHORT_TIMEOUT_DUR: Duration = Duration::from_millis(10);

/// The most pairs that one `MULTIPLE` request can have (ngterm): one thread answers all requests, thus a list without
/// an end stops each other paste. A clipboard manager sends one pair for each target of the copy.
const MAX_MULTIPLE_PAIRS: u32 = 256;

#[derive(Debug, PartialEq, Eq)]
enum ManagerHandoverState {
    Idle,
    InProgress,
    Finished,
}

struct GlobalClipboard {
    inner: Arc<Inner>,

    /// Join handle to the thread which serves selection requests.
    server_handle: JoinHandle<()>,
}

struct XContext {
    conn: RustConnection,
    win_id: u32,
}

struct Inner {
    /// The X display every clipboard connection uses.
    display: String,
    /// The context for the thread which serves clipboard read
    /// requests coming to us.
    server: XContext,
    atoms: Atoms,

    clipboard: Selection,
    primary: Selection,
    secondary: Selection,

    handover_state: Mutex<ManagerHandoverState>,
    handover_cv: Condvar,

    serve_stopped: AtomicBool,
}

impl XContext {
    fn new(display: &str) -> Result<Self> {
        // create a new connection to an X11 server
        let (conn, screen_num): (RustConnection, _) = RustConnection::connect(Some(display))
            .map_err(|_| {
                Error::unknown("X11 server connection timed out because it was unreachable")
            })?;
        let screen = conn
            .setup()
            .roots
            .get(screen_num)
            .ok_or(Error::unknown("no screen found"))?;
        let win_id = conn.generate_id().map_err(into_unknown)?;

        let event_mask =
            // Just in case that some program reports SelectionNotify events
            // with XCB_EVENT_MASK_PROPERTY_CHANGE mask.
            EventMask::PROPERTY_CHANGE |
            // To receive DestroyNotify event and stop the message loop.
            EventMask::STRUCTURE_NOTIFY;
        // create the window
        conn.create_window(
            // copy as much as possible from the parent, because no other specific input is needed
            COPY_DEPTH_FROM_PARENT,
            win_id,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::COPY_FROM_PARENT,
            COPY_FROM_PARENT,
            // don't subscribe to any special events because we are requesting everything we need ourselves
            &CreateWindowAux::new().event_mask(event_mask),
        )
        .map_err(into_unknown)?;
        conn.flush().map_err(into_unknown)?;

        Ok(Self { conn, win_id })
    }
}

#[derive(Default)]
struct Selection {
    data: RwLock<Option<Vec<ClipboardData>>>,
    /// Mutex around nothing to use with the below condvar.
    mutex: Mutex<()>,
    /// A condvar that is notified when the contents of this clipboard are changed.
    ///
    /// This is associated with `Self::mutex`.
    data_changed: Condvar,
}

#[derive(Debug, Clone)]
struct ClipboardData {
    bytes: Vec<u8>,

    /// The atom representing the format in which the data is encoded.
    format: Atom,
}

/// A target that the owner of a selection offers, and the part that it gives (ngterm).
struct Offer<'a> {
    target: Atom,
    part: &'a ClipboardData,
}

enum ReadSelNotifyResult {
    GotData(ClipboardData),
    IncrStarted,
    EventNotRecognized,
}

impl Inner {
    /// ChangeProperty has a 24-byte header, plus four bytes when BIG-REQUESTS is used. Until outgoing INCR is
    /// supported, refuse data that cannot fit rather than accepting a clipboard value nobody can retrieve.
    fn max_property_bytes(&self) -> usize {
        self.server.conn.maximum_request_bytes().saturating_sub(28) & !3
    }

    fn validate_size(&self, size: usize) -> Result<()> {
        let maximum = self.max_property_bytes();
        if size > maximum {
            return Err(Error::unknown(format!(
                "Clipboard representation exceeds the X11 single-transfer limit ({size} > {maximum} bytes)"
            )));
        }
        Ok(())
    }

    fn new(display: &str) -> Result<Self> {
        let server = XContext::new(display)?;
        let atoms = Atoms::new(&server.conn)
            .map_err(into_unknown)?
            .reply()
            .map_err(into_unknown)?;

        Ok(Self {
            display: display.to_owned(),
            server,
            atoms,
            clipboard: Selection::default(),
            primary: Selection::default(),
            secondary: Selection::default(),
            handover_state: Mutex::new(ManagerHandoverState::Idle),
            handover_cv: Condvar::new(),
            serve_stopped: AtomicBool::new(false),
        })
    }

    fn write(
        &self,
        data: Vec<ClipboardData>,
        selection: ClipboardKind,
        wait: WaitConfig,
    ) -> Result<()> {
        if self.serve_stopped.load(Ordering::Relaxed) {
            return Err(Error::unknown(
                "The clipboard handler thread seems to have stopped. Logging messages may reveal the cause. (See the `log` crate.)",
            ));
        }

        for part in &data {
            self.validate_size(part.bytes.len())?;
        }

        let server_win = self.server.win_id;

        // ICCCM version 2, section 2.6.1.3 states that we should re-assert ownership whenever data
        // changes.
        self.server
            .conn
            .set_selection_owner(server_win, self.atom_of(selection), Time::CURRENT_TIME)
            .map_err(|_| Error::ClipboardOccupied)?;

        self.server.conn.flush().map_err(into_unknown)?;

        // Just setting the data, and the `serve_requests` will take care of the rest.
        let selection = self.selection_of(selection);
        let mut data_guard = selection.data.write();
        *data_guard = Some(data);

        // Lock the mutex to both ensure that no wakers of `data_changed` can wake us between
        // dropping the `data_guard` and calling `wait[_for]` and that we don't we wake other
        // threads in that position.
        let mut guard = selection.mutex.lock();

        // Notify any existing waiting threads that we have changed the data in the selection.
        // It is important that the mutex is locked to prevent this notification getting lost.
        selection.data_changed.notify_all();

        match wait {
            WaitConfig::None => {}
            WaitConfig::Forever => {
                drop(data_guard);
                selection.data_changed.wait(&mut guard);
            }
            WaitConfig::Until(deadline) => {
                drop(data_guard);
                selection.data_changed.wait_until(&mut guard, deadline);
            }
        }

        Ok(())
    }

    /// `formats` must be a slice of atoms, where each atom represents a target format.
    /// The first format from `formats`, which the clipboard owner supports will be the
    /// format of the return value.
    fn read(&self, formats: &[Atom], selection: ClipboardKind) -> Result<ClipboardData> {
        // if we are the current owner, we can get the current clipboard ourselves
        if self.is_owner(selection)? {
            let data = self.selection_of(selection).data.read();
            let offers = self.offers(data.as_deref().unwrap_or_default());
            return formats
                .iter()
                .find_map(|format| offers.iter().find(|offer| offer.target == *format))
                .map(|offer| {
                    let (format, bytes) = self.converted(offer);
                    ClipboardData {
                        bytes: bytes.into_owned(),
                        format,
                    }
                })
                .ok_or(Error::ContentNotAvailable);
        }
        let reader = XContext::new(&self.display)?;

        let highest_precedence_format =
            match self.read_single(&reader, selection, self.atoms.TARGETS) {
                Err(err) => {
                    log::trace!("Clipboard TARGETS query failed with {err:?}");
                    None
                }
                Ok(ClipboardData { bytes, format }) => {
                    if format == self.atoms.ATOM {
                        let available_formats = Self::parse_formats(&bytes);
                        formats
                            .iter()
                            .find(|format| available_formats.contains(format))
                    } else {
                        log::trace!(
                            "Unexpected clipboard TARGETS format {}",
                            self.atom_name(format)
                        );
                        None
                    }
                }
            };

        if let Some(&format) = highest_precedence_format {
            let data = self.read_single(&reader, selection, format)?;
            if !formats.contains(&data.format) {
                // This shouldn't happen since the format is from the TARGETS list.
                log::trace!(
                    "Conversion to {} responded with {} which is not supported",
                    self.atom_name(format),
                    self.atom_name(data.format),
                );
                return Err(Error::ConversionFailure);
            }
            return Ok(data);
        }

        log::trace!("Falling back on attempting to convert clipboard to each format.");
        for format in formats {
            match self.read_single(&reader, selection, *format) {
                Ok(data) => {
                    if formats.contains(&data.format) {
                        return Ok(data);
                    } else {
                        log::trace!(
                            "Conversion to {} responded with {} which is not supported",
                            self.atom_name(*format),
                            self.atom_name(data.format),
                        );
                        continue;
                    }
                }
                Err(Error::ContentNotAvailable) => {
                    continue;
                }
                Err(e) => {
                    log::trace!("Conversion to {} failed: {}", self.atom_name(*format), e);
                    return Err(e);
                }
            }
        }
        log::trace!("All conversions to supported formats failed.");
        Err(Error::ContentNotAvailable)
    }

    /// The atom named `name`, created when the server has none yet (ngterm: per-MIME writes).
    fn intern(&self, name: &str) -> Result<Atom> {
        Ok(self
            .server
            .conn
            .intern_atom(false, name.as_bytes())
            .map_err(into_unknown)?
            .reply()
            .map_err(into_unknown)?
            .atom)
    }

    /// The targets `selection` offers with their names (ngterm: per-MIME reads): this process's own data's when it
    /// owns the selection, else the owner's `TARGETS`; none without an owner.
    fn targets(&self, selection: ClipboardKind) -> Result<Vec<(Atom, String)>> {
        let atoms: Vec<Atom> = if self.is_owner(selection)? {
            let data = self.selection_of(selection).data.read();
            self.offers(data.as_deref().unwrap_or_default())
                .iter()
                .map(|offer| offer.target)
                .collect()
        } else {
            let reader = XContext::new(&self.display)?;
            match self.read_single(&reader, selection, self.atoms.TARGETS) {
                Ok(ClipboardData { bytes, format }) if format == self.atoms.ATOM => Self::parse_formats(&bytes),
                Ok(_) | Err(Error::ContentNotAvailable) => Vec::new(),
                Err(err) => return Err(err),
            }
        };
        let mut targets = Vec::with_capacity(atoms.len());
        for atom in atoms {
            if targets.iter().any(|(known, _)| *known == atom) {
                continue;
            }
            targets.push((atom, self.query_atom_name(atom)?));
        }
        Ok(targets)
    }

    /// Each target that `parts` give, one time each, in the order of `TARGETS` (ngterm). The list and the answers both
    /// come from here. A text has each name that other programs ask for, UTF-8 first: some take the first name they know.
    fn offers<'a>(&self, parts: &'a [ClipboardData]) -> Vec<Offer<'a>> {
        let text_names = [
            self.atoms.UTF8_STRING,
            self.atoms.UTF8_MIME_0,
            self.atoms.UTF8_MIME_1,
            self.atoms.TEXT_MIME_UNKNOWN,
            self.atoms.STRING,
            self.atoms.TEXT,
        ];
        let mut offers: Vec<Offer<'a>> = Vec::with_capacity(parts.len() + text_names.len());
        for part in parts {
            let names = if part.format == self.atoms.UTF8_STRING {
                &text_names[..]
            } else {
                std::slice::from_ref(&part.format)
            };
            for &target in names {
                if offers.iter().all(|offer| offer.target != target) {
                    offers.push(Offer { target, part });
                }
            }
        }
        offers
    }

    /// The type and the bytes that `offer` gives (ngterm). `STRING` is ISO Latin-1, and the answer to `TEXT` names the
    /// encoding that the owner selects. A character outside Latin-1 becomes `?`, as in Qt, thus the answer is never
    /// larger than the text, which passed the size check.
    fn converted<'a>(&self, offer: &Offer<'a>) -> (Atom, Cow<'a, [u8]>) {
        let bytes = &offer.part.bytes;
        let latin1 = [self.atoms.STRING, self.atoms.TEXT].contains(&offer.target);
        if latin1 && offer.part.format == self.atoms.UTF8_STRING {
            let text = String::from_utf8_lossy(bytes);
            let latin1 = text.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect();
            (self.atoms.STRING, Cow::Owned(latin1))
        } else {
            (offer.target, Cow::Borrowed(bytes))
        }
    }

    fn parse_formats(bytes: &[u8]) -> Vec<Atom> {
        bytes
            .chunks_exact(4)
            .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect()
    }

    fn read_single(
        &self,
        reader: &XContext,
        selection: ClipboardKind,
        target_format: Atom,
    ) -> Result<ClipboardData> {
        // Delete the property so that we can detect (using property notify)
        // when the selection owner receives our request.
        reader
            .conn
            .delete_property(reader.win_id, self.atoms.ARBOARD_CLIPBOARD)
            .map_err(into_unknown)?;

        // request to convert the clipboard selection to our data type(s)
        reader
            .conn
            .convert_selection(
                reader.win_id,
                self.atom_of(selection),
                target_format,
                self.atoms.ARBOARD_CLIPBOARD,
                Time::CURRENT_TIME,
            )
            .map_err(into_unknown)?;
        reader.conn.sync().map_err(into_unknown)?;

        log::trace!("Finished `convert_selection`");

        let mut incr_data: Vec<u8> = Vec::new();
        let mut using_incr = false;

        let mut timeout_end = Instant::now() + LONG_TIMEOUT_DUR;

        while Instant::now() < timeout_end {
            let event = reader.conn.poll_for_event().map_err(into_unknown)?;
            let event = match event {
                Some(e) => e,
                None => {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
            };
            match event {
                // The first response after requesting a selection.
                Event::SelectionNotify(event) => {
                    log::trace!("Read SelectionNotify");
                    let result = self.handle_read_selection_notify(
                        reader,
                        target_format,
                        &mut using_incr,
                        &mut incr_data,
                        event,
                    )?;
                    match result {
                        ReadSelNotifyResult::GotData(data) => return Ok(data),
                        ReadSelNotifyResult::IncrStarted => {
                            // This means we received an indication that an the
                            // data is going to be sent INCRementally. Let's
                            // reset our timeout.
                            timeout_end += SHORT_TIMEOUT_DUR;
                        }
                        ReadSelNotifyResult::EventNotRecognized => (),
                    }
                }
                // If the previous SelectionNotify event specified that the data
                // will be sent in INCR segments, each segment is transferred in
                // a PropertyNotify event.
                Event::PropertyNotify(event) => {
                    let result = self.handle_read_property_notify(
                        reader,
                        target_format,
                        using_incr,
                        &mut incr_data,
                        &mut timeout_end,
                        event,
                    )?;
                    if result {
                        return Ok(ClipboardData {
                            bytes: incr_data,
                            format: target_format,
                        });
                    }
                }
                _ => log::trace!(
                    "An unexpected event arrived while reading the clipboard: {:?}",
                    event
                ),
            }
        }
        log::info!("Time-out hit while reading the clipboard.");
        Err(Error::ContentNotAvailable)
    }

    fn atom_of(&self, selection: ClipboardKind) -> Atom {
        match selection {
            ClipboardKind::Clipboard => self.atoms.CLIPBOARD,
            ClipboardKind::Primary => self.atoms.PRIMARY,
            ClipboardKind::Secondary => self.atoms.SECONDARY,
        }
    }

    fn selection_of(&self, selection: ClipboardKind) -> &Selection {
        match selection {
            ClipboardKind::Clipboard => &self.clipboard,
            ClipboardKind::Primary => &self.primary,
            ClipboardKind::Secondary => &self.secondary,
        }
    }

    fn kind_of(&self, atom: Atom) -> Option<ClipboardKind> {
        match atom {
            a if a == self.atoms.CLIPBOARD => Some(ClipboardKind::Clipboard),
            a if a == self.atoms.PRIMARY => Some(ClipboardKind::Primary),
            a if a == self.atoms.SECONDARY => Some(ClipboardKind::Secondary),
            _ => None,
        }
    }

    fn is_owner(&self, selection: ClipboardKind) -> Result<bool> {
        let current = self
            .server
            .conn
            .get_selection_owner(self.atom_of(selection))
            .map_err(into_unknown)?
            .reply()
            .map_err(into_unknown)?
            .owner;

        Ok(current == self.server.win_id)
    }

    fn query_atom_name(&self, atom: x11rb::protocol::xproto::Atom) -> Result<String> {
        String::from_utf8(
            self.server
                .conn
                .get_atom_name(atom)
                .map_err(into_unknown)?
                .reply()
                .map_err(into_unknown)?
                .name,
        )
        .map_err(into_unknown)
    }

    fn atom_name(&self, atom: x11rb::protocol::xproto::Atom) -> &'static str {
        ATOM_NAME_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            match cache.entry(atom) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    let s = self
                        .query_atom_name(atom)
                        .map(|s| Box::leak(s.into_boxed_str()) as &str)
                        .unwrap_or("FAILED-TO-GET-THE-ATOM-NAME");
                    entry.insert(s);
                    s
                }
            }
        })
    }

    fn handle_read_selection_notify(
        &self,
        reader: &XContext,
        target_format: u32,
        using_incr: &mut bool,
        incr_data: &mut Vec<u8>,
        event: SelectionNotifyEvent,
    ) -> Result<ReadSelNotifyResult> {
        // The property being set to NONE means that the `convert_selection`
        // failed.

        // According to: https://tronche.com/gui/x/icccm/sec-2.html#s-2.4
        // the target must be set to the same as what we requested.
        if event.property == NONE || event.target != target_format {
            return Err(Error::ContentNotAvailable);
        }
        if self.kind_of(event.selection).is_none() {
            log::info!(
                "Received a SelectionNotify for a selection other than CLIPBOARD, PRIMARY or SECONDARY. This is unexpected."
            );
            return Ok(ReadSelNotifyResult::EventNotRecognized);
        }
        if *using_incr {
            log::warn!("Received a SelectionNotify while already expecting INCR segments.");
            return Ok(ReadSelNotifyResult::EventNotRecognized);
        }
        // Accept any property type. The property type will typically match the format type except
        // when it is `TARGETS` in which case it is `ATOM`. `ANY` is provided to handle the case
        // where the clipboard is not convertible to the requested format. In this case
        // `reply.type_` will have format information, but `bytes` will only be non-empty if `ANY`
        // is provided.
        let property_type = AtomEnum::ANY;
        // request the selection
        let mut reply = reader
            .conn
            .get_property(
                true,
                event.requestor,
                event.property,
                property_type,
                0,
                u32::MAX / 4,
            )
            .map_err(into_unknown)?
            .reply()
            .map_err(into_unknown)?;

        // we found something
        if reply.type_ == self.atoms.INCR {
            // Note that we call the get_property again because we are
            // indicating that we are ready to receive the data by deleting the
            // property, however deleting only works if the type matches the
            // property type. But the type didn't match in the previous call.
            reply = reader
                .conn
                .get_property(
                    true,
                    event.requestor,
                    event.property,
                    self.atoms.INCR,
                    0,
                    u32::MAX / 4,
                )
                .map_err(into_unknown)?
                .reply()
                .map_err(into_unknown)?;
            log::trace!("Receiving INCR segments");
            *using_incr = true;
            if reply.value_len == 4 {
                let min_data_len = reply
                    .value32()
                    .and_then(|mut vals| vals.next())
                    .unwrap_or(0);
                incr_data.reserve(min_data_len as usize);
            }
            Ok(ReadSelNotifyResult::IncrStarted)
        } else {
            Ok(ReadSelNotifyResult::GotData(ClipboardData {
                bytes: reply.value,
                format: reply.type_,
            }))
        }
    }

    /// Returns Ok(true) when the incr_data is ready
    fn handle_read_property_notify(
        &self,
        reader: &XContext,
        target_format: u32,
        using_incr: bool,
        incr_data: &mut Vec<u8>,
        timeout_end: &mut Instant,
        event: PropertyNotifyEvent,
    ) -> Result<bool> {
        if event.atom != self.atoms.ARBOARD_CLIPBOARD || event.state != Property::NEW_VALUE {
            return Ok(false);
        }
        if !using_incr {
            // This must mean the selection owner received our request, and is
            // now preparing the data
            return Ok(false);
        }
        let reply = reader
            .conn
            .get_property(
                true,
                event.window,
                event.atom,
                if target_format == self.atoms.TARGETS {
                    self.atoms.ATOM
                } else {
                    target_format
                },
                0,
                u32::MAX / 4,
            )
            .map_err(into_unknown)?
            .reply()
            .map_err(into_unknown)?;

        // log::trace!("Received segment. value_len {}", reply.value_len,);
        if reply.value_len == 0 {
            // This indicates that all the data has been sent.
            return Ok(true);
        }
        incr_data.extend(reply.value);

        // Let's reset our timeout, since we received a valid chunk.
        *timeout_end = Instant::now() + SHORT_TIMEOUT_DUR;

        // Not yet complete
        Ok(false)
    }

    fn handle_selection_request(&self, event: SelectionRequestEvent) -> Result<()> {
        let selection = match self.kind_of(event.selection) {
            Some(kind) => kind,
            None => {
                log::warn!(
                    "Received a selection request to a selection other than the CLIPBOARD, PRIMARY or SECONDARY. This is unexpected."
                );
                return Ok(());
            }
        };

        let success = if event.target == self.atoms.MULTIPLE {
            self.answer_multiple(&event, selection)?
        } else {
            self.answer(event.requestor, selection, event.target, event.property)?
        };
        self.notify_selection(event, success)
    }

    /// Puts what `target` gives on `property` of `requestor`; `false` if `selection` does not offer it.
    fn answer(&self, requestor: u32, selection: ClipboardKind, target: Atom, property: Atom) -> Result<bool> {
        let data = self.selection_of(selection).data.read();
        // without data, we lost the ownership after the other side requested the selection
        let offers = self.offers(data.as_deref().unwrap_or_default());
        let conn = &self.server.conn;
        if target == self.atoms.TARGETS {
            log::trace!("Handling TARGETS, dst property is {}", self.atom_name(property));
            let targets: Vec<Atom> = [self.atoms.TARGETS, self.atoms.SAVE_TARGETS, self.atoms.MULTIPLE]
                .into_iter()
                .chain(offers.iter().map(|offer| offer.target))
                .collect();
            conn.change_property32(PropMode::REPLACE, requestor, property, self.atoms.ATOM, &targets)
                .map_err(into_unknown)?;
        } else {
            log::trace!("Handling request for (probably) the clipboard contents.");
            let Some(offer) = offers.iter().find(|offer| offer.target == target) else {
                return Ok(false);
            };
            let (format, bytes) = self.converted(offer);
            conn.change_property8(PropMode::REPLACE, requestor, property, format, &bytes)
                .map_err(into_unknown)?;
        }
        conn.flush().map_err(into_unknown)?;
        Ok(true)
    }

    /// Answers each pair of a target and a property that the requestor lists (ngterm). The clipboard managers of MATE and
    /// Cinnamon save a copy only this way. A refused pair gets the property none, as in Qt and GTK: ICCCM 2.6.2 puts none
    /// in the place of the target.
    fn answer_multiple(&self, event: &SelectionRequestEvent, selection: ClipboardKind) -> Result<bool> {
        let conn = &self.server.conn;
        let list = conn
            .get_property(
                false,
                event.requestor,
                event.property,
                self.atoms.ATOM_PAIR,
                0,
                2 * MAX_MULTIPLE_PAIRS,
            )
            .map_err(into_unknown)?
            .reply()
            .map_err(into_unknown)?;
        let mut pairs: Vec<Atom> = list.value32().map(Iterator::collect).unwrap_or_default();
        if pairs.len() < 2 || list.bytes_after > 0 {
            return Ok(false);
        }
        for [target, property] in pairs.as_chunks_mut::<2>().0 {
            let given = *property != NONE
                && *target != self.atoms.MULTIPLE
                && self
                    .answer(event.requestor, selection, *target, *property)
                    .unwrap_or_else(|error| {
                        log::warn!("Failed to serve one target of a clipboard request: {error}");
                        false
                    });
            if !given {
                *property = NONE;
            }
        }
        conn.change_property32(
            PropMode::REPLACE,
            event.requestor,
            event.property,
            self.atoms.ATOM_PAIR,
            &pairs,
        )
        .map_err(into_unknown)?;
        Ok(true)
    }

    fn notify_selection(&self, event: SelectionRequestEvent, success: bool) -> Result<()> {
        // on failure we notify the requester of it
        let property = if success {
            event.property
        } else {
            AtomEnum::NONE.into()
        };
        // tell the requestor that we finished sending data
        self.server
            .conn
            .send_event(
                false,
                event.requestor,
                EventMask::NO_EVENT,
                SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: event.sequence,
                    time: event.time,
                    requestor: event.requestor,
                    selection: event.selection,
                    target: event.target,
                    property,
                },
            )
            .map_err(into_unknown)?;

        self.server.conn.flush().map_err(into_unknown)
    }

    fn ask_clipboard_manager_to_request_our_data(&self) -> Result<()> {
        if self.server.win_id == 0 {
            // This shouldn't really ever happen but let's just check.
            log::error!("The server's window id was 0. This is unexpected");
            return Ok(());
        }

        if !self.is_owner(ClipboardKind::Clipboard)? {
            // We are not owning the clipboard, nothing to do.
            return Ok(());
        }
        if self
            .selection_of(ClipboardKind::Clipboard)
            .data
            .read()
            .is_none()
        {
            // If we don't have any data, there's nothing to do.
            return Ok(());
        }

        // It's important that we lock the state before sending the request
        // because we don't want the request server thread to lock the state
        // after the request but before we can lock it here.
        let mut handover_state = self.handover_state.lock();

        log::trace!("Sending the data to the clipboard manager");
        self.server
            .conn
            .convert_selection(
                self.server.win_id,
                self.atoms.CLIPBOARD_MANAGER,
                self.atoms.SAVE_TARGETS,
                self.atoms.ARBOARD_CLIPBOARD,
                Time::CURRENT_TIME,
            )
            .map_err(into_unknown)?;
        self.server.conn.flush().map_err(into_unknown)?;

        *handover_state = ManagerHandoverState::InProgress;
        let max_handover_duration = Duration::from_millis(100);

        // Note that we are using a parking_lot condvar here, which doesn't wake up
        // spuriously
        let result = self
            .handover_cv
            .wait_for(&mut handover_state, max_handover_duration);

        if *handover_state == ManagerHandoverState::Finished {
            return Ok(());
        }
        if result.timed_out() {
            log::warn!(
                "Could not hand the clipboard contents over to the clipboard manager. The request timed out."
            );
            return Ok(());
        }

        Err(Error::unknown(
            "The handover was not finished and the condvar didn't time out, yet the condvar wait ended. This should be unreachable.",
        ))
    }
}

fn serve_requests(context: Arc<Inner>) -> Result<(), Box<dyn std::error::Error>> {
    fn handover_finished(clip: &Arc<Inner>, mut handover_state: MutexGuard<ManagerHandoverState>) {
        log::trace!("Finishing clipboard manager handover.");
        *handover_state = ManagerHandoverState::Finished;

        // Not sure if unlocking the mutex is necessary here but better safe than sorry.
        drop(handover_state);

        clip.handover_cv.notify_all();
    }

    log::trace!("Started serve requests thread.");

    let _guard = gpui_util::defer(|| {
        context.serve_stopped.store(true, Ordering::Relaxed);
    });

    let mut written = false;
    let mut notified = false;

    loop {
        match context.server.conn.wait_for_event().map_err(into_unknown)? {
            Event::DestroyNotify(_) => {
                // This window is being destroyed.
                log::trace!("Clipboard server window is being destroyed x_x");
                return Ok(());
            }
            Event::SelectionClear(event) => {
                // TODO: check if this works
                // Someone else has new content in the clipboard, so it is
                // notifying us that we should delete our data now.
                log::trace!("Somebody else owns the clipboard now");

                if let Some(selection) = context.kind_of(event.selection) {
                    let selection = context.selection_of(selection);
                    let mut data_guard = selection.data.write();
                    *data_guard = None;

                    // It is important that this mutex is locked at the time of calling
                    // `notify_all` to prevent notifications getting lost in case the sleeping
                    // thread has unlocked its `data_guard` and is just about to sleep.
                    // It is also important that the RwLock is kept write-locked for the same
                    // reason.
                    let _guard = selection.mutex.lock();
                    selection.data_changed.notify_all();
                }
            }
            Event::SelectionRequest(event) => {
                log::trace!(
                    "SelectionRequest - selection is: {}, target is {}",
                    context.atom_name(event.selection),
                    context.atom_name(event.target),
                );
                // Someone is requesting the clipboard content from us.
                if let Err(error) = context.handle_selection_request(event) {
                    log::warn!("Failed to serve a clipboard request: {error}");
                    // A bad requestor or one failed transfer must not stop every later clipboard operation.
                    if let Err(error) = context.notify_selection(event, false) {
                        log::warn!("Failed to refuse a clipboard request: {error}");
                    }
                    continue;
                }

                // if we are in the progress of saving to the clipboard manager
                // make sure we save that we have finished writing
                let handover_state = context.handover_state.lock();
                if *handover_state == ManagerHandoverState::InProgress {
                    // Only set written, when the actual contents were written,
                    // not just a response to what TARGETS we have.
                    if event.target != context.atoms.TARGETS {
                        log::trace!("The contents were written to the clipboard manager.");
                        written = true;
                        // if we have written and notified, make sure to notify that we are done
                        if notified {
                            handover_finished(&context, handover_state);
                        }
                    }
                }
            }
            Event::SelectionNotify(event) => {
                // We've requested the clipboard content and this is the answer.
                // Considering that this thread is not responsible for reading
                // clipboard contents, this must come from the clipboard manager
                // signaling that the data was handed over successfully.
                if event.selection != context.atoms.CLIPBOARD_MANAGER {
                    log::error!(
                        "Received a `SelectionNotify` from a selection other than the CLIPBOARD_MANAGER. This is unexpected in this thread."
                    );
                    continue;
                }
                let handover_state = context.handover_state.lock();
                if *handover_state == ManagerHandoverState::InProgress {
                    // Note that some clipboard managers send a selection notify
                    // before even sending a request for the actual contents.
                    // (That's why we use the "notified" & "written" flags)
                    log::trace!(
                        "The clipboard manager indicated that it's done requesting the contents from us."
                    );
                    notified = true;

                    // One would think that we could also finish if the property
                    // here is set 0, because that indicates failure. However
                    // this is not the case; for example on KDE plasma 5.18, we
                    // immediately get a SelectionNotify with property set to 0,
                    // but following that, we also get a valid SelectionRequest
                    // from the clipboard manager.
                    if written {
                        handover_finished(&context, handover_state);
                    }
                }
            }
            _event => {
                // May be useful for debugging but nothing else really.
                //log::trace!("Received unwanted event: {:?}", event);
            }
        }
    }
}

pub(crate) struct Clipboard {
    inner: Arc<Inner>,
}

impl Clipboard {
    /// Returns the process's clipboard, connecting it to `display` if it doesn't exist yet.
    pub(crate) fn new(display: &str) -> Result<Self> {
        let mut global_cb = CLIPBOARD.lock();
        if let Some(global_cb) = &*global_cb {
            return Ok(Self {
                inner: Arc::clone(&global_cb.inner),
            });
        }
        // At this point we know that the clipboard does not exist.
        let ctx = Arc::new(Inner::new(display)?);
        let join_handle = std::thread::Builder::new()
            .name("Clipboard".to_owned())
            .spawn({
                let ctx = Arc::clone(&ctx);
                move || {
                    if let Err(error) = serve_requests(ctx) {
                        log::error!("Worker thread errored with: {}", error);
                    }
                }
            })
            .unwrap();
        *global_cb = Some(GlobalClipboard {
            inner: Arc::clone(&ctx),
            server_handle: join_handle,
        });
        Ok(Self { inner: ctx })
    }

    pub(crate) fn set_text(
        &self,
        message: Cow<'_, str>,
        selection: ClipboardKind,
        wait: WaitConfig,
    ) -> Result<()> {
        let data = vec![ClipboardData {
            bytes: message.into_owned().into_bytes(),
            format: self.inner.atoms.UTF8_STRING,
        }];
        self.inner.write(data, selection, wait)
    }

    fn image_format_atom(&self, format: ImageFormat) -> Atom {
        match format {
            ImageFormat::Png => self.inner.atoms.PNG__MIME,
            ImageFormat::Jpeg => self.inner.atoms.JPEG_MIME,
            ImageFormat::Webp => self.inner.atoms.WEBP_MIME,
            ImageFormat::Gif => self.inner.atoms.GIF__MIME,
            ImageFormat::Svg => self.inner.atoms.SVG__MIME,
            ImageFormat::Bmp => self.inner.atoms.BMP__MIME,
            ImageFormat::Tiff => self.inner.atoms.TIFF_MIME,
            ImageFormat::Ico => self.inner.atoms.ICO__MIME,
            ImageFormat::Pnm => self.inner.atoms.PNM__MIME,
        }
    }

    #[allow(unused)]
    pub(crate) fn set_image(
        &self,
        image: Image,
        selection: ClipboardKind,
        wait: WaitConfig,
    ) -> Result<()> {
        let format = self.image_format_atom(image.format);
        let data = vec![ClipboardData {
            bytes: image.bytes,
            format: self.inner.atoms.PNG__MIME,
        }];
        self.inner.write(data, selection, wait)
    }

    pub(crate) fn get_any(&self, selection: ClipboardKind) -> Result<ClipboardItem> {
        let image_entries = ImageFormat::iter()
            .map(|format| (self.image_format_atom(format), format))
            .collect::<Vec<_>>();

        let text_format_atoms: &[Atom] = &[
            self.inner.atoms.UTF8_STRING,
            self.inner.atoms.UTF8_MIME_0,
            self.inner.atoms.UTF8_MIME_1,
            self.inner.atoms.STRING,
            self.inner.atoms.TEXT,
            self.inner.atoms.TEXT_MIME_UNKNOWN,
        ];

        // image formats first, as they are more specific, and read will return the first
        // format that the contents can be converted to
        let mut format_atoms = Vec::with_capacity(image_entries.len() + text_format_atoms.len());
        format_atoms.extend(image_entries.iter().map(|(atom, _)| *atom));
        format_atoms.extend_from_slice(text_format_atoms);

        let result = self.inner.read(&format_atoms, selection)?;

        log::trace!(
            "read clipboard as format {:?}",
            self.inner.atom_name(result.format)
        );

        for (format_atom, image_format) in image_entries {
            if result.format == format_atom {
                let bytes = result.bytes;
                let id = hash(&bytes);
                let image = Image {
                    id,
                    format: image_format,
                    bytes,
                };
                let mut item = match self.text_beside_image(text_format_atoms, selection) {
                    Some(text) => ClipboardItem::new_string(text),
                    None => return Ok(ClipboardItem::new_image(&image)),
                };
                item.entries.push(ClipboardEntry::Image(image));
                return Ok(item);
            }
        }

        Ok(ClipboardItem::new_string(self.decode_text(result)?))
    }

    /// The text that the owner of `selection` offers with an image (ngterm), as a spreadsheet does for its cells.
    fn text_beside_image(&self, text_formats: &[Atom], selection: ClipboardKind) -> Option<String> {
        let targets = self.inner.targets(selection).ok()?;
        // without this check, `read` asks an owner of only an image for each text format
        if !targets.iter().any(|(target, _)| text_formats.contains(target)) {
            return None;
        }
        let text = self.inner.read(text_formats, selection).ok()?;
        self.decode_text(text).ok().filter(|text| !text.is_empty())
    }

    fn decode_text(&self, data: ClipboardData) -> Result<String> {
        if data.format == self.inner.atoms.STRING {
            // ISO Latin-1
            // See: https://stackoverflow.com/questions/28169745/what-are-the-options-to-convert-iso-8859-1-latin-1-to-a-string-utf-8
            Ok(data.bytes.into_iter().map(|c| c as char).collect())
        } else {
            String::from_utf8(data.bytes).map_err(|_| Error::ConversionFailure)
        }
    }

    pub fn is_owner(&self, selection: ClipboardKind) -> bool {
        self.inner.is_owner(selection).unwrap_or(false)
    }

    /// Owns `selection` with exactly `representations` (ngterm: `write_clipboard_representations`): `text/plain` as
    /// `set_text` owns a text, any other type under its own atom; none leaves the selection empty.
    pub(crate) fn set_representations(
        &self,
        representations: Vec<crate::linux::ClipboardRepresentation>,
        selection: ClipboardKind,
        wait: WaitConfig,
    ) -> Result<()> {
        let mut data = Vec::with_capacity(representations.len());
        for representation in representations {
            self.inner.validate_size(representation.data.len())?;
            data.push(ClipboardData {
                format: if representation.mime == "text/plain" {
                    self.inner.atoms.UTF8_STRING
                } else {
                    self.inner.intern(&representation.mime)?
                },
                bytes: representation.data,
            });
        }
        self.inner.write(data, selection, wait)
    }

    /// The MIME types `selection` advertises (ngterm: `clipboard_mime_types`), without reading their data.
    pub(crate) fn mime_types(&self, selection: ClipboardKind) -> Result<Vec<String>> {
        let targets = self.inner.targets(selection)?;
        let names: Vec<String> = targets.into_iter().map(|(_, name)| name).collect();
        Ok(crate::linux::clipboard_mime::listed_mimes(&names, None))
    }

    /// Each of `mimes` `selection` offers, read in order (ngterm: `read_clipboard_mimes`); a text type reads the best
    /// text target offered.
    pub(crate) fn read_mimes(
        &self,
        selection: ClipboardKind,
        mimes: &[String],
    ) -> Result<Vec<crate::linux::ClipboardRepresentation>> {
        let targets = self.inner.targets(selection)?;
        let names: Vec<String> = targets.iter().map(|(_, name)| name.clone()).collect();
        let owner = self.inner.is_owner(selection)?;
        let reader = if owner {
            None
        } else {
            Some(XContext::new(&self.inner.display)?)
        };
        let mut read: Vec<crate::linux::ClipboardRepresentation> = Vec::new();
        for mime in mimes {
            if read.iter().any(|known| &known.mime == mime) {
                continue;
            }
            let Some(source) = crate::linux::clipboard_mime::source_type(&names, mime) else {
                continue;
            };
            let Some(&(atom, _)) = targets.iter().find(|(_, name)| name == source) else {
                continue;
            };
            let bytes = match &reader {
                None => {
                    let data = self.inner.selection_of(selection).data.read();
                    self.inner
                        .offers(data.as_deref().unwrap_or_default())
                        .iter()
                        .find(|offer| offer.target == atom)
                        .map(|offer| self.inner.converted(offer).1.into_owned())
                }
                Some(reader) => match self.inner.read_single(reader, selection, atom) {
                    Ok(data) => Some(data.bytes),
                    Err(Error::ContentNotAvailable) => None,
                    Err(err) => return Err(err),
                },
            };
            if let Some(data) = bytes {
                read.push(crate::linux::ClipboardRepresentation {
                    mime: mime.clone(),
                    data: crate::linux::clipboard_mime::source_data(source, data),
                });
            }
        }
        Ok(read)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // There are always at least 3 owners:
        // the global, the server thread, and one `Clipboard::inner`
        const MIN_OWNERS: usize = 3;

        // We start with locking the global guard to prevent race
        // conditions below.
        let mut global_cb = CLIPBOARD.lock();
        if Arc::strong_count(&self.inner) == MIN_OWNERS {
            // If the are the only owners of the clipboard are ourselves and
            // the global object, then we should destroy the global object,
            // and send the data to the clipboard manager.
            //
            // The handover waits for the clipboard manager, so it runs on its own thread rather
            // than blocking this one, which can be the UI thread switching display modes. A
            // clipboard created meanwhile is independent of this one.
            let Some(global_cb) = global_cb.take() else {
                return;
            };
            let inner = Arc::clone(&self.inner);
            match std::thread::Builder::new()
                .name("Clipboard handover".to_owned())
                .spawn(move || shut_down(inner, global_cb))
            {
                Ok(handover) => HANDOVERS.lock().push(handover),
                Err(error) => {
                    log::error!(
                        "Failed to hand the clipboard over to the clipboard manager: {error}"
                    )
                }
            }
        }
    }
}

/// Threads handing a dropped clipboard's data to the clipboard manager.
static HANDOVERS: Mutex<Vec<JoinHandle<()>>> = parking_lot::const_mutex(Vec::new());

/// Waits for dropped clipboards to finish handing their data to the clipboard manager.
///
/// Called before the process exits, which would otherwise lose data still being handed over.
pub(crate) fn wait_for_clipboard_handovers() {
    let handovers = std::mem::take(&mut *HANDOVERS.lock());
    for handover in handovers {
        if handover.join().is_err() {
            log::error!("The clipboard handover thread panicked.");
        }
    }
}

/// Hands the clipboard's data to the clipboard manager, then stops serving it.
fn shut_down(inner: Arc<Inner>, global_cb: GlobalClipboard) {
    if let Err(e) = inner.ask_clipboard_manager_to_request_our_data() {
        log::error!(
            "Could not hand the clipboard data over to the clipboard manager: {}",
            e
        );
    }
    if let Err(e) = inner.server.conn.destroy_window(inner.server.win_id) {
        log::error!("Failed to destroy the clipboard window. Error: {}", e);
        return;
    }
    if let Err(e) = inner.server.conn.flush() {
        log::error!("Failed to flush the clipboard window. Error: {}", e);
        return;
    }
    if let Err(e) = global_cb.server_handle.join() {
        // Let's try extracting the error message
        let message;
        if let Some(msg) = e.downcast_ref::<&'static str>() {
            message = Some((*msg).to_string());
        } else if let Some(msg) = e.downcast_ref::<String>() {
            message = Some(msg.clone());
        } else {
            message = None;
        }
        if let Some(message) = message {
            log::error!(
                "The clipboard server thread panicked. Panic message: '{}'",
                message,
            );
        } else {
            log::error!("The clipboard server thread panicked.");
        }
    }
}

fn into_unknown<E: std::fmt::Display>(error: E) -> Error {
    Error::Unknown {
        description: error.to_string(),
    }
}

/// Clipboard selection
///
/// Linux has a concept of clipboard "selections" which tend to be used in different contexts. This
/// enum provides a way to get/set to a specific clipboard
///
/// See <https://specifications.freedesktop.org/clipboards-spec/clipboards-0.1.txt> for a better
/// description of the different clipboards.
#[derive(Copy, Clone, Debug)]
pub enum ClipboardKind {
    /// Typically used selection for explicit cut/copy/paste actions (ie. windows/macos like
    /// clipboard behavior)
    Clipboard,

    /// Typically used for mouse selections and/or currently selected text. Accessible via middle
    /// mouse click.
    Primary,

    /// The secondary clipboard is rarely used but theoretically available on X11.
    Secondary,
}

/// Configuration on how long to wait for a new X11 copy event is emitted.
#[derive(Default)]
pub(crate) enum WaitConfig {
    /// Waits until the given [`Instant`] has reached.
    #[allow(
        unused,
        reason = "Right now we don't wait for clipboard contents to sync on app close, but we may in the future"
    )]
    Until(Instant),

    /// Waits forever until a new event is reached.
    #[allow(
        unused,
        reason = "Right now we don't wait for clipboard contents to sync on app close, but we may in the future"
    )]
    Forever,

    /// It shouldn't wait.
    #[default]
    None,
}

#[non_exhaustive]
pub enum Error {
    /// The clipboard contents were not available in the requested format.
    /// This could either be due to the clipboard being empty or the clipboard contents having
    /// an incompatible format to the requested one (eg when calling `get_image` on text)
    ContentNotAvailable,

    /// The native clipboard is not accessible due to being held by an other party.
    ///
    /// This "other party" could be a different process or it could be within
    /// the same program. So for example you may get this error when trying
    /// to interact with the clipboard from multiple threads at once.
    ///
    /// Note that it's OK to have multiple `Clipboard` instances. The underlying
    /// implementation will make sure that the native clipboard is only
    /// opened for transferring data and then closed as soon as possible.
    ClipboardOccupied,

    /// The image or the text that was about the be transferred to/from the clipboard could not be
    /// converted to the appropriate format.
    ConversionFailure,

    /// Any error that doesn't fit the other error types.
    ///
    /// The `description` field is only meant to help the developer and should not be relied on as a
    /// means to identify an error case during runtime.
    Unknown { description: String },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
			Error::ContentNotAvailable => f.write_str("The clipboard contents were not available in the requested format or the clipboard is empty."),
			Error::ClipboardOccupied => f.write_str("The native clipboard is not accessible due to being held by an other party."),
			Error::ConversionFailure => f.write_str("The image or the text that was about the be transferred to/from the clipboard could not be converted to the appropriate format."),
			Error::Unknown { description } => f.write_fmt(format_args!("Unknown error while interacting with the clipboard: {description}")),
		}
    }
}

impl std::error::Error for Error {}

impl std::fmt::Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use Error::*;
        macro_rules! kind_to_str {
			($( $e: pat ),*) => {
				match self {
					$(
						$e => stringify!($e),
					)*
				}
			}
		}
        let name = kind_to_str!(
            ContentNotAvailable,
            ClipboardOccupied,
            ConversionFailure,
            Unknown { .. }
        );
        f.write_fmt(format_args!("{name} - \"{self}\""))
    }
}

impl Error {
    pub(crate) fn unknown<M: Into<String>>(message: M) -> Self {
        Error::Unknown {
            description: message.into(),
        }
    }
}

/// Held by each test that owns a selection: the tests share one X server (ngterm).
#[cfg(test)]
pub(super) static SELECTIONS: Mutex<()> = parking_lot::const_mutex(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::ClipboardRepresentation;
    use x11rb::protocol::xproto::GetPropertyReply;

    fn rep(mime: &str, data: &[u8]) -> ClipboardRepresentation {
        ClipboardRepresentation {
            mime: mime.to_owned(),
            data: data.to_vec(),
        }
    }

    /// A target and its answer: the type and the bytes.
    type Answer<'a> = (&'a str, &'a str, &'a [u8]);

    /// "é" is in Latin-1, and "€" is not.
    const TEXT: &str = "h\u{e9}llo \u{20ac}";
    const TEXT_ANSWERS: [Answer<'static>; 6] = [
        ("UTF8_STRING", "UTF8_STRING", TEXT.as_bytes()),
        ("text/plain;charset=utf-8", "text/plain;charset=utf-8", TEXT.as_bytes()),
        ("text/plain;charset=UTF-8", "text/plain;charset=UTF-8", TEXT.as_bytes()),
        ("text/plain", "text/plain", TEXT.as_bytes()),
        ("STRING", "STRING", b"h\xe9llo ?"),
        ("TEXT", "STRING", b"h\xe9llo ?"),
    ];

    /// Another X11 client, which owns no selection.
    fn client(display: &str) -> Clipboard {
        Clipboard {
            inner: Arc::new(Inner::new(display).expect("an X connection")),
        }
    }

    /// Asks the owner of `selection` for `target` as another program does: the name of the answer's type and the bytes.
    fn ask(reader: &Clipboard, selection: ClipboardKind, target: &str) -> Option<(String, Vec<u8>)> {
        let inner = &reader.inner;
        let requestor = XContext::new(&inner.display).unwrap();
        match inner.read_single(&requestor, selection, inner.intern(target).unwrap()) {
            Ok(data) => Some((inner.query_atom_name(data.format).unwrap(), data.bytes)),
            Err(Error::ContentNotAvailable) => None,
            Err(error) => panic!("{target}: {error}"),
        }
    }

    /// The names in `TARGETS`, without the three that name no data.
    fn listed(reader: &Clipboard, selection: ClipboardKind) -> Vec<String> {
        let (_, bytes) = ask(reader, selection, "TARGETS").expect("TARGETS");
        Inner::parse_formats(&bytes)
            .into_iter()
            .map(|atom| reader.inner.query_atom_name(atom).unwrap())
            .filter(|name| !["TARGETS", "SAVE_TARGETS", "MULTIPLE"].contains(&name.as_str()))
            .collect()
    }

    #[test]
    #[ignore = "needs an X server: run under xvfb-run"]
    fn each_listed_target_gives_its_data_and_no_other_name_gives_any() {
        let _alone = SELECTIONS.lock();
        let display = std::env::var("DISPLAY").expect("an X display");
        let (owner, reader) = (foreign_owner(&display), client(&display));
        let others: [Answer; 2] = [
            ("text/html", "text/html", b"<b>"),
            ("application/x-own", "application/x-own", &[0, 255]),
        ];
        for selection in [ClipboardKind::Clipboard, ClipboardKind::Primary] {
            for with_others in [false, true] {
                let mut expected = TEXT_ANSWERS.to_vec();
                if with_others {
                    let mut parts = vec![rep("text/plain", TEXT.as_bytes())];
                    parts.extend(others.iter().map(|(mime, _, data)| rep(mime, data)));
                    owner.set_representations(parts, selection, WaitConfig::None).unwrap();
                    expected.extend(others);
                } else {
                    owner.set_text(Cow::Borrowed(TEXT), selection, WaitConfig::None).unwrap();
                }
                let names: Vec<_> = expected.iter().map(|(name, ..)| *name).collect();
                assert_eq!(listed(&reader, selection), names, "{selection:?}");
                for (name, kind, data) in expected {
                    assert_eq!(
                        ask(&reader, selection, name),
                        Some((kind.to_owned(), data.to_vec())),
                        "{selection:?} {name}"
                    );
                }
                assert_eq!(ask(&reader, selection, "COMPOUND_TEXT"), None);
                assert_eq!(ask(&reader, selection, "image/png"), None);
            }
            owner
                .set_representations(vec![rep("text/html", b"<b>")], selection, WaitConfig::None)
                .unwrap();
            assert_eq!(listed(&reader, selection), ["text/html"], "a copy without text offers none");
            assert_eq!(ask(&reader, selection, "UTF8_STRING"), None);
        }
    }

    #[test]
    #[ignore = "needs an X server: run under xvfb-run"]
    fn a_text_is_read_whole_and_listed_one_time_by_its_owner_and_by_others() {
        let _alone = SELECTIONS.lock();
        let display = std::env::var("DISPLAY").expect("an X display");
        let (owner, reader) = (foreign_owner(&display), client(&display));
        let selection = ClipboardKind::Primary;
        owner.set_text(Cow::Borrowed(TEXT), selection, WaitConfig::None).unwrap();
        for program in [&owner, &reader] {
            assert_eq!(program.get_any(selection).unwrap().text().as_deref(), Some(TEXT));
            assert_eq!(
                program.mime_types(selection).unwrap(),
                ["text/plain;charset=utf-8", "text/plain"]
            );
            for mime in ["text/plain", "STRING", "TEXT", "UTF8_STRING"] {
                assert_eq!(
                    program.read_mimes(selection, &[mime.to_owned()]).unwrap(),
                    [rep(mime, TEXT.as_bytes())]
                );
            }
        }
    }

    #[test]
    #[ignore = "needs an X server: run under xvfb-run"]
    fn a_clipboard_manager_saves_a_copy_with_one_request_for_all_its_targets() {
        let _alone = SELECTIONS.lock();
        let display = std::env::var("DISPLAY").expect("an X display");
        let (owner, reader) = (foreign_owner(&display), client(&display));
        owner
            .set_text(Cow::Borrowed(TEXT), ClipboardKind::Clipboard, WaitConfig::None)
            .unwrap();
        let (inner, manager) = (&reader.inner, XContext::new(&display).unwrap());
        let wanted: Vec<Atom> = ["UTF8_STRING", "image/png", "MULTIPLE", "STRING"]
            .map(|name| inner.intern(name).unwrap())
            .to_vec();
        // the manager receives each target on the property of the same name
        let pairs: Vec<Atom> = wanted.iter().flat_map(|&target| [target, target]).collect();
        assert_eq!(
            ask_for_all(inner, &manager, &pairs).unwrap(),
            [wanted[0], wanted[0], wanted[1], NONE, wanted[2], NONE, wanted[3], wanted[3]]
        );
        assert_eq!(property(&manager, wanted[0]).value, TEXT.as_bytes());
        assert_eq!(property(&manager, wanted[3]).value, b"h\xe9llo ?");
    }

    #[test]
    #[ignore = "needs an X server: run under xvfb-run"]
    fn a_list_of_targets_above_the_maximum_gets_a_refusal_and_no_data() {
        let _alone = SELECTIONS.lock();
        let display = std::env::var("DISPLAY").expect("an X display");
        let (owner, reader) = (foreign_owner(&display), client(&display));
        let selection = ClipboardKind::Clipboard;
        owner.set_text(Cow::Borrowed(TEXT), selection, WaitConfig::None).unwrap();
        let (inner, manager) = (&reader.inner, XContext::new(&display).unwrap());
        let target = inner.atoms.UTF8_STRING;
        let pairs = |count: u32| [target, target].repeat(count as usize);

        assert_eq!(ask_for_all(inner, &manager, &pairs(MAX_MULTIPLE_PAIRS + 1)), None);
        assert_eq!(property(&manager, target).type_, NONE, "an answer before the refusal");

        let longest = pairs(MAX_MULTIPLE_PAIRS);
        assert_eq!(ask_for_all(inner, &manager, &longest), Some(longest));
        assert_eq!(property(&manager, target).value, TEXT.as_bytes());
    }

    /// Asks the owner of CLIPBOARD for `pairs` with one MULTIPLE request: the list after the answer, or None for a refusal.
    fn ask_for_all(inner: &Inner, manager: &XContext, pairs: &[Atom]) -> Option<Vec<Atom>> {
        let conn = &manager.conn;
        let list = inner.intern("NGTERM_TEST_LIST").unwrap();
        conn.change_property32(PropMode::REPLACE, manager.win_id, list, inner.atoms.ATOM_PAIR, pairs)
            .unwrap();
        conn.convert_selection(
            manager.win_id,
            inner.atoms.CLIPBOARD,
            inner.atoms.MULTIPLE,
            list,
            Time::CURRENT_TIME,
        )
        .unwrap();
        conn.flush().unwrap();
        let deadline = Instant::now() + LONG_TIMEOUT_DUR;
        let notify = loop {
            match conn.poll_for_event().unwrap() {
                Some(Event::SelectionNotify(notify)) => break notify,
                _ => assert!(Instant::now() < deadline, "no answer"),
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        (notify.property == list).then(|| property(manager, list).value32().unwrap().collect())
    }

    fn property(client: &XContext, name: Atom) -> GetPropertyReply {
        client
            .conn
            .get_property(false, client.win_id, name, AtomEnum::ANY, 0, u32::MAX / 4)
            .unwrap()
            .reply()
            .unwrap()
    }

    /// Another X11 client owning the selection, served by its own thread.
    fn foreign_owner(display: &str) -> Clipboard {
        let inner = Arc::new(Inner::new(display).expect("an X connection"));
        let served = Arc::clone(&inner);
        std::thread::spawn(move || serve_requests(served).map_err(|err| err.to_string()));
        Clipboard { inner }
    }

    #[test]
    #[ignore = "needs an X server: run under xvfb-run"]
    fn oversized_writes_are_refused_and_a_failed_transfer_does_not_stop_x11() {
        let _alone = SELECTIONS.lock();
        let display = std::env::var("DISPLAY").expect("an X display");
        let owner = foreign_owner(&display);
        let reader = client(&display);
        let selection = ClipboardKind::Primary;
        let mime = "application/x-ngterm-large";
        let wanted = [mime.to_owned()];
        let old = rep(mime, b"preserved");
        owner
            .set_representations(vec![old.clone()], selection, WaitConfig::None)
            .unwrap();
        let limit = owner.inner.max_property_bytes();
        let too_large = vec![7; limit + 1];
        // A rejected write neither replaces this client's clipboard nor steals a foreign selection.
        for writer in [&owner, &reader] {
            let error = writer
                .set_representations(vec![rep(mime, &too_large)], selection, WaitConfig::None)
                .unwrap_err();
            assert!(error.to_string().contains("single-transfer limit"), "{error}");
            assert_eq!(reader.read_mimes(selection, &wanted).unwrap(), [old.clone()]);
        }
        assert!(reader
            .set_text(Cow::Owned("x".repeat(limit + 1)), selection, WaitConfig::None)
            .is_err());
        assert_eq!(reader.read_mimes(selection, &wanted).unwrap(), [old]);

        // The advertised boundary is transferable, including X11's request header and alignment.
        let boundary = rep(mime, &vec![0xA5; limit]);
        owner
            .set_representations(vec![boundary.clone()], selection, WaitConfig::None)
            .unwrap();
        assert_eq!(reader.read_mimes(selection, &wanted).unwrap(), [boundary]);

        // Simulate old/unvalidated state to force the actual ChangeProperty request to fail. The request is
        // refused, and the same worker must serve a later write/read successfully.
        *owner.inner.selection_of(selection).data.write() = Some(vec![ClipboardData {
            format: owner.inner.intern(mime).unwrap(),
            bytes: vec![7; owner.inner.server.conn.maximum_request_bytes() + 1],
        }]);
        assert!(reader.read_mimes(selection, &wanted).unwrap().is_empty());
        assert!(!owner.inner.serve_stopped.load(Ordering::Relaxed));
        let next = rep(mime, b"still running");
        owner
            .set_representations(vec![next.clone()], selection, WaitConfig::None)
            .unwrap();
        assert_eq!(reader.read_mimes(selection, &wanted).unwrap(), [next]);
    }

    #[test]
    #[ignore = "needs an X server: run under xvfb-run"]
    fn an_image_is_read_with_the_text_beside_it() {
        let _alone = SELECTIONS.lock();
        let display = std::env::var("DISPLAY").expect("an X display");
        let owner = foreign_owner(&display);
        let reader = client(&display);
        let selection = ClipboardKind::Secondary;
        let picture = |item: &ClipboardItem| match item.entries().last() {
            Some(ClipboardEntry::Image(image)) => Some((image.format, image.bytes.clone())),
            _ => None,
        };
        let png = Some((ImageFormat::Png, b"png".to_vec()));
        let mut offers = vec![rep("text/plain", b"cells"), rep("image/png", b"png")];
        for _ in 0..2 {
            owner
                .set_representations(offers.clone(), selection, WaitConfig::None)
                .unwrap();
            for program in [&owner, &reader] {
                let item = program.get_any(selection).unwrap();
                assert_eq!((item.text().as_deref(), picture(&item)), (Some("cells"), png.clone()));
            }
            offers.reverse();
        }
        owner
            .set_representations(vec![rep("image/png", b"png")], selection, WaitConfig::None)
            .unwrap();
        let item = reader.get_any(selection).unwrap();
        assert_eq!((item.text(), picture(&item), item.entries().len()), (None, png, 1));
        owner
            .set_representations(vec![rep("text/plain", b"cells")], selection, WaitConfig::None)
            .unwrap();
        let item = reader.get_any(selection).unwrap();
        assert_eq!((item.text().as_deref(), item.entries().len()), (Some("cells"), 1));
    }

    #[test]
    #[ignore = "needs an X server: run under xvfb-run"]
    fn representations_round_trip_between_x11_clients() {
        let _alone = SELECTIONS.lock();
        let display = std::env::var("DISPLAY").expect("an X display");
        let owner = foreign_owner(&display);
        let reader = client(&display);
        let binary: Vec<u8> = (0..2048u32).map(|i| (i * 7 % 256) as u8).collect();
        let parts = vec![
            rep("text/plain", "héllo".as_bytes()),
            rep("text/html", b"<b>hi</b>"),
            rep("application/x-ngterm-test", &binary),
            rep("text/x-empty", b""),
        ];
        owner
            .set_representations(parts, ClipboardKind::Clipboard, WaitConfig::None)
            .unwrap();
        assert_eq!(
            reader.mime_types(ClipboardKind::Clipboard).unwrap(),
            [
                "text/plain;charset=utf-8",
                "text/plain",
                "text/html",
                "application/x-ngterm-test",
                "text/x-empty"
            ]
        );
        let wanted: Vec<String> = ["application/x-ngterm-test", "image/png", "text/plain", "text/x-empty"]
            .map(String::from)
            .to_vec();
        let read = reader.read_mimes(ClipboardKind::Clipboard, &wanted).unwrap();
        assert_eq!(
            read,
            [
                rep("application/x-ngterm-test", &binary),
                rep("text/plain", "héllo".as_bytes()),
                rep("text/x-empty", b""),
            ]
        );
        // the owner reads its own selection without a round trip, alike
        assert_eq!(owner.read_mimes(ClipboardKind::Clipboard, &wanted).unwrap(), read);
        owner
            .set_representations(Vec::new(), ClipboardKind::Clipboard, WaitConfig::None)
            .unwrap();
        assert!(reader.mime_types(ClipboardKind::Clipboard).unwrap().is_empty());
        assert!(reader.read_mimes(ClipboardKind::Clipboard, &wanted).unwrap().is_empty());
        // a legacy owner offering only Latin-1 `STRING` is read as UTF-8 text
        owner
            .inner
            .write(
                vec![ClipboardData {
                    bytes: vec![b'c', b'a', b'f', 0xE9],
                    format: owner.inner.atoms.STRING,
                }],
                ClipboardKind::Clipboard,
                WaitConfig::None,
            )
            .unwrap();
        assert_eq!(
            reader
                .read_mimes(ClipboardKind::Clipboard, &["text/plain".to_owned()])
                .unwrap(),
            [rep("text/plain", "café".as_bytes())]
        );
    }
}
