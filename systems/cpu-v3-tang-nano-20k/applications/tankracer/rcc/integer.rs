//! Raw signed 32-bit arithmetic for physics. A fix32 carries bits here.
//! Multiplication is explicitly integer; ordinary fix32 `*` remains Q16.16.
use crate::dsl_rt::*;

#[inline]
pub fn from_i16(value: i16) -> fix32 {
    fix32::from_words(value as u16, (value >> 15) as u16)
}

#[inline]
pub fn fits_i16(value: fix32) -> bool {
    value.hi_bits() == ((value.lo_bits() as i16) >> 15) as u16
}

#[inline]
pub fn mul(a: fix32, b: fix32) -> fix32 {
    fmul_lo32(a, b)
}

pub fn rate_step(value: fix32, force: fix32, dt: fix32) -> fix32 {
    let amount = fmul_lo32(force, dt);
    if value > amount {
        return value - amount;
    }
    if value < -amount {
        return value + amount;
    }
    fix32::zero()
}

pub fn decay(value: fix32, shift: u16, dt: fix32) -> fix32 {
    let result = value - sar(fmul_lo32(value, dt), shift);
    if (value < fix32::zero() && result > fix32::zero())
        || (value > fix32::zero() && result < fix32::zero())
    {
        return fix32::zero();
    }
    result
}

#[inline]
pub fn shl(value: fix32, count: u16) -> fix32 {
    let shift = count & 31;
    if shift >= 16 {
        return fix32::from_words(0, value.lo_bits() << (shift - 16));
    }
    // The low 32 bits of the product are the wrapping left shift.
    fmul_lo32(value, fix32::from_words(1u16 << shift, 0))
}

pub fn sar(value: fix32, count: u16) -> fix32 {
    let shift = count & 31;
    if shift == 0 {
        return value;
    }
    if shift >= 16 {
        let hi = value.hi_bits() as i16;
        return fix32::from_words((hi >> (shift - 16)) as u16, (hi >> 15) as u16);
    }
    // MUL keeps bits 47:16 of the signed product. For 1..15 the positive
    // coefficient is 2^(16-shift), so this is exactly floor(value/2^shift).
    // The product magnitude is at most 2^46, within the signed 64-bit path.
    value * fix32::from_words(1u16 << (16 - shift), 0)
}

/// Legacy sign/magnitude shift, including the wrapping INT_MIN behavior.
pub fn trunc_shift(value: fix32, count: u16) -> fix32 {
    let shift = count & 31;
    if shift == 0 {
        return value;
    }
    let negative = value < fix32::zero();
    let magnitude = value.abs();
    let mut shifted = fix32::zero();
    if shift < 16 {
        shifted = magnitude * fix32::from_words(1u16 << (16 - shift), 0);
    } else {
        let hi = magnitude.hi_bits() as i16;
        shifted = fix32::from_words((hi >> (shift - 16)) as u16, (hi >> 15) as u16);
    }
    // INT_MIN keeps its original sign in the wrapped magnitude, then the
    // arithmetic shift and final negation reproduce its legacy result.
    if negative {
        return -shifted;
    }
    shifted
}

// Original unsigned max-axis distance. Biasing by the sign bit makes the
// ordering signed and allows the same arithmetic shift for every quarter.
pub fn distance_xyz(x: fix32, y: fix32, z: fix32) -> fix32 {
    let sign = fix32::from_words(0, 32768);
    let x = x.abs() + sign;
    let y = y.abs() + sign;
    let z = z.abs() + sign;
    let quarter = fix32::from_words(16384, 0);
    let bias = fix32::from_words(0, 16384);
    if x >= y && x >= z {
        return x + y * quarter + z * quarter - bias;
    }
    if y >= z {
        return y + x * quarter + z * quarter - bias;
    }
    z + x * quarter + y * quarter - bias
}

#[inline]
fn quotient_word(value: u16, divisor: u16, reciprocal: u16) -> u16 {
    let estimate = mul16(value, reciprocal);
    estimate + ((value - estimate * divisor >= divisor) as u16)
}

/// Divide a signed word pair by a known positive divisor in 2..=256.
/// The reciprocal is floor(65536 / divisor).
pub fn div_with_word_reciprocal(numerator: fix32, divisor: u16, reciprocal: u16) -> fix32 {
    let negative = numerator < fix32::zero();
    let magnitude = if negative { -numerator } else { numerator };
    let hi = magnitude.hi_bits();
    let lo = magnitude.lo_bits();
    let high = quotient_word(hi, divisor, reciprocal);
    let high_remainder = hi - high * divisor;
    // 65536 = reciprocal * divisor + base_remainder. Split the low
    // dividend at that word boundary if the remainder addition carries.
    let base_remainder = 0u16 - reciprocal * divisor;
    let adjusted = lo + high_remainder * base_remainder;
    let tail = quotient_word(adjusted, divisor, reciprocal);
    let mut low = high_remainder * reciprocal + tail;
    if adjusted < lo {
        let remainder = adjusted - tail * divisor;
        low += reciprocal + ((remainder + base_remainder >= divisor) as u16);
    }
    let quotient = fix32::from_words(low, high);
    if negative {
        -quotient
    } else {
        quotient
    }
}

