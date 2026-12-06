//! The table library, §6.6 of the Lua 5.5 manual: `table.concat`, `create`, `insert`, `pack`,
//! `unpack`, `remove`, `move`, and `sort`, as the [standard library spec] describes them. Each is a
//! port of PUC-Rio Lua 5.5.1's `ltablib.c`, and returns what PUC-Rio's returns and raises the
//! errors it raises for the same table with every integer key one higher (ADR-0062): each position
//! is PUC-Rio's minus 1, a negative one names a negative key, and a range stops before its end. No
//! argument converts between strings and numbers, so `table.concat` refuses a number in the table
//! (ADR-0023), and no float stands in for an integer, a length from `__len` included (ADR-0024).
//!
//! Each function reads and writes through `__index` and `__newindex`, and takes a length through
//! `__len`, as PUC-Rio's `lua_geti`, `lua_seti`, and `luaL_len` do. A value that isn't a table
//! stands in for one when its metatable has the metamethods the function needs, as PUC-Rio's
//! `checktab` allows.
//!
//! Each function counts its work against the instruction limit (ADR-0062): a unit for each element
//! it reads or writes, for each byte `concat` makes, and for each slot `create` makes, before the
//! work wherever it knows the work's size first. `sort` counts each read and write as it makes it,
//! and takes its random pivots from the heap's seed, through [`Heap::pivot_bits`].
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#libraries

use lunaferra_vm::{Arenas, Error, Event, Heap, NativeCall, NativeFunction, Value, Vm};

use crate::arguments::{
    argument, argument_error, check_integer, opt_integer, opt_string, raise, table_handle,
    type_error, value,
};
use crate::base::{first, loaded, push_copy, set};
use crate::format::room;
use crate::string::{integer, text};

/// The table functions, by name, in the order of PUC-Rio Lua 5.5.1's `tab_funcs`.
const FUNCTIONS: [(&[u8], NativeFunction); 8] = [
    (b"concat", concat),
    (b"create", create),
    (b"insert", insert),
    (b"pack", pack),
    (b"unpack", unpack),
    (b"remove", remove),
    (b"move", move_elements),
    (b"sort", sort),
];

/// The largest C `int`, PUC-Rio's `INT_MAX`, which bounds the sizes `create` takes, the results
/// `unpack` gives, and the elements `sort` sorts.
const INT_MAX: u32 = 2_147_483_647;

/// The length of a range past which `sort` may pick a random pivot: PUC-Rio's `RANLIMIT`.
const RANDOM_LIMIT: u32 = 100;

/// Puts the table library in `vm`: the table `table`, with each table function, in the table of
/// globals and in the registry's `_LOADED`, as PUC-Rio's `luaopen_table` leaves them.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and [`Error::MemoryLimit`]
/// when the library would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::{open_base, open_table};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_table(&mut vm)?;
/// let source = b"local t = {30, 10, 20} table.sort(t) return t[0], #t";
/// let chunk = vm.load_text(source, b"=demo", None)?;
/// assert_eq!(vm.call(chunk, &[])?, [Value::Integer(10), Value::Integer(3)]);
/// # Ok(())
/// # }
/// ```
pub fn open_table(vm: &mut Vm) -> Result<(), Error> {
    let globals = vm.globals();
    vm.registry().and_then(|registry| {
        let heap = vm.heap_mut();
        heap.create_table(0, FUNCTIONS.len()).and_then(|library| {
            let opened = FUNCTIONS
                .iter()
                .try_for_each(|&(name, function)| {
                    heap.create_native(function).and_then(|native| {
                        let set = set(heap, library, name, native);
                        heap.release(native).and(set)
                    })
                })
                .and_then(|()| set(heap, globals, b"table", library))
                .and_then(|()| loaded(heap, registry))
                .and_then(|loaded| {
                    let set = set(heap, loaded, b"table", library);
                    heap.release(loaded).and(set)
                });
            heap.release(library).and(opened)
        })
    })
}

/// The metamethods a value that isn't a table must have to stand in for one, as PUC-Rio's `TAB_R`,
/// `TAB_W`, and `TAB_L` name them.
#[derive(Clone, Copy, Debug)]
struct Needs(u8);

impl Needs {
    /// `__index`, to read elements.
    const READ: Self = Self(1);
    /// `__newindex`, to write elements.
    const WRITE: Self = Self(2);
    /// `__len`, to take the length, which a string has without one.
    const LENGTH: Self = Self(4);
    /// `__index` and `__newindex`.
    const READ_WRITE: Self = Self(1 | 2);

