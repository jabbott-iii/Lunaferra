//! The pattern matcher of §6.4.1 of the Lua 5.5 manual, which `string.find`, `string.match`,
//! `string.gmatch`, and `string.gsub` share. It matches as PUC-Rio Lua 5.5.1's matcher does: the
//! same classes, the same backtracking, the same limit of 200 nested matches, and the same errors,
//! word for word. Lunaferra's code is its own, written from what PUC-Rio's does (ADR-0002).
//!
//! It is a module of its own because it works on bytes alone, apart from the heap: the string
//! functions hand it a subject and a pattern, and turn what it finds into Lua values. A matcher
//! counts steps in proportion to the work it does: one each time it tries a pattern item, one for
//! each byte of a single-character class each time it tests a byte against it, so that a long
//! `[set]` costs its length, and one for each byte that `%b`, a back reference, a plain search, or
//! the check for special bytes reads. It stops once its steps pass the budget it was given, so
//! that the instruction limit stops a pattern that backtracks without end (ADR-0060).
//!
//! As in PUC-Rio, a position past the end of the subject or the pattern reads as the byte 0, the
//! terminator that C strings end with, so a pattern that ends early fails as it fails there.

use std::ops::Range;

/// The most captures a pattern can make: PUC-Rio's `LUA_MAXCAPTURES`.
const MAX_CAPTURES: usize = 32;

/// The most matches that can nest at once, one inside another: PUC-Rio's `MAXCCALLS`.
const MAX_DEPTH: u32 = 200;

/// The escape character of patterns: PUC-Rio's `L_ESC`.
const ESCAPE: u8 = b'%';

/// The bytes that make a pattern more than plain text: PUC-Rio's `SPECIALS`.
const SPECIALS: &[u8] = b"^$*+?.([%-";

/// Why a match stopped before it found its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// The pattern ends with `%`.
    EndsWithEscape,
    /// A `[` set has no `]`.
    MissingBracket,
    /// `%b` has fewer than two characters after it.
    MissingBalanceArguments,
    /// `%f` has no `[` after it.
    MissingFrontierSet,
    /// A back reference or a replacement names a capture that doesn't exist or isn't closed:
    /// `%` and the digit it wrote.
    InvalidCaptureIndex(u8),
    /// A `)` closes no capture.
    InvalidPatternCapture,
    /// The pattern opens more than 32 captures.
    TooManyCaptures,
    /// Matches nest more than 200 deep.
    TooComplex,
    /// A capture that the result needs was never closed.
    UnfinishedCapture,
    /// The matcher took more steps than its budget allows.
    OutOfSteps,
}

impl Stop {
    /// Returns PUC-Rio's message for the stop, or `None` for [`Stop::OutOfSteps`], which is the
    /// instruction limit's to report.
    pub(crate) fn message(self) -> Option<Vec<u8>> {
        let text: &[u8] = match self {
            Self::EndsWithEscape => b"malformed pattern (ends with '%')",
            Self::MissingBracket => b"malformed pattern (missing ']')",
            Self::MissingBalanceArguments => b"malformed pattern (missing arguments to '%b')",
            Self::MissingFrontierSet => b"missing '[' after '%f' in pattern",
            Self::InvalidCaptureIndex(digit) => {
                return Some([&b"invalid capture index %"[..], &[digit]].concat());
            }
            Self::InvalidPatternCapture => b"invalid pattern capture",
            Self::TooManyCaptures => b"too many captures",
            Self::TooComplex => b"pattern too complex",
            Self::UnfinishedCapture => b"unfinished capture",
            Self::OutOfSteps => return None,
        };
        Some(text.to_vec())
    }
}

/// What a capture holds so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Extent {
    /// The capture is open: its `)` hasn't matched yet.
    Open,
    /// A position capture, `()`.
    Position,
    /// A closed capture of this many bytes.
    Closed(usize),
}

/// A capture: where it starts in the subject, and what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Capture {
    start: usize,
    extent: Extent,
}

/// What one capture gives: a piece of the subject, or a position in it, counted from 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Piece {
    /// The bytes of the subject in this range.
    Text(Range<usize>),
    /// A position capture's position.
    Position(usize),
}

/// The captures of one match, kept after the matcher is gone, with the range of the whole match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Captures {
    list: Vec<Capture>,
    whole: Range<usize>,
}

