//! Text to a real, and a real to text, with the rules of SQLite 3.54.1.

use super::convert::{fp10_convert2, fp2_convert10};

/// The result of [`parse_real`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ParsedReal {
    /// The value of the longest prefix that is a number, or 0.0.
    pub(crate) value: f64,
    /// True if the complete text is one number. White space can be around it.
    pub(crate) pure: bool,
    /// True if the number has a decimal point or an exponent.
    pub(crate) real_form: bool,
}

/// The white space of SQLite.
fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// The largest mantissa that can take one more digit.
const MANTISSA_LIMIT: u64 = (u64::MAX - 9) / 10;

/// Read a number from the start of `text`.
///
/// A zero byte ends the text, as in the reference version.
pub(crate) fn parse_real(text: &[u8]) -> ParsedReal {
    let at = |i: usize| text.get(i).copied().unwrap_or(0);
    let mut i = 0;
    while is_space(at(i)) {
        i += 1;
    }
    let negative = at(i) == b'-';
    if negative || at(i) == b'+' {
        i += 1;
    }
    let mut seen_digit = false;
    let mut real_form = false;
    let mut mantissa: u64 = 0;
    let mut exponent: i32 = 0;
    while at(i).is_ascii_digit() {
        seen_digit = true;
        if mantissa >= MANTISSA_LIMIT {
            exponent += 1;
        } else {
            mantissa = mantissa * 10 + u64::from(at(i) - b'0');
        }
        i += 1;
    }
    if at(i) == b'.' {
        i += 1;
        while at(i).is_ascii_digit() {
            seen_digit = true;
            if mantissa < MANTISSA_LIMIT {
                mantissa = mantissa * 10 + u64::from(at(i) - b'0');
                exponent -= 1;
            }
            i += 1;
        }
        real_form = true;
    }
    let not_a_number = ParsedReal {
        value: 0.0,
        pure: false,
        real_form: false,
    };
    if !seen_digit {
        return not_a_number;
    }
    if matches!(at(i), b'e' | b'E') {
        let sign_len = usize::from(matches!(at(i + 1), b'+' | b'-'));
        let mut j = i + 1 + sign_len;
        if at(j).is_ascii_digit() {
            let mut value: i32 = 0;
            while at(j).is_ascii_digit() {
                value = (value * 10 + i32::from(at(j) - b'0')).min(10_000);
                j += 1;
            }
            exponent += if at(i + 1) == b'-' { -value } else { value };
            real_form = true;
            i = j;
        }
    }
    let magnitude = match mantissa {
        0 => 0.0,
        _ => fp10_convert2(mantissa, exponent),
    };
    while is_space(at(i)) {
        i += 1;
    }
    ParsedReal {
        value: if negative { -magnitude } else { magnitude },
        pure: at(i) == 0,
        real_form,
    }
}

/// The number that the decimal digits in `digits` give.
fn number_of(digits: &[u8]) -> u64 {
    digits
        .iter()
        .fold(0, |sum, digit| sum * 10 + u64::from(digit - b'0'))
}

/// The significant digits of a positive real and the position of the decimal
/// point. The digits are the shortest that give the real back, or 17 digits.
fn decode(real: f64) -> (Vec<u8>, i32) {
    let bits = real.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & 0x000f_ffff_ffff_ffff;
    let (mantissa, e) = if biased == 0 {
        let shift = fraction.leading_zeros();
        (fraction << shift, -1074 - shift as i32)
    } else {
        ((fraction << 11) | (1 << 63), biased - 1086)
    };
    let (decimal, exp) = fp2_convert10(mantissa, e, 18);
    let mut z = decimal.to_string().into_bytes();
    let n = z.len() as i32;
    let mut point = n + exp;
    let mut round = 17;
    if z[15] == b'9' && z[14] == b'9' {
        let mut jj = 14;
        while jj > 0 && z[jj - 1] == b'9' {
            jj -= 1;
        }
        if real == fp10_convert2(number_of(&z[..jj]) + 1, exp + n - jj as i32) {
            round = jj + 1;
        }
    } else if point >= n || (z[15] == b'0' && z[14] == b'0' && z[13] == b'0') {
        let mut jj = 13;
        while z[jj - 1] == b'0' {
            jj -= 1;
        }
        if real == fp10_convert2(number_of(&z[..jj]), exp + n - jj as i32) {
            round = jj + 1;
        }
    }
    let round_up = z[round] >= b'5';
    z.truncate(round);
    if round_up {
        let mut j = round;
        while j > 0 && z[j - 1] == b'9' {
            z[j - 1] = b'0';
            j -= 1;
        }
        if j == 0 {
            z.insert(0, b'1');
            point += 1;
        } else {
            z[j - 1] += 1;
        }
    }
    while z.last() == Some(&b'0') {
        z.truncate(z.len() - 1);
    }
    (z, point)
}

