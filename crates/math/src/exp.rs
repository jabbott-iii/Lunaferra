//! The exponential function, and the kernel that [`pow`](crate::pow) shares with it.
//!
//! `exp(x)` splits `x` as `k * ln 2 / 64 + r`, with `|r|` at most `ln 2 / 128`, so that
//! `exp(x) = 2^(k / 64) * exp(r)`. A table holds `2^(j / 64)` for `j` from 0 to 63 as
//! double-doubles, and a Taylor polynomial of degree 6 gives `exp(r) - 1` to about 2^-65 relative
//! error. `exp(r) - 1` is at most 1/180, so the rounding errors in computing it and in adding it to
//! the table's value move the result by less than 0.03 ulp before the last rounding. A normal
//! result is then within about 0.53 ulp of the exact value. A subnormal one rounds twice, once to
//! 53 bits and once when it is scaled into the subnormal range, which keeps it within 0.76 ulp.

use crate::dd::Dd;
use crate::float::{NAN, pow2, round_to_int, table_index};

/// 64 / ln 2, rounded.
const INV_LN2_64: f64 = f64::from_bits(0x4057_1547_652b_82fe);

/// ln 2 / 64, to 36 significant bits, so that `k * LN2_64_HI` is exact for `|k|` below 2^17.
const LN2_64_HI: f64 = f64::from_bits(0x3f86_2e42_fefa_0000);

/// ln 2 / 64 - [`LN2_64_HI`], rounded.
const LN2_64_LO: f64 = f64::from_bits(0x3d1c_f79a_bc9e_3b3a);

/// Above this, `exp` overflows to infinity: `exp(709.79)` is already past the largest float.
const OVERFLOW: f64 = 710.0;

/// Below this, `exp` underflows to 0: `exp(-745.14)` is already below half the smallest
/// subnormal float.
const UNDERFLOW: f64 = -746.0;

// The coefficients 1/2! to 1/6! of the polynomial for `exp(r) - 1 - r`, rounded. The first term
// left out, `r^7/7!`, is below 2^-65.
const EXP_C2: f64 = f64::from_bits(0x3fe0_0000_0000_0000);
const EXP_C3: f64 = f64::from_bits(0x3fc5_5555_5555_5555);
const EXP_C4: f64 = f64::from_bits(0x3fa5_5555_5555_5555);
const EXP_C5: f64 = f64::from_bits(0x3f81_1111_1111_1111);
const EXP_C6: f64 = f64::from_bits(0x3f56_c16c_16c1_6c17);

