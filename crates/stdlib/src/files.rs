//! The file access policy: which files the `io` library, `dofile`, `loadfile`, and the file
//! functions of `os` may reach, as the [sandbox spec] describes, and the system's errors as
//! PUC-Rio Lua 5.5.1 reports them. It is a module of its own because every function that names a
//! file goes through it, so that no path reaches the system without the policy's check
//! (ADR-0068: the paths a directory policy allows).
//!
//! [sandbox spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/sandbox.md#file-access

use std::error::Error as StdError;
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// Which files a state's scripts may reach, through `io`, `dofile`, `loadfile`, and `os.remove`,
/// `os.rename`, `os.tmpname`, and `os.execute`, as the sandbox spec's file access policies say
/// (ADR-0068).
///
/// Under [`FileAccess::ReadOnly`] and [`FileAccess::ReadWrite`], a script's path is resolved
/// against the directory, with its symbolic links followed, and refused unless it lies inside the
/// directory: the longest part of it that exists must, and at most one name after that part may be
/// new, so that a script can make a file but follows no symbolic link that points nowhere. A
/// process that replaces a directory with a symbolic link between the check and the open can still
/// lead a script outside, a race the sandbox spec documents rather than closes.
///
/// `io.popen`, `io.tmpfile`, `os.tmpname`, and `os.execute` with a command reach outside any
/// directory, so they work only under [`FileAccess::Unrestricted`].
///
/// # Example
///
/// ```
/// use std::path::PathBuf;
///
/// use lunaferra_stdlib::FileAccess;
///
/// let access = FileAccess::ReadOnly(PathBuf::from("assets"));
/// assert_ne!(access, FileAccess::default());
/// assert_eq!(FileAccess::default(), FileAccess::NoFiles);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileAccess {
    /// No file at all: every function that names one raises `no file access`, though the standard
    /// streams, which go through the host, still work.
    #[default]
    NoFiles,
    /// Reading the files inside a directory: a path outside it raises
    /// `path outside the allowed directory`, and a write `path is read-only`.
    ReadOnly(PathBuf),
    /// Reading, writing, making, renaming, and removing the files inside a directory.
    ReadWrite(PathBuf),
    /// Every file the process may reach, and commands, as PUC-Rio Lua 5.5.1's `io` and `os` reach
    /// them.
    Unrestricted,
}

/// What a script asks of a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    /// Reading it.
    Read,
    /// Writing, making, renaming, or removing it.
    Write,
}

/// Why the policy refuses a path, or the system's error in resolving it.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// The policy gives no file access.
    NoFiles,
    /// The path lies outside the policy's directory.
    Outside,
    /// The policy allows reading only.
    ReadOnly,
    /// The operation reaches outside any directory, which only an unrestricted policy allows.
    Restricted,
    /// The system's error, as the operation would have met it.
    System(io::Error),
}

impl Refusal {
    /// Returns the problem an argument error names for a refusal of the policy's, or the system's
    /// error.
    pub(crate) fn problem(self) -> Result<&'static [u8], io::Error> {
        match self {
            Self::NoFiles => Ok(b"no file access"),
            Self::Outside => Ok(b"path outside the allowed directory"),
            Self::ReadOnly => Ok(b"path is read-only"),
            Self::Restricted => Ok(b"no unrestricted file access"),
            Self::System(error) => Err(error),
        }
    }
}

