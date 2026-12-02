//! The count of a heap's bytes, and the rule by which its buffers grow. Both live here because they
//! decide together how much memory a state counts, the same way on every target (ADR-0021).

use std::collections::{TryReserveError, VecDeque};

use crate::Error;

/// Counts the bytes a heap holds, by the fixed charges of the memory spec's "Memory accounting".
///
/// The count never comes from `size_of`, `Vec::capacity`, or the allocator, so the same
/// allocations count the same bytes on every target and with every allocator. An [`Arena`]
/// charges an object's [`Object::CHARGE`] when it inserts the object and refunds it when it frees
/// it, and a buffer charges its capacity times the charge of each element.
///
/// It also keeps the total of every charge since it was made, refunds left out, which the loop
/// collector's schedule reads to tell how much a state has allocated since its last collection.
///
/// [`Arena`]: crate::Arena
/// [`Object::CHARGE`]: crate::Object::CHARGE
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Meter {
    bytes: u64,
    allocated: u64,
}

impl Meter {
    /// Returns a meter that counts no bytes.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            bytes: 0,
            allocated: 0,
        }
    }

    /// Returns the bytes the meter counts.
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Returns the total of every charge since the meter was made, without its refunds: the bytes
    /// a state has allocated over its life. The total stops at `u64::MAX`.
    #[must_use]
    pub const fn allocated(&self) -> u64 {
        self.allocated
    }

    /// Adds `bytes` to the count, and to the total of charges.
    ///
    /// The count stops at `u64::MAX` bytes, 16 EiB, far more memory than any machine holds.
    pub const fn charge(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
        self.allocated = self.allocated.saturating_add(bytes);
    }

    /// Takes `bytes` off the count, which stops at 0.
    pub const fn refund(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_sub(bytes);
    }
}

/// The capacity a buffer takes when it first grows.
pub(crate) const MIN_CAPACITY: usize = 4;

/// Returns the bytes `len` elements count at `each` bytes apiece.
pub(crate) fn charge(len: usize, each: u64) -> u64 {
    u64::try_from(len).map_or(u64::MAX, |len| len.saturating_mul(each))
}

/// A growable buffer whose capacity the meter counts: a `Vec` or a `VecDeque`.
pub(crate) trait Buffer {
    /// Returns the number of elements in the buffer.
    fn len(&self) -> usize;
    /// Returns the number of elements the buffer has room for.
    fn capacity(&self) -> usize;
    /// Reserves room for exactly `additional` more elements than the buffer holds.
    fn try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError>;
}

impl<T> Buffer for Vec<T> {
    fn len(&self) -> usize {
        self.len()
    }

    fn capacity(&self) -> usize {
        self.capacity()
    }

    fn try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.try_reserve_exact(additional)
    }
}

impl<T> Buffer for VecDeque<T> {
    fn len(&self) -> usize {
        self.len()
    }

    fn capacity(&self) -> usize {
        self.capacity()
    }

    fn try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.try_reserve_exact(additional)
    }
}

/// Makes room in `buffer` for `len` elements, which is at most `max`, and charges `meter` `each`
/// bytes for each element of capacity it adds. A buffer with room already is left as it is; any
/// other grows by [`grown`]'s rule, or to `len` when that is more, and reserves exactly that
/// capacity, so a refused allocation is an error instead of an abort.
pub(crate) fn reserve(
    buffer: &mut impl Buffer,
    len: usize,
    max: usize,
    each: u64,
    meter: &mut Meter,
) -> Result<(), Error> {
    let capacity = buffer.capacity();
    if len <= capacity {
        return Ok(());
    }
    let target = grown(capacity, max).map_or(len, |grown| grown.max(len));
    buffer
        .try_reserve_exact(target - buffer.len())
        .map_err(Error::from)
        .map(|()| meter.charge(charge(target - capacity, each)))
}

