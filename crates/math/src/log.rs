//! The logarithms: natural, base 2, base 10, and any base.
//!
//! Each splits `x` as `2^e * m`, with `m` from sqrt(1/2) to sqrt(2), so that `ln x = e ln 2 +
//! ln m`. A table holds `ln c` for each `c = k / 128` from 91/128 to 181/128, and for the `c`
//! nearest `m`, `ln(m / c) = 2 atanh(s)` with `s = (m - c) / (m + c)`, at most 2^-8.5 in
//! magnitude. The series `2s + 2s^3/3 + ...` then needs five terms. The sum is carried as a
//! double-double with a relative error below about 2^-68, which [`pow`](crate::pow) and the
//! logarithm in any base need, and rounds once at the end.
//!
//! `x` near 1 takes `e = 0` and `c = 1`, so `ln x` is the series alone, with no cancellation.

use crate::dd::{Dd, fast_two_sum, two_sum};
use crate::float::{NAN, SIGNIFICAND_MASK, biased_exponent, pow2, round_to_int, table_index};

/// ln 2, to 42 significant bits, so that `e * LN2_HI` is exact for every exponent `e`.
const LN2_HI: f64 = f64::from_bits(0x3fe6_2e42_fefa_3800);

/// ln 2 - [`LN2_HI`], rounded.
const LN2_LO: f64 = f64::from_bits(0x3d2e_f357_93c7_6730);

/// 1 / ln 2, for `log2`.
const INV_LN2: Dd = Dd::from_bits(0x3ff7_1547_652b_82fe, 0x3c77_77d0_ffda_0d24);

/// 1 / ln 10, for `log10`.
const INV_LN10: Dd = Dd::from_bits(0x3fdb_cb7b_1526_e50e, 0x3c69_5355_baaa_fad3);

/// sqrt(2), rounded up: a significand at or above it is halved.
const SQRT_2: f64 = f64::from_bits(0x3ff6_a09e_667f_3bcd);

/// The bits of 1.0, whose exponent gives a significand from 1 to 2.
const ONE_BITS: u64 = 0x3ff0_0000_0000_0000;

// The coefficients 2/3, 2/5, 2/7, and 2/9 of the series for `2 atanh(s) - 2s`, rounded.
const LOG_C3: f64 = f64::from_bits(0x3fe5_5555_5555_5555);
const LOG_C5: f64 = f64::from_bits(0x3fd9_9999_9999_999a);
const LOG_C7: f64 = f64::from_bits(0x3fd2_4924_9249_2492);
const LOG_C9: f64 = f64::from_bits(0x3fcc_71c7_1c71_c71c);