impl FileAccess {
    /// Returns the path for `bytes`, a script's path, which `access` asks of, after the policy's
    /// checks: an empty path stays empty, so that the system refuses it as C's `fopen` does, and
    /// any other is resolved against the directory, with its symbolic links followed.
    ///
    /// # Errors
    ///
    /// Returns the policy's refusal, or the system's error in resolving the path, such as
    /// [`ErrorKind::NotFound`] when a directory before its last name doesn't exist.
    pub(crate) fn resolve(&self, bytes: &[u8], access: Access) -> Result<PathBuf, Refusal> {
        let directory = match (self, access) {
            (Self::NoFiles, _) => return Err(Refusal::NoFiles),
            (Self::Unrestricted, _) => return path_of(bytes).map_err(Refusal::System),
            (Self::ReadOnly(_), Access::Write) => return Err(Refusal::ReadOnly),
            (Self::ReadOnly(directory) | Self::ReadWrite(directory), _) => directory,
        };
        path_of(bytes)
            .map_err(Refusal::System)
            .and_then(|path| within(directory, path))
    }

    /// Returns `Ok` when the policy allows what reaches outside any directory: a command, or a
    /// temporary file.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::NoFiles`] under [`FileAccess::NoFiles`], and [`Refusal::Restricted`]
    /// under a directory policy.
    pub(crate) const fn unrestricted(&self) -> Result<(), Refusal> {
        match self {
            Self::Unrestricted => Ok(()),
            Self::NoFiles => Err(Refusal::NoFiles),
            Self::ReadOnly(_) | Self::ReadWrite(_) => Err(Refusal::Restricted),
        }
    }
}

/// Returns `path`, a script's, resolved against `directory`, a directory policy's, with its
/// symbolic links followed, or [`Refusal::Outside`] when it lies outside the directory: an empty
/// path stays empty, so that the system refuses it as C's `fopen` does.
fn within(directory: &Path, path: PathBuf) -> Result<PathBuf, Refusal> {
    if path.as_os_str().is_empty() {
        return Ok(path);
    }
    let root = fs::canonicalize(directory).map_err(|_| Refusal::Outside)?;
    let inside = |real: PathBuf| {
        if real.starts_with(&root) {
            Ok(real)
        } else {
            Err(Refusal::Outside)
        }
    };
    let full = directory.join(path);
    match fs::canonicalize(&full) {
        Ok(real) => inside(real),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // A symbolic link that points nowhere would be followed out of the directory.
            if fs::symlink_metadata(&full).is_ok() {
                return Err(Refusal::Outside);
            }
            let parent = full.parent().zip(full.file_name());
            if let Some((real, name)) = parent
                .and_then(|(parent, name)| fs::canonicalize(parent).ok().map(|real| (real, name)))
            {
                return inside(real).map(|real| real.join(name));
            }
            // More than one name is new, so the system would refuse the path. The path lies
            // outside when the longest part of it that exists does, and the policy says so first,
            // so that a script learns nothing of which folders exist outside the directory.
            let existing = full
                .ancestors()
                .find_map(|part| fs::canonicalize(part).ok());
            match existing {
                Some(real) if !real.starts_with(&root) => Err(Refusal::Outside),
                _ => Err(Refusal::System(error)),
            }
        }
        Err(error) => Err(Refusal::System(error)),
    }
}

/// Returns `bytes` up to their first zero byte, as C reads a string.
pub(crate) fn c_string(bytes: &[u8]) -> &[u8] {
    bytes
        .iter()
        .position(|&byte| byte == 0)
        .map_or(bytes, |end| &bytes[..end])
}

/// Returns the path that `bytes`, up to their first zero byte, name: their bytes as they are. It
/// can't fail on Unix, but a path that isn't UTF-8 fails on the other targets.
#[cfg(unix)]
pub(crate) fn path_of(bytes: &[u8]) -> io::Result<PathBuf> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    Ok(Path::new(OsStr::from_bytes(c_string(bytes))).to_path_buf())
}

/// Returns the path that `bytes`, up to their first zero byte, name, which must be UTF-8.
#[cfg(not(unix))]
pub(crate) fn path_of(bytes: &[u8]) -> io::Result<PathBuf> {
    std::str::from_utf8(c_string(bytes))
        .map(PathBuf::from)
        .map_err(|_| io::Error::from(ErrorKind::InvalidInput))
}

