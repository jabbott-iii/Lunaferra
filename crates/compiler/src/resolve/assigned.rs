//! Definite assignment: the set of variables that every path to the current point of the walk has
//! assigned, which decides where a read of a function-wide local needs `CHECKASSIGNED`.
//!
//! An assignment only ever adds to the set, so the walk saves a [`Checkpoint`] where paths split and
//! goes back to it afterward, undoing the additions since then from a trail, as a backtracking
//! solver does. Going back costs as much as the additions it undoes, so a branch costs no more than
//! its own assignments, however many variables the function has.

use crate::resolution::VarId;

/// The variables that every path to the current point has assigned, and whether any path reaches
/// it at all.
#[derive(Debug, Default)]
pub(super) struct Assigned {
    /// One bit for each variable, by its id, set when it is in the set.
    bits: Vec<u64>,
    /// The variables in the set, in the order they were added, so that going back to a
    /// checkpoint can take out the ones added since.
    trail: Vec<VarId>,
    /// Whether no path reaches the current point, such as after a `return`. Every variable counts
    /// as assigned there, so code that never runs needs no check.
    unreachable: bool,
}

/// A point that [`Assigned::restore`] goes back to.
#[derive(Clone, Copy, Debug)]
pub(super) struct Checkpoint {
    trail: usize,
    unreachable: bool,
}

impl Assigned {
    /// Returns whether every path to the current point assigns `var`, or no path reaches it.
    pub(super) fn contains(&self, var: VarId) -> bool {
        self.unreachable || self.is_set(var)
    }

    /// Returns whether `var` is in the set, whether or not any path reaches the current point.
    pub(super) fn is_set(&self, var: VarId) -> bool {
        let (word, bit) = position(var);
        self.bits
            .get(word)
            .is_some_and(|&bits| bits & (1 << bit) != 0)
    }

    /// Adds `var` to the set.
    pub(super) fn insert(&mut self, var: VarId) {
        if self.is_set(var) {
            return;
        }
        let (word, bit) = position(var);
        if self.bits.len() <= word {
            self.bits.resize(word.saturating_add(1), 0);
        }
        // The resize above makes the word exist.
        self.bits[word] |= 1 << bit;
        self.trail.push(var);
    }

    /// Marks the current point as one that no path reaches, as after a `return`, a `break`, or a
    /// `goto`.
    pub(super) fn set_unreachable(&mut self) {
        self.unreachable = true;
    }

    /// Returns whether no path reaches the current point.
    pub(super) const fn is_unreachable(&self) -> bool {
        self.unreachable
    }

    /// Returns a checkpoint of the current point, which [`Assigned::restore`] goes back to.
    pub(super) fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            trail: self.trail.len(),
            unreachable: self.unreachable,
        }
    }

    /// Returns the variables added since `checkpoint`.
    pub(super) fn added_since(&self, checkpoint: Checkpoint) -> &[VarId] {
        self.trail.get(checkpoint.trail..).unwrap_or(&[])
    }

    /// Goes back to `checkpoint`: takes out the variables added since, and marks the point as
    /// reached or not as it was then.
    pub(super) fn restore(&mut self, checkpoint: Checkpoint) {
        let undone = checkpoint.trail.min(self.trail.len());
        for var in self.trail.drain(undone..) {
            let (word, bit) = position(var);
            // The variable is in the trail, so `insert` made its word exist.
            self.bits[word] &= !(1 << bit);
        }
        self.unreachable = checkpoint.unreachable;
    }
}

/// Returns the word of the bits that holds `var`'s bit, and the bit's position in it.
fn position(var: VarId) -> (usize, u32) {
    let index = var.index();
    // `index % 64` is below 64, so it fits in a `u32`.
    (index / 64, u32::try_from(index % 64).unwrap_or(0))
}