impl Captures {
    /// Returns capture `i`, counted from 0, or the whole match for 0 when the pattern made no
    /// captures, as PUC-Rio's `get_onecapture` gives it.
    ///
    /// # Errors
    ///
    /// Returns [`Stop::InvalidCaptureIndex`] for any other capture that doesn't exist, and
    /// [`Stop::UnfinishedCapture`] for one that was never closed.
    pub(crate) fn get(&self, i: usize) -> Result<Piece, Stop> {
        match self.list.get(i) {
            None if i == 0 => Ok(Piece::Text(self.whole.clone())),
            None => Err(Stop::InvalidCaptureIndex(digit(i + 1))),
            Some(capture) => match capture.extent {
                Extent::Open => Err(Stop::UnfinishedCapture),
                Extent::Position => Ok(Piece::Position(capture.start)),
                Extent::Closed(len) => Ok(Piece::Text(capture.start..capture.start + len)),
            },
        }
    }

    /// Returns every capture, as PUC-Rio's `push_captures` gives them after `string.find`'s
    /// bounds.
    ///
    /// # Errors
    ///
    /// Returns [`Stop::UnfinishedCapture`] for a capture that was never closed.
    pub(crate) fn all(&self) -> Result<Vec<Piece>, Stop> {
        (0..self.list.len()).map(|i| self.get(i)).collect()
    }

    /// Returns every capture, or the whole match when the pattern made none, as PUC-Rio's
    /// `push_captures` gives them to `string.match`, `string.gmatch`, and a replacement function.
    ///
    /// # Errors
    ///
    /// Returns [`Stop::UnfinishedCapture`] for a capture that was never closed.
    pub(crate) fn all_or_whole(&self) -> Result<Vec<Piece>, Stop> {
        (0..self.list.len().max(1)).map(|i| self.get(i)).collect()
    }
}

/// A match: where it starts and ends in the subject, and its captures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Match {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) captures: Captures,
}

/// Returns the digit that writes `n`, a number from 0 to 9, as a capture index's message names it.
fn digit(n: usize) -> u8 {
    b"0123456789".get(n).copied().unwrap_or(b'?')
}

/// Returns whether `c` is in the class that `class` names, as PUC-Rio's `match_class` decides with
/// the C library's classes in the "C" locale: a lowercase letter names a class, its uppercase the
/// class's complement, and any other byte stands for itself.
fn in_class(c: u8, class: u8) -> bool {
    let found = match class.to_ascii_lowercase() {
        b'a' => c.is_ascii_alphabetic(),
        b'c' => c.is_ascii_control(),
        b'd' => c.is_ascii_digit(),
        b'g' => c.is_ascii_graphic(),
        b'l' => c.is_ascii_lowercase(),
        b'p' => c.is_ascii_punctuation(),
        b's' => matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'),
        b'u' => c.is_ascii_uppercase(),
        b'w' => c.is_ascii_alphanumeric(),
        b'x' => c.is_ascii_hexdigit(),
        b'z' => c == 0,
        _ => return class == c,
    };
    found == class.is_ascii_lowercase()
}

/// A pattern matcher over one subject and one pattern, with the captures of the match it is trying
/// and the steps it has taken.
#[derive(Debug)]
pub(crate) struct Matcher<'a> {
    subject: &'a [u8],
    pattern: &'a [u8],
    /// Whether a search tries its first start alone, after [`Matcher::strip_anchor`] took a `^`
    /// off the pattern.
    anchored: bool,
    /// How many more matches may nest inside the running ones.
    depth: u32,
    /// The captures made so far, finished or not.
    level: usize,
    captures: [Capture; MAX_CAPTURES],
    steps: u64,
    budget: u64,
}

impl<'a> Matcher<'a> {
    /// Returns a matcher of `pattern` in `subject`, which stops once it has taken more than
    /// `budget` steps.
    pub(crate) const fn new(subject: &'a [u8], pattern: &'a [u8], budget: u64) -> Self {
        Self {
            subject,
            pattern,
            anchored: false,
            depth: MAX_DEPTH,
            level: 0,
            captures: [Capture {
                start: 0,
                extent: Extent::Open,
            }; MAX_CAPTURES],
            steps: 0,
            budget,
        }
    }

    /// Returns the steps the matcher has taken, as the module's docs count them.
    pub(crate) const fn steps(&self) -> u64 {
        self.steps
    }

    /// Takes a leading `^` off the pattern, as `string.find`, `string.match`, and `string.gsub`
    /// read it, so that a search tries its first start alone, and returns whether there was one.
    /// `string.gmatch` leaves it, as a byte to match.
    pub(crate) fn strip_anchor(&mut self) -> bool {
        if let Some(rest) = self.pattern.strip_prefix(b"^") {
            self.pattern = rest;
            self.anchored = true;
        }
        self.anchored
    }