    /// Returns what both `self` and `other` need.
    const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns whether `self` needs what `other` names.
    const fn has(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

/// Returns argument `n` when it is a table, or a value whose metatable has the metamethods `needs`
/// names, as PUC-Rio's `checktab` checks it; or raises `table expected`.
fn check_table(call: &mut NativeCall<'_>, n: usize, needs: Needs) -> Result<Value, Error> {
    let table = value(call, n);
    if matches!(table, Value::Table(_)) || stands_in(call.heap(), table, needs)? {
        Ok(table)
    } else {
        Err(type_error(call, n, "table"))
    }
}

/// Returns whether the metatable of `value`, which isn't a table, has each metamethod `needs`
/// names, as PUC-Rio's `checktab` asks, in its order: `__index`, `__newindex`, and `__len`, which a
/// string has no need of. A value without a metatable has none of them.
fn stands_in(heap: &mut Heap, value: Value, needs: Needs) -> Result<bool, Error> {
    let string = matches!(value, Value::String(_));
    let wanted = [
        (needs.has(Needs::READ), Event::Index),
        (needs.has(Needs::WRITE), Event::NewIndex),
        (needs.has(Needs::LENGTH) && !string, Event::Len),
    ];
    for (wanted, event) in wanted {
        if wanted && heap.metamethod(value, event)? == Value::Nil {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Returns argument `n`, which must stand in for a table as `needs` and [`Needs::LENGTH`] say, and
/// its length, as PUC-Rio's `aux_getn` finds it: through `__len`, which must give an integer, a
/// float with an integer value refused (ADR-0062).
fn length_of(call: &mut NativeCall<'_>, n: usize, needs: Needs) -> Result<(Value, i64), Error> {
    let table = check_table(call, n, needs.and(Needs::LENGTH))?;
    match call.length(table)? {
        Value::Integer(length) => Ok((table, length)),
        other => {
            let error = raise(call, b"object length is not an integer");
            call.heap().release(other).and(Err(error))
        }
    }
}

/// Returns `count` elements as work units, for [`Heap::spend`]: as many as `usize` holds.
fn units(count: i64) -> usize {
    usize::try_from(count.max(0)).unwrap_or(usize::MAX)
}

/// Returns `table[key]`, as a counted reference that the caller owns, through `__index`.
fn get(call: &mut NativeCall<'_>, table: Value, key: i64) -> Result<Value, Error> {
    call.index(table, Value::Integer(key))
}

/// Sets `table[key]` to `value`, a counted reference that this releases, through `__newindex`.
fn put(call: &mut NativeCall<'_>, table: Value, key: i64, value: Value) -> Result<(), Error> {
    let set = call.set_index(table, Value::Integer(key), value);
    call.heap().release(value).and(set)
}

/// Sets `table[to]` to `table[from]`.
fn copy(call: &mut NativeCall<'_>, table: Value, from: i64, to: i64) -> Result<(), Error> {
    get(call, table, from).and_then(|element| put(call, table, to, element))
}

/// `table.concat(t [, sep [, i [, j]]])`: returns the strings `t[i]` to `t[j - 1]` joined, with
/// `sep` between each two. `sep` is `""`, i is 0, and j is `#t` by default. Each element must be a
/// string: a number raises the error any other value does (ADR-0023).
fn concat(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, length) = length_of(call, 1, Needs::READ)?;
    let separator = opt_string(call, 2)?;
    let start = opt_integer(call, 3, 0)?;
    let end = opt_integer(call, 4, length)?;
    call.heap().spend(units(end.saturating_sub(start)))?;
    let mut out = Vec::new();
    if start < end {
        for i in start..end - 1 {
            add_field(call, &mut out, table, i)?;
            if let Some(separator) = separator {
                let len = text(call.heap(), separator).len();
                room(call, &mut out, len)?;
                out.extend_from_slice(text(call.heap(), separator));
            }
        }
        add_field(call, &mut out, table, end - 1)?;
    }
    call.heap()
        .create_string(&out)
        .and_then(|string| call.push(string))
}

/// Adds the string `table[i]` to `out`, after counting a work unit for each of its bytes and making
/// room for it, or raises PUC-Rio's error for an element that isn't a string, as its `addfield`
/// does.
fn add_field(
    call: &mut NativeCall<'_>,
    out: &mut Vec<u8>,
    table: Value,
    i: i64,
) -> Result<(), Error> {
    get(call, table, i).and_then(|element| {
        let added = match element {
            Value::String(string) => {
                let len = text(call.heap(), string).len();
                room(call, out, len).map(|()| out.extend_from_slice(text(call.heap(), string)))
            }
            other => {
                let message = format!(
                    "invalid value ({}) at index {i} in table for 'concat'",
                    other.type_name()
                );
                Err(raise(call, message.as_bytes()))
            }
        };
        call.heap().release(element).and(added)
    })
}

/// `table.create(nseq [, nrec])`: returns a new, empty table with room for `nseq` elements in its
/// array part and `nrec` other keys, as Lua 5.5's `lua_createtable` makes it. Each size is from 0
/// to 2^31 − 1, and each slot made counts a work unit (ADR-0062).
fn create(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let sequence = check_integer(call, 1)?;
    let rest = opt_integer(call, 2, 0)?;
    let sequence = size(call, 1, sequence)?;
    let rest = size(call, 2, rest)?;
    // The hash part takes the next power of two of nodes, as PUC-Rio's `setnodevector` makes it.
    let nodes = if rest == 0 {
        0
    } else {
        rest.next_power_of_two()
    };
    call.heap().spend(sequence.saturating_add(nodes))?;
    call.heap()
        .create_table(sequence, rest)
        .and_then(|table| call.push(table))
}

/// Returns `n`, argument `argument`, as a size, or raises `out of range` for one below 0 or past
/// 2^31 − 1, as PUC-Rio's `tcreate` checks it.
fn size(call: &mut NativeCall<'_>, argument: usize, n: i64) -> Result<usize, Error> {
    u32::try_from(n)
        .ok()
        .filter(|&n| n <= INT_MAX)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| argument_error(call, argument, b"out of range"))
}

/// `table.insert(t, [pos,] value)`: inserts `value` at `pos`, from 0 to `#t`, moving `t[pos]` to
/// `t[#t - 1]` up by one, or appends it at `#t` without `pos`.
fn insert(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, length) = length_of(call, 1, Needs::READ_WRITE)?;
    let count = call.arguments().len();
    let position = match count {
        2 => length,
        3 => {
            let position = check_integer(call, 2)?;
            // PUC-Rio's check that `pos` is from 1 to `#t + 1`, one lower.
            if position.cast_unsigned() >= length.wrapping_add(1).cast_unsigned() {
                return Err(argument_error(call, 2, b"position out of bounds"));
            }
            position
        }
        _ => return Err(raise(call, b"wrong number of arguments to 'insert'")),
    };
    let moves = units(length.saturating_sub(position));
    call.heap()
        .spend(moves.saturating_mul(2).saturating_add(1))?;
    let mut i = length;
    while i > position {
        copy(call, table, i - 1, i)?;
        i -= 1;
    }
    let inserted = value(call, count);
    call.set_index(table, Value::Integer(position), inserted)
}

/// `table.remove(t [, pos])`: removes and returns `t[pos]`, moving `t[pos + 1]` to `t[#t - 1]` down
/// by one. `pos` is `#t - 1` by default, and otherwise from 0 to `#t`. On an empty table the
/// default is -1, so it returns and clears `t[-1]`, as PUC-Rio's returns and clears `t[0]`.
fn remove(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, size) = length_of(call, 1, Needs::READ_WRITE)?;
    let last = size.wrapping_sub(1);
    let mut position = opt_integer(call, 2, last)?;
    // PUC-Rio's check that a `pos` other than `#t` is from 1 to `#t + 1`, one lower.
    if position != last && position.cast_unsigned() > size.cast_unsigned() {
        return Err(argument_error(call, 2, b"position out of bounds"));
    }
    let end = size.saturating_sub(1);
    let moves = units(end.saturating_sub(position));
    call.heap()
        .spend(moves.saturating_mul(2).saturating_add(2))?;
    let removed = get(call, table, position)?;
    let mut shifted = Ok(());
    while shifted.is_ok() && position < end {
        shifted = copy(call, table, position + 1, position);
        position += 1;
    }
    let cleared =
        shifted.and_then(|()| call.set_index(table, Value::Integer(position), Value::Nil));
    match cleared {
        Ok(()) => call.push(removed),
        Err(error) => call.heap().release(removed).and(Err(error)),
    }
}

/// `table.move(a1, f, e, t [, a2])`: copies `a1[f]` to `a1[e - 1]` into `a2` from `a2[t]` on, and
/// returns `a2`, which is `a1` by default. It copies from the first element on, or from the last
/// when the destination overlaps the source after its start, as PUC-Rio's `tmove` does.
fn move_elements(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let first = check_integer(call, 2)?;
    let end = check_integer(call, 3)?;
    let to = check_integer(call, 4)?;
    let target_argument = if matches!(argument(call, 5), None | Some(Value::Nil)) {
        1
    } else {
        5
    };
    let source = check_table(call, 1, Needs::READ)?;
    let target = check_table(call, target_argument, Needs::WRITE)?;
    if end > first {
        // PUC-Rio's checks that the count, e - f + 1 there, and the last destination fit, with
        // every position one lower.
        if first < 0 && end > i64::MAX + first {
            return Err(argument_error(call, 3, b"too many elements to move"));
        }
        let count = end - first;
        if to > i64::MAX - count {
            return Err(argument_error(call, 4, b"destination wrap around"));
        }
        call.heap().spend(units(count).saturating_mul(2))?;
        let forward =
            to >= end || to <= first || (target_argument != 1 && !call.equal(source, target)?);
        if forward {
            for i in 0..count {
                transfer(call, source, first + i, target, to + i)?;
            }
        } else {
            for i in (0..count).rev() {
                transfer(call, source, first + i, target, to + i)?;
            }
        }
    }
    push_copy(call, target)
}

/// Sets `target[to]` to `source[from]`.
fn transfer(
    call: &mut NativeCall<'_>,
    source: Value,
    from: i64,
    target: Value,
    to: i64,
) -> Result<(), Error> {
    get(call, source, from).and_then(|element| put(call, target, to, element))
}

/// `table.pack(...)`: returns a new table with the arguments at 0 to n − 1, and their count, n, in
/// the field `n`.
fn pack(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let values = call.arguments().to_vec();
    call.heap().spend(values.len())?;
    let heap = call.heap();
    let table = heap.create_table(values.len(), 1)?;
    let filled = (0_i64..)
        .zip(&values)
        .try_for_each(|(i, &value)| {
            table_handle(table).map_or(Ok(()), |handle| {
                heap.table_set(handle, Value::Integer(i), value)
            })
        })
        .and_then(|()| set(heap, table, b"n", integer(values.len())));
    match filled {
        Ok(()) => call.push(table),
        Err(error) => call.heap().release(table).and(Err(error)),
    }
}

/// `table.unpack(t [, i [, j]])`: returns `t[i]` to `t[j - 1]`. i is 0 and j is `#t` by default.
/// More than 2^31 − 1 results, or more than the stack has room for, raise `too many results to
/// unpack`.
fn unpack(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, length) = length_of(call, 1, Needs::READ)?;
    let start = opt_integer(call, 2, 0)?;
    let end = opt_integer(call, 3, length)?;
    if start >= end {
        return Ok(());
    }
    let count = end.cast_unsigned().wrapping_sub(start.cast_unsigned());
    let fits = Some(count)
        .filter(|&count| count <= u64::from(INT_MAX))
        .and_then(|count| usize::try_from(count).ok())
        .filter(|&count| call.can_push(count));
    let Some(count) = fits else {
        return Err(raise(call, b"too many results to unpack"));
    };
    call.heap().spend(count)?;
    for i in start..end {
        let element = get(call, table, i)?;
        call.push(element)?;
    }
    Ok(())
}

