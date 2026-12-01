//! π and the fractions of it that the trigonometric functions reduce by and their inverses
//! return.

use crate::dd::Dd;

/// π, as a double-double.
pub(crate) const PI: Dd = Dd::from_bits(0x4009_21fb_5444_2d18, 0x3ca1_a626_3314_5c07);

/// π/2, as a double-double.
pub(crate) const PI_2: Dd = Dd::from_bits(0x3ff9_21fb_5444_2d18, 0x3c91_a626_3314_5c07);

/// π/4, rounded.
pub(crate) const PI_4: f64 = f64::from_bits(0x3fe9_21fb_5444_2d18);

/// 3π/4, rounded.
pub(crate) const PI_3_4: f64 = f64::from_bits(0x4002_d97c_7f33_21d2);
