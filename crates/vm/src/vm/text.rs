//! The text of values: what `tostring` gives for each value, which `print` writes, and what
//! f-strings write: `JOIN`, which joins the text of its parts, `REPR`, which writes a field's `!r`
//! form, and `FORMAT`, which formats a field by its spec. A module of its own because the base
//! library and the f-string instructions share this text, and `string.format("%q")` shares its
//! quoting.
//!
//! A value's text follows PUC-Rio Lua 5.5.1's `luaL_tolstring`: a `__tostring` metamethod gives
//! it, called by a plain call; otherwise `nil`, a boolean, a number, and a string have their own,
//! and a table, a function, and a thread are named by their type, or their metatable's `__name`,
//! and their object ID, as in `table: #1` (ADR-0019: objects print as IDs, never addresses). A
//! list, a tuple, or a set writes its elements as an f-string's `!r` does, as in `[1, "a"]`,
//! `(1,)`, and `set([1, 2])`, with Python's `[...]` where a collection holds itself (ADR-0026,
//! ADR-0063).

use super::metamethods::MAX_NESTED;
use super::{Frame, Vm};
use crate::format::{self, Formatted, Subject};
use crate::meta::Event;
use crate::{Arenas, Error, Handle, Value, number};

/// Appends `bytes` to `out`.
fn extend(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Error> {
    out.try_reserve(bytes.len())
        .map_err(Error::from)
        .map(|()| out.extend_from_slice(bytes))
}

/// Appends `bytes` to `out` in double quotes, as PUC-Rio Lua 5.5.1's `string.format("%q")` writes
/// a string: a backslash before `"`, `\`, and a line feed, which stays in the text, and each other
/// control byte, 0 to 31 and 127, as `\` and its value in decimal, with three digits when a digit
/// follows it. Every other byte is written as it is, so the text reads back as the same string. An
/// f-string field's `!r` writes a string this way too, and [`quoted_len`] gives the length of the
/// text.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when `out` can't grow.
///
/// # Example
///
/// ```
/// let mut out = Vec::new();
/// lunaferra_vm::quote(b"say \"hi\"\n\r1", &mut out)?;
/// assert_eq!(out, b"\"say \\\"hi\\\"\\\n\\0131\"");
/// assert_eq!(lunaferra_vm::quoted_len(b"say \"hi\"\n\r1"), out.len());
/// # Ok::<(), lunaferra_vm::Error>(())
/// ```
pub fn quote(bytes: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
    extend(out, b"\"")
        .and_then(|()| {
            bytes
                .iter()
                .enumerate()
                .try_for_each(|(index, &byte)| escape(bytes, index, byte, out))
        })
        .and_then(|()| extend(out, b"\""))
}

/// Appends the byte at `index` of `bytes`, `byte`, to `out`, escaped as [`quote`] escapes it.
fn escape(bytes: &[u8], index: usize, byte: u8, out: &mut Vec<u8>) -> Result<(), Error> {
    match byte {
        b'"' | b'\\' | b'\n' => extend(out, &[b'\\', byte]),
        0..=31 | 127 => {
            let digit_follows = bytes.get(index + 1).is_some_and(u8::is_ascii_digit);
            let escape = if digit_follows {
                format!("\\{byte:03}")
            } else {
                format!("\\{byte}")
            };
            extend(out, escape.as_bytes())
        }
        _ => extend(out, &[byte]),
    }
}

/// Returns the length of the text [`quote`] writes for `bytes`, so that a caller can count the
/// work and make room for it before it writes the text.
#[must_use]
pub fn quoted_len(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .enumerate()
        .map(|(index, &byte)| match byte {
            b'"' | b'\\' | b'\n' => 2,
            0..=31 | 127 if bytes.get(index + 1).is_some_and(u8::is_ascii_digit) => 4,
            0..=9 => 2,
            10..=31 | 127 => 1 + byte.to_string().len(),
            _ => 1,
        })
        .fold(2, usize::saturating_add)
}

/// The kind of a collection whose text is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    List,
    Tuple,
    Set,
}

/// Returns the shape and the handle of `value` when it is a collection.
const fn shape_of(value: Value) -> Option<(Shape, Handle)> {
    match value {
        Value::List(handle) => Some((Shape::List, handle)),
        Value::Tuple(handle) => Some((Shape::Tuple, handle)),
        Value::Set(handle) => Some((Shape::Set, handle)),
        _ => None,
    }
}