/// `table.sort(t [, comp])`: sorts `t[0]` to `t[#t - 1]` in place, by `comp(a, b)`, which tells
/// whether `a` goes before `b`, or by `<`, with PUC-Rio's quicksort (ADR-0062).
fn sort(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, length) = length_of(call, 1, Needs::READ_WRITE)?;
    if length > 1 {
        let Some(up) = u32::try_from(length).ok().filter(|&up| up < INT_MAX) else {
            return Err(argument_error(call, 1, b"array too big"));
        };
        let comparator = match argument(call, 2) {
            None | Some(Value::Nil) => None,
            Some(function @ (Value::Function(_) | Value::Native(_))) => Some(function),
            Some(_) => return Err(type_error(call, 2, "function")),
        };
        let mut sorter = Sorter {
            call,
            table,
            comparator,
            stack: Vec::new(),
            fault: None,
        };
        let sorted = sorter.sort(1, up, 0);
        sorter.pop(sorter.stack.len());
        return sorted.and(sorter.fault.map_or(Ok(()), Err));
    }
    Ok(())
}

/// A sort in progress: PUC-Rio's `auxsort` and `partition`, which keep the values they compare
/// on the Lua stack, port to this stack of counted references, so that each step reads as
/// PUC-Rio's does. Its indices are PUC-Rio's, from 1 to `#t`: index i names `t[i - 1]`.
struct Sorter<'c, 'a> {
    call: &'c mut NativeCall<'a>,
    table: Value,
    /// The function that orders two elements, or `None` for `<`.
    comparator: Option<Value>,
    /// The values the sort holds, the last on top, each a counted reference.
    stack: Vec<Value>,
    /// The first error of counting or releasing a reference the sort holds, which only a stale
    /// handle gives, kept for the end of the sort, as these steps can't fail in PUC-Rio's.
    fault: Option<Error>,
}

