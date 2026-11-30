//! The count of a heap's bytes, and the rule by which its buffers grow. Both live here because they
//! decide together how much memory a state counts, the same way on every target (ADR-0021).

/// Counts the bytes a heap holds, by the fixed charges of the memory spec's "Memory accounting".
///
/// The count never comes from `size_of`, `Vec::capacity`, or the allocator, so the same
/// allocations count the same bytes on every target and with every allocator. An [`Arena`]
/// charges an object's [`Object::CHARGE`] when it inserts the object and refunds it when it frees
/// it, and a buffer charges its capacity times the charge of each element.
///
/// [`Arena`]: crate::Arena
/// [`Object::CHARGE`]: crate::Object::CHARGE
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Meter {
    bytes: u64,
}

impl Meter {
    /// Returns a meter that counts no bytes.
    #[must_use]
    pub const fn new() -> Self {
        Self { bytes: 0 }
    }

    /// Returns the bytes the meter counts.
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Adds `bytes` to the count.
    ///
    /// The count stops at `u64::MAX` bytes, 16 EiB, far more memory than any machine holds.
    pub const fn charge(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
    }

    /// Takes `bytes` off the count, which stops at 0.
    pub const fn refund(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_sub(bytes);
    }
}

/// The capacity a buffer takes when it first grows.
pub(crate) const MIN_CAPACITY: usize = 4;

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
    }

    #[test]
    fn the_count_stops_at_its_ends() {
        let mut meter = Meter::new();
        meter.refund(1);
        assert_eq!(meter.bytes(), 0);
        meter.charge(u64::MAX);
        meter.charge(1);
        assert_eq!(meter.bytes(), u64::MAX);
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
    fn a_buffer_at_its_maximum_cannot_grow() {
        assert_eq!(grown(10, 10), None);
        assert_eq!(grown(11, 10), None);
        assert_eq!(grown(0, 0), None);
    }
}
