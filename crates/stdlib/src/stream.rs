//! Streams: what a file handle of the `io` library reads and writes, a file, a command's pipe, or
//! one of the host's streams, with a buffer as C's `FILE` has, and the reads of PUC-Rio Lua 5.5.1's
//! `liolib.c` on it. It is a module of its own because the buffer's rules, when it fills and when
//! it flushes, are the same for every kind of stream, and apart from the functions that take a
//! script's arguments.
//!
//! The host's streams go through the state: `io.stdin` reads the input source, and `io.stdout` and
//! `io.stderr` write to the output and error sinks as each write comes, so that what a script
//! writes reaches the host in order with what `print` writes (ADR-0068). Every byte a read gives
//! a script counts a work unit, and the memory limit must have room for the result before it grows
//! (ADR-0060).

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::process::{Child, ExitStatus};

use lunaferra_vm::{Error, NativeCall, Value};

use crate::files::{bad_descriptor, illegal_seek};

/// The size of a stream's buffer, glibc's for a file on most file systems. `file:setvbuf` changes
/// how a stream buffers, but not this size, as glibc's `setvbuf` ignores it when Lua passes no
/// buffer.
pub(crate) const BUFFER: usize = 4096;

/// The longest numeral `read('n')` reads, PUC-Rio's `L_MAXLENNUM`.
const LONGEST_NUMERAL: usize = 200;

/// A file handle: the userdata's value, a stream, or nothing once it is closed.
#[derive(Debug)]
pub(crate) struct FileHandle {
    /// The stream, or `None` once the handle is closed.
    pub(crate) stream: RefCell<Option<Stream>>,
}

impl FileHandle {
    /// Returns a handle of `stream`.
    pub(crate) fn new(stream: Stream) -> Self {
        Self {
            stream: RefCell::new(Some(stream)),
        }
    }

    /// Returns whether the handle is closed.
    pub(crate) fn is_closed(&self) -> bool {
        self.stream.borrow().is_none()
    }

    /// Closes the handle's stream, and returns what its close gave, or `None` for a standard
    /// stream, which stays open, as PUC-Rio's `io_noclose` keeps it, or a closed handle.
    pub(crate) fn close(&self) -> Option<Closed> {
        let mut slot = self.stream.borrow_mut();
        if slot.as_ref().is_some_and(Stream::is_standard) {
            return None;
        }
        slot.take().map(Stream::close)
    }
}

impl Drop for FileHandle {
    /// Writes what the stream's buffer holds, when the handle is freed open, as C's `exit` flushes
    /// every stream. An error has no one to go to then.
    fn drop(&mut self) {
        let _ = self.stream.get_mut().as_mut().map(Stream::flush);
    }
}

/// What a close gives.
#[derive(Debug)]
pub(crate) enum Closed {
    /// A file's: whether its buffer was written.
    File(io::Result<()>),
    /// A command's: how its process ended.
    Command(io::Result<ExitStatus>),
}

/// How a stream buffers what is written to it, as `file:setvbuf` sets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Buffering {
    /// Each write goes out at once.
    No,
    /// Writes go out when the buffer is full.
    Full,
    /// Writes go out at each newline, and when the buffer is full.
    Line,
}

/// Where a stream's bytes come from and go to.
#[derive(Debug)]
pub(crate) enum Device {
    /// A file, as `fopen` opens it in some mode.
    File {
        /// The file.
        file: File,
        /// Whether the mode allows reading.
        readable: bool,
        /// Whether the mode allows writing.
        writable: bool,
    },
    /// A command's process, with the pipe to its standard input or from its standard output.
    Command(Child),
    /// The host's input source, `io.stdin`.
    Input,
    /// The host's output sink, `io.stdout`.
    Output,
    /// The host's error sink, `io.stderr`.
    Errors,
    /// A folder opened for reading, as glibc's `fopen` opens one on Linux, where Windows opens no
    /// folder as a file: each read fails with `Is a directory`, a write with
    /// `Bad file descriptor`, and a seek gives 0 (ADR-0068).
    #[cfg(windows)]
    Folder,
}

