//! The conversion between a binary and a decimal floating-point number.
//!
//! The method is that of SQLite 3.54.1 (public domain). A different method
//! can give a different last digit, and then a file or a result would not
//! be the same as that of the reference version.

use super::pow10::{multiply128, power_of_ten, pwr10to2, pwr2to10, FIRST, LAST};

/// Convert `m * 2^e` to `(d, p)` with `m * 2^e` approximately `d * 10^p`.
///
/// `m` must have its highest bit set. `d` has `n` significant digits or one
/// more, and `n` is in the range from 1 to 18.
pub(super) fn fp2_convert10(m: u64, e: i32, n: i32) -> (u64, i32) {
    let p = n - 1 - pwr2to10(e + 63);
    let (mut high, _) = multiply128(m, power_of_ten(p).0);
    let shift = -(e + pwr10to2(p) + 1);
    if n == 18 {
        high >>= shift - 1;
        (((high + ((high << 1) & 2)) >> 1), -p)
    } else {
        (high >> shift, -p)
    }
}

/// The real that is nearest to `d * 10^p`. `d` must not be 0.
pub(crate) fn fp10_convert2(d: u64, p: i32) -> f64 {
    if p < FIRST {
        return 0.0;
    }
    if p > LAST {
        return f64::INFINITY;
    }
    let bits = 64 - d.leading_zeros() as i32;
    let lp = pwr10to2(p);
    let mut e = 53 - bits - lp;
    if e > 1074 {
        if e >= 1130 {
            return 0.0;
        }
        e = 1074;
    }
    let shift = -(e - (64 - bits) + lp + 3);
    let (mut power_high, mut power_low) = power_of_ten(p);
    if power_low != 0 {
        power_high += 1;
        power_low = !power_low;
    }
    let x = d << (64 - bits);
    let (mut high, low) = multiply128(x, power_high);
    let mid1 = (low >> 32) as u32;
    let mut sticky = 1;
    if high & ((1u64 << shift) - 1) == 0 {
        let mid2 = (multiply128(x, u64::from(power_low) << 32).0 >> 32) as u32;
        sticky = u64::from(mid1.wrapping_sub(mid2) > 1);
        high -= u64::from(mid1 < mid2);
    }
    let mut u = (high >> shift) | sticky;
    if u >= (1u64 << 55) - 2 {
        u = (u >> 1) | (u & 1);
        e -= 1;
    }
    let mut mantissa = (u + 1 + ((u >> 2) & 1)) >> 2;
    if e <= -972 {
        return f64::INFINITY;
    }
    if mantissa & (1u64 << 52) != 0 {
        mantissa = (mantissa & !(1u64 << 52)) | (((1075 - e) as u64) << 52);
    }
    f64::from_bits(mantissa)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_to_binary_gives_the_nearest_real() {
        assert_eq!(fp10_convert2(1, 0), 1.0);
        assert_eq!(fp10_convert2(15, -1), 1.5);
        assert_eq!(fp10_convert2(1, -1), 0.1);
        assert_eq!(fp10_convert2(123_456_789, 3), 123_456_789_000.0);
        assert_eq!(fp10_convert2(17_976_931_348_623_157, 292), f64::MAX);
        assert_eq!(
            fp10_convert2(9_007_199_254_740_993, 0),
            9_007_199_254_740_992.0
        );
        assert_eq!(fp10_convert2(u64::MAX, 0), 18_446_744_073_709_551_615.0);
    }

    #[test]
    fn decimal_to_binary_at_the_limits() {
        assert_eq!(fp10_convert2(1, -349), 0.0);
        assert_eq!(fp10_convert2(1, 348), f64::INFINITY);
        assert_eq!(fp10_convert2(1, 309), f64::INFINITY);
        assert_eq!(fp10_convert2(2, 308), f64::INFINITY);
        assert_eq!(fp10_convert2(1, -340), 0.0);
        assert_eq!(fp10_convert2(1, -325), 0.0);
        assert_eq!(fp10_convert2(5, -324), f64::from_bits(1));
        assert_eq!(fp10_convert2(3, -324), f64::from_bits(1));
        assert_eq!(
            fp10_convert2(22_250_738_585_072_014, -324),
            f64::MIN_POSITIVE
        );
        assert_eq!(fp10_convert2(1, -310), 1e-310);
    }

    #[test]
    fn binary_to_decimal_gives_the_digits() {
        // 1.0 is 2^63 * 2^-63.
        assert_eq!(
            fp2_convert10(1 << 63, -63, 18),
            (100_000_000_000_000_000, -17)
        );
        assert_eq!(fp2_convert10(1 << 63, -63, 3), (100, -2));
        // 0.5 with 4 digits.
        assert_eq!(fp2_convert10(1 << 63, -64, 4), (5000, -4));
    }
}