impl Vm {
    /// Returns what `tostring` gives for `value`, as a counted reference that the caller owns, for
    /// the running Lua function `caller` or a native function it called: the result of `value`'s
    /// `__tostring`, which must be a string or a number, as PUC-Rio's `luaL_tolstring` accepts
    /// one; a string itself; or a new string of its text, as [`Vm::append_text`] writes it.
    pub(super) fn tostring(&mut self, caller: &Frame, value: Value) -> Result<Value, Error> {
        self.heap
            .metamethod(value, Event::Tostring)
            .and_then(|handler| match (handler, value) {
                (Value::Nil, Value::String(_)) => self.heap.increment(value).map(|()| value),
                (Value::Nil, other) => {
                    let mut text = Vec::new();
                    self.plain_text(caller, other, &mut text)
                        .and_then(|()| self.heap.create_string(&text))
                }
                (handler, _) => self.call_tostring(caller, handler, value),
            })
    }

    /// Appends the text of `value`, which has no `__tostring`: a collection's elements, as
    /// [`Vm::collection_text`] writes them, or any other value's own text.
    fn plain_text(&mut self, caller: &Frame, value: Value, out: &mut Vec<u8>) -> Result<(), Error> {
        match shape_of(value) {
            Some(collection) => self.collection_text(caller, collection, out, &mut Vec::new()),
            None => self.default_text(value, out),
        }
    }

    /// Appends the text of a collection, the `shape` of the object `handle` names, to `out`: its
    /// elements as an f-string's `!r` writes them, between `[` and `]` for a list, `(` and `)` for
    /// a tuple, with a `,` after a lone element, and `set([` and `])` for a set, or `set()` for an
    /// empty one, as Python writes them (ADR-0026). `open` holds the collections whose text is
    /// being written around this one, so one that holds itself writes `[...]`, `(...)`, or
    /// `set(...)` where it repeats.
    ///
    /// Each level of collections counts as a nested call while its text is written, so text more
    /// than 200 levels deep, counting the plain calls around it, raises [`Error::CStackOverflow`]
    /// (ADR-0063). A list's elements are read one at a time, each as it is then, since an
    /// element's `__tostring` may change the list, and a set's members are taken first, as
    /// CPython's `set_repr` does. Each byte counts a work unit, with room made for it under the
    /// memory limit, before it is written.
    fn collection_text(
        &mut self,
        caller: &Frame,
        (shape, handle): (Shape, Handle),
        out: &mut Vec<u8>,
        open: &mut Vec<(Shape, Handle)>,
    ) -> Result<(), Error> {
        let (start, end): (&[u8], &[u8]) = match shape {
            Shape::List => (b"[", b"]"),
            Shape::Tuple => (b"(", b")"),
            Shape::Set => (b"set(", b")"),
        };
        if open.contains(&(shape, handle)) {
            return self.add_text(out, &[start, b"...", end].concat());
        }
        if self.nested >= MAX_NESTED {
            return Err(Error::CStackOverflow);
        }
        let nested = self.nested;
        self.nested += 1;
        open.push((shape, handle));
        let written = if shape == Shape::Set {
            self.members_text(caller, handle, out, open)
        } else {
            self.add_text(out, start)
                .and_then(|()| self.elements_text(caller, handle, shape == Shape::Tuple, out, open))
                .and_then(|()| self.add_text(out, end))
        };
        open.pop();
        self.nested = nested;
        written
    }

    /// Appends the elements of the list or the tuple `sequence` names, separated by `, `, each read
    /// as it is when its turn comes and held while its text is written, and a `,` after the lone
    /// element of a tuple.
    fn elements_text(
        &mut self,
        caller: &Frame,
        sequence: Handle,
        tuple: bool,
        out: &mut Vec<u8>,
        open: &mut Vec<(Shape, Handle)>,
    ) -> Result<(), Error> {
        let mut index = 0;
        let mut written = Ok(());
        while let Some(element) = self
            .heap
            .elements(sequence)
            .ok()
            .and_then(|values| values.get(index).copied())
            .filter(|_| written.is_ok())
        {
            written = self
                .separate(out, index)
                .and_then(|()| self.heap.increment(element))
                .and_then(|()| {
                    let text = self.element_text(caller, element, out, open);
                    self.heap.release(element).and(text)
                });
            index += 1;
        }
        let comma: &[u8] = if tuple && index == 1 { b"," } else { b"" };
        written.and_then(|()| self.add_text(out, comma))
    }