/// Returns the bytes of `text`, an environment variable's value or a path the system gave.
pub(crate) fn bytes_of(text: &std::ffi::OsStr) -> Vec<u8> {
    text.as_encoded_bytes().to_vec()
}

/// An error of C's that Rust's [`ErrorKind`] has no kind for, with its number and message as
/// glibc on Linux gives them, so that every target reports it the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Errno(pub(crate) i64, pub(crate) &'static str);

impl fmt::Display for Errno {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.1)
    }
}

impl StdError for Errno {}

/// The error of a read or a write that the stream doesn't allow, C's `EBADF`.
pub(crate) fn bad_descriptor() -> io::Error {
    io::Error::other(Errno(9, "Bad file descriptor"))
}

/// The error of a seek on a stream that can't seek, C's `ESPIPE`.
pub(crate) fn illegal_seek() -> io::Error {
    io::Error::other(Errno(29, "Illegal seek"))
}

/// The number and message glibc on Linux gives each kind of error, for the errors that carry no
/// number of the system's, and on targets other than Unix for every error, so that a twin
/// recorded on Linux reads the same (ADR-0068).
const KINDS: [(ErrorKind, i64, &str); 20] = [
    (ErrorKind::Interrupted, 4, "Interrupted system call"),
    (ErrorKind::NotFound, 2, "No such file or directory"),
    (
        ErrorKind::WouldBlock,
        11,
        "Resource temporarily unavailable",
    ),
    (ErrorKind::OutOfMemory, 12, "Cannot allocate memory"),
    (ErrorKind::PermissionDenied, 13, "Permission denied"),
    (ErrorKind::ResourceBusy, 16, "Device or resource busy"),
    (ErrorKind::AlreadyExists, 17, "File exists"),
    (ErrorKind::CrossesDevices, 18, "Invalid cross-device link"),
    (ErrorKind::NotADirectory, 20, "Not a directory"),
    (ErrorKind::IsADirectory, 21, "Is a directory"),
    (ErrorKind::InvalidInput, 22, "Invalid argument"),
    (ErrorKind::ExecutableFileBusy, 26, "Text file busy"),
    (ErrorKind::FileTooLarge, 27, "File too large"),
    (ErrorKind::StorageFull, 28, "No space left on device"),
    (ErrorKind::NotSeekable, 29, "Illegal seek"),
    (ErrorKind::ReadOnlyFilesystem, 30, "Read-only file system"),
    (ErrorKind::TooManyLinks, 31, "Too many links"),
    (ErrorKind::BrokenPipe, 32, "Broken pipe"),
    (ErrorKind::InvalidFilename, 36, "File name too long"),
    (ErrorKind::DirectoryNotEmpty, 39, "Directory not empty"),
];

