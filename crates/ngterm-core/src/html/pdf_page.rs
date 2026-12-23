//! A PDF file shown in the page's own web view (upstream's `PdfPage.swift`): its checked bytes go to that page alone, with
//! no file grant, bridge or theme.

use std::path::Path;

use crate::bounded_file::{self, Failure};

/// The local file extensions a click opens as a PDF page (upstream's `PdfPage.extensions`).
pub const EXTENSIONS: [&str; 1] = ["pdf"];
/// The most a PDF page reads of its file.
pub const MAX_BYTES: usize = 64 << 20;
/// What the page scheme and a remote origin serve the file as.
pub const MIME: &str = "application/pdf";
/// The page-scheme folder of the address each load's bytes are staged at (`/pdf/<load>`).
pub const SEGMENT: &str = "pdf";
const SIGNATURE: &[u8] = b"%PDF-";

/// Whether `data` starts with a PDF file's signature (upstream's `PdfPage.isPdf`).
#[must_use]
pub fn is_pdf(data: &[u8]) -> bool {
    data.starts_with(SIGNATURE)
}

/// Whether `path` is named as a PDF file, its extension in any case.
#[must_use]
pub fn is_named(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
}

/// The whole file at `path`, read through the one descriptor whose size was judged (upstream's `PdfPage.read`).
///
/// # Errors
/// `unreadable pdf file: P` (missing, not a regular file, unreadable), `pdf file too large (over 64 MB): P`, `not a pdf
/// file: P`.
pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    let label = path.display();
    let bytes = bounded_file::read(path, MAX_BYTES).map_err(|reason| failure(reason, &label))?;
    checked(bytes, &label)
}

/// Whether `path` can open as a PDF page (upstream's `PdfPage.check`): it reads only the signature.
///
/// # Errors
/// [`read`]'s refusals.
pub fn check(path: &Path) -> Result<(), String> {
    let label = path.display();
    let prefix = bounded_file::read_prefix_within(path, SIGNATURE.len() as u64, MAX_BYTES)
        .map_err(|reason| failure(reason, &label))?;
    checked(prefix.unwrap_or_default(), &label).map(|_| ())
}

/// `bytes`, read here or on the machine that opened the page, when they are a PDF file's.
///
/// # Errors
/// `not a pdf file: label`.
pub fn checked(bytes: Vec<u8>, label: &dyn std::fmt::Display) -> Result<Vec<u8>, String> {
    if is_pdf(&bytes) {
        Ok(bytes)
    } else {
        Err(format!("not a pdf file: {label}"))
    }
}

/// The text of a failed read of the PDF file `label` names.
#[must_use]
pub fn failure(failure: Failure, label: &dyn std::fmt::Display) -> String {
    match failure {
        Failure::Unreadable => format!("unreadable pdf file: {label}"),
        Failure::TooLarge => format!("pdf file too large (over {} MB): {label}", MAX_BYTES >> 20),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(name: &str, bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        (dir, path)
    }

    #[test]
    fn a_pdf_starts_with_its_signature_at_the_first_byte() {
        for (bytes, pdf) in [
            (&b"%PDF-1.7\n"[..], true),
            (b"%PDF-", true),
            (b"%PDF", false),
            (b" %PDF-1.7", false),
            (b"\xef\xbb\xbf%PDF-1.7", false),
            (b"%pdf-1.7", false),
            (b"<p>%PDF-1.7</p>", false),
            (b"", false),
        ] {
            assert_eq!(is_pdf(bytes), pdf, "{bytes:?}");
        }
    }

    #[test]
    fn a_pdf_is_named_by_its_extension_in_any_case() {
        for (path, named) in [
            ("/a/r.pdf", true),
            ("/a/R.PDF", true),
            ("/a/r.pdf.txt", false),
            ("/a/pdf", false),
        ] {
            assert_eq!(is_named(path), named, "{path}");
        }
    }

    #[test]
    fn a_pdf_file_is_read_whole_and_checked_by_its_signature() {
        let (_dir, path) = written("r.pdf", b"%PDF-1.7\nbody");
        assert_eq!(read(&path), Ok(b"%PDF-1.7\nbody".to_vec()));
        assert_eq!(check(&path), Ok(()));
    }

    #[test]
    fn a_file_that_is_no_pdf_is_refused_by_both() {
        for bytes in [&b"plain text"[..], b"%PDF", b""] {
            let (_dir, path) = written("fake.pdf", bytes);
            let refusal = format!("not a pdf file: {}", path.display());
            assert_eq!(read(&path), Err(refusal.clone()), "{bytes:?}");
            assert_eq!(check(&path), Err(refusal), "{bytes:?}");
        }
    }

    #[test]
    fn a_missing_file_and_a_folder_are_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        for path in [dir.path().join("gone.pdf"), dir.path().to_path_buf()] {
            let refusal = format!("unreadable pdf file: {}", path.display());
            assert_eq!(read(&path), Err(refusal.clone()));
            assert_eq!(check(&path), Err(refusal));
        }
    }

    #[test]
    fn a_file_over_the_cap_is_refused_and_one_at_it_is_not() {
        let (_dir, path) = written("big.pdf", b"%PDF-1.7");
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(MAX_BYTES as u64).unwrap();
        assert_eq!(check(&path), Ok(()));
        file.set_len(MAX_BYTES as u64 + 1).unwrap();
        let refusal = format!("pdf file too large (over 64 MB): {}", path.display());
        assert_eq!(check(&path), Err(refusal.clone()));
        assert_eq!(read(&path), Err(refusal));
    }
}
