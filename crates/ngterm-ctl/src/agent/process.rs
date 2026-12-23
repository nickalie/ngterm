//! The argv and the parent of a process, for the commands that an agent's hook runs and that look for their agent among
//! their ancestors. The argv is read whole, never from text a tool joined: Linux's `/proc/<pid>/cmdline`, macOS's
//! `sysctl(KERN_PROCARGS2)` and Windows' command line, with the parent from `/proc/<pid>/stat`,
//! `proc_pidinfo(PROC_PIDTBSDINFO)` and `NtQueryInformationProcess`.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(super) use windows::{argv_of, parent_of};

#[cfg(target_os = "linux")]
pub(super) fn argv_of(pid: u32) -> Option<Vec<String>> {
    let file = std::fs::File::open(format!("/proc/{pid}/cmdline")).ok()?;
    let raw = read_whole(&file, 4096).ok()?;
    let argv: Vec<String> = raw
        .split(|byte| *byte == 0)
        .map(|word| String::from_utf8_lossy(word).into_owned())
        .collect();
    // the read ends with the last word's NUL, which leaves an empty word behind
    let argv = match argv.split_last() {
        Some((last, rest)) if last.is_empty() => rest.to_vec(),
        _ => argv,
    };
    (!argv.is_empty()).then_some(argv)
}

/// The file's contents read by one `pread` from its start, with a buffer that grows until the read leaves room. A
/// `/proc/<pid>/cmdline` read in several calls can join the argv of the image before an `exec` to the one after it.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn read_whole(file: &impl std::os::unix::fs::FileExt, first_size: usize) -> std::io::Result<Vec<u8>> {
    let mut buffer = vec![0_u8; first_size.max(1)];
    loop {
        let read = file.read_at(&mut buffer, 0)?;
        if read < buffer.len() {
            buffer.truncate(read);
            return Ok(buffer);
        }
        buffer.resize(buffer.len() * 2, 0);
    }
}

