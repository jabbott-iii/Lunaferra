//! The count of work units: the steps inside one operation that the instruction limit counts on top
//! of instructions (the sandbox spec's "Limits"). It is a module of its own because each part of the
//! heap that probes a hash table adds to it: the string intern table and every table.

/// A count of work units, which stops at `u64::MAX`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Work {
    units: u64,
}

impl Work {
    /// Returns a count of no units.
    pub(crate) const fn new() -> Self {
        Self { units: 0 }
    }

    /// Returns the units counted.
    pub(crate) const fn units(self) -> u64 {
        self.units
    }

    /// Counts one unit.
    pub(crate) const fn step(&mut self) {
        self.units = self.units.saturating_add(1);
    }

    /// Counts `units` units.
    pub(crate) fn add(&mut self, units: usize) {
        self.units = self
            .units
            .saturating_add(u64::try_from(units).unwrap_or(u64::MAX));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_count_has_no_units() {
        assert_eq!(Work::new().units(), 0);
        assert_eq!(Work::default(), Work::new());
    }

    #[test]
    fn steps_and_additions_add_up() {
        let mut work = Work::new();
        work.step();
        work.add(4);
        work.step();
        assert_eq!(work.units(), 6);
    }

    #[test]
    fn the_count_stops_at_the_maximum() {
        let mut work = Work::new();
        work.add(usize::MAX);
        work.add(usize::MAX);
        work.step();
        assert_eq!(work.units(), u64::MAX);
    }
}
