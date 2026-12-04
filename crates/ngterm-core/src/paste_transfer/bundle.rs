//! The wire form of pasted files, folders and a clipboard image (upstream's `PasteBundle.swift`): a version line, then
//! per entry one JSON header line, followed by `size` raw bytes for a file. [`Reader`] checks each header before it
//! reads the entry's bytes.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Seek as _, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::PasteError;

/// The version line of this build's bundles.
pub const VERSION_LINE: &str = "ngterm-paste 1";
/// The version line an agterm origin's `paste receive` reads (the agterm peer's wire constant).
pub const AGTERM_VERSION_LINE: &str = "agterm-paste 1";
/// The longest header line, so a stream with no newline is refused before it is buffered whole.
pub const MAX_HEADER_BYTES: usize = 64 * 1024;
const CHUNK_BYTES: usize = 1 << 20;

/// How much one paste may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub total_bytes: u64,
    pub entries: usize,
}

impl Limits {
    /// 100 MiB in at most 10 000 entries.
    pub const STANDARD: Self = Self {
        total_bytes: 100 * 1024 * 1024,
        entries: 10_000,
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::STANDARD
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Dir,
}

/// One entry: `root` is the offered item's index, `path` its relative path, whose first component is that item's own
/// name. The fields are in key order, so the JSON is upstream's sorted form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub kind: Kind,
    pub path: String,
    pub root: usize,
    #[serde(default)]
    pub size: u64,
}

impl Header {
    #[must_use]
    pub fn new(root: usize, path: impl Into<String>, kind: Kind, size: u64) -> Self {
        Self {
            kind,
            path: path.into(),
            root,
            size,
        }
    }
}

/// Where a sender reads an entry's bytes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    File(std::path::PathBuf),
    Data(Vec<u8>),
    None,
}

/// One header plus its bytes' source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub header: Header,
    pub source: Source,
}

/// The offered `files` in order as bundle entries, one root each. A folder's symlinks and special files are skipped,
/// never followed; an offered item that is neither a regular file nor a folder is refused. The walk stops at the first
/// exceeded limit, before it reads the rest of a large folder.
///
/// # Errors
///
/// An unsafe or unsupported item, an unreadable folder, a limit, or nothing to paste.
pub fn file_entries(files: &[&Path], limits: Limits) -> Result<Vec<Entry>, PasteError> {
    let mut counter = LimitCounter::new(limits);
    let mut entries = Vec::new();
    for (root, path) in files.iter().enumerate() {
        let name = file_name(path);
        if !is_safe_component(&name) {
            return Err(PasteError::BadPath(name));
        }
        let metadata = std::fs::symlink_metadata(path).map_err(|_| PasteError::Unsupported(name.clone()))?;
        if metadata.is_file() {
            counter.add(metadata.len())?;
            entries.push(Entry {
                header: Header::new(root, name, Kind::File, metadata.len()),
                source: Source::File(path.to_path_buf()),
            });
            continue;
        }
        if !metadata.is_dir() {
            return Err(PasteError::Unsupported(name));
        }
        counter.add(0)?;
        entries.push(Entry {
            header: Header::new(root, name.clone(), Kind::Dir, 0),
            source: Source::None,
        });
        folder_entries(path, root, &name, &mut counter, &mut entries)?;
    }
    if entries.is_empty() {
        return Err(PasteError::Empty);
    }
    Ok(entries)
}

/// One image as a single-file bundle named `name`.
///
/// # Errors
///
/// An unsafe name, or an image over the limit.
pub fn image_entries(image: &[u8], name: &str, limits: Limits) -> Result<Vec<Entry>, PasteError> {
    if !is_safe_component(name) {
        return Err(PasteError::BadPath(name.to_owned()));
    }
    let size = image.len() as u64;
    LimitCounter::new(limits).add(size)?;
    Ok(vec![Entry {
        header: Header::new(0, name, Kind::File, size),
        source: Source::Data(image.to_vec()),
    }])
}