impl Device {
    /// Reads what comes next into `buffer`, and returns how many bytes came, 0 at the end.
    fn read(&mut self, call: &mut NativeCall<'_>, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File {
                file,
                readable: true,
                ..
            } => file.read(buffer),
            Self::Command(child) => child
                .stdout
                .as_mut()
                .map_or_else(|| Err(bad_descriptor()), |pipe| pipe.read(buffer)),
            Self::Input => call.read_input(buffer),
            Self::File { .. } | Self::Output | Self::Errors => Err(bad_descriptor()),
            #[cfg(windows)]
            Self::Folder => Err(io::Error::from(io::ErrorKind::IsADirectory)),
        }
    }

    /// Returns what a buffer's bytes are written to, or `None` when the stream doesn't write or
    /// writes through the state.
    fn writer(&mut self) -> Option<&mut dyn Write> {
        match self {
            Self::File {
                file,
                writable: true,
                ..
            } => Some(file),
            Self::Command(child) => child.stdin.as_mut().map(|pipe| pipe as &mut dyn Write),
            Self::File { .. } | Self::Input | Self::Output | Self::Errors => None,
            #[cfg(windows)]
            Self::Folder => None,
        }
    }
}

/// A stream: its device, with the bytes read ahead and the bytes written but not yet sent.
#[derive(Debug)]
pub(crate) struct Stream {
    /// Where its bytes come from and go to.
    device: Device,
    /// The bytes read ahead, of which those from `at` on are still to be read.
    ahead: Vec<u8>,
    /// How many bytes of `ahead` have been read.
    at: usize,
    /// The bytes written but not yet sent to the device.
    pending: Vec<u8>,
    /// How writes are buffered.
    buffering: Buffering,
}

/// Why a read stopped: a limit, or the system's error.
#[derive(Debug)]
pub(crate) enum Failure {
    /// A limit or another error of the state's, which stops the script.
    Vm(Error),
    /// The system's error, which the read returns as `nil`, a message, and a number.
    Io(io::Error),
}

/// Counts a work unit for each of `read` bytes, and makes room for `total` bytes of a result
/// under the memory limit (ADR-0060).
fn room(call: &mut NativeCall<'_>, read: usize, total: usize) -> Result<(), Failure> {
    call.heap()
        .spend(read)
        .and_then(|()| {
            call.heap()
                .make_room(u64::try_from(total).unwrap_or(u64::MAX))
        })
        .map_err(Failure::Vm)
}

impl Stream {
    /// Returns a stream of `device`, fully buffered, as C opens a file.
    pub(crate) const fn new(device: Device) -> Self {
        Self {
            device,
            ahead: Vec::new(),
            at: 0,
            pending: Vec::new(),
            buffering: Buffering::Full,
        }
    }

    /// Returns whether the stream is one of the host's, which no close closes.
    fn is_standard(&self) -> bool {
        matches!(self.device, Device::Input | Device::Output | Device::Errors)
    }

    /// Sends what the buffer holds to the device.
    pub(crate) fn flush(&mut self) -> io::Result<()> {
        let pending = std::mem::take(&mut self.pending);
        self.device
            .writer()
            .map_or(Ok(()), |writer| writer.write_all(&pending))
    }

    /// Closes the stream: sends what the buffer holds, then closes a file, or a command's pipe
    /// and waits for its process to end, as C's `fclose` and `pclose` do.
    fn close(mut self) -> Closed {
        let flushed = self.flush();
        match self.device {
            Device::Command(mut child) => {
                // The pipe closes first, so that a command that reads its input to the end ends.
                drop(child.stdin.take());
                drop(child.stdout.take());
                Closed::Command(child.wait())
            }
            Device::File { .. } | Device::Input | Device::Output | Device::Errors => {
                Closed::File(flushed)
            }
            #[cfg(windows)]
            Device::Folder => Closed::File(flushed),
        }
    }

    /// Sets how writes are buffered, after sending what the buffer holds.
    pub(crate) fn set_buffering(&mut self, buffering: Buffering) -> io::Result<()> {
        self.flush().inspect(|()| self.buffering = buffering)
    }

