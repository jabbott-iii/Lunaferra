//! Double-double arithmetic: a value held as the unevaluated sum of two floats.
//!
//! A float holds 53 significant bits, so a function computed in floats alone loses a few bits to
//! rounding before its last step. Carrying each intermediate value as two floats, `hi + lo`,
//! keeps about 106 bits, so the only rounding that matters is the last one, when the pair is
//! added into one float. The error-free steps here, [`two_sum`] and [`two_prod`], use only
//! addition, subtraction, and multiplication, never fused multiply-add, so they give the same bits
//! on every target.

/// A value held as the unevaluated sum `hi + lo` of two floats.
///
/// `lo` is no larger than about half a unit in the last place of `hi`, so the pair carries about
/// 106 significant bits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Dd {
    /// The float nearest the value.
    pub(crate) hi: f64,
    /// What `hi` leaves out.
    pub(crate) lo: f64,
}

impl Dd {
    /// Pairs `hi` with `lo`, which the caller has already made small next to `hi`.
    pub(crate) const fn new(hi: f64, lo: f64) -> Self {
        Self { hi, lo }
    }

    /// The pair of floats with the bits `hi` and `lo`, for the tables of constants.
    pub(crate) const fn from_bits(hi: u64, lo: u64) -> Self {
        Self::new(f64::from_bits(hi), f64::from_bits(lo))
    }

    /// The float nearest the value, with one rounding.
    pub(crate) fn to_f64(self) -> f64 {
        self.hi + self.lo
    }

    /// The value with its sign changed.
    pub(crate) fn neg(self) -> Self {
        Self::new(-self.hi, -self.lo)
    }

    /// The sum of two values.
    pub(crate) fn add(self, other: Self) -> Self {
        let sum = two_sum(self.hi, other.hi);
        fast_two_sum(sum.hi, sum.lo + (self.lo + other.lo))
    }

    /// The difference of two values.
    pub(crate) fn sub(self, other: Self) -> Self {
        self.add(other.neg())
    }

    /// The product of two values. Both must be small enough that [`two_prod`] can split them.
    pub(crate) fn mul(self, other: Self) -> Self {
        let product = two_prod(self.hi, other.hi);
        fast_two_sum(
            product.hi,
            product.lo + (self.hi * other.lo + self.lo * other.hi),
        )
    }

    /// The quotient of two values, by one step of long division. `other.hi` must not be zero,
    /// and the quotient must be small enough that [`two_prod`] can split it.
    pub(crate) fn div(self, other: Self) -> Self {
        let first = self.hi / other.hi;
        let product = two_prod(first, other.hi);
        // `product.hi` is within a rounding of `self.hi`, so this subtraction is exact (Sterbenz's
        // lemma: the difference of two floats within a factor of 2 of each other is a float).
        let remainder = (((self.hi - product.hi) - product.lo) + self.lo) - first * other.lo;
        fast_two_sum(first, remainder / other.hi)
    }
}

/// The sum `a + b` exactly, as the rounded sum and its rounding error (Knuth's two-sum).
pub(crate) fn two_sum(a: f64, b: f64) -> Dd {
    let sum = a + b;
    let b_part = sum - a;
    let a_part = sum - b_part;
    Dd::new(sum, (a - a_part) + (b - b_part))
}

/// The sum `a + b` exactly, when `|a| >= |b|` or `a` is zero (Dekker's fast two-sum).
pub(crate) fn fast_two_sum(a: f64, b: f64) -> Dd {
    let sum = a + b;
    Dd::new(sum, b - (sum - a))
}

/// The product `a * b` exactly, as the rounded product and its rounding error (Dekker's product).
///
/// Each factor must be below 2^996 in magnitude, so that splitting it can't overflow, and the
/// error is exact only when the product is above 2^-969, where its low part can't underflow.
pub(crate) fn two_prod(a: f64, b: f64) -> Dd {
    let product = a * b;
    let (a_hi, a_lo) = split(a);
    let (b_hi, b_lo) = split(b);
    let error = (((a_hi * b_hi - product) + a_hi * b_lo) + a_lo * b_hi) + a_lo * b_lo;
    Dd::new(product, error)
}

/// Splits `a` into two floats of at most 26 significant bits each, whose sum is `a` (Veltkamp's
/// split), so that the product of any two halves is exact.
fn split(a: f64) -> (f64, f64) {
    /// 2^27 + 1.
    const SPLITTER: f64 = f64::from_bits(0x41a0_0000_0200_0000);
    let scaled = SPLITTER * a;
    let hi = scaled - (scaled - a);
    (hi, a - hi)
}

#[cfg(test)]
mod tests {
    use super::{Dd, fast_two_sum, two_prod, two_sum};
    use crate::float::pow2;

    #[test]
    fn from_bits_reads_both_halves() {
        assert_eq!(
            Dd::from_bits(0x3ff0_0000_0000_0000, 0xbc90_0000_0000_0000),
            Dd::new(1.0, -pow2(-54))
        );
    }

    #[test]
    fn two_sum_keeps_the_bits_rounding_drops() {
        assert_eq!(two_sum(1.0, pow2(-60)), Dd::new(1.0, pow2(-60)));
        assert_eq!(two_sum(pow2(-60), 1.0), Dd::new(1.0, pow2(-60)));
    }

    #[test]
    fn fast_two_sum_keeps_the_bits_rounding_drops() {
        assert_eq!(fast_two_sum(1.0, -pow2(-60)), Dd::new(1.0, -pow2(-60)));
    }

    #[test]
    fn two_prod_keeps_the_bits_rounding_drops() {
        // (1 + 2^-30)^2 = 1 + 2^-29 + 2^-60.
        let a = 1.0 + pow2(-30);
        assert_eq!(two_prod(a, a), Dd::new(1.0 + pow2(-29), pow2(-60)));
    }

    #[test]
    fn division_carries_the_remainder() {
        // 1/3 to about 106 bits: the low part is 1/3 - hi, which is 2^-54 / 3 to 53 bits.
        let third = Dd::new(1.0, 0.0).div(Dd::new(3.0, 0.0));
        assert_eq!(third.hi, 1.0 / 3.0);
        assert_eq!(third.lo, pow2(-54) / 3.0);
        // Multiplying back gives 1 to the last bit of both parts.
        assert_eq!(third.mul(Dd::new(3.0, 0.0)), Dd::new(1.0, 0.0));
    }

    #[test]
    fn subtraction_cancels_exactly() {
        let a = Dd::new(1.0, pow2(-70));
        assert_eq!(a.sub(Dd::new(1.0, 0.0)), Dd::new(pow2(-70), 0.0));
    }
}