/// Streams `entries` to `out` under `version_line`; a file that shrank since the walk is refused.
///
/// # Errors
///
/// A file that cannot be read in full, or a write that fails.
pub fn write(entries: &[Entry], out: &mut impl Write, version_line: &str) -> Result<(), PasteError> {
    out.write_all(format!("{version_line}\n").as_bytes())?;
    for entry in entries {
        let mut line = serde_json::to_vec(&entry.header).map_err(|error| PasteError::System(error.to_string()))?;
        line.push(b'\n');
        out.write_all(&line)?;
        match &entry.source {
            Source::None => {}
            Source::Data(data) => out.write_all(data)?,
            Source::File(path) => copy_file(path, entry.header.size, out)?,
        }
    }
    out.flush()?;
    Ok(())
}

/// `entries` written to a private, unlinked temporary file, rewound, to be sent as ssh's standard input.
///
/// # Errors
///
/// As [`write`], or no temporary file.
pub fn temporary_file(entries: &[Entry], version_line: &str) -> Result<File, PasteError> {
    let mut file = tempfile::tempfile()?;
    let mut out = io::BufWriter::new(&mut file);
    write(entries, &mut out, version_line)?;
    drop(out);
    file.rewind()?;
    Ok(file)
}

/// Whether `name` is one path component a receiver may create: not empty, not `.` or `..`, no `/` or NUL; on Windows
/// also a name Windows keeps as given (no `\`, reserved character, trailing dot or device name).
#[must_use]
pub fn is_safe_component(name: &str) -> bool {
    let plain = !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0']);
    plain && (!cfg!(windows) || (!name.contains('\\') && crate::agent_chat::upload::safe_name(name) == name))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn folder_entries(
    folder: &Path,
    root: usize,
    prefix: &str,
    counter: &mut LimitCounter,
    entries: &mut Vec<Entry>,
) -> Result<(), PasteError> {
    // an unreadable subfolder fails the paste, never arrives as a copy with that part missing
    let unreadable = || PasteError::Unreadable(file_name(folder));
    let mut children: Vec<_> = std::fs::read_dir(folder)
        .map_err(|_| unreadable())?
        .map(|child| child.map_err(|_| unreadable()))
        .collect::<Result<_, _>>()?;
    children.sort_by_key(std::fs::DirEntry::file_name);
    for child in children {
        let name = child.file_name().to_string_lossy().into_owned();
        let kind = child.file_type().map_err(|_| PasteError::Unreadable(name.clone()))?;
        let path = format!("{prefix}/{name}");
        if kind.is_dir() {
            counter.add(0)?;
            entries.push(Entry {
                header: Header::new(root, path.clone(), Kind::Dir, 0),
                source: Source::None,
            });
            folder_entries(&child.path(), root, &path, counter, entries)?;
        } else if kind.is_file() {
            let size = child.metadata().map_err(|_| PasteError::Unreadable(name))?.len();
            counter.add(size)?;
            entries.push(Entry {
                header: Header::new(root, path, Kind::File, size),
                source: Source::File(child.path()),
            });
        }
    }
    Ok(())
}

fn copy_file(path: &Path, size: u64, out: &mut impl Write) -> Result<(), PasteError> {
    let unreadable = || PasteError::Unreadable(file_name(path));
    let file = File::open(path).map_err(|_| unreadable())?;
    let copied = io::copy(&mut file.take(size), out).map_err(|_| unreadable())?;
    if copied < size {
        return Err(unreadable());
    }
    Ok(())
}

struct LimitCounter {
    limits: Limits,
    bytes: u64,
    entries: usize,
}

impl LimitCounter {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            bytes: 0,
            entries: 0,
        }
    }

    fn add(&mut self, size: u64) -> Result<(), PasteError> {
        self.entries += 1;
        if self.entries > self.limits.entries {
            return Err(PasteError::TooManyEntries(self.limits.entries));
        }
        if size > self.limits.total_bytes - self.bytes {
            return Err(PasteError::TooLarge(self.limits.total_bytes));
        }
        self.bytes += size;
        Ok(())
    }
}

/// Decodes a bundle, checking each header before its bytes are read.
pub struct Reader<R> {
    input: R,
    buffer: Vec<u8>,
    counter: LimitCounter,
    started: bool,
    seen: HashSet<(usize, String)>,
    root_names: Vec<String>,
    root_is_folder: bool,
    pending: u64,
}

impl<R: Read> Reader<R> {
    pub fn new(input: R, limits: Limits) -> Self {
        Self {
            input,
            buffer: Vec::new(),
            counter: LimitCounter::new(limits),
            started: false,
            seen: HashSet::new(),
            root_names: Vec::new(),
            root_is_folder: false,
            pending: 0,
        }
    }

