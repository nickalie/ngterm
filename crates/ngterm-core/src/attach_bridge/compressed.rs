//! An envelope with the clipboard's data beside its JSON, in one zlib stream.
//!
//! JSON takes binary data only as base64, which is a third longer and hides the repeats of a text from the compressor.
//! The JSON is one line, and the data of each representation follows it. The checksum of zlib finds a damaged stream.
use super::text::body::LIMIT;
use super::{Envelope, Message};
use crate::clipboard_wire::{ClipboardRepresentation, DelegatedReply, DelegatedRequest};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use serde::{Deserialize, Serialize};
use std::io::{Read as _, Write as _};

#[derive(Serialize, Deserialize)]
struct Head {
    envelope: Envelope,
    /// The length of the data of each representation.
    sizes: Vec<usize>,
}

fn contents(message: &mut Message) -> &mut [ClipboardRepresentation] {
    match message {
        Message::Paste(paste) => &mut paste.contents,
        Message::Reply {
            reply: DelegatedReply::ClipboardMime { contents, .. },
            ..
        }
        | Message::Request {
            request: DelegatedRequest::ClipboardWrite { contents, .. },
            ..
        } => contents,
        _ => &mut [],
    }
}

/// `envelope` as a stream; `None` if it is longer than [`LIMIT`] before the compression, as no reader takes it.
pub(super) fn compress(envelope: &Envelope) -> Option<Vec<u8>> {
    let mut envelope = envelope.clone();
    let data: Vec<Vec<u8>> = contents(&mut envelope.message)
        .iter_mut()
        .map(|part| std::mem::take(&mut part.data))
        .collect();
    let sizes: Vec<usize> = data.iter().map(Vec::len).collect();
    let size: usize = sizes.iter().sum();
    let mut head = serde_json::to_vec(&Head { envelope, sizes }).ok()?;
    head.push(b'\n');
    if head.len() + size > LIMIT {
        return None;
    }
    // deflate stores a part that it cannot make smaller as it is
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    for part in std::iter::once(&head).chain(&data) {
        encoder.write_all(part).ok()?;
    }
    encoder.finish().ok()
}

/// The envelope of a stream, which the fill of the frame may follow; `None` for a damaged one, or one that is longer
/// than `limit` after the decompression.
pub(super) fn decompress(stream: &[u8], limit: usize) -> Option<Envelope> {
    let mut plain = Vec::new();
    let most = u64::try_from(limit).ok()?.saturating_add(1);
    ZlibDecoder::new(stream).take(most).read_to_end(&mut plain).ok()?;
    if plain.len() > limit {
        return None;
    }
    let line = plain.iter().position(|byte| *byte == b'\n')?;
    let Head { mut envelope, sizes } = serde_json::from_slice(&plain[..line]).ok()?;
    let mut rest = &plain[line + 1..];
    let contents = contents(&mut envelope.message);
    if contents.len() != sizes.len() {
        return None;
    }
    for (part, size) in contents.iter_mut().zip(sizes) {
        let (data, after) = rest.split_at_checked(size)?;
        part.data = data.to_vec();
        rest = after;
    }
    (rest.is_empty() && envelope.is_valid()).then_some(envelope)
}

#[cfg(test)]
#[path = "compressed_tests.rs"]
mod tests;