impl Sorter<'_, '_> {
    /// Pushes element `i`, counting a work unit, as PUC-Rio's `geti` does.
    fn get(&mut self, i: u32) -> Result<(), Error> {
        self.call
            .heap()
            .spend(1)
            .and_then(|()| get(self.call, self.table, i64::from(i) - 1))
            .map(|element| self.stack.push(element))
    }

    /// Pops the top value into element `i`, counting a work unit, as PUC-Rio's `seti` does.
    fn set(&mut self, i: u32) -> Result<(), Error> {
        let value = self.stack.pop().unwrap_or(Value::Nil);
        let spent = self.call.heap().spend(1);
        match spent {
            Ok(()) => put(self.call, self.table, i64::from(i) - 1, value),
            Err(error) => self.call.heap().release(value).and(Err(error)),
        }
    }

    /// Pops the top value into element `i`, and the next into element `j`, as PUC-Rio's `set2`
    /// does.
    fn set2(&mut self, i: u32, j: u32) -> Result<(), Error> {
        self.set(i).and_then(|()| self.set(j))
    }

    /// Pops the top `n` values, releasing them.
    fn pop(&mut self, n: usize) {
        let start = self.stack.len().saturating_sub(n);
        for value in self.stack.drain(start..) {
            let released = self.call.heap().release(value);
            self.fault = self.fault.take().or(released.err());
        }
    }