    /// Returns whether the pattern has none of the bytes that make it more than plain text, so
    /// that `string.find` searches for it as plain text, as PUC-Rio's `nospecials` decides,
    /// counting a step for each byte it checks.
    pub(crate) fn is_plain(&mut self) -> Result<bool, Stop> {
        let special = self.pattern.iter().position(|byte| SPECIALS.contains(byte));
        self.take(special.map_or(self.pattern.len(), |at| at + 1))?;
        Ok(special.is_none())
    }

    /// Returns the match from `start` to `end`, with the captures of the last attempt.
    fn found(&self, start: usize, end: usize) -> Match {
        Match {
            start,
            end,
            captures: Captures {
                list: self.captures[..self.level].to_vec(),
                whole: start..end,
            },
        }
    }

    /// Matches the pattern at `start` in the subject alone, with no captures yet, and returns
    /// where the match ends, or `None` when there is none there.
    pub(crate) fn attempt(&mut self, start: usize) -> Result<Option<usize>, Stop> {
        self.depth = MAX_DEPTH;
        self.level = 0;
        self.item(start, 0)
    }

    /// Returns the first match that starts at `from` or after it and whose end isn't `skip`, or
    /// only one that starts at `from` when the pattern had an anchor. It tries each start up to the
    /// subject's end, which an empty match can take, as `string.find` and `string.gmatch` do.
    pub(crate) fn search(
        &mut self,
        from: usize,
        skip: Option<usize>,
    ) -> Result<Option<Match>, Stop> {
        let mut start = from;
        while start <= self.subject.len() {
            match self.attempt(start)? {
                Some(end) if Some(end) != skip => return Ok(Some(self.found(start, end))),
                _ if self.anchored => return Ok(None),
                _ => start += 1,
            }
        }
        Ok(None)
    }

    /// Returns the first match of the pattern as plain text in the subject at `from` or after it,
    /// as PUC-Rio's `lmemfind` finds it, counting a step for each byte it compares.
    pub(crate) fn search_plain(&mut self, from: usize) -> Result<Option<Match>, Stop> {
        let needle = self.pattern;
        let Some(last) = self.subject.len().checked_sub(needle.len()) else {
            return Ok(None);
        };
        for start in from..=last {
            let compared = self.subject[start..]
                .iter()
                .zip(needle)
                .take_while(|(a, b)| a == b)
                .count();
            if compared == needle.len() {
                self.take(compared)?;
                return Ok(Some(self.found(start, start + compared)));
            }
            self.take(compared + 1)?;
        }
        Ok(None)
    }

    /// Counts `steps` more steps, or stops with [`Stop::OutOfSteps`] once they pass the budget.
    fn take(&mut self, steps: usize) -> Result<(), Stop> {
        self.steps = self
            .steps
            .saturating_add(u64::try_from(steps).unwrap_or(u64::MAX));
        if self.steps > self.budget {
            Err(Stop::OutOfSteps)
        } else {
            Ok(())
        }
    }

    /// Returns the subject's byte at `at`, or 0 past its end.
    fn subject_at(&self, at: usize) -> u8 {
        self.subject.get(at).copied().unwrap_or(0)
    }

    /// Returns the pattern's byte at `at`, or 0 past its end.
    fn pattern_at(&self, at: usize) -> u8 {
        self.pattern.get(at).copied().unwrap_or(0)
    }

    /// Matches the pattern from `p` at `s`, as PUC-Rio's `match` does, and returns where the match
    /// ends. Each call nests one level deeper, and the 201st level stops with
    /// [`Stop::TooComplex`]; an item that ends its match with the rest of the pattern loops
    /// instead, as PUC-Rio's `goto init` does.
    fn item(&mut self, mut s: usize, mut p: usize) -> Result<Option<usize>, Stop> {
        if self.depth == 0 {
            return Err(Stop::TooComplex);
        }
        self.depth -= 1;
        let end = loop {
            self.take(1)?;
            if p == self.pattern.len() {
                break Some(s);
            }
            match (self.pattern[p], self.pattern_at(p + 1)) {
                (b'(', b')') => break self.start_capture(s, p + 2, Extent::Position)?,
                (b'(', _) => break self.start_capture(s, p + 1, Extent::Open)?,
                (b')', _) => break self.end_capture(s, p + 1)?,
                (b'$', _) if p + 1 == self.pattern.len() => {
                    break (s == self.subject.len()).then_some(s);
                }
                (ESCAPE, b'b') => match self.balance(s, p + 2)? {
                    Some(after) => (s, p) = (after, p + 4),
                    None => break None,
                },
                (ESCAPE, b'f') => match self.frontier(s, p + 2)? {
                    Some(after) => p = after,
                    None => break None,
                },
                (ESCAPE, digit @ b'0'..=b'9') => match self.back_reference(s, digit)? {
                    Some(after) => (s, p) = (after, p + 2),
                    None => break None,
                },
                _ => {
                    let ep = self.class_end(p)?;
                    self.take(ep - p)?;
                    let suffix = self.pattern_at(ep);
                    if !self.single(s, p, ep) {
                        if matches!(suffix, b'*' | b'?' | b'-') {
                            p = ep + 1;
                            continue;
                        }
                        break None;
                    }
                    match suffix {
                        b'?' => match self.item(s + 1, ep + 1)? {
                            Some(end) => break Some(end),
                            None => p = ep + 1,
                        },
                        b'+' => break self.longest(s + 1, p, ep)?,
                        b'*' => break self.longest(s, p, ep)?,
                        b'-' => break self.shortest(s, p, ep)?,
                        _ => (s, p) = (s + 1, ep),
                    }
                }
            }
        };
        self.depth += 1;
        Ok(end)
    }