/// `ln(k / 128)` for `k` from 91 to 181, as double-doubles.
const LOG_TABLE: [Dd; 91] = [
    Dd::from_bits(0xbfd5_d5bd_df59_5f30, 0x3c76_5411_48cb_b8a2), // ln(91/128)
    Dd::from_bits(0xbfd5_22ae_0738_a3d8, 0x3c68_f7e9_b38a_6979), // ln(92/128)
    Dd::from_bits(0xbfd4_718d_c271_c41b, 0xbc38_fb4c_14c5_6eef), // ln(93/128)
    Dd::from_bits(0xbfd3_c252_7733_3184, 0x3c72_ad27_e50a_8ec6), // ln(94/128)
    Dd::from_bits(0xbfd3_14f1_e1d3_5ce4, 0x3c73_d699_09e5_c3dc), // ln(95/128)
    Dd::from_bits(0xbfd2_6962_1134_db92, 0xbc7e_0efa_dd9d_b02b), // ln(96/128)
    Dd::from_bits(0xbfd1_bf99_635a_6b95, 0x3c61_2aeb_8424_9223), // ln(97/128)
    Dd::from_bits(0xbfd1_178e_8227_e47c, 0x3c60_e63a_5f01_c691), // ln(98/128)
    Dd::from_bits(0xbfd0_7138_604d_5862, 0xbc7c_db16_ed4e_9138), // ln(99/128)
    Dd::from_bits(0xbfcf_991c_6cb3_b379, 0xbc6f_6650_66f9_80a2), // ln(100/128)
    Dd::from_bits(0xbfce_530e_ffe7_1012, 0xbc42_2760_41f4_3042), // ln(101/128)
    Dd::from_bits(0xbfcd_1037_f265_5e7b, 0xbc66_0629_2424_71a2), // ln(102/128)
    Dd::from_bits(0xbfcb_d087_383b_d8ad, 0xbc3d_d355_f6a5_16d7), // ln(103/128)
    Dd::from_bits(0xbfca_93ed_3c8a_d9e3, 0xbc6b_cafa_9de9_7203), // ln(104/128)
    Dd::from_bits(0xbfc9_5a5a_dcf7_017f, 0xbc51_42c5_07fb_7a3d), // ln(105/128)
    Dd::from_bits(0xbfc8_23c1_6551_a3c2, 0x3c61_232c_e70b_e781), // ln(106/128)
    Dd::from_bits(0xbfc6_f012_8b75_6abc, 0x3c68_de59_c21e_166c), // ln(107/128)
    Dd::from_bits(0xbfc5_bf40_6b54_3db2, 0x3c21_f5b4_4c0d_f7e7), // ln(108/128)
    Dd::from_bits(0xbfc4_913d_8333_b561, 0x3c50_d560_4930_f135), // ln(109/128)
    Dd::from_bits(0xbfc3_65fc_b015_9016, 0xbc57_d411_a5b9_44ad), // ln(110/128)
    Dd::from_bits(0xbfc2_3d71_2a49_c202, 0x3c66_e381_6105_1d69), // ln(111/128)
    Dd::from_bits(0xbfc1_178e_8227_e47c, 0x3c50_e63a_5f01_c691), // ln(112/128)
    Dd::from_bits(0xbfbf_e891_39db_d566, 0x3c5a_c9f4_215f_9393), // ln(113/128)
    Dd::from_bits(0xbfbd_a727_6384_46a2, 0xbc54_01fa_7173_3019), // ln(114/128)
    Dd::from_bits(0xbfbb_6ac8_8dad_5b1c, 0x3c40_057e_ed1c_a59f), // ln(115/128)
    Dd::from_bits(0xbfb9_335e_5d59_4989, 0x3c54_78a8_5704_ccb7), // ln(116/128)
    Dd::from_bits(0xbfb7_00d3_0aea_c0e1, 0x3c27_2566_212c_dd05), // ln(117/128)
    Dd::from_bits(0xbfb4_d311_5d20_7eac, 0xbc57_69f4_2c78_42cc), // ln(118/128)
    Dd::from_bits(0xbfb2_aa04_a447_17a5, 0x3c5d_15d3_8d2f_a3f7), // ln(119/128)
    Dd::from_bits(0xbfb0_8598_b59e_3a07, 0x3c5d_d700_9902_bf32), // ln(120/128)
    Dd::from_bits(0xbfac_cb73_cddd_b2cc, 0x3c4e_48fb_0500_efd4), // ln(121/128)
    Dd::from_bits(0xbfa8_94aa_149f_b343, 0xbc3a_8be9_7660_a23d), // ln(122/128)
    Dd::from_bits(0xbfa4_66ae_d42d_e3ea, 0x3c4c_dd6f_7f4a_137e), // ln(123/128)
    Dd::from_bits(0xbfa0_415d_89e7_4444, 0xbc4c_05cf_1d75_3622), // ln(124/128)
    Dd::from_bits(0xbf98_4925_28c8_cabf, 0x3c3d_192d_0619_fa67), // ln(125/128)
    Dd::from_bits(0xbf90_2056_5893_5847, 0xbc32_7c8e_8416_e71f), // ln(126/128)
    Dd::from_bits(0xbf80_1015_7588_de71, 0xbc14_6662_d417_ced0), // ln(127/128)
    Dd::from_bits(0x0000_0000_0000_0000, 0x0000_0000_0000_0000), // ln(128/128)
    Dd::from_bits(0x3f7f_e02a_6b10_6789, 0xbbce_44b7_e371_1ebf), // ln(129/128)
    Dd::from_bits(0x3f8f_c0a8_b0fc_03e4, 0xbc18_3092_c596_42a1), // ln(130/128)
    Dd::from_bits(0x3f97_b91b_07d5_b11b, 0xbc35_b602_ace3_a510), // ln(131/128)
    Dd::from_bits(0x3f9f_829b_0e78_3300, 0x3c33_3e3f_04f1_ef23), // ln(132/128)
    Dd::from_bits(0x3fa3_9e87_b9fe_bd60, 0xbc45_bfa9_37f5_51bb), // ln(133/128)
    Dd::from_bits(0x3fa7_7458_f632_dcfc, 0x3c41_8d3c_a87b_9296), // ln(134/128)
    Dd::from_bits(0x3fab_42dd_7119_71bf, 0xbc3e_b975_9c13_0499), // ln(135/128)
    Dd::from_bits(0x3faf_0a30_c011_62a6, 0x3c48_5f32_5c5b_bacd), // ln(136/128)
    Dd::from_bits(0x3fb1_6536_eea3_7ae1, 0xbc37_9da3_e8c2_2cda), // ln(137/128)
    Dd::from_bits(0x3fb3_41d7_961b_d1d1, 0xbc5b_599f_227b_ecbb), // ln(138/128)
    Dd::from_bits(0x3fb5_1b07_3f06_183f, 0x3c5a_49e3_9a1a_8be4), // ln(139/128)
    Dd::from_bits(0x3fb6_f0d2_8ae5_6b4c, 0xbc59_06d9_9184_b992), // ln(140/128)
    Dd::from_bits(0x3fb8_c345_d631_9b21, 0xbc24_a697_ab34_24a9), // ln(141/128)
    Dd::from_bits(0x3fba_926d_3a4a_d563, 0x3c59_42f4_8aa7_0ea9), // ln(142/128)
    Dd::from_bits(0x3fbc_5e54_8f5b_c743, 0x3c35_d617_ef81_61b1), // ln(143/128)
    Dd::from_bits(0x3fbe_2707_6e2a_f2e6, 0xbc36_1578_001e_0162), // ln(144/128)
    Dd::from_bits(0x3fbf_ec91_31db_eabb, 0xbc55_746b_9981_b36c), // ln(145/128)
    Dd::from_bits(0x3fc0_d77e_7cd0_8e59, 0x3c69_a5dc_5e90_30ac), // ln(146/128)
    Dd::from_bits(0x3fc1_b72a_d52f_67a0, 0x3c54_8302_3472_cd74), // ln(147/128)
    Dd::from_bits(0x3fc2_9552_f81f_f523, 0x3c63_0177_1c40_7dbf), // ln(148/128)
    Dd::from_bits(0x3fc3_71fc_201e_8f74, 0x3c5d_e6cb_62af_18a0), // ln(149/128)
    Dd::from_bits(0x3fc4_4d2b_6ccb_7d1e, 0x3c69_f4f6_543e_1f88), // ln(150/128)
    Dd::from_bits(0x3fc5_26e5_e3a1_b438, 0xbc67_46ff_8a47_0d3a), // ln(151/128)
    Dd::from_bits(0x3fc5_ff30_70a7_93d4, 0xbc5b_c60e_fafc_6f6e), // ln(152/128)
    Dd::from_bits(0x3fc6_d60f_e719_d21d, 0xbc6c_aae2_68ec_d179), // ln(153/128)
    Dd::from_bits(0x3fc7_ab89_0210_d909, 0x3c4b_e36b_2d6a_0608), // ln(154/128)
    Dd::from_bits(0x3fc8_7fa0_6520_c911, 0xbc6b_f7fd_bfa0_8d9a), // ln(155/128)
    Dd::from_bits(0x3fc9_525a_9cf4_56b4, 0x3c6d_904c_1d4e_2e26), // ln(156/128)
    Dd::from_bits(0x3fca_23bc_1fe2_b563, 0x3c49_3711_b07a_998c), // ln(157/128)
    Dd::from_bits(0x3fca_f3c9_4e80_bff3, 0xbc53_98cf_f364_1985), // ln(158/128)
    Dd::from_bits(0x3fcb_c286_742d_8cd6, 0x3c54_fce7_4487_0f55), // ln(159/128)
    Dd::from_bits(0x3fcc_8ff7_c79a_9a22, 0xbc64_f689_f843_4012), // ln(160/128)
    Dd::from_bits(0x3fcd_5c21_6b4f_bb91, 0x3c66_e443_597e_4d40), // ln(161/128)
    Dd::from_bits(0x3fce_2707_6e2a_f2e6, 0xbc46_1578_001e_0162), // ln(162/128)
    Dd::from_bits(0x3fce_f0ad_cbdc_5936, 0x3c64_8637_950d_c20d), // ln(163/128)
    Dd::from_bits(0x3fcf_b918_6d5e_3e2b, 0xbc6c_aaae_64f2_1acb), // ln(164/128)
    Dd::from_bits(0x3fd0_4025_94b4_d041, 0xbc62_8ec2_17a5_022d), // ln(165/128)
    Dd::from_bits(0x3fd0_a324_e273_90e3, 0x3c77_dcfd_e806_1c03), // ln(166/128)
    Dd::from_bits(0x3fd1_058b_f9ae_4ad5, 0x3c58_9fa0_ab4c_b31d), // ln(167/128)
    Dd::from_bits(0x3fd1_675c_abab_a60e, 0x3c2c_e63e_ab88_3717), // ln(168/128)
    Dd::from_bits(0x3fd1_c898_c169_99fb, 0xbc30_e5c6_2aff_1c44), // ln(169/128)
    Dd::from_bits(0x3fd2_2941_fbcf_7966, 0xbc77_6f5e_b096_28af), // ln(170/128)
    Dd::from_bits(0x3fd2_895a_13de_86a3, 0x3c77_ad24_c13f_040e), // ln(171/128)
    Dd::from_bits(0x3fd2_e8e2_bae1_1d31, 0xbc78_f4cd_b95e_bdf9), // ln(172/128)
    Dd::from_bits(0x3fd3_47dd_9a98_7d55, 0xbc64_dd4c_5809_19f8), // ln(173/128)
    Dd::from_bits(0x3fd3_a64c_5569_45ea, 0xbc6c_6865_1945_f97c), // ln(174/128)
    Dd::from_bits(0x3fd4_0430_8686_a7e4, 0xbc70_bcfb_6082_ce6d), // ln(175/128)
    Dd::from_bits(0x3fd4_618b_c21c_5ec2, 0x3c7f_42de_cdec_cf1d), // ln(176/128)
    Dd::from_bits(0x3fd4_be5f_9577_78a1, 0xbc62_59b3_5b04_813d), // ln(177/128)
    Dd::from_bits(0x3fd5_1aad_872d_f82d, 0x3c43_927a_c19f_55e3), // ln(178/128)
    Dd::from_bits(0x3fd5_7677_1745_5a6c, 0x3c75_26ad_b283_660c), // ln(179/128)
    Dd::from_bits(0x3fd5_d1bd_bf58_09ca, 0x3c74_2363_83dc_7fe1), // ln(180/128)
    Dd::from_bits(0x3fd6_2c82_f2b9_c795, 0x3c67_b7af_9153_00e5), // ln(181/128)
];