/// `2^(j / 64)` for `j` from 0 to 63, as double-doubles.
const EXP2_TABLE: [Dd; 64] = [
    Dd::from_bits(0x3ff0_0000_0000_0000, 0x0000_0000_0000_0000),
    Dd::from_bits(0x3ff0_2c9a_3e77_8061, 0xbc71_9083_535b_085d),
    Dd::from_bits(0x3ff0_59b0_d315_8574, 0x3c8d_73e2_a475_b465),
    Dd::from_bits(0x3ff0_8745_1875_9bc8, 0x3c61_86be_4bb2_84ff),
    Dd::from_bits(0x3ff0_b558_6cf9_890f, 0x3c98_a62e_4adc_610b),
    Dd::from_bits(0x3ff0_e3ec_32d3_d1a2, 0x3c40_3a17_27c5_7b53),
    Dd::from_bits(0x3ff1_1301_d012_5b51, 0xbc96_c510_3944_9b3a),
    Dd::from_bits(0x3ff1_429a_aea9_2de0, 0xbc93_2fbf_9af1_369e),
    Dd::from_bits(0x3ff1_72b8_3c7d_517b, 0xbc81_9041_b9d7_8a76),
    Dd::from_bits(0x3ff1_a35b_eb6f_cb75, 0x3c8e_5b4c_7b49_68e4),
    Dd::from_bits(0x3ff1_d487_3168_b9aa, 0x3c9e_016e_00a2_643c),
    Dd::from_bits(0x3ff2_063b_8862_8cd6, 0x3c8d_c775_814a_8495),
    Dd::from_bits(0x3ff2_387a_6e75_6238, 0x3c99_b07e_b6c7_0573),
    Dd::from_bits(0x3ff2_6b45_65e2_7cdd, 0x3c82_bd33_9940_e9d9),
    Dd::from_bits(0x3ff2_9e9d_f51f_dee1, 0x3c86_12e8_afad_1255),
    Dd::from_bits(0x3ff2_d285_a6e4_030b, 0x3c90_0247_54db_41d5),
    Dd::from_bits(0x3ff3_06fe_0a31_b715, 0x3c86_f46a_d231_82e4),
    Dd::from_bits(0x3ff3_3c08_b264_16ff, 0x3c93_2721_8436_59a6),
    Dd::from_bits(0x3ff3_71a7_373a_a9cb, 0xbc96_3aea_bf42_eae2),
    Dd::from_bits(0x3ff3_a7db_34e5_9ff7, 0xbc75_e436_d661_f5e3),
    Dd::from_bits(0x3ff3_dea6_4c12_3422, 0x3c8a_da09_11f0_9ebc),
    Dd::from_bits(0x3ff4_160a_21f7_2e2a, 0xbc5e_f369_1c30_9278),
    Dd::from_bits(0x3ff4_4e08_6061_892d, 0x3c48_9b7a_04ef_80d0),
    Dd::from_bits(0x3ff4_86a2_b5c1_3cd0, 0x3c73_c1a3_b690_62f0),
    Dd::from_bits(0x3ff4_bfda_d536_2a27, 0x3c7d_4397_afec_42e2),
    Dd::from_bits(0x3ff4_f9b2_769d_2ca7, 0xbc94_b309_d259_57e3),
    Dd::from_bits(0x3ff5_342b_569d_4f82, 0xbc80_7abe_1db1_3cad),
    Dd::from_bits(0x3ff5_6f47_36b5_27da, 0x3c99_bb2c_011d_93ad),
    Dd::from_bits(0x3ff5_ab07_dd48_5429, 0x3c96_324c_0546_47ad),
    Dd::from_bits(0x3ff5_e76f_15ad_2148, 0x3c9b_a6f9_3080_e65e),
    Dd::from_bits(0x3ff6_247e_b03a_5585, 0xbc93_83c1_7e40_b497),
    Dd::from_bits(0x3ff6_6238_8255_2225, 0xbc9b_b609_8759_1c34),
    Dd::from_bits(0x3ff6_a09e_667f_3bcd, 0xbc9b_dd34_13b2_6456),
    Dd::from_bits(0x3ff6_dfb2_3c65_1a2f, 0xbc6b_be3a_683c_88ab),
    Dd::from_bits(0x3ff7_1f75_e8ec_5f74, 0xbc81_6e47_8688_7a99),
    Dd::from_bits(0x3ff7_5feb_5642_67c9, 0xbc90_2459_5731_6dd3),
    Dd::from_bits(0x3ff7_a114_73eb_0187, 0xbc84_1577_ee04_992f),
    Dd::from_bits(0x3ff7_e2f3_36cf_4e62, 0x3c70_5d02_ba15_797e),
    Dd::from_bits(0x3ff8_2589_994c_ce13, 0xbc9d_4c1d_d415_32d8),
    Dd::from_bits(0x3ff8_68d9_9b44_92ed, 0xbc9f_c6f8_9bd4_f6ba),
    Dd::from_bits(0x3ff8_ace5_422a_a0db, 0x3c96_e9f1_5686_4b27),
    Dd::from_bits(0x3ff8_f1ae_9915_7736, 0x3c85_cc13_a2e3_976c),
    Dd::from_bits(0x3ff9_3737_b0cd_c5e5, 0xbc67_5fc7_81b5_7ebc),
    Dd::from_bits(0x3ff9_7d82_9fde_4e50, 0xbc9d_185b_7c1b_85d1),
    Dd::from_bits(0x3ff9_c491_82a3_f090, 0x3c7c_7c46_b071_f2be),
    Dd::from_bits(0x3ffa_0c66_7b5d_e565, 0xbc93_5949_5d1c_d533),
    Dd::from_bits(0x3ffa_5503_b23e_255d, 0xbc9d_2f6e_db8d_41e1),
    Dd::from_bits(0x3ffa_9e6b_5579_fdbf, 0x3c90_fac9_0ef7_fd31),
    Dd::from_bits(0x3ffa_e89f_995a_d3ad, 0x3c97_a1cd_345d_cc81),
    Dd::from_bits(0x3ffb_33a2_b84f_15fb, 0xbc62_805e_3084_d708),
    Dd::from_bits(0x3ffb_7f76_f2fb_5e47, 0xbc75_584f_7e54_ac3b),
    Dd::from_bits(0x3ffb_cc1e_904b_c1d2, 0x3c82_3dd0_7a2d_9e84),
    Dd::from_bits(0x3ffc_199b_dd85_529c, 0x3c81_1065_8950_48dd),
    Dd::from_bits(0x3ffc_67f1_2e57_d14b, 0x3c92_884d_ff48_3cad),
    Dd::from_bits(0x3ffc_b720_dcef_9069, 0x3c75_03cb_d1e9_49db),
    Dd::from_bits(0x3ffd_072d_4a07_897c, 0xbc9c_bc37_4379_7a9c),
    Dd::from_bits(0x3ffd_5818_dcfb_a487, 0x3c82_ed02_d75b_3707),
    Dd::from_bits(0x3ffd_a9e6_03db_3285, 0x3c9c_2300_696d_b532),
    Dd::from_bits(0x3ffd_fc97_337b_9b5f, 0xbc91_a5cd_4f18_4b5c),
    Dd::from_bits(0x3ffe_502e_e78b_3ff6, 0x3c83_9e89_80a9_cc8f),
    Dd::from_bits(0x3ffe_a4af_a2a4_90da, 0xbc9e_9c23_179c_2893),
    Dd::from_bits(0x3ffe_fa1b_ee61_5a27, 0x3c9d_c7f4_86a4_b6b0),
    Dd::from_bits(0x3fff_5076_5b6e_4540, 0x3c99_d3e1_2dd8_a18b),
    Dd::from_bits(0x3fff_a7c1_819e_90d8, 0x3c87_4853_f3a5_931e),
];