    /// Returns where the single-character class that starts at `p` ends, as PUC-Rio's `classend`
    /// finds it: after the escaped byte of `%x`, after the `]` of a set, or after the byte itself.
    fn class_end(&self, p: usize) -> Result<usize, Stop> {
        let mut at = p + 1;
        match self.pattern[p] {
            ESCAPE if at == self.pattern.len() => Err(Stop::EndsWithEscape),
            ESCAPE => Ok(at + 1),
            b'[' => {
                if self.pattern_at(at) == b'^' {
                    at += 1;
                }
                // The first byte of the set is part of it even when it is `]`.
                loop {
                    if at == self.pattern.len() {
                        return Err(Stop::MissingBracket);
                    }
                    let byte = self.pattern[at];
                    at += 1;
                    if byte == ESCAPE && at < self.pattern.len() {
                        at += 1;
                    }
                    if self.pattern_at(at) == b']' {
                        return Ok(at + 1);
                    }
                }
            }
            _ => Ok(at),
        }
    }

    /// Returns whether the subject's byte at `s` matches the class from `p` to `ep`, as PUC-Rio's
    /// `singlematch` decides: never past the subject's end.
    fn single(&self, s: usize, p: usize, ep: usize) -> bool {
        let Some(&c) = self.subject.get(s) else {
            return false;
        };
        match self.pattern[p] {
            b'.' => true,
            ESCAPE => in_class(c, self.pattern_at(p + 1)),
            b'[' => self.in_set(c, p, ep - 1),
            other => other == c,
        }
    }

    /// Returns whether `c` is in the set from the `[` at `p` to the `]` at `end`, as PUC-Rio's
    /// `matchbracketclass` decides: `^` first makes it the set's complement, `%x` names a class,
    /// and `a-z` a range.
    fn in_set(&self, c: u8, mut p: usize, end: usize) -> bool {
        let mut inside = true;
        if self.pattern_at(p + 1) == b'^' {
            inside = false;
            p += 1;
        }
        p += 1;
        while p < end {
            let byte = self.pattern[p];
            if byte == ESCAPE {
                p += 1;
                if in_class(c, self.pattern_at(p)) {
                    return inside;
                }
            } else if self.pattern_at(p + 1) == b'-' && p + 2 < end {
                if (byte..=self.pattern[p + 2]).contains(&c) {
                    return inside;
                }
                p += 2;
            } else if byte == c {
                return inside;
            }
            p += 1;
        }
        !inside
    }

    /// Matches `%b` with the two bytes at `p`, at `s`: a run that starts with the first, ends with
    /// the second, and holds as many of each between them, as PUC-Rio's `matchbalance` does.
    fn balance(&mut self, s: usize, p: usize) -> Result<Option<usize>, Stop> {
        if p + 1 >= self.pattern.len() {
            return Err(Stop::MissingBalanceArguments);
        }
        let (open, close) = (self.pattern[p], self.pattern[p + 1]);
        if self.subject.get(s) != Some(&open) {
            return Ok(None);
        }
        let mut depth = 1_usize;
        for (at, &byte) in self.subject.iter().enumerate().skip(s + 1) {
            self.take(1)?;
            if byte == close {
                depth -= 1;
                if depth == 0 {
                    return Ok(Some(at + 1));
                }
            } else if byte == open {
                depth += 1;
            }
        }
        Ok(None)
    }

    /// Matches `%f` with the set at `p`, at `s`: the byte before `s`, or 0 at the start, isn't in
    /// the set, and the byte at `s`, or 0 at the end, is. Returns where the set ends.
    fn frontier(&mut self, s: usize, p: usize) -> Result<Option<usize>, Stop> {
        if self.pattern_at(p) != b'[' {
            return Err(Stop::MissingFrontierSet);
        }
        let ep = self.class_end(p)?;
        self.take(ep - p)?;
        let previous = s.checked_sub(1).map_or(0, |at| self.subject[at]);
        let found = !self.in_set(previous, p, ep - 1) && self.in_set(self.subject_at(s), p, ep - 1);
        Ok(found.then_some(ep))
    }