    /// Moves to `to`, and returns the position there, from the start, as C's `fseek` and `ftell`
    /// do: what the buffer holds goes out first, and what was read ahead is dropped once the move
    /// is made.
    pub(crate) fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let unread = i64::try_from(self.ahead.len() - self.at).unwrap_or(i64::MAX);
        let to = match to {
            SeekFrom::Current(offset) => SeekFrom::Current(offset.saturating_sub(unread)),
            other => other,
        };
        self.flush().and_then(|()| {
            let moved = match &mut self.device {
                Device::File { file, .. } => file.seek(to),
                Device::Command(_) | Device::Input | Device::Output | Device::Errors => {
                    Err(illegal_seek())
                }
                #[cfg(windows)]
                Device::Folder => Ok(0),
            };
            moved.inspect(|_| {
                self.ahead.clear();
                self.at = 0;
            })
        })
    }

    /// Writes `bytes`, as C's `fwrite` does: to the host's sinks at once, and to a file or a
    /// command through the buffer, which goes out when the buffering says. Returns the system's
    /// error inside `Ok`, for the script to see.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] when the output sink stops the script (ADR-0079).
    pub(crate) fn write(
        &mut self,
        call: &mut NativeCall<'_>,
        bytes: &[u8],
    ) -> Result<io::Result<()>, Error> {
        match self.device {
            Device::Output => call.write_output(bytes).map(Ok),
            Device::Errors => {
                call.write_error(bytes);
                Ok(Ok(()))
            }
            Device::File { .. } | Device::Command(_) | Device::Input => Ok(self.buffer(bytes)),
            #[cfg(windows)]
            Device::Folder => Ok(self.buffer(bytes)),
        }
    }

    /// Writes `bytes` through the buffer.
    fn buffer(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.device.writer().is_none() {
            return Err(bad_descriptor());
        }
        self.drop_ahead().and_then(|()| {
            let direct =
                self.buffering == Buffering::No || self.pending.len() + bytes.len() >= BUFFER;
            if direct {
                return self.flush().and_then(|()| {
                    self.device
                        .writer()
                        .map_or(Ok(()), |writer| writer.write_all(bytes))
                });
            }
            self.pending.extend_from_slice(bytes);
            if self.buffering == Buffering::Line && bytes.contains(&b'\n') {
                self.flush()
            } else {
                Ok(())
            }
        })
    }

    /// Drops what was read ahead, moving the file back to the first byte not yet read, so that a
    /// write after a read lands where the read stopped.
    fn drop_ahead(&mut self) -> io::Result<()> {
        if self.at < self.ahead.len() {
            return self.seek(SeekFrom::Current(0)).map(|_| ());
        }
        self.ahead.clear();
        self.at = 0;
        Ok(())
    }

    /// Reads ahead when nothing read ahead is left, after sending what the buffer holds, and
    /// returns whether there is a byte to read.
    fn fill(&mut self, call: &mut NativeCall<'_>) -> Result<bool, Failure> {
        if self.at < self.ahead.len() {
            return Ok(true);
        }
        self.flush()
            .and_then(|()| {
                self.ahead.resize(BUFFER, 0);
                self.at = 0;
                let got = self.device.read(call, &mut self.ahead);
                self.ahead.truncate(*got.as_ref().unwrap_or(&0));
                got.map(|got| got > 0)
            })
            .map_err(Failure::Io)
    }

    /// Returns the bytes read ahead that are still to be read.
    fn unread(&self) -> &[u8] {
        &self.ahead[self.at..]
    }

    /// Returns the next byte without reading it, or `None` at the end.
    fn peek(&mut self, call: &mut NativeCall<'_>) -> Result<Option<u8>, Failure> {
        self.fill(call)
            .map(|filled| filled.then(|| self.unread()[0]))
    }

    /// Reads a line, as PUC-Rio's `read_line` does: the bytes up to the next newline or the end,
    /// with the newline unless `chop`. Returns it, and whether anything was read.
    pub(crate) fn read_line(
        &mut self,
        call: &mut NativeCall<'_>,
        chop: bool,
    ) -> Result<(Vec<u8>, bool), Failure> {
        let mut line = Vec::new();
        while self.fill(call)? {
            let unread = self.unread();
            let (length, newline) = unread
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or((unread.len(), false), |at| (at + 1, true));
            room(call, length, line.len() + length)?;
            let kept = if newline && chop { length - 1 } else { length };
            line.extend_from_slice(&self.unread()[..kept]);
            self.at += length;
            if newline {
                return Ok((line, true));
            }
        }
        let read = !line.is_empty();
        Ok((line, read))
    }

    /// Reads up to `count` bytes, as PUC-Rio's `read_chars` and `read_all` do: fewer at the end.
    /// Returns them, and whether anything was read.
    pub(crate) fn read_bytes(
        &mut self,
        call: &mut NativeCall<'_>,
        count: u64,
    ) -> Result<(Vec<u8>, bool), Failure> {
        let mut bytes = Vec::new();
        let left = |bytes: &Vec<u8>| count.saturating_sub(u64::try_from(bytes.len()).unwrap_or(0));
        while left(&bytes) > 0 && self.fill(call)? {
            let length = usize::try_from(left(&bytes))
                .unwrap_or(usize::MAX)
                .min(self.unread().len());
            room(call, length, bytes.len() + length)?;
            bytes.extend_from_slice(&self.unread()[..length]);
            self.at += length;
        }
        let read = !bytes.is_empty();
        Ok((bytes, read))
    }

    /// Returns whether a byte is left to read, as PUC-Rio's `test_eof` does for `read(0)`.
    pub(crate) fn has_more(&mut self, call: &mut NativeCall<'_>) -> Result<bool, Failure> {
        self.fill(call)
    }

    /// Reads a numeral, as PUC-Rio's `read_number` does: spaces first, then the longest prefix of
    /// a numeral, at most 200 bytes, which must be a whole numeral. Returns its number, or `None`.
    pub(crate) fn read_number(
        &mut self,
        call: &mut NativeCall<'_>,
    ) -> Result<Option<Value>, Failure> {
        let mut numeral = Numeral {
            stream: self,
            text: Vec::new(),
            overflowed: false,
            failure: None,
        };
        numeral.skip_spaces(call);
        numeral.accept(call, b"-+");
        let mut count = 0;
        let mut hex = false;
        if numeral.accept(call, b"00") {
            if numeral.accept(call, b"xX") {
                hex = true;
            } else {
                count = 1;
            }
        }
        count += numeral.digits(call, hex);
        if numeral.accept(call, b"..") {
            count += numeral.digits(call, hex);
        }
        if count > 0 && numeral.accept(call, if hex { b"pP" } else { b"eE" }) {
            numeral.accept(call, b"-+");
            numeral.digits(call, false);
        }
        match numeral.failure {
            Some(failure) => Err(failure),
            None if numeral.overflowed => Ok(None),
            None => Ok(Value::from_number_text(&numeral.text)),
        }
    }
}