/// The exponential function, e^`x`.
///
/// The result is within one unit in the last place of the exact value, and the same bits on
/// every target. Special values follow Annex F of the C standard: `exp(±0)` is 1, `exp(-inf)` is
/// +0, and `exp(inf)` is `inf`. A result too large for a float is `inf`, one too small is +0 or a
/// subnormal number, and a NaN gives the NaN with bits `0x7ff8_0000_0000_0000`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::exp(1.0), std::f64::consts::E);
/// assert_eq!(lunaferra_math::exp(f64::NEG_INFINITY), 0.0);
/// ```
#[must_use]
pub fn exp(x: f64) -> f64 {
    if x.is_nan() {
        return NAN;
    }
    exp_dd(Dd::new(x, 0.0))
}

/// e^(`x.hi + x.lo`), rounded, for a non-NaN `x`.
pub(crate) fn exp_dd(x: Dd) -> f64 {
    if x.hi > OVERFLOW {
        return f64::INFINITY;
    }
    if x.hi < UNDERFLOW {
        return 0.0;
    }
    let (kf, k) = round_to_int(x.hi * INV_LN2_64);
    // `kf * LN2_64_HI` is exact and within a factor of 2 of `x.hi`, so the first difference is
    // exact; only the small second one rounds.
    let r = (x.hi - kf * LN2_64_HI) + (x.lo - kf * LN2_64_LO);
    let p = r + r * r * (EXP_C2 + r * (EXP_C3 + r * (EXP_C4 + r * (EXP_C5 + r * EXP_C6))));
    let t = EXP2_TABLE[table_index(k & 63)];
    scale(t.hi + (t.lo + t.hi * p), k >> 6)
}

/// `v * 2^n`, for `v` from 1/2 to 2 and `n` from -1077 to 1024, with at most one rounding.
fn scale(v: f64, n: i32) -> f64 {
    if n > 1023 {
        // 2^1024 isn't a float, so double `v` first; the product overflows only if the result
        // does.
        v * 2.0 * pow2(1023)
    } else if n < -1022 {
        // The first product is exact, and the second rounds once into the subnormal range.
        v * pow2(n + 1000) * pow2(-1000)
    } else {
        v * pow2(n)
    }
}