/// The natural logarithm of `x`.
///
/// The result is within one unit in the last place of the exact value, and the same bits on
/// every target. Special values follow Annex F of the C standard: `log(±0)` is `-inf`, `log(1)`
/// is +0, `log(inf)` is `inf`, and a negative `x` or a NaN gives the NaN with bits
/// `0x7ff8_0000_0000_0000`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::log(std::f64::consts::E), 1.0);
/// assert_eq!(lunaferra_math::log(0.0), f64::NEG_INFINITY);
/// ```
#[must_use]
pub fn log(x: f64) -> f64 {
    match special(x) {
        Some(result) => result,
        None => log_dd(x).to_f64(),
    }
}

/// The base-2 logarithm of `x`.
///
/// The result is within one unit in the last place of the exact value, and exact for a power of
/// two. Special values are those of [`log`].
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::log2(1024.0), 10.0);
/// assert_eq!(lunaferra_math::log2(f64::from_bits(1)), -1074.0);
/// ```
#[must_use]
pub fn log2(x: f64) -> f64 {
    if let Some(result) = special(x) {
        return result;
    }
    let (e, m) = decompose(x);
    let fraction = log_mantissa(m).mul(INV_LN2);
    let sum = two_sum(f64::from(e), fraction.hi);
    sum.hi + (sum.lo + fraction.lo)
}

