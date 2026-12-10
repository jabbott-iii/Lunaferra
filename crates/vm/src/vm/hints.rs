//! Hints for runtime errors that reach the host: a likely fix, such as "did you mean `print`?",
//! which the VM works out only for an error raised while no protected call, coroutine, or
//! finalizer runs, from the failing frame, which still holds every value (ADR-0029: runtime errors
//! with their source line, a caret, and a hint; ADR-0056: the hint gathered when the error leaves
//! the script).
//!
//! It is a module of its own because it reads the state only to explain an error that the script
//! can no longer see, and changes nothing in it: no count, no counted byte, and no work unit. A
//! wrong hint misleads, so each one applies only where the code shows the fix it names.

use std::iter;

use lunaferra_bytecode::Instruction;

use super::names::Code;
use super::{Frame, Vm};
use crate::error::{Hint, Variable, VariableKind};
use crate::function::Proto;
use crate::table::Table;
use crate::{Error, Handle, Value};

/// The most bytes of a name that a "did you mean" hint looks for, or suggests, so the edits
/// between two names take at most 65 by 65 steps.
const MAX_NAME: usize = 64;

/// The most candidate names a "did you mean" hint looks at; past them it gives none, so a table
/// with millions of keys costs no more than this.
const MAX_CANDIDATES: usize = 1_000;

/// The most tables a "did you mean" hint looks in: the one a name was read from, and those its
/// `__index` fields lead to, which a cycle of metatables would otherwise follow forever.
const MAX_TABLES: usize = 100;

/// The most enclosing functions a `nonlocal` hint looks in, more than the parser's 197 levels of
/// nesting allow.
const MAX_LEVELS: usize = 256;

/// The most edits between an undefined name and a name it suggests (ADR-0029).
const MAX_EDITS: usize = 2;

/// The name of the upvalue that holds a chunk's globals, which a hint never suggests.
const ENV: &str = "_ENV";

impl Vm {
    /// Returns the hint for the error of kind `kind`, whose message names `variable`, that the
    /// instruction at `pc` of `frame` raised, reading the value at fault from `register`, if one
    /// applies, as ADR-0056 lists them.
    pub(super) fn hint(
        &self,
        frame: &Frame,
        code: &Code<'_>,
        pc: usize,
        register: Option<u8>,
        kind: &Error,
        variable: Option<&Variable>,
    ) -> Option<Hint> {
        match (kind, variable) {
            (
                Error::StringArithmetic {
                    event: "add",
                    left,
                    right,
                },
                _,
            ) => matches!((*left, *right), ("string", "number") | ("number", "string"))
                .then_some(Hint::Tostring),
            (Error::ReadBeforeAssignment(name), _) => self.nonlocal(frame.proto, name),
            (Error::IndexOutOfRange(_), _) => {
                register.and_then(|register| length(self.register(frame, register), self))
            }
            (Error::NotIndexable("nil"), Some(variable))
                if variable.kind == VariableKind::Local && &*variable.name == "self" =>
            {
                // `self` is the first parameter of a function defined with `:`.
                (register == Some(0) && code.proto.params > 0).then_some(Hint::CallWithColon)
            }
            (kind, Some(variable))
                if names_nil(kind)
                    && matches!(
                        variable.kind,
                        VariableKind::Global | VariableKind::Field | VariableKind::Method
                    ) =>
            {
                register.and_then(|register| self.did_you_mean(frame, code, pc, register, variable))
            }
            _ => None,
        }
    }

    /// Returns "did you mean" with the visible name closest to `variable`'s, whose value is `nil`,
    /// which the access that set `register` before the instruction at `pc` read: among the keys
    /// of the table the access read from and of the tables its `__index` fields lead to, and for
    /// a global also the locals active at `pc` and the function's upvalues.
    fn did_you_mean(
        &self,
        frame: &Frame,
        code: &Code<'_>,
        pc: usize,
        register: u8,
        variable: &Variable,
    ) -> Option<Hint> {
        let name = variable.name.as_bytes();
        let table = code
            .access(pc, register)
            .and_then(|access| self.read_from(frame, code, pc, access));
        // The chain stops at a table it has met, since metatables may form a cycle.
        let mut chain: Vec<Handle> = Vec::new();
        let mut next = table;
        while let Some(table) =
            next.filter(|table| chain.len() < MAX_TABLES && !chain.contains(table))
        {
            chain.push(table);
            next = self.index_of(table);
        }
        let keys = chain.into_iter().flat_map(|table| self.string_keys(table));
        let visible = (variable.kind == VariableKind::Global).then(|| {
            let at = u32::try_from(pc).unwrap_or(u32::MAX);
            let debug = &code.proto.debug;
            let locals = debug
                .locals
                .iter()
                .filter(move |local| local.start <= at && at < local.end)
                .map(|local| local.name.as_bytes());
            let upvalues = debug
                .upvalue_names
                .iter()
                .filter(|name| &***name != ENV)
                .map(|name| name.as_bytes());
            locals.chain(upvalues)
        });
        closest(name, keys.chain(visible.into_iter().flatten()), is_name)
    }