    /// Appends `set([`, the members of the set `set` names, separated by `, `, and `])`, or `set()`
    /// for an empty set. The members are taken, each with a counted reference, before any is
    /// written.
    fn members_text(
        &mut self,
        caller: &Frame,
        set: Handle,
        out: &mut Vec<u8>,
        open: &mut Vec<(Shape, Handle)>,
    ) -> Result<(), Error> {
        let mut members = Vec::new();
        let written = self.take_members(set, &mut members).and_then(|()| {
            if members.is_empty() {
                self.add_text(out, b"set()")
            } else {
                self.add_text(out, b"set([")
                    .and_then(|()| {
                        members.iter().enumerate().try_for_each(|(index, &member)| {
                            self.separate(out, index)
                                .and_then(|()| self.element_text(caller, member, out, open))
                        })
                    })
                    .and_then(|()| self.add_text(out, b"])"))
            }
        });
        members
            .into_iter()
            .fold(written, |done, member| done.and(self.heap.release(member)))
    }

    /// Puts the members of the set `set` names in `members`, in the order `next` visits them, each
    /// with a counted reference that the caller owns.
    fn take_members(&mut self, set: Handle, members: &mut Vec<Value>) -> Result<(), Error> {
        let mut member = Value::Nil;
        loop {
            match self.heap.set_next(set, member) {
                Ok(Some(next)) => {
                    members.push(next);
                    member = next;
                }
                other => return other.map(drop),
            }
        }
    }

    /// Appends the `, ` before element `index` of a collection, which the first goes without.
    fn separate(&mut self, out: &mut Vec<u8>, index: usize) -> Result<(), Error> {
        let separator: &[u8] = if index > 0 { b", " } else { b"" };
        self.add_text(out, separator)
    }

    /// Appends the text of `element` of a collection, as an f-string's `!r` writes it: a string in
    /// quotes, as [`quote`] writes it; a collection's elements, unless its `__tostring` gives its
    /// text; and any other value's text, as `tostring` gives it.
    fn element_text(
        &mut self,
        caller: &Frame,
        element: Value,
        out: &mut Vec<u8>,
        open: &mut Vec<(Shape, Handle)>,
    ) -> Result<(), Error> {
        if let Value::String(handle) = element {
            let len = self.heap.string_bytes(handle).map_or(0, quoted_len);
            return self.make_text_room(out, len).and_then(|()| {
                self.heap
                    .string_bytes(handle)
                    .and_then(|bytes| quote(bytes, out))
            });
        }
        self.heap
            .metamethod(element, Event::Tostring)
            .and_then(|handler| match (handler, shape_of(element)) {
                (Value::Nil, Some(collection)) => {
                    self.collection_text(caller, collection, out, open)
                }
                (Value::Nil, None) => self.own_text(element, out),
                (handler, _) => self
                    .call_tostring(caller, handler, element)
                    .and_then(|text| {
                        let written = self.own_text(text, out);
                        self.heap.release(text).and(written)
                    }),
            })
    }

    /// Appends the text of `value`, which isn't a collection, without its `__tostring`, as
    /// [`Vm::default_text`] writes it, to the text of a collection, counting its bytes.
    fn own_text(&mut self, value: Value, out: &mut Vec<u8>) -> Result<(), Error> {
        let mut text = Vec::new();
        self.default_text(value, &mut text)
            .and_then(|()| self.add_text(out, &text))
    }