/// The base-10 logarithm of `x`.
///
/// The result is within one unit in the last place of the exact value. Special values are those
/// of [`log`].
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::log10(1000.0), 3.0);
/// ```
#[must_use]
pub fn log10(x: f64) -> f64 {
    match special(x) {
        Some(result) => result,
        None => log_dd(x).mul(INV_LN10).to_f64(),
    }
}

/// The logarithm of `x` in base `base`, as Lua 5.5's `math.log(x, base)` takes it.
///
/// Base 2 gives [`log2`], and base 10 [`log10`], as Lua 5.5 chooses them. For any other base, when
/// `x` and `base` are both positive, finite, and not 1, the result is within one unit in the last
/// place of the exact value. Otherwise it is `log(x) / log(base)` under IEEE 754's rules for
/// infinities and zeros, as Lua 5.5 computes it: `log_base(0.0, 3.0)` is `-inf`, and
/// `log_base(3.0, 1.0)` is `inf`. A NaN result is the NaN with bits `0x7ff8_0000_0000_0000`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::log_base(81.0, 3.0), 4.0);
/// assert_eq!(lunaferra_math::log_base(8.0, 2.0), 3.0);
/// ```
#[must_use]
pub fn log_base(x: f64, base: f64) -> f64 {
    if base == 2.0 {
        return log2(x);
    }
    if base == 10.0 {
        return log10(x);
    }
    if is_regular(x) && is_regular(base) {
        return log_dd(x).div(log_dd(base)).to_f64();
    }
    let quotient = log(x) / log(base);
    if quotient.is_nan() { NAN } else { quotient }
}

