//! Copies a paste to the host running a pane's program (upstream's `ControlServer+PasteTransfer.swift` `sendPaste`):
//! the bundle goes to a private temporary file, then as standard input to the origin's `paste receive` over plain
//! ssh, which answers with the staged paths. Blocks; the frontend runs it off the UI thread.

use std::fs::File;
use std::time::Duration;

use super::bundle::{self, AGTERM_VERSION_LINE, Limits, VERSION_LINE};
use super::{PasteAction, PasteOffer, PathDialect, Reply};
use crate::remote::origin::{self, OriginShell};
use crate::remote::peer::{self, RemotePeer};
use crate::remote::ssh::paste_receive_command;
use crate::remote::tree::{ProcessRemoteRunner, RemoteCommandResult};

/// The refusal of a reply whose paths do not fit the offer.
pub const MISMATCH: &str = "the origin answered for a different paste";
/// A reply with no reason of its own.
const NOT_COPIED: &str = "the paste could not be copied";
/// The far CLI's refusal before this build (`ngtermctl paste receive` in Task 1's form).
const NOT_SUPPORTED: &str = "paste receive is not supported by this build";
/// The far side's time for a transfer once connected: 15 seconds plus one a megabyte.
const BASE_DEADLINE: Duration = Duration::from_secs(15);

/// Runs one ssh invocation with a file on its standard input (upstream's `RemoteInputCommandRunner`).
pub trait InputRunner: Send + Sync {
    /// Runs `argv` to its end or `deadline` with `input` as its standard input. Blocks.
    fn run(&self, argv: &[String], deadline: Duration, input: File) -> RemoteCommandResult;
}

impl InputRunner for ProcessRemoteRunner {
    fn run(&self, argv: &[String], deadline: Duration, input: File) -> RemoteCommandResult {
        Self::run_with_input(argv, deadline, input)
    }
}

/// The shell dialect of the paths `host`'s program reads.
#[must_use]
pub fn origin_dialect(host: &str) -> PathDialect {
    match origin::shell_of(host) {
        OriginShell::Windows => PathDialect::Windows,
        OriginShell::Posix => PathDialect::Posix,
    }
}

/// Copies `offer`'s files, or its image named `image_name`, to `host` and answers the text the pane inserts there:
/// the staged paths escaped for the origin's shell, web addresses kept. Blocks.
///
/// # Errors
///
/// Why nothing can be inserted, worded for the user.
pub fn send(runner: &dyn InputRunner, host: &str, offer: &PasteOffer, image_name: &str) -> Result<String, String> {
    let paths = send_paths(runner, host, offer, image_name)?;
    let dialect = origin_dialect(host);
    let text = match offer.action() {
        Some(PasteAction::Image(_)) => paths.first().map(|path| dialect.escape(path)),
        _ => offer.insert_text(&paths, dialect),
    };
    text.ok_or_else(|| MISMATCH.to_owned())
}

/// Copies `offer`'s files, or its image named `image_name`, to `host` and answers their paths there, unescaped: one
/// for each file, or the image's. Blocks.
///
/// # Errors
///
/// Why nothing was copied, worded for the user.
pub fn send_paths(
    runner: &dyn InputRunner,
    host: &str,
    offer: &PasteOffer,
    image_name: &str,
) -> Result<Vec<String>, String> {
    let reply = send_bundle(runner, host, peer::peer_of(host), offer, image_name);
    let Some(paths) = reply.paths else {
        return Err(reply.error.unwrap_or_else(|| NOT_COPIED.to_owned()));
    };
    let expected = match offer.action() {
        Some(PasteAction::Image(_)) => 1,
        _ => offer.files().len(),
    };
    if paths.len() == expected {
        Ok(paths)
    } else {
        Err(MISMATCH.to_owned())
    }
}

fn send_bundle(runner: &dyn InputRunner, host: &str, peer: RemotePeer, offer: &PasteOffer, image_name: &str) -> Reply {
    let entries = match offer.action() {
        Some(PasteAction::Image(image)) => bundle::image_entries(image, image_name, Limits::STANDARD),
        _ => bundle::file_entries(&offer.files(), Limits::STANDARD),
    };
    let version = if peer == RemotePeer::Agterm {
        AGTERM_VERSION_LINE
    } else {
        VERSION_LINE
    };
    let prepared = entries.and_then(|entries| {
        let size: u64 = entries.iter().map(|entry| entry.header.size).sum();
        bundle::temporary_file(&entries, version).map(|file| (file, size))
    });
    let (file, size) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => return Reply::error(error.to_string()),
    };
    let Ok(argv) = paste_receive_command(host, peer) else {
        return Reply::error("the origin cannot be reached for this paste");
    };
    let work = BASE_DEADLINE + Duration::from_secs(size / 1_000_000);
    let deadline = crate::remote::connect_timeout::after_connect(host, work);
    reply_of(&runner.run(&argv, deadline, file), peer)
}

/// The refusal of an origin whose app, `peer`, has no `paste receive` yet.
#[must_use]
pub fn too_old(peer: RemotePeer) -> String {
    format!("the origin's {} is too old to receive pasted files", peer.name())
}

/// The ssh run of `paste receive`: its printed reply, else why there is none, an origin whose CLI predates the
/// command included.
#[must_use]
pub fn reply_of(result: &RemoteCommandResult, peer: RemotePeer) -> Reply {
    if result.refused_arguments() || result.stderr.contains(NOT_SUPPORTED) {
        return Reply::error(too_old(peer));
    }
    let line = result.stdout.trim();
    if let Ok(reply) = serde_json::from_str::<Reply>(line)
        && (reply.paths.is_some() || reply.error.is_some())
    {
        return if result.status == 0 {
            reply
        } else {
            Reply::error(reply.error.unwrap_or_else(|| NOT_COPIED.to_owned()))
        };
    }
    let stderr = result.stderr.trim();
    if stderr.is_empty() {
        Reply::error(format!("{NOT_COPIED} (exit {})", result.status))
    } else {
        Reply::error(stderr)
    }
}

#[cfg(test)]
#[path = "send_tests.rs"]
mod tests;