    /// Pushes a copy of the top value, as PUC-Rio's `lua_pushvalue(L, -1)` does.
    fn duplicate(&mut self) {
        let top = self.at(1);
        let counted = self.call.heap().increment(top);
        self.fault = self.fault.take().or(counted.err());
        self.stack.push(top);
    }

    /// Returns the value `depth` places from the top, 1 for the top, without a counted reference of
    /// its own.
    fn at(&self, depth: usize) -> Value {
        self.stack
            .len()
            .checked_sub(depth)
            .and_then(|i| self.stack.get(i).copied())
            .unwrap_or(Value::Nil)
    }

    /// Returns whether the value `a` places from the top goes before the one `b` places from it, as
    /// PUC-Rio's `sort_comp` does: the truth of the comparator's first result (ADR-0025), or
    /// `a < b`.
    fn less(&mut self, a: usize, b: usize) -> Result<bool, Error> {
        let (a, b) = (self.at(a), self.at(b));
        let Some(comparator) = self.comparator else {
            return self.call.less_than(a, b);
        };
        self.call
            .call(comparator, &[a, b])
            .and_then(|results| first(self.call, results))
            .and_then(|result| {
                let truth = self.call.truth(result);
                self.call.heap().release(result).and(truth)
            })
    }

    /// Returns the error of a comparator that orders no array consistently.
    fn invalid_order(&mut self) -> Error {
        raise(self.call, b"invalid order function for sorting")
    }