    /// The next checked header, `None` at the bundle's clean end. The previous file entry's bytes must have been
    /// taken with [`Self::copy_body`] first.
    ///
    /// # Errors
    ///
    /// A bundle that is not this build's, a header that is malformed, unsafe, a duplicate or over a limit, or data
    /// that ends early.
    pub fn next_header(&mut self) -> Result<Option<Header>, PasteError> {
        if !self.started {
            if self.read_line()?.as_deref() != Some(VERSION_LINE.as_bytes()) {
                return Err(PasteError::UnsupportedVersion);
            }
            self.started = true;
        }
        if self.pending != 0 {
            return Err(PasteError::Truncated);
        }
        let Some(line) = self.read_line()? else {
            return if self.root_names.is_empty() {
                Err(PasteError::Empty)
            } else {
                Ok(None)
            };
        };
        let header: Header = serde_json::from_slice(&line).map_err(|_| PasteError::MalformedHeader)?;
        self.validate(&header)?;
        self.pending = if header.kind == Kind::File { header.size } else { 0 };
        Ok(Some(header))
    }

    /// Writes the current file entry's bytes to `out`.
    ///
    /// # Errors
    ///
    /// Data that ends early, or a write that fails.
    pub fn copy_body(&mut self, out: &mut impl Write) -> Result<(), PasteError> {
        while self.pending > 0 {
            let chunk = self.read_chunk(usize::try_from(self.pending).unwrap_or(CHUNK_BYTES).min(CHUNK_BYTES))?;
            if chunk.is_empty() {
                return Err(PasteError::Truncated);
            }
            out.write_all(&chunk)?;
            self.pending -= chunk.len() as u64;
        }
        Ok(())
    }

    fn validate(&mut self, header: &Header) -> Result<(), PasteError> {
        let parts: Vec<&str> = header.path.split('/').collect();
        let bad_path = || PasteError::BadPath(header.path.clone());
        if !parts.iter().all(|part| is_safe_component(part)) {
            return Err(bad_path());
        }
        if header.root == self.root_names.len() {
            if parts.len() != 1 {
                return Err(bad_path());
            }
            self.root_names.push(parts[0].to_owned());
            self.root_is_folder = header.kind == Kind::Dir;
        } else if header.root + 1 == self.root_names.len() {
            if !self.root_is_folder || parts.len() < 2 || parts[0] != self.root_names[header.root] {
                return Err(bad_path());
            }
        } else {
            return Err(PasteError::MalformedHeader);
        }
        if !self.seen.insert((header.root, header.path.clone())) {
            return Err(PasteError::Duplicate(header.path.clone()));
        }
        if header.kind == Kind::Dir && header.size != 0 {
            return Err(PasteError::MalformedHeader);
        }
        self.counter.add(header.size)
    }

    fn fill(&mut self) -> Result<bool, PasteError> {
        let mut chunk = vec![0; CHUNK_BYTES];
        let read = loop {
            match self.input.read(&mut chunk) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                other => break other?,
            }
        };
        self.buffer.extend_from_slice(&chunk[..read]);
        Ok(read > 0)
    }

    fn read_line(&mut self) -> Result<Option<Vec<u8>>, PasteError> {
        loop {
            if let Some(newline) = self.buffer.iter().position(|&byte| byte == b'\n') {
                if newline > MAX_HEADER_BYTES {
                    return Err(PasteError::HeaderTooLong);
                }
                let mut line: Vec<u8> = self.buffer.drain(..=newline).collect();
                line.pop();
                return Ok(Some(line));
            }
            if self.buffer.len() > MAX_HEADER_BYTES {
                return Err(PasteError::HeaderTooLong);
            }
            if !self.fill()? {
                return if self.buffer.is_empty() {
                    Ok(None)
                } else {
                    Err(PasteError::Truncated)
                };
            }
        }
    }

    fn read_chunk(&mut self, max: usize) -> Result<Vec<u8>, PasteError> {
        if self.buffer.is_empty() {
            self.fill()?;
        }
        let take = max.min(self.buffer.len());
        Ok(self.buffer.drain(..take).collect())
    }
}

#[cfg(test)]
#[path = "bundle_tests.rs"]
pub(super) mod tests;