/// ln `x` as a double-double, for a positive finite `x`, with a relative error below about 2^-68.
pub(crate) fn log_dd(x: f64) -> Dd {
    let (e, m) = decompose(x);
    let ef = f64::from(e);
    let mantissa = log_mantissa(m);
    let sum = two_sum(ef * LN2_HI, mantissa.hi);
    fast_two_sum(sum.hi, sum.lo + (mantissa.lo + ef * LN2_LO))
}

/// The result for an `x` that isn't positive and finite, the same for every base.
fn special(x: f64) -> Option<f64> {
    if x.is_nan() || x < 0.0 {
        Some(NAN)
    } else if x == 0.0 {
        Some(f64::NEG_INFINITY)
    } else if x == f64::INFINITY {
        Some(x)
    } else {
        None
    }
}

/// Whether `v` is positive, finite, and not 1, so that its logarithm is finite and not zero.
fn is_regular(v: f64) -> bool {
    v > 0.0 && v < f64::INFINITY && v != 1.0
}

/// Splits a positive finite `x` into `e` and `m`, with `x = 2^e * m` and `m` from sqrt(1/2) to
/// sqrt(2).
fn decompose(x: f64) -> (i32, f64) {
    let (x, offset) = if biased_exponent(x) == 0 {
        // A subnormal number: scaling it by 2^54 makes it normal, exactly.
        (x * pow2(54), -54)
    } else {
        (x, 0)
    };
    let e = i32::from(biased_exponent(x)) - 1023 + offset;
    let m = f64::from_bits((x.to_bits() & SIGNIFICAND_MASK) | ONE_BITS);
    if m >= SQRT_2 {
        (e + 1, m * 0.5)
    } else {
        (e, m)
    }
}

/// ln `m` as a double-double, for `m` from sqrt(1/2) to sqrt(2).
fn log_mantissa(m: f64) -> Dd {
    let (kf, k) = round_to_int(m * 128.0);
    let c = kf * pow2(-7);
    // `m` and `c` are within 1/256 of each other, so `m - c` is exact.
    let s = Dd::new(m - c, 0.0).div(two_sum(m, c));
    let s2 = s.hi * s.hi;
    let tail = s.hi * s2 * (LOG_C3 + s2 * (LOG_C5 + s2 * (LOG_C7 + s2 * LOG_C9)));
    let table = LOG_TABLE[table_index(k - 91)];
    let sum = two_sum(table.hi, 2.0 * s.hi);
    fast_two_sum(sum.hi, sum.lo + (table.lo + 2.0 * s.lo + tail))
}