/// Returns the message and the number that C's `strerror` and `errno` give `error`: on Unix, the
/// system's own for an error that carries its number, and otherwise glibc's for its kind, or
/// `Input/output error`, 5, for a kind glibc has no number for (ADR-0068).
pub(crate) fn system_error(error: &io::Error) -> (Vec<u8>, i64) {
    if let Some(&Errno(number, message)) = error.get_ref().and_then(|inner| inner.downcast_ref()) {
        return (message.as_bytes().to_vec(), number);
    }
    #[cfg(unix)]
    if let Some(number) = error.raw_os_error() {
        let text = io::Error::from_raw_os_error(number).to_string();
        let suffix = format!(" (os error {number})");
        let message = text.strip_suffix(&suffix).unwrap_or(&text);
        return (message.as_bytes().to_vec(), i64::from(number));
    }
    let (number, message) = KINDS
        .iter()
        .find(|&&(kind, ..)| kind == error.kind())
        .map_or((5, "Input/output error"), |&(_, number, message)| {
            (number, message)
        });
    (message.as_bytes().to_vec(), number)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a new directory of its own for a test, under the system's temporary directory.
    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("lunaferra-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(directory.join("inner")).unwrap();
        fs::write(directory.join("inner/file.txt"), b"x").unwrap();
        directory
    }

    fn refusal(result: Result<PathBuf, Refusal>) -> &'static [u8] {
        result.unwrap_err().problem().unwrap()
    }

    #[test]
    fn no_files_refuses_every_path() {
        let access = FileAccess::NoFiles;
        assert_eq!(
            refusal(access.resolve(b"a", Access::Read)),
            b"no file access"
        );
        assert_eq!(
            access.unrestricted().unwrap_err().problem().unwrap(),
            b"no file access"
        );
    }

    #[test]
    fn unrestricted_takes_a_path_as_it_is_up_to_its_first_zero() {
        let access = FileAccess::Unrestricted;
        let path = access.resolve(b"../a\0b", Access::Write).unwrap();
        assert_eq!(path, PathBuf::from("../a"));
        assert!(access.unrestricted().is_ok());
    }

    #[test]
    fn read_only_refuses_a_write_before_it_looks_at_the_path() {
        let access = FileAccess::ReadOnly(PathBuf::from("/nowhere"));
        assert_eq!(
            refusal(access.resolve(b"a", Access::Write)),
            b"path is read-only"
        );
        assert_eq!(
            access.unrestricted().unwrap_err().problem().unwrap(),
            b"no unrestricted file access"
        );
    }

    #[test]
    fn a_directory_policy_resolves_paths_inside_and_refuses_those_outside() {
        let directory = scratch("policy");
        let root = fs::canonicalize(&directory).unwrap();
        let access = FileAccess::ReadWrite(directory.clone());
        let read = |path: &[u8]| access.resolve(path, Access::Read);
        assert_eq!(
            read(b"inner/file.txt").unwrap(),
            root.join("inner/file.txt")
        );
        assert_eq!(read(b"inner/../inner/new").unwrap(), root.join("inner/new"));
        assert_eq!(read(b".").unwrap(), root);
        assert_eq!(read(b"").unwrap(), PathBuf::new());
        assert_eq!(refusal(read(b"..")), b"path outside the allowed directory");
        assert_eq!(
            refusal(read(b"../x")),
            b"path outside the allowed directory"
        );
        assert_eq!(refusal(read(b"/")), b"path outside the allowed directory");
        let missing = read(b"missing/new").unwrap_err().problem().unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);
        // Unix looks for each folder before a `..` or a name inside it.
        #[cfg(unix)]
        {
            let up = read(b"missing/..").unwrap_err().problem().unwrap_err();
            assert_eq!(up.kind(), ErrorKind::NotFound);
            let through = read(b"inner/file.txt/x")
                .unwrap_err()
                .problem()
                .unwrap_err();
            assert_eq!(through.kind(), ErrorKind::NotADirectory);
        }
        // Windows takes `missing\..` out of a path before it looks at the disk, and finds that a
        // path through a file is missing only when the file is opened.
        #[cfg(windows)]
        {
            assert_eq!(read(b"missing/..").unwrap(), root);
            assert_eq!(
                read(b"inner/file.txt/x").unwrap(),
                root.join("inner").join("file.txt").join("x")
            );
        }
        let gone = FileAccess::ReadOnly(directory.join("gone"));
        assert_eq!(
            refusal(gone.resolve(b"x", Access::Read)),
            b"path outside the allowed directory"
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_policy_follows_symbolic_links_and_refuses_one_that_points_nowhere() {
        use std::os::unix::fs::symlink;
        let directory = scratch("links");
        let outside = scratch("links-outside");
        symlink(&outside, directory.join("out")).unwrap();
        symlink(directory.join("inner"), directory.join("in")).unwrap();
        symlink(directory.join("nowhere"), directory.join("dangling")).unwrap();
        let access = FileAccess::ReadOnly(directory.clone());
        let read = |path: &[u8]| access.resolve(path, Access::Read);
        let root = fs::canonicalize(&directory).unwrap();
        assert_eq!(read(b"in/file.txt").unwrap(), root.join("inner/file.txt"));
        assert_eq!(
            refusal(read(b"out/inner/file.txt")),
            b"path outside the allowed directory"
        );
        assert_eq!(
            refusal(read(b"out/new")),
            b"path outside the allowed directory"
        );
        assert_eq!(
            refusal(read(b"dangling")),
            b"path outside the allowed directory"
        );
        fs::remove_dir_all(directory).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    /// Makes `link` a junction to `target`: Windows's link to a folder, which `mklink /J` makes
    /// without the right to make symbolic links, which a user of Windows lacks by default.
    #[cfg(windows)]
    fn junction(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    #[cfg(windows)]
    #[test]
    fn a_directory_policy_follows_junctions_refuses_one_that_points_nowhere_and_bad_names() {
        let directory = scratch("junctions");
        let outside = scratch("junctions-outside");
        junction(&directory.join("out"), &outside);
        junction(&directory.join("in"), &directory.join("inner"));
        fs::create_dir(directory.join("nowhere")).unwrap();
        junction(&directory.join("dangling"), &directory.join("nowhere"));
        fs::remove_dir(directory.join("nowhere")).unwrap();
        let access = FileAccess::ReadOnly(directory.clone());
        let read = |path: &[u8]| access.resolve(path, Access::Read);
        let root = fs::canonicalize(&directory).unwrap();
        assert_eq!(
            read(b"in/file.txt").unwrap(),
            root.join("inner").join("file.txt")
        );
        assert_eq!(
            refusal(read(b"out/inner/file.txt")),
            b"path outside the allowed directory"
        );
        assert_eq!(
            refusal(read(b"out/new")),
            b"path outside the allowed directory"
        );
        assert_eq!(
            refusal(read(b"dangling")),
            b"path outside the allowed directory"
        );
        // Windows refuses a name with `*` before it looks for the file, so the error isn't that
        // the file is missing.
        let bad = read(b"bad*name").unwrap_err().problem().unwrap_err();
        assert_eq!(bad.kind(), ErrorKind::InvalidFilename);
        fs::remove_dir_all(directory).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn a_c_string_ends_at_its_first_zero() {
        assert_eq!(c_string(b"ab\0cd\0"), b"ab");
        assert_eq!(c_string(b"abc"), b"abc");
        assert_eq!(c_string(b""), b"");
    }

    #[test]
    fn bytes_of_gives_a_system_text_s_bytes() {
        assert_eq!(bytes_of(std::ffi::OsStr::new("a/b")), b"a/b");
    }

    #[test]
    fn system_errors_read_as_strerror_writes_them() {
        assert_eq!(
            system_error(&bad_descriptor()),
            (b"Bad file descriptor".to_vec(), 9)
        );
        assert_eq!(
            system_error(&illegal_seek()),
            (b"Illegal seek".to_vec(), 29)
        );
        assert_eq!(bad_descriptor().to_string(), "Bad file descriptor");
        for (kind, number, message) in KINDS {
            assert_eq!(
                system_error(&io::Error::from(kind)),
                (message.as_bytes().to_vec(), number),
                "{kind:?}"
            );
        }
        assert_eq!(
            system_error(&io::Error::from(ErrorKind::Other)),
            (b"Input/output error".to_vec(), 5)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_unix_error_keeps_the_system_s_number_and_message() {
        let error = io::Error::from_raw_os_error(2);
        assert_eq!(
            system_error(&error),
            (b"No such file or directory".to_vec(), 2)
        );
    }

    #[cfg(not(unix))]
    #[test]
    fn a_path_outside_unix_must_be_utf8_up_to_its_first_zero_byte() {
        assert_eq!(
            path_of(b"inner/file.txt\0\xff").unwrap(),
            PathBuf::from("inner/file.txt")
        );
        assert_eq!(
            path_of(b"inner/\xff.txt").unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
}