/// Exact signed quotient. INT_MIN/-1 wraps; zero divisor halts with 0x7b01.
pub fn div(numerator: fix32, denominator: fix32) -> fix32 {
    if denominator == fix32::zero() {
        halt(0x7b01);
    }
    if numerator == fix32::zero() {
        return fix32::zero();
    }
    let negative = (numerator.hi_bits() ^ denominator.hi_bits()) & 0x8000 != 0;
    let n = numerator.abs();
    let d = denominator.abs();
    let mut qlo = n.lo_bits();
    let mut qhi = n.hi_bits();
    let dlo = d.lo_bits();
    let dhi = d.hi_bits();
    if d == fix32::from_words(1, 0) {
        if negative {
            return -n;
        }
        return n;
    }
    // FRCP estimates 2^32 / d. With a positive numerator and small
    // quotient the shifted product fits, including the saturated d=2.
    if qhi < 32768 && dhi < 128 && (dhi != 0 || qhi < dlo) {
        let guess = fmul_shr24(n, frcp(d));
        if guess.hi_bits() < 256 {
            // A Q16 multiply by raw 256 shifts right eight bits without
            // unpacking the estimate into general-purpose registers.
            let quotient = guess * fix32::from_words(256, 0);
            // For a wider divisor, the product scaled by 1/256 fits
            // the signed result and certifies that the raw product is
            // below 2^31. Then the signed residual cannot overflow.
            if (dhi == 0 && dlo <= 32768) || fmul_shr8(quotient, d) < fix32::from_words(0, 128) {
                let remainder = n - fmul_lo32(quotient, d);
                let one = fix32::from_words(1, 0);
                if remainder < fix32::zero() {
                    // Adding d leaves the remainder strictly below d.
                    if remainder >= -d {
                        let adjusted = quotient - one;
                        return if negative { -adjusted } else { adjusted };
                    }
                } else if remainder < d {
                    return if negative { -quotient } else { quotient };
                } else if remainder - d < d {
                    let adjusted = quotient + one;
                    return if negative { -adjusted } else { adjusted };
                }
            }
        }
    }
    let mut rlo = 0u16;
    let mut rhi = 0u16;
    let mut bit = 0u16;
    // Seed the upper-word remainder when the quotient fits in one word.
    // The same restoring loop then consumes only the remaining 16 bits.
    if dhi == 0 && qhi < dlo {
        rlo = qhi;
        qhi = qlo;
        qlo = 0;
        bit = 16;
    }
    while bit < 32 {
        let next = qhi >> 15;
        qhi = (qhi << 1) | (qlo >> 15);
        qlo = qlo << 1;
        rhi = (rhi << 1) | (rlo >> 15);
        rlo = (rlo << 1) | next;
        if rhi > dhi || (rhi == dhi && rlo >= dlo) {
            let borrow = rlo < dlo;
            rlo -= dlo;
            rhi -= dhi;
            if borrow {
                rhi -= 1;
            }
            qlo |= 1;
        }
        bit += 1;
    }
    let quotient = fix32::from_words(qlo, qhi);
    if negative {
        return -quotient;
    }
    quotient
}

fn q12_ratio(value: i16, denominator: u16) -> i16 {
    let mut magnitude = value as u16;
    if value < 0i16 {
        magnitude = 0u16 - magnitude;
    }
    if denominator < 2048 || denominator > 32768 || magnitude > 4096 {
        let numerator = shl(from_i16(value), 12);
        return div(numerator, fix32::from_words(denominator, 0)).lo_bits() as i16;
    }
    let mut quotient = 0u16;
    // The integer part is at most two. The remaining 12 fractional steps
    // each keep a remainder below denominator and fit in an unsigned word.
    if magnitude >= denominator {
        magnitude -= denominator;
        quotient += 1;
    }
    if magnitude >= denominator {
        magnitude -= denominator;
        quotient += 1;
    }
    let mut bit = 0u16;
    while bit < 12 {
        magnitude = magnitude << 1;
        quotient = quotient << 1;
        if magnitude >= denominator {
            magnitude -= denominator;
            quotient += 1;
        }
        bit += 1;
    }
    if value < 0i16 {
        return 0i16 - (quotient as i16);
    }
    quotient as i16
}

/// Scale three signed components by 4096/denominator, truncating toward zero.
/// The result narrows to its low 16 bits. Zero divisor halts with 0x7b01.
pub fn scale3_q12(mut values: Array<i16>, denominator: u16) {
    if denominator == 0 {
        halt(0x7b01);
    }
    let mut i = 0u16;
    while i < 3 {
        values[i] = q12_ratio(values[i], denominator);
        i += 1;
    }
}