    /// Appends `bytes` to the text of a collection, `out`, after counting a work unit for each and
    /// making room for the text with them under the memory limit.
    fn add_text(&mut self, out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Error> {
        self.make_text_room(out, bytes.len())
            .and_then(|()| extend(out, bytes))
    }

    /// Counts a work unit for each of `more` bytes about to be added to `out`, and makes room
    /// under the memory limit for `out` with them, so that a collection's text stops at either
    /// limit before it is written (ADR-0060).
    fn make_text_room(&mut self, out: &[u8], more: usize) -> Result<(), Error> {
        let total = u64::try_from(out.len().saturating_add(more)).unwrap_or(u64::MAX);
        self.heap
            .spend(more)
            .and_then(|()| self.heap.make_room(total))
    }

    /// Appends the text of `value` to `out`, as `tostring` gives it, for the running Lua function
    /// `caller` or a native function it called.
    pub(super) fn append_text(
        &mut self,
        caller: &Frame,
        value: Value,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        self.heap
            .metamethod(value, Event::Tostring)
            .and_then(|handler| {
                if handler == Value::Nil {
                    self.plain_text(caller, value, out)
                } else {
                    self.call_tostring(caller, handler, value).and_then(|text| {
                        let appended = self.default_text(text, out);
                        appended.and(self.heap.release(text))
                    })
                }
            })
    }

    /// Calls `handler`, the `__tostring` of `value`, by a plain call, and returns its first result,
    /// a counted reference that the caller owns, which must be a string or a number.
    fn call_tostring(
        &mut self,
        caller: &Frame,
        handler: Value,
        value: Value,
    ) -> Result<Value, Error> {
        self.plain_call(caller, handler, &[value])
            .and_then(|results| self.keep_first(results))
            .and_then(|first| match first {
                Value::String(_) | Value::Integer(_) | Value::Float(_) => Ok(first),
                other => self.heap.release(other).and(Err(Error::TostringNotString)),
            })
    }

    /// Appends the text of `value` without its `__tostring`: a string's bytes, `nil`, `true`,
    /// `false`, or a number's text, or for a table, a function, a userdata, or a thread, its
    /// metatable's `__name` when that is a string, or its type, then `: #` and its object ID. No
    /// caller passes a collection, whose elements [`Vm::collection_text`] writes; one would be
    /// named as a table is.
    fn default_text(&mut self, value: Value, out: &mut Vec<u8>) -> Result<(), Error> {
        match value {
            Value::String(handle) => self
                .heap
                .string_bytes(handle)
                .and_then(|bytes| extend(out, bytes)),
            Value::Nil | Value::Unassigned => extend(out, b"nil"),
            Value::Boolean(truth) => extend(out, if truth { b"true" } else { b"false" }),
            Value::Integer(_) | Value::Float(_) => {
                extend(out, number::text(value).unwrap_or_default().as_bytes())
            }
            Value::Table(_)
            | Value::List(_)
            | Value::Tuple(_)
            | Value::Set(_)
            | Value::Function(_)
            | Value::Native(_)
            | Value::Userdata(_)
            | Value::Thread(_) => self
                .heap
                .metamethod(value, Event::Name)
                .and_then(|name| {
                    if let Value::String(handle) = name {
                        self.heap
                            .string_bytes(handle)
                            .and_then(|bytes| extend(out, bytes))
                    } else {
                        extend(out, value.type_name().as_bytes())
                    }
                })
                .and_then(|()| self.heap.object_id(value))
                .and_then(|id| extend(out, format!(": #{}", id.unwrap_or_default()).as_bytes())),
        }
    }

    /// Runs `JOIN`: puts in register `first` one string, the text of each of the `count` registers
    /// from `first`, joined in order. A string is written as its bytes, since the text between an
    /// f-string's fields is a string too, and any other value as `tostring` gives it.
    pub(super) fn join(&mut self, frame: &Frame, first: u8, count: u8) -> Result<(), Error> {
        let start = super::interpreter::slot(frame, first);
        // A lone string is its own text, so the `JOIN` the compiler adds after an f-string's field
        // keeps it (ADR-0061).
        if count == 1 && matches!(self.stack.get(start), Value::String(_)) {
            return Ok(());
        }
        let mut joined = Vec::new();
        (0..usize::from(count))
            .try_for_each(|index| match self.stack.get(start + index) {
                Value::String(handle) => self
                    .heap
                    .string_bytes(handle)
                    .and_then(|bytes| extend(&mut joined, bytes)),
                other => self.append_text(frame, other, &mut joined),
            })
            .and_then(|()| self.heap.create_string(&joined))
            .and_then(|string| self.put(start, string))
    }

    /// Runs `REPR`: puts in register `dst` the text an f-string field's `!r` writes for register
    /// `src`: a string quoted, as `string.format("%q")` quotes it, and any other value's text, as
    /// `tostring` gives it.
    pub(super) fn repr(&mut self, frame: &Frame, dst: u8, src: u8) -> Result<(), Error> {
        let mut text = Vec::new();
        let written = match self.register(frame, src) {
            Value::String(handle) => self
                .heap
                .string_bytes(handle)
                .and_then(|bytes| quote(bytes, &mut text)),
            other => self.append_text(frame, other, &mut text),
        };
        written
            .and_then(|()| self.heap.create_string(&text))
            .and_then(|string| self.put(super::interpreter::slot(frame, dst), string))
    }

    /// Returns what `format(value, spec)` gives, as a counted reference that the caller owns, for
    /// the running Lua function `caller` or a native function it called, which is what an f-string
    /// field with that spec writes (ADR-0026, ADR-0061). With no spec, as for a field with none, it
    /// is what `tostring` gives. With a spec, even an empty one, it is the first result of
    /// `value`'s `__format`, called by a plain call with `value` and the spec, which must be a
    /// string; for a number or a string, its text by Python's format specification mini-language;
    /// and for an empty spec on any other value, what `tostring` gives.
    ///
    /// Each byte of a number's or a string's text counts as a work unit, and room is made for the
    /// text under the memory limit, before the text is written, as the sandbox spec's "Limits"
    /// asks.
    pub(super) fn format(
        &mut self,
        caller: &Frame,
        value: Value,
        spec: Option<Handle>,
    ) -> Result<Value, Error> {
        let Some(spec) = spec else {
            return self.tostring(caller, value);
        };
        self.heap
            .metamethod(value, Event::Format)
            .and_then(|handler| match handler {
                Value::Nil => self.format_itself(caller, value, spec),
                handler => self.call_format(caller, handler, value, spec),
            })
    }

    /// Calls `handler`, the `__format` of `value`, by a plain call with `value` and `spec`, and
    /// returns its first result, a counted reference that the caller owns, which must be a string.
    /// The register or the argument that holds `spec` keeps it alive through the call.
    fn call_format(
        &mut self,
        caller: &Frame,
        handler: Value,
        value: Value,
        spec: Handle,
    ) -> Result<Value, Error> {
        self.plain_call(caller, handler, &[value, Value::String(spec)])
            .and_then(|results| self.keep_first(results))
            .and_then(|first| match first {
                Value::String(_) => Ok(first),
                other => self.heap.release(other).and(Err(Error::FormatNotString)),
            })
    }

    /// Formats `value`, which has no `__format`, by `spec`, as [`Vm::format`] describes.
    fn format_itself(
        &mut self,
        caller: &Frame,
        value: Value,
        spec: Handle,
    ) -> Result<Value, Error> {
        match self.with_formatted(value, spec, |formatted| formatted.len())? {
            None => self.tostring(caller, value),
            Some(len) => {
                let len = len
                    .and_then(|len| usize::try_from(len).ok())
                    .ok_or(Error::OutOfMemory)?;
                self.heap.spend(len)?;
                self.heap
                    .make_room(u64::try_from(len).unwrap_or(u64::MAX))?;
                let mut text = Vec::new();
                text.try_reserve_exact(len)?;
                self.with_formatted(value, spec, |formatted| formatted.write(&mut text))
                    .and_then(|_| self.heap.create_string(&text))
            }
        }
    }

    /// Runs `task` on the text of `value`, a number or a string, by `spec`, and returns what it
    /// returns, or `None` when that text is what `tostring` gives: for an empty spec, or for
    /// another value with an empty spec.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FormatSpec`] for a spec the mini-language refuses, and
    /// [`Error::Format`] for a spec on a value that isn't a number or a string.
    fn with_formatted<T>(
        &self,
        value: Value,
        spec: Handle,
        task: impl FnOnce(&Formatted<'_>) -> T,
    ) -> Result<Option<T>, Error> {
        let subject = match value {
            Value::String(handle) => self
                .heap
                .string_bytes(handle)
                .map(Subject::String)
                .map(Some),
            other => Ok(Subject::of_number(other)),
        };
        let spec = self.heap.string_bytes(spec);
        spec.and_then(|spec| {
            subject.and_then(|subject| match subject {
                Some(subject) => format::format(subject, spec)
                    .map(|formatted| formatted.as_ref().map(task))
                    .map_err(|message| Error::FormatSpec(message.into_boxed_slice())),
                None if spec.is_empty() => Ok(None),
                None => Err(Error::Format(value.type_name())),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quoted(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        quote(bytes, &mut out).unwrap();
        out
    }

    #[test]
    fn the_quoted_length_is_the_length_of_the_quoted_text() {
        for byte in 0..=u8::MAX {
            for bytes in [&[byte][..], &[byte, b'7'], &[byte, b'x'], &[b'a', byte]] {
                assert_eq!(quoted_len(bytes), quoted(bytes).len(), "{bytes:?}");
            }
        }
        assert_eq!(quoted_len(b""), 2);
    }

    #[test]
    fn quoting_escapes_quotes_backslashes_line_feeds_and_control_bytes() {
        assert_eq!(quoted(b"Ada"), b"\"Ada\"");
        assert_eq!(quoted(b"say \"hi\"\\"), b"\"say \\\"hi\\\"\\\\\"");
        assert_eq!(quoted(b"a\nb"), b"\"a\\\nb\"");
        assert_eq!(quoted(b"\r\t\x7f"), b"\"\\13\\9\\127\"");
        assert_eq!(quoted(b"\x001"), b"\"\\0001\"");
        assert_eq!(quoted(b"\x01a"), b"\"\\1a\"");
        assert_eq!(quoted("é\u{80}".as_bytes()), "\"é\u{80}\"".as_bytes());
        assert_eq!(quoted(b""), b"\"\"");
    }
}