/// Returns the capacity that a full buffer of `capacity` elements grows to: twice its capacity, at
/// least [`MIN_CAPACITY`], and at most `max`. Returns `None` when `capacity` is already `max` or
/// more, so the buffer can't grow.
///
/// A buffer reserves exactly the capacity this returns, with `try_reserve_exact`, so it grows at
/// the same points on every target, and a refused allocation is an error instead of an abort.
pub(crate) fn grown(capacity: usize, max: usize) -> Option<usize> {
    (capacity < max).then(|| capacity.saturating_mul(2).max(MIN_CAPACITY).min(max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_meter_counts_no_bytes() {
        assert_eq!(Meter::new().bytes(), 0);
        assert_eq!(Meter::default(), Meter::new());
    }

    #[test]
    fn charges_and_refunds_add_up() {
        let mut meter = Meter::new();
        meter.charge(40);
        meter.charge(24);
        meter.refund(40);
        assert_eq!(meter.bytes(), 24);
        // The total of charges leaves the refund out.
        assert_eq!(meter.allocated(), 64);
    }

    #[test]
    fn the_count_stops_at_its_ends() {
        let mut meter = Meter::new();
        meter.refund(1);
        assert_eq!(meter.bytes(), 0);
        meter.charge(u64::MAX);
        meter.charge(1);
        assert_eq!((meter.bytes(), meter.allocated()), (u64::MAX, u64::MAX));
    }

    #[test]
    fn an_empty_buffer_grows_to_the_minimum_capacity() {
        assert_eq!(grown(0, usize::MAX), Some(MIN_CAPACITY));
        assert_eq!(grown(1, usize::MAX), Some(MIN_CAPACITY));
    }

    #[test]
    fn a_full_buffer_doubles() {
        assert_eq!(grown(4, usize::MAX), Some(8));
        assert_eq!(grown(1 << 20, usize::MAX), Some(1 << 21));
    }

    #[test]
    fn growth_stops_at_the_maximum() {
        assert_eq!(grown(6, 10), Some(10));
        assert_eq!(grown(0, 2), Some(2));
        assert_eq!(grown(usize::MAX - 1, usize::MAX), Some(usize::MAX));
    }

    #[test]
    fn a_reservation_grows_by_the_rule_and_charges_what_it_adds() {
        let (mut buffer, mut meter) = (Vec::<u64>::new(), Meter::new());
        reserve(&mut buffer, 1, 100, 8, &mut meter).unwrap();
        assert_eq!((buffer.capacity(), meter.bytes()), (4, 32));
        // Room enough already: nothing changes.
        reserve(&mut buffer, 4, 100, 8, &mut meter).unwrap();
        assert_eq!((buffer.capacity(), meter.bytes()), (4, 32));
        // Doubling gives 8, but 20 are asked for.
        reserve(&mut buffer, 20, 100, 8, &mut meter).unwrap();
        assert_eq!((buffer.capacity(), meter.bytes()), (20, 160));
        reserve(&mut buffer, 21, 30, 8, &mut meter).unwrap();
        assert_eq!((buffer.capacity(), meter.bytes()), (30, 240));
    }

    #[test]
    fn a_refused_reservation_charges_nothing() {
        let (mut buffer, mut meter) = (Vec::<u64>::new(), Meter::new());
        assert_eq!(
            reserve(&mut buffer, usize::MAX, usize::MAX, 8, &mut meter),
            Err(Error::OutOfMemory)
        );
        assert_eq!(meter.bytes(), 0);
    }

    #[test]
    fn charges_multiply_and_stop_at_the_maximum() {
        assert_eq!(charge(3, 16), 48);
        assert_eq!(charge(usize::MAX, 16), u64::MAX);
    }

    #[test]
    fn a_buffer_at_its_maximum_cannot_grow() {
        assert_eq!(grown(10, 10), None);
        assert_eq!(grown(11, 10), None);
        assert_eq!(grown(0, 0), None);
    }
}