    /// Matches `%1` to `%9`, a back reference to the capture `digit` names, at `s`: the same bytes
    /// again. A position capture never matches, as in PUC-Rio.
    fn back_reference(&mut self, s: usize, digit: u8) -> Result<Option<usize>, Stop> {
        let index = usize::from(digit).wrapping_sub(usize::from(b'1'));
        let capture = self
            .captures
            .get(index)
            .filter(|capture| index < self.level && capture.extent != Extent::Open)
            .ok_or(Stop::InvalidCaptureIndex(digit))?;
        let Extent::Closed(len) = capture.extent else {
            return Ok(None);
        };
        let start = capture.start;
        let same = self
            .subject
            .get(s..s.saturating_add(len))
            .is_some_and(|here| here == &self.subject[start..start + len]);
        self.take(len)?;
        Ok(same.then_some(s + len))
    }

    /// Opens capture number `level` at `s`, with `extent`, and matches the rest of the pattern from
    /// `p`; takes the capture back when that fails.
    fn start_capture(&mut self, s: usize, p: usize, extent: Extent) -> Result<Option<usize>, Stop> {
        let level = self.level;
        let place = self.captures.get_mut(level).ok_or(Stop::TooManyCaptures)?;
        *place = Capture { start: s, extent };
        self.level = level + 1;
        let end = self.item(s, p)?;
        if end.is_none() {
            self.level = level;
        }
        Ok(end)
    }

    /// Closes the last capture still open at `s`, and matches the rest of the pattern from `p`;
    /// opens it again when that fails.
    fn end_capture(&mut self, s: usize, p: usize) -> Result<Option<usize>, Stop> {
        let open = self.captures[..self.level]
            .iter()
            .rposition(|capture| capture.extent == Extent::Open)
            .ok_or(Stop::InvalidPatternCapture)?;
        let start = self.captures[open].start;
        self.captures[open].extent = Extent::Closed(s - start);
        let end = self.item(s, p)?;
        if end.is_none() {
            self.captures[open].extent = Extent::Open;
        }
        Ok(end)
    }

    /// Matches as many repetitions of the class from `p` to `ep` at `s` as there are, then the rest
    /// of the pattern after them, giving one back at a time until the rest matches, as PUC-Rio's
    /// `max_expand` does for `*` and `+`.
    fn longest(&mut self, s: usize, p: usize, ep: usize) -> Result<Option<usize>, Stop> {
        let mut count = 0;
        while self.single(s + count, p, ep) {
            self.take(ep - p)?;
            count += 1;
        }
        loop {
            if let Some(end) = self.item(s + count, ep + 1)? {
                return Ok(Some(end));
            }
            let Some(fewer) = count.checked_sub(1) else {
                return Ok(None);
            };
            count = fewer;
        }
    }