    /// Returns "did you mean" with the string key closest to `name` among the keys of the tables in
    /// `tables`, by the rule of a global's or a field's hint, but without its condition that a
    /// candidate be a name a script can write, since a module's name may hold dots (ADR-0071). A
    /// value that isn't a table adds no key.
    pub(super) fn closest_key(&self, name: &[u8], tables: &[Value]) -> Option<Hint> {
        let keys = tables
            .iter()
            .filter_map(|&table| match table {
                Value::Table(handle) => Some(handle),
                _ => None,
            })
            .flat_map(|table| self.string_keys(table));
        closest(name, keys, |_| true)
    }

    /// Returns the table that the access at `access`, which set a register that the instruction at
    /// `pc` reads, read a name from, when it is still known: an upvalue's, a register's that
    /// nothing has set since, or the object a method call passes.
    fn read_from(
        &self,
        frame: &Frame,
        code: &Code<'_>,
        pc: usize,
        access: usize,
    ) -> Option<Handle> {
        let table = match code.at(access) {
            Some(Instruction::GetTabUp { upvalue, .. }) => self.upvalue(frame, upvalue),
            Some(
                Instruction::GetField { dst, table, .. } | Instruction::GetTable { dst, table, .. },
            ) if dst != table && code.kept(access, pc, table) => self.register(frame, table),
            Some(Instruction::Method { dst, .. }) => self.register(frame, dst.saturating_add(1)),
            _ => Value::Nil,
        };
        match table {
            Value::Table(handle) => Some(handle),
            _ => None,
        }
    }

    /// Returns the table that the `__index` field of `table`'s metatable holds, if it holds one.
    fn index_of(&self, table: Handle) -> Option<Handle> {
        let live = self.heap.live();
        let index = self
            .heap
            .tables
            .get(table)
            .ok()
            .and_then(Table::meta)
            .and_then(|meta| self.heap.tables.get(meta.table).ok())
            .and_then(|metatable| {
                metatable
                    .present(&live)
                    .find(|&(key, _)| self.string(key) == Some(b"__index"))
            });
        match index {
            Some((_, Value::Table(handle))) => Some(handle),
            _ => None,
        }
    }

