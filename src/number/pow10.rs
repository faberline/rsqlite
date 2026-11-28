//! Powers of ten as 96-bit binary numbers.
//!
//! The tables and the method are those of SQLite 3.54.1 (public domain), so
//! that a conversion between a real and text gives the same result.

/// The smallest power of ten that [`power_of_ten`] knows.
pub(super) const FIRST: i32 = -348;
/// The largest power of ten that [`power_of_ten`] knows.
pub(super) const LAST: i32 = 347;

/// The top 64 bits of `10^p` for `p` from 0 to 26. These values are exact.
const BASE: [u64; 27] = [
    0x8000000000000000,
    0xa000000000000000,
    0xc800000000000000,
    0xfa00000000000000,
    0x9c40000000000000,
    0xc350000000000000,
    0xf424000000000000,
    0x9896800000000000,
    0xbebc200000000000,
    0xee6b280000000000,
    0x9502f90000000000,
    0xba43b74000000000,
    0xe8d4a51000000000,
    0x9184e72a00000000,
    0xb5e620f480000000,
    0xe35fa931a0000000,
    0x8e1bc9bf04000000,
    0xb1a2bc2ec5000000,
    0xde0b6b3a76400000,
    0x8ac7230489e80000,
    0xad78ebc5ac620000,
    0xd8d726b7177a8000,
    0x878678326eac9000,
    0xa968163f0a57b400,
    0xd3c21bcecceda100,
    0x84595161401484a0,
    0xa56fa5b99019a5c8,
];

/// The top 64 bits of `10^(27 * (i - 13))`. Entry 13 is `10^-1`.
const SCALE: [u64; 26] = [
    0x8049a4ac0c5811ae,
    0xcf42894a5dce35ea,
    0xa76c582338ed2621,
    0x873e4f75e2224e68,
    0xda7f5bf590966848,
    0xb080392cc4349dec,
    0x8e938662882af53e,
    0xe65829b3046b0afa,
    0xba121a4650e4ddeb,
    0x964e858c91ba2655,
    0xf2d56790ab41c2a2,
    0xc428d05aa4751e4c,
    0x9e74d1b791e07e48,
    0xcccccccccccccccc,
    0xcecb8f27f4200f3a,
    0xa70c3c40a64e6c51,
    0x86f0ac99b4e8dafd,
    0xda01ee641a708de9,
    0xb01ae745b101e9e4,
    0x8e41ade9fbebc27d,
    0xe5d3ef282a242e81,
    0xb9a74a0637ce2ee1,
    0x95f83d0a1fb69cd9,
    0xf24a01a73cf2dccf,
    0xc3b8358109e84f07,
    0x9e19db92b4e31ba9,
];

/// The next 32 bits of each [`SCALE`] entry.
const SCALE_LOW: [u32; 26] = [
    0x205b896d, 0x52064cad, 0xaf2af2b8, 0x5a7744a7, 0xaf39a475, 0xbd8d794e, 0x547eb47b, 0x0cb4a5a3,
    0x92f34d62, 0x3a6a07f9, 0xfae27299, 0xaa97e14c, 0x775ea265, 0xcccccccc, 0x00000000, 0x999090b6,
    0x69a028bb, 0xe80e6f48, 0x5ec05dd0, 0x14588f14, 0x8f1668c9, 0x6d953e2c, 0x4abdaf10, 0xbc633b39,
    0x0a862f81, 0x6c07a2c2,
];

/// The high 64 bits and the low 64 bits of `a * b`.
pub(super) fn multiply128(a: u64, b: u64) -> (u64, u64) {
    let product = u128::from(a) * u128::from(b);
    ((product >> 64) as u64, product as u64)
}

/// The top 96 bits of the product of a 96-bit number and a 64-bit number.
fn multiply160(a: u64, a_low: u32, b: u64) -> (u64, u32) {
    let product = u128::from(a) * u128::from(b) + ((u128::from(a_low) * u128::from(b)) >> 32);
    ((product >> 64) as u64, (product >> 32) as u32)
}

/// The top 96 bits of `10^p`: 64 bits with the highest bit set, then 32 bits.
///
/// `p` must be in the range from [`FIRST`] to [`LAST`].
pub(super) fn power_of_ten(p: i32) -> (u64, u32) {
    if p == -1 {
        return (SCALE[13], SCALE_LOW[13]);
    }
    if (0..27).contains(&p) {
        return (BASE[p as usize], 0);
    }
    // `g` rounds down and `n` is not negative.
    let group = (p.div_euclid(27) + 13) as usize;
    let n = p.rem_euclid(27) as usize;
    let scale = SCALE[group];
    if n == 0 {
        return (scale, SCALE_LOW[group]);
    }
    let (mut high, mut low) = multiply160(scale, SCALE_LOW[group], BASE[n]);
    if high >> 63 == 0 {
        high = (high << 1) | u64::from(low >> 31);
        low = (low << 1) | 1;
    }
    (high, low)
}

/// `floor(log2(10^p))`.
pub(super) fn pwr10to2(p: i32) -> i32 {
    (p * 108_853) >> 15
}

/// `floor(log10(2^p))`.
pub(super) fn pwr2to10(p: i32) -> i32 {
    (p * 78_913) >> 18
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_powers_are_exact() {
        assert_eq!(power_of_ten(0), (1 << 63, 0));
        assert_eq!(power_of_ten(1), (10 << 60, 0));
        assert_eq!(power_of_ten(26).0, BASE[26]);
    }

    #[test]
    fn a_power_from_the_scale_table() {
        assert_eq!(power_of_ten(-1), (0xcccc_cccc_cccc_cccc, 0xcccc_cccc));
        assert_eq!(power_of_ten(27), (SCALE[14], SCALE_LOW[14]));
        assert_eq!(power_of_ten(-27), (SCALE[12], SCALE_LOW[12]));
    }

    #[test]
    fn a_product_has_its_highest_bit_set() {
        for p in FIRST..=LAST {
            assert_eq!(power_of_ten(p).0 >> 63, 1, "10^{p}");
        }
        // 10^28 = 10^27 * 10 needs the shift by one bit; 10^-2 does too.
        assert_eq!(power_of_ten(28).0, 0x813f_3978_f894_0984);
        assert_eq!(power_of_ten(-2).0, 0xa3d7_0a3d_70a3_d70a);
    }

    #[test]
    fn the_logarithms_round_down() {
        assert_eq!(pwr10to2(1), 3);
        assert_eq!(pwr10to2(-1), -4);
        assert_eq!(pwr2to10(10), 3);
        assert_eq!(pwr2to10(-1), -1);
    }
}