    /// Matches as few repetitions of the class from `p` to `ep` at `s` as the rest of the pattern
    /// allows, one more at a time, as PUC-Rio's `min_expand` does for `-`.
    fn shortest(&mut self, mut s: usize, p: usize, ep: usize) -> Result<Option<usize>, Stop> {
        loop {
            if let Some(end) = self.item(s, ep + 1)? {
                return Ok(Some(end));
            }
            self.take(ep - p)?;
            if !self.single(s, p, ep) {
                return Ok(None);
            }
            s += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the start and end of the first match of `pattern` in `subject`, unanchored, with an
    /// unlimited budget.
    fn find(subject: &str, pattern: &str) -> Result<Option<(usize, usize)>, Stop> {
        Matcher::new(subject.as_bytes(), pattern.as_bytes(), u64::MAX)
            .search(0, None)
            .map(|found| found.map(|found| (found.start, found.end)))
    }

    /// Returns the text of each capture of the first match of `pattern` in `subject`, with a
    /// position as its number, or the whole match when there are none.
    fn captures(subject: &str, pattern: &str) -> Result<Vec<String>, Stop> {
        let mut matcher = Matcher::new(subject.as_bytes(), pattern.as_bytes(), u64::MAX);
        let found = matcher
            .search(0, None)
            .and_then(|found| found.ok_or(Stop::InvalidPatternCapture))?;
        let pieces = found.captures.all_or_whole()?;
        Ok(pieces
            .into_iter()
            .map(|piece| match piece {
                Piece::Text(range) => subject[range].to_owned(),
                Piece::Position(at) => at.to_string(),
            })
            .collect())
    }

    #[test]
    fn each_class_holds_the_c_library_s_bytes_in_the_c_locale() {
        let members =
            |class: u8| -> Vec<u8> { (0..=255).filter(|&c| in_class(c, class)).collect() };
        assert_eq!(members(b'd'), b"0123456789");
        assert_eq!(members(b'x'), b"0123456789ABCDEFabcdef");
        assert_eq!(members(b's'), b"\t\n\x0b\x0c\r ");
        assert_eq!(members(b'c').len(), 33);
        assert_eq!(members(b'p').len(), 32);
        assert_eq!(members(b'g').len(), 94);
        assert_eq!(members(b'a').len(), 52);
        assert_eq!(members(b'w').len(), 62);
        assert_eq!(members(b'l'), b"abcdefghijklmnopqrstuvwxyz");
        assert_eq!(members(b'u'), b"ABCDEFGHIJKLMNOPQRSTUVWXYZ");
        assert_eq!(members(b'z'), [0]);
        assert_eq!(members(b'D').len(), 246);
        assert_eq!(members(b'.'), b".");
        assert_eq!(members(b'B'), b"B");
    }

    #[test]
    fn a_pattern_without_special_bytes_is_plain_text_and_the_check_counts_what_it_reads() {
        let mut plain = Matcher::new(b"", b"hello world\0", u64::MAX);
        assert_eq!(plain.is_plain(), Ok(true));
        assert_eq!(plain.steps(), 12);
        assert_eq!(Matcher::new(b"", b"", u64::MAX).is_plain(), Ok(true));
        for &special in SPECIALS {
            let pattern = [b'a', special, b'b'];
            let mut matcher = Matcher::new(b"", &pattern, u64::MAX);
            assert_eq!(matcher.is_plain(), Ok(false));
            assert_eq!(
                matcher.steps(),
                2,
                "the check stops at the first special byte"
            );
        }
        assert_eq!(
            Matcher::new(b"", b"abc", 2).is_plain(),
            Err(Stop::OutOfSteps)
        );
    }

    #[test]
    fn an_anchor_ties_a_search_to_its_start_only_once_taken_off() {
        let mut matcher = Matcher::new(b"a^b", b"^b", u64::MAX);
        assert_eq!(
            matcher
                .search(0, None)
                .map(|found| found.map(|found| found.start)),
            Ok(Some(1))
        );
        assert!(matcher.strip_anchor());
        assert!(matcher.strip_anchor(), "a second call keeps the anchor");
        assert_eq!(matcher.search(0, None), Ok(None));
        assert_eq!(
            matcher
                .search(2, None)
                .map(|found| found.map(|found| found.start)),
            Ok(Some(2))
        );
        assert!(!Matcher::new(b"", b"b^", u64::MAX).strip_anchor());
    }

    #[test]
    fn single_items_and_repetitions_match_as_in_puc_rio() {
        assert_eq!(find("hello", "l+"), Ok(Some((2, 4))));
        assert_eq!(find("hello", "l*"), Ok(Some((0, 0))));
        assert_eq!(find("hello", "xl-o"), Ok(None));
        // `a-` takes one more `a` each time `b` doesn't follow, until `c` ends the `a`s.
        assert_eq!(find("aac", "a-b"), Ok(None));
        assert_eq!(find("hello", "e.-o"), Ok(Some((1, 5))));
        assert_eq!(find("hello", "h?e"), Ok(Some((0, 2))));
        assert_eq!(find("ello", "h?e"), Ok(Some((0, 1))));
        assert_eq!(find("hello", "x?y"), Ok(None));
        assert_eq!(find("hello", "%a+$"), Ok(Some((0, 5))));
        assert_eq!(find("hello!", "o$"), Ok(None));
        assert_eq!(find("a$b", "$b"), Ok(Some((1, 3))));
        assert_eq!(find("aaa", "a-$"), Ok(Some((0, 3))));
        assert_eq!(find("abc", "[a-b]+"), Ok(Some((0, 2))));
        assert_eq!(find("abc", "[^a]"), Ok(Some((1, 2))));
        assert_eq!(find("a]b", "[]]"), Ok(Some((1, 2))));
        assert_eq!(find("a-b", "[a-]"), Ok(Some((0, 1))));
        assert_eq!(find("x%y", "[%%]"), Ok(Some((1, 2))));
        assert_eq!(find("x5y", "[%d]"), Ok(Some((1, 2))));
        assert_eq!(find("x5y", "[^%a]"), Ok(Some((1, 2))));
        assert_eq!(find("", "a*"), Ok(Some((0, 0))));
        assert_eq!(find("", "a"), Ok(None));
    }

    #[test]
    fn captures_give_their_text_their_positions_and_the_whole_match() {
        assert_eq!(
            captures("key = value", "(%w+)%s*=%s*(%w+)"),
            Ok(vec!["key".into(), "value".into()])
        );
        assert_eq!(
            captures("hello", "()ll()"),
            Ok(vec!["2".into(), "4".into()])
        );
        assert_eq!(captures("hello", "ll"), Ok(vec!["ll".into()]));
        assert_eq!(captures("abab", "(ab)%1"), Ok(vec!["ab".into()]));
        assert_eq!(captures("abac", "(ab)%1"), Err(Stop::InvalidPatternCapture));
        assert_eq!(captures("a", "(a"), Err(Stop::UnfinishedCapture));
    }

    #[test]
    fn balance_and_frontier_match_as_in_puc_rio() {
        assert_eq!(find("f(a(b)c)d", "%b()"), Ok(Some((1, 8))));
        assert_eq!(find("f(a(b)c", "%b()"), Ok(Some((3, 6))));
        assert_eq!(find("(((", "%b()"), Ok(None));
        assert_eq!(find("'a'b'", "%b''"), Ok(Some((0, 3))));
        assert_eq!(find("THE (quick) fox", "%f[%a]%a+"), Ok(Some((0, 3))));
        assert_eq!(find("THE (quick) fox", "%f[%a]%l+"), Ok(Some((5, 10))));
        assert_eq!(find("abc", "%f[%z]"), Ok(Some((3, 3))));
        assert_eq!(find("a", "%f[a"), Err(Stop::MissingBracket));
    }

    #[test]
    fn a_back_reference_to_a_position_capture_never_matches() {
        assert_eq!(find("aa", "()a%1"), Ok(None));
    }

    #[test]
    fn a_malformed_pattern_stops_with_puc_rio_s_message() {
        let message = |pattern: &str| find("subject", pattern).map_err(Stop::message);
        let error = |text: &str| Err::<Option<(usize, usize)>, _>(Some(text.as_bytes().to_vec()));
        assert_eq!(message("%"), error("malformed pattern (ends with '%')"));
        assert_eq!(message("[a"), error("malformed pattern (missing ']')"));
        assert_eq!(message("[a%"), error("malformed pattern (missing ']')"));
        assert_eq!(message("[^"), error("malformed pattern (missing ']')"));
        assert_eq!(
            message("%b("),
            error("malformed pattern (missing arguments to '%b')")
        );
        assert_eq!(message("%fa"), error("missing '[' after '%f' in pattern"));
        assert_eq!(message("%f"), error("missing '[' after '%f' in pattern"));
        assert_eq!(message("%1"), error("invalid capture index %1"));
        assert_eq!(message("%0"), error("invalid capture index %0"));
        assert_eq!(message("(s%1"), error("invalid capture index %1"));
        assert_eq!(message("s)"), error("invalid pattern capture"));
        assert_eq!(message(&"(".repeat(33)), error("too many captures"));
        let (subject, pattern) = ("s".repeat(200), "s?".repeat(200));
        let deep = find(&subject, &pattern).map_err(Stop::message);
        assert_eq!(deep, error("pattern too complex"), "the 201st nested match");
        let (subject, pattern) = ("s".repeat(199), "s?".repeat(199));
        assert_eq!(
            find(&subject, &pattern),
            Ok(Some((0, 199))),
            "200 matches nest at most"
        );
        assert_eq!(Stop::OutOfSteps.message(), None);
    }

    #[test]
    fn a_capture_index_past_the_last_names_its_digit() {
        let captures = Captures {
            list: Vec::new(),
            whole: 0..1,
        };
        assert_eq!(captures.get(0), Ok(Piece::Text(0..1)));
        assert_eq!(captures.get(8), Err(Stop::InvalidCaptureIndex(b'9')));
        assert_eq!(captures.get(10), Err(Stop::InvalidCaptureIndex(b'?')));
        assert_eq!(captures.all(), Ok(Vec::new()));
        assert_eq!(captures.all_or_whole(), Ok(vec![Piece::Text(0..1)]));
    }

    /// Returns the start and end of what a search found.
    fn bounds(found: Result<Option<Match>, Stop>) -> Result<Option<(usize, usize)>, Stop> {
        found.map(|found| found.map(|found| (found.start, found.end)))
    }

    #[test]
    fn a_search_skips_a_match_that_ends_where_the_last_one_did() {
        let mut matcher = Matcher::new(b"ab", b"a*", u64::MAX);
        assert_eq!(bounds(matcher.search(1, Some(1))), Ok(Some((2, 2))));
        assert_eq!(bounds(matcher.search(3, None)), Ok(None));
    }

    #[test]
    fn a_plain_search_counts_each_byte_it_compares() {
        let mut matcher = Matcher::new(b"aaab", b"ab", u64::MAX);
        assert_eq!(bounds(matcher.search_plain(0)), Ok(Some((2, 4))));
        // Two bytes compared at each of 0 and 1, then two that match at 2.
        assert_eq!(matcher.steps(), 2 + 2 + 2);
        let mut matcher = Matcher::new(b"ab", b"abc", u64::MAX);
        assert_eq!(bounds(matcher.search_plain(0)), Ok(None));
        let mut matcher = Matcher::new(b"abc", b"", u64::MAX);
        assert_eq!(bounds(matcher.search_plain(3)), Ok(Some((3, 3))));
        let mut matcher = Matcher::new(b"abc", b"x", u64::MAX);
        assert_eq!(bounds(matcher.search_plain(0)), Ok(None));
        assert_eq!(matcher.steps(), 3);
        for budget in 0..6 {
            let mut matcher = Matcher::new(b"aaab", b"ab", budget);
            assert_eq!(bounds(matcher.search_plain(0)), Err(Stop::OutOfSteps));
        }
    }

    #[test]
    fn a_match_stops_one_step_past_its_budget() {
        let subject = "a".repeat(12);
        let pattern = format!("{}b", "a*".repeat(8));
        let mut unlimited = Matcher::new(subject.as_bytes(), pattern.as_bytes(), u64::MAX);
        assert_eq!(bounds(unlimited.search(0, None)), Ok(None));
        let needed = unlimited.steps();
        assert!(needed > 100_000, "the pattern backtracks: {needed} steps");
        let mut exact = Matcher::new(subject.as_bytes(), pattern.as_bytes(), needed);
        assert_eq!(bounds(exact.search(0, None)), Ok(None));
        let mut short = Matcher::new(subject.as_bytes(), pattern.as_bytes(), needed - 1);
        assert_eq!(bounds(short.search(0, None)), Err(Stop::OutOfSteps));
        assert_eq!(short.steps(), needed);
    }

    #[test]
    fn a_match_stops_wherever_its_budget_runs_out() {
        // PUC-Rio Lua 5.5.1's `string.find` returns 1, 23, "fox", 17, and "ab" for these.
        let subject: &[u8] = b"THE (quick) fox, ab ab!";
        let pattern: &[u8] = b"%f[%a]%u+%s*%b()%s*(%a-),()%s(a[b-c])%s%3!?x*$";
        let mut unlimited = Matcher::new(subject, pattern, u64::MAX);
        let found = unlimited
            .search(0, None)
            .map(|found| found.map(|found| (found.start, found.end, found.captures.all())));
        let captures = vec![
            Piece::Text(12..15),
            Piece::Position(16),
            Piece::Text(17..19),
        ];
        assert_eq!(found, Ok(Some((0, 23, Ok(captures)))));
        let needed = unlimited.steps();
        for budget in 0..needed {
            let mut matcher = Matcher::new(subject, pattern, budget);
            assert_eq!(
                bounds(matcher.search(0, None)),
                Err(Stop::OutOfSteps),
                "budget {budget}"
            );
        }
    }

    #[test]
    fn steps_count_the_items_tried_and_the_bytes_read() {
        let mut matcher = Matcher::new(b"abcabc", b"^(abc)%1", u64::MAX);
        assert_eq!(
            bounds(matcher.search(0, None)),
            Ok(None),
            "the anchor is a byte to the matcher"
        );
        let mut matcher = Matcher::new(b"abcabc", b"(abc)%1", u64::MAX);
        assert_eq!(bounds(matcher.search(0, None)), Ok(Some((0, 6))));
        // The items (, a, b, c, ), %1, and the end, one byte of class for each of a, b, and c,
        // and the three bytes %1 compares.
        assert_eq!(matcher.steps(), 7 + 3 + 3);
        let mut matcher = Matcher::new(b"(())", b"%b()", u64::MAX);
        assert_eq!(bounds(matcher.search(0, None)), Ok(Some((0, 4))));
        assert_eq!(matcher.steps(), 2 + 3);
        // Each test of a byte against a set counts the set's length.
        let mut matcher = Matcher::new(b"xxxy", b"[xyz]*y", u64::MAX);
        assert_eq!(bounds(matcher.search(0, None)), Ok(Some((0, 4))));
        let set = 5;
        // [xyz]* itself, and its four bytes, y among them; then y and its byte, which fail at the
        // end; then y and its byte again after [xyz]* gives one back, and the end.
        assert_eq!(matcher.steps(), 1 + set + 4 * set + 2 + 2 + 1);
    }
}