    /// Sorts elements `lo` to `up`, as PUC-Rio's `auxsort` does: it orders the first, the middle,
    /// and the last, partitions the range around the middle one, sorts the smaller part by
    /// recursion and the larger in the loop, and takes a random pivot from the heap's seed once a
    /// partition leaves its parts too unequal.
    fn sort(&mut self, lo: u32, up: u32, rnd: u32) -> Result<(), Error> {
        let (mut lo, mut up, mut rnd) = (lo, up, rnd);
        while lo < up {
            self.get(lo)?;
            self.get(up)?;
            // a[up] < a[lo]?
            if self.less(1, 2)? {
                self.set2(lo, up)?;
            } else {
                self.pop(2);
            }
            if up - lo == 1 {
                return Ok(());
            }
            let mut p = if up - lo < RANDOM_LIMIT || rnd == 0 {
                lo.wrapping_add(up) / 2
            } else {
                choose_pivot(lo, up, rnd)
            };
            self.get(p)?;
            self.get(lo)?;
            // a[p] < a[lo]?
            if self.less(2, 1)? {
                self.set2(p, lo)?;
            } else {
                self.pop(1);
                self.get(up)?;
                // a[up] < a[p]?
                if self.less(1, 2)? {
                    self.set2(p, up)?;
                } else {
                    self.pop(2);
                }
            }
            if up - lo == 2 {
                return Ok(());
            }
            // The pivot, a[p], goes to a[up - 1], with a copy on the stack for the partition.
            self.get(p)?;
            self.duplicate();
            self.get(up - 1)?;
            self.set2(p, up - 1)?;
            p = self.partition(lo, up)?;
            let smaller = if p - lo < up - p {
                self.sort(lo, p - 1, rnd)?;
                let smaller = p - lo;
                lo = p + 1;
                smaller
            } else {
                self.sort(p + 1, up, rnd)?;
                let smaller = up - p;
                up = p - 1;
                smaller
            };
            if up.wrapping_sub(lo) / 128 > smaller {
                rnd = self.call.heap().pivot_bits();
            }
        }
        Ok(())
    }

    /// Partitions elements `lo` to `up` around the pivot on top of the stack, which is also
    /// `a[up - 1]`, as PUC-Rio's `partition` does, and returns the pivot's new index: the elements
    /// before it are no greater, and those after it no less. Raises `invalid order function for
    /// sorting` when the comparator's answers can't all be true.
    fn partition(&mut self, lo: u32, up: u32) -> Result<u32, Error> {
        let (mut i, mut j) = (lo, up - 1);
        loop {
            // Repeat ++i while a[i] < P.
            loop {
                i = i.wrapping_add(1);
                self.get(i)?;
                if !self.less(1, 2)? {
                    break;
                }
                if i == up - 1 {
                    return Err(self.invalid_order());
                }
                self.pop(1);
            }
            // Repeat --j while P < a[j].
            loop {
                j = j.wrapping_sub(1);
                self.get(j)?;
                if !self.less(3, 1)? {
                    break;
                }
                if j < i {
                    return Err(self.invalid_order());
                }
                self.pop(1);
            }
            if j < i {
                // No element is out of place: a[i] goes to a[up - 1], and the pivot to a[i].
                self.pop(1);
                self.set2(up - 1, i)?;
                return Ok(i);
            }
            self.set2(i, j)?;
        }
    }
}

/// Returns a pivot index from the second and third quarters of `lo` to `up`, picked by `rnd`, as
/// PUC-Rio's `choosePivot` does.
const fn choose_pivot(lo: u32, up: u32, rnd: u32) -> u32 {
    let quarter = (up - lo) / 4;
    (rnd ^ lo ^ up) % (quarter * 2) + (lo + quarter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pivot_comes_from_the_middle_half_of_the_range() {
        for (lo, up) in [(1, 101), (1, 1000), (500, 2000), (1, INT_MAX - 1)] {
            let quarter = (up - lo) / 4;
            for rnd in [0, 1, 0x8000_0000, u32::MAX, 0x1234_5678] {
                let p = choose_pivot(lo, up, rnd);
                assert!(
                    lo + quarter <= p && p <= up - quarter,
                    "{lo} {up} {rnd}: {p}"
                );
            }
        }
    }

    #[test]
    fn a_pivot_is_picked_as_puc_rio_picks_it() {
        // (rnd ^ lo ^ up) % (r4 * 2) + (lo + r4), with r4 = (up - lo) / 4 = 25: 1 ^ 101 is 100,
        // and 7 ^ 1 ^ 101 is 99.
        assert_eq!(choose_pivot(1, 101, 0), 26);
        assert_eq!(choose_pivot(1, 101, 7), 75);
    }

    #[test]
    fn needs_combine_and_test_each_metamethod() {
        let needs = Needs::READ.and(Needs::LENGTH);
        assert!(needs.has(Needs::READ));
        assert!(needs.has(Needs::LENGTH));
        assert!(!needs.has(Needs::WRITE));
        assert!(Needs::READ_WRITE.has(Needs::WRITE));
    }

    #[test]
    fn a_count_of_work_units_is_never_negative() {
        assert_eq!(units(-5), 0);
        assert_eq!(units(0), 0);
        assert_eq!(units(7), 7);
    }
}