/// The text of a real, as the reference version gives it (`%!.17g`).
pub(crate) fn format_real(real: f64) -> String {
    if real.is_nan() {
        return "NaN".to_string();
    }
    if real.is_infinite() {
        return if real < 0.0 { "-Inf" } else { "Inf" }.to_string();
    }
    if real == 0.0 {
        return "0.0".to_string();
    }
    let (digits, point) = decode(real.abs());
    let digits = String::from_utf8_lossy(&digits);
    let exp = point - 1;
    let sign = if real < 0.0 { "-" } else { "" };
    if !(-4..=16).contains(&exp) {
        let fraction = if digits.len() > 1 { &digits[1..] } else { "0" };
        let exp_sign = if exp < 0 { '-' } else { '+' };
        let first = &digits[..1];
        return format!("{sign}{first}.{fraction}e{exp_sign}{:02}", exp.abs());
    }
    if exp < 0 {
        let zeros = "0".repeat((-1 - exp) as usize);
        return format!("{sign}0.{zeros}{digits}");
    }
    let whole = (exp + 1) as usize;
    if digits.len() > whole {
        let (head, fraction) = digits.split_at(whole);
        return format!("{sign}{head}.{fraction}");
    }
    format!("{sign}{digits}{}.0", "0".repeat(whole - digits.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real(text: &str) -> (f64, bool, bool) {
        let parsed = parse_real(text.as_bytes());
        (parsed.value, parsed.pure, parsed.real_form)
    }

    #[test]
    fn text_that_is_one_number() {
        assert_eq!(real("12"), (12.0, true, false));
        assert_eq!(real("  -12  "), (-12.0, true, false));
        assert_eq!(real("+1.5"), (1.5, true, true));
        assert_eq!(real("1."), (1.0, true, true));
        assert_eq!(real(".5"), (0.5, true, true));
        assert_eq!(real("1e3"), (1000.0, true, true));
        assert_eq!(real("1E+3"), (1000.0, true, true));
        assert_eq!(real("25e-1\t"), (2.5, true, true));
        assert_eq!(real("0.0"), (0.0, true, true));
        assert_eq!(real("-0"), (0.0, true, false));
        assert_eq!(real("1e999"), (f64::INFINITY, true, true));
        assert_eq!(real("1e99999999999"), (f64::INFINITY, true, true));
        assert_eq!(real("1e-999"), (0.0, true, true));
    }

    #[test]
    fn text_with_other_characters() {
        assert_eq!(real(""), (0.0, false, false));
        assert_eq!(real("abc"), (0.0, false, false));
        assert_eq!(real("."), (0.0, false, false));
        assert_eq!(real("-"), (0.0, false, false));
        assert_eq!(real("- 1"), (0.0, false, false));
        assert_eq!(real("1abc"), (1.0, false, false));
        assert_eq!(real(" 0.5e"), (0.5, false, true));
        assert_eq!(real("2e+"), (2.0, false, false));
        assert_eq!(real("3 4"), (3.0, false, false));
        // A zero byte ends the text.
        assert_eq!(real("7\0x"), (7.0, true, false));
    }

    #[test]
    fn a_number_with_many_digits() {
        assert_eq!(real("18446744073709551616").0, 18_446_744_073_709_551_616.0);
        assert_eq!(
            real("123456789012345678901234567890").0,
            1.234_567_890_123_456_8e29
        );
        assert_eq!(
            real("0.123456789012345678901234567890").0,
            0.123_456_789_012_345_68
        );
        assert_eq!(real("1844674407370955161.55").0, 1.844_674_407_370_955_2e18);
    }

    #[test]
    fn a_real_in_fixed_form() {
        assert_eq!(format_real(0.0), "0.0");
        assert_eq!(format_real(-0.0), "0.0");
        assert_eq!(format_real(1.0), "1.0");
        assert_eq!(format_real(-2.5), "-2.5");
        assert_eq!(format_real(0.1), "0.1");
        assert_eq!(format_real(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(format_real(49.47), "49.47");
        assert_eq!(format_real(1e15), "1000000000000000.0");
        assert_eq!(format_real(1e16), "10000000000000000.0");
        assert_eq!(format_real(0.0001), "0.0001");
        assert_eq!(format_real(0.00015), "0.00015");
        assert_eq!(format_real(0.123_456_789_012_345_6), "0.12345678901234559");
        assert_eq!(format_real(123_456.789), "123456.789");
        assert_eq!(format_real(9_007_199_254_740_993.0), "9007199254740992.0");
        assert_eq!(format_real(0.999_999_999_999_999_9), "0.99999999999999989");
    }

    #[test]
    fn a_real_in_exponent_form() {
        assert_eq!(format_real(1e17), "1.0e+17");
        assert_eq!(format_real(1e-5), "1.0e-05");
        assert_eq!(format_real(2.5e-7), "2.5e-07");
        assert_eq!(format_real(1e23), "1.0e+23");
        assert_eq!(format_real(1e100), "1.0e+100");
        assert_eq!(format_real(-1.5e300), "-1.5e+300");
        assert_eq!(format_real(5e-324), "4.9406564584124654e-324");
        assert_eq!(format_real(f64::MAX), "1.7976931348623157e+308");
    }

    #[test]
    fn a_real_that_is_not_a_number() {
        assert_eq!(format_real(f64::INFINITY), "Inf");
        assert_eq!(format_real(f64::NEG_INFINITY), "-Inf");
        assert_eq!(format_real(f64::NAN), "NaN");
    }

    #[test]
    fn the_text_of_a_real_gives_the_real_back() {
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..20_000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let value = f64::from_bits(state ^ (state >> 29));
            if value.is_finite() {
                let text = format_real(value);
                assert_eq!(parse_real(text.as_bytes()).value, value, "{text}");
            }
        }
    }
}