#[cfg(target_os = "linux")]
pub(super) fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (comm) state ppid …`, where comm may hold spaces and parentheses: the fields follow its last `)`
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "macos")]
pub(super) fn argv_of(pid: u32) -> Option<Vec<String>> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let count = libc::c_uint::try_from(mib.len()).ok()?;
    let mut size = 0_usize;
    // SAFETY: `mib` holds `count` names, a null buffer only asks for the size, and `size` is writable.
    let sized = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            count,
            std::ptr::null_mut(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if sized != 0 || size == 0 {
        return None;
    }
    let mut buffer = vec![0_u8; size];
    // SAFETY: `buffer` holds `size` writable bytes, which `size` tells the kernel.
    let read = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            count,
            buffer.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 {
        return None;
    }
    buffer.truncate(size);
    parse_procargs(&buffer)
}

/// The argv in a `KERN_PROCARGS2` blob: a host-order `i32` argc, the NUL-terminated executable path, NUL padding, then
/// `argc` NUL-terminated words (as `ngterm-session`'s process table reads it).
#[cfg(any(target_os = "macos", test))]
fn parse_procargs(bytes: &[u8]) -> Option<Vec<String>> {
    let (head, rest) = bytes.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*head))
        .ok()
        .filter(|count| (1..=4096).contains(count))?;
    let path_end = rest.iter().position(|byte| *byte == 0)?;
    let start = rest[path_end..].iter().position(|byte| *byte != 0)? + path_end;
    let mut words = rest[start..].split(|byte| *byte == 0);
    (0..count)
        .map(|_| words.next().map(|word| String::from_utf8_lossy(word).into_owned()))
        .collect()
}

#[cfg(target_os = "macos")]
pub(super) fn parent_of(pid: u32) -> Option<u32> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: `info` has room for the `size` bytes of a `proc_bsdinfo`, which PROC_PIDTBSDINFO writes.
    let read = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) };
    if read != size {
        return None;
    }
    // SAFETY: the call filled the whole struct, and it was zeroed before.
    Some(unsafe { info.assume_init() }.pbi_ppid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[cfg(windows)]
    #[test]
    fn a_childs_exact_argv_and_parent_are_read() {
        let arguments = [
            "-NoProfile",
            "-Command",
            "$null = [Console]::In.ReadLine() #",
            "a b",
            "C:\\x y\\",
            "\u{e9}",
        ];
        let mut child = std::process::Command::new("powershell.exe")
            .args(arguments)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (argv, parent) = (argv_of(child.id()), parent_of(child.id()));
        drop(child.stdin.take());
        child.wait().unwrap();
        assert_eq!(argv.unwrap()[1..], arguments);
        assert_eq!(parent, Some(std::process::id()));
        assert_eq!(argv_of(u32::MAX), None);
        assert_eq!(parent_of(u32::MAX), None);
    }

    /// A process file whose contents change after its first read, as `/proc/<pid>/cmdline` does when the process
    /// `exec`s between two reads: the image before the `exec` while `reads` is 0, the image after it then.
    #[cfg(unix)]
    struct Execing {
        before: Vec<u8>,
        after: Vec<u8>,
        reads: std::cell::Cell<usize>,
    }

    #[cfg(unix)]
    impl std::os::unix::fs::FileExt for Execing {
        fn read_at(&self, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
            let image = if self.reads.replace(self.reads.get() + 1) == 0 {
                &self.before
            } else {
                &self.after
            };
            let start = usize::try_from(offset).unwrap().min(image.len());
            let read = buffer.len().min(image.len() - start);
            buffer[..read].copy_from_slice(&image[start..start + read]);
            Ok(read)
        }

        fn write_at(&self, _buffer: &[u8], _offset: u64) -> std::io::Result<usize> {
            unreachable!("the reader only reads")
        }
    }

    // The flake CI hit (2026-12, `the_walk_finds_the_codex_a_hook_runs_under`): `std::fs::read` took the cmdline in
    // two calls, a 32-byte probe and the rest, and an `exec` between them cut `exec` off a `codex … exec` argv.
    #[cfg(unix)]
    #[test]
    fn a_process_file_is_read_whole_in_one_call() {
        let before = b"codex\0-c\0sleep 30 & echo $!; wait\0exec\0".to_vec();
        let file = Execing {
            before: before.clone(),
            after: Vec::new(),
            reads: std::cell::Cell::new(0),
        };
        assert_eq!(read_whole(&file, 4096).unwrap(), before);
        assert_eq!(file.reads.get(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_process_file_past_the_first_buffer_is_read_again_whole() {
        let long: Vec<u8> = (0..10_000_u32)
            .map(|index| b'a' + u8::try_from(index % 26).unwrap())
            .collect();
        let file = Execing {
            before: b"codex\0".to_vec(),
            after: long.clone(),
            reads: std::cell::Cell::new(0),
        };
        assert_eq!(
            read_whole(&file, 4).unwrap(),
            long,
            "each read starts over from the start"
        );
        let file = Execing {
            before: long.clone(),
            after: long.clone(),
            reads: std::cell::Cell::new(0),
        };
        assert_eq!(read_whole(&file, 0).unwrap(), long);
        let longer = [long.as_slice(), b"exec"].concat();
        let file = Execing {
            before: long.clone(),
            after: longer.clone(),
            reads: std::cell::Cell::new(0),
        };
        assert_eq!(
            read_whole(&file, 10_000).unwrap(),
            longer,
            "a read that fills the buffer is not the end"
        );
    }

    #[test]
    fn a_procargs_blob_yields_its_argv() {
        let mut blob = 3_i32.to_ne_bytes().to_vec();
        blob.extend_from_slice(b"/usr/local/bin/codex\0\0\0codex\0exec\0my task\0PATH=/bin\0");
        assert_eq!(parse_procargs(&blob), Some(argv(&["codex", "exec", "my task"])));
        assert_eq!(parse_procargs(&blob[..2]), None);
        let mut short = 4_i32.to_ne_bytes().to_vec();
        short.extend_from_slice(b"/bin/codex\0codex\0exec");
        assert_eq!(parse_procargs(&short), None);
    }

    #[test]
    fn an_invalid_procargs_count_or_missing_argv_is_rejected() {
        for count in [-1_i32, 0, 4097] {
            let mut blob = count.to_ne_bytes().to_vec();
            blob.extend_from_slice(b"/bin/codex\0codex\0");
            assert_eq!(parse_procargs(&blob), None, "argc {count}");
        }
        for missing in [&b"/bin/codex"[..], &b"/bin/codex\0\0\0"[..]] {
            let mut blob = 1_i32.to_ne_bytes().to_vec();
            blob.extend_from_slice(missing);
            assert_eq!(parse_procargs(&blob), None, "{missing:?}");
        }
    }
}