    /// Returns the bytes of each key of `table` that is a string and holds a value.
    fn string_keys(&self, table: Handle) -> Vec<&[u8]> {
        let live = self.heap.live();
        self.heap
            .tables
            .get(table)
            .map(|table| {
                table
                    .present(&live)
                    .filter_map(|(key, _)| self.string(key))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Returns the bytes of `value`, if it is a string.
    fn string(&self, value: Value) -> Option<&[u8]> {
        match value {
            Value::String(handle) => self.heap.string_bytes(handle).ok(),
            _ => None,
        }
    }

    /// Returns "add `nonlocal name`" when the nearest enclosing function of the prototype `proto`
    /// that has a local `name` where it makes `proto`'s closure is found among the state's
    /// prototypes, since a prototype doesn't know its parent.
    fn nonlocal(&self, proto: Handle, name: &str) -> Option<Hint> {
        iter::successors(self.parent(proto), |&(parent, ..)| self.parent(parent))
            .take(MAX_LEVELS)
            .any(|(_, parent, made_at)| has_local(parent, name, made_at))
            .then(|| Hint::Nonlocal(Box::from(name)))
    }

    /// Returns the prototype that holds `child` among its children, with its handle and the
    /// position of the `CLOSURE` that makes `child`'s closure, if a live prototype holds it.
    fn parent(&self, child: Handle) -> Option<(Handle, &Proto, usize)> {
        self.heap
            .prototypes
            .live_objects()
            .find_map(|(handle, proto)| {
                let index = proto.children.iter().position(|&held| held == child)?;
                // Each child has its `CLOSURE`; code that broke that rule would make no closure.
                let made_at = proto
                    .code
                    .iter()
                    .position(|&word| closure_child(word) == Some(index))
                    .unwrap_or(proto.code.len());
                Some((handle, proto, made_at))
            })
    }
}

/// Returns the hint of a list or a tuple indexed out of range, `collection`, with its length, or
/// `None` for any other value, such as a table whose `__index` led to the list.
fn length(collection: Value, vm: &Vm) -> Option<Hint> {
    let (type_name, handle) = match collection {
        Value::List(handle) => ("list", handle),
        Value::Tuple(handle) => ("tuple", handle),
        _ => return None,
    };
    Some(Hint::Length {
        type_name,
        length: vm.heap.len_of(handle),
    })
}

/// Returns whether `kind` is an error about a `nil` value that a message may name: a call, an
/// index, an operator, `#`, or `in`.
fn names_nil(kind: &Error) -> bool {
    matches!(
        kind,
        Error::NotCallable("nil")
            | Error::NotIndexable("nil")
            | Error::Arithmetic("nil")
            | Error::Bitwise("nil")
            | Error::Length("nil")
            | Error::Membership("nil")
    )
}

/// Returns "did you mean" with the candidate closest to `name` among those `accept` takes: one or
/// two edits away, and fewer edits away than `name` has bytes, the fewest edits first, then the
/// lowest in byte order. A name longer than [`MAX_NAME`] bytes, or more than [`MAX_CANDIDATES`]
/// candidates, gives none, which bounds the cost.
fn closest<'a>(
    name: &[u8],
    candidates: impl Iterator<Item = &'a [u8]>,
    accept: impl Fn(&[u8]) -> bool,
) -> Option<Hint> {
    let candidates: Vec<&[u8]> = candidates.take(MAX_CANDIDATES + 1).collect();
    if name.len() > MAX_NAME || candidates.len() > MAX_CANDIDATES {
        return None;
    }
    candidates
        .into_iter()
        .filter(|candidate| accept(candidate) && candidate.len().abs_diff(name.len()) <= MAX_EDITS)
        .map(|candidate| (edits(name, candidate), candidate))
        .filter(|&(edits, _)| (1..=MAX_EDITS).contains(&edits) && edits < name.len())
        .min()
        .map(|(_, candidate)| Hint::DidYouMean(String::from_utf8_lossy(candidate).into()))
}

/// Returns whether `proto` has a local named `name` at the instruction `pc`.
fn has_local(proto: &Proto, name: &str, pc: usize) -> bool {
    let at = u32::try_from(pc).unwrap_or(u32::MAX);
    proto
        .debug
        .locals
        .iter()
        .any(|local| &*local.name == name && local.start <= at && at < local.end)
}

/// Returns the child that the word of code `word` makes a closure of, if it is a `CLOSURE`.
fn closure_child(word: u32) -> Option<usize> {
    match Instruction::decode(word) {
        Ok(Instruction::Closure { child, .. }) => Some(usize::from(child)),
        _ => None,
    }
}

/// Returns whether `bytes` is a name a script can write: a letter or `_`, then letters, digits,
/// and `_`, as Lunaferra's lexer reads one, at most [`MAX_NAME`] bytes long.
fn is_name(bytes: &[u8]) -> bool {
    bytes.len() <= MAX_NAME
        && bytes
            .first()
            .is_some_and(|&first| first.is_ascii_alphabetic() || first == b'_')
        && bytes
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Returns the number of edits that turn `a` into `b`: inserting, deleting, or changing a byte, or
/// swapping two neighboring bytes, each one edit, as the optimal string alignment distance counts
/// them. Only the last three rows of the table are kept.
fn edits(a: &[u8], b: &[u8]) -> usize {
    let mut before: Vec<usize> = vec![0; b.len() + 1];
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, &x) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, &y) in b.iter().enumerate() {
            let changed = usize::from(x != y);
            let mut best = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + changed);
            if i > 0 && j > 0 && x == b[j - 1] && a[i - 1] == y {
                best = best.min(before[j - 1] + 1);
            }
            current[j + 1] = best;
        }
        before.clone_from(&previous);
        previous.clone_from(&current);
    }
    previous[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_count_insertions_deletions_changes_and_swaps_as_one_each() {
        assert_eq!(edits(b"print", b"print"), 0);
        assert_eq!(edits(b"pirnt", b"print"), 1);
        assert_eq!(edits(b"prnt", b"print"), 1);
        assert_eq!(edits(b"priint", b"print"), 1);
        assert_eq!(edits(b"brint", b"print"), 1);
        assert_eq!(edits(b"pnt", b"print"), 2);
        assert_eq!(edits(b"", b"ab"), 2);
        assert_eq!(edits(b"ab", b""), 2);
        assert_eq!(edits(b"abc", b"xyz"), 3);
    }

    #[test]
    fn a_name_is_a_letter_or_an_underscore_then_letters_digits_and_underscores() {
        assert!(is_name(b"print"));
        assert!(is_name(b"_x1"));
        assert!(!is_name(b""));
        assert!(!is_name(b"1x"));
        assert!(!is_name(b"two words"));
        assert!(!is_name(b"(for state)"));
        assert!(is_name("a".repeat(MAX_NAME).as_bytes()));
        assert!(!is_name("a".repeat(MAX_NAME + 1).as_bytes()));
    }
}