/// A numeral that `read('n')` reads, with the byte after it left to read, as PUC-Rio's `RN`. A
/// failure stops it where it happens, as C's error indicator does, and the read returns it.
struct Numeral<'a> {
    /// The stream it is read from.
    stream: &'a mut Stream,
    /// The bytes read so far.
    text: Vec<u8>,
    /// Whether it passed 200 bytes, which makes it no numeral.
    overflowed: bool,
    /// What stopped the read, if anything did.
    failure: Option<Failure>,
}

impl Numeral<'_> {
    /// Returns the next byte without reading it, or `None` at the end or after a failure.
    fn peek(&mut self, call: &mut NativeCall<'_>) -> Option<u8> {
        if self.failure.is_some() {
            return None;
        }
        self.stream
            .peek(call)
            .map_err(|failure| self.failure = Some(failure))
            .unwrap_or(None)
    }

    /// Reads the spaces before the numeral, each a work unit.
    fn skip_spaces(&mut self, call: &mut NativeCall<'_>) {
        while let Some(byte) = self.peek(call)
            && matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
            && self.counted(call, 0)
        {
            self.stream.at += 1;
        }
    }

    /// Counts a work unit for a byte about to be read, with room for `total` bytes of numeral, and
    /// returns whether the limits allow it.
    fn counted(&mut self, call: &mut NativeCall<'_>, total: usize) -> bool {
        room(call, 1, total)
            .map_err(|failure| self.failure = Some(failure))
            .is_ok()
    }

    /// Reads the next byte into the numeral when it is one of `set`, as PUC-Rio's `test2` and
    /// `nextc` do, and returns whether it did: not past 200 bytes, which makes it no numeral.
    fn accept(&mut self, call: &mut NativeCall<'_>, set: &[u8; 2]) -> bool {
        let next = self.peek(call);
        next.is_some_and(|byte| set.contains(&byte)) && self.take(call)
    }

    /// Reads the next byte, which [`Numeral::accept`] looked at, into the numeral, unless it has
    /// 200 bytes already.
    fn take(&mut self, call: &mut NativeCall<'_>) -> bool {
        if self.text.len() >= LONGEST_NUMERAL {
            self.overflowed = true;
            return false;
        }
        if !self.counted(call, self.text.len() + 1) {
            return false;
        }
        self.text.push(self.stream.unread()[0]);
        self.stream.at += 1;
        true
    }

    /// Reads digits, hexadecimal ones when `hex`, as PUC-Rio's `readdigits` does, and returns how
    /// many.
    fn digits(&mut self, call: &mut NativeCall<'_>, hex: bool) -> usize {
        let mut count = 0;
        while let Some(byte) = self.peek(call)
            && (if hex {
                byte.is_ascii_hexdigit()
            } else {
                byte.is_ascii_digit()
            })
            && self.take(call)
        {
            count += 1;
        }
        count
    }
}
