//! Flat Q12 attitude port. State words are raw signed i32 pairs:
//! reference[0..9], matrix[9..18], position[18..21], angular[21..24],
//! contact deltas[24..26], pivot[26..29]. No terrain query occurs here.
use crate::dsl_rt::*;
use crate::integer;
use crate::trig_lookup;

#[inline]
pub fn get(a: Array<u16>, i: u16) -> fix32 {
    fix32::load_words(a, i * 2)
}
#[inline]
pub fn put(a: Array<u16>, i: u16, v: fix32) {
    fix32::store_words(a, i * 2, v);
}
fn n(v: i16) -> fix32 {
    integer::from_i16(v)
}
fn abs(v: fix32) -> fix32 {
    if v < n(0) {
        return -v;
    }
    v
}
pub fn length2(x: fix32, y: fix32) -> fix32 {
    let a = abs(x);
    let b = abs(y);
    if b <= a {
        return a + b - integer::sar(b, 1);
    }
    a + b - integer::sar(a, 1)
}
// Returns -1 on an arithmetic failure. Callers inspect it before comparison.
pub fn angle(table: Array<i16>, num: fix32, den: fix32) -> fix32 {
    let minimum = fix32::from_words(0, 0x8000);
    if num == minimum || den == minimum {
        return fix32::from_words(65535, 65535);
    }
    let zero = fix32::zero();
    let num_negative = num < zero;
    let den_negative = den < zero;
    let mut a = num.abs();
    let mut b = den.abs();
    let quarter = fix32::from_words(16384, 0);
    let mut value = zero;
    if a != zero {
        if b == zero {
            value = quarter;
        } else if a == b {
            value = fix32::from_words(8192, 0);
        } else {
            let complement = a > b;
            if complement {
                let temp = a;
                a = b;
                b = temp;
            }
            let mut numerator = a;
            let mut denominator = b * fix32::from_words(256, 0);
            if b < fix32::from_words(0, 1) {
                numerator = fmul_lo32(a, fix32::from_words(32768, 0));
                denominator = fmul_lo32(b, fix32::from_words(128, 0));
            }

            // The quotient is at most 256 and the divisor is below 2^23.
            // Thus an in-range estimate can be checked using a signed
            // remainder without a product or subtraction wrapping.
            let limit = fix32::from_words(256, 0);
            let mut index = fmul_shr24(numerator, frcp(denominator)) * limit;
            let mut exact = false;
            if index >= zero && index <= limit {
                let mut remainder = numerator - fmul_lo32(index, denominator);
                let one = fix32::from_words(1, 0);
                if remainder < zero {
                    index = index - one;
                    remainder = remainder + denominator;
                } else if remainder >= denominator {
                    index = index + one;
                    remainder = remainder - denominator;
                }
                exact = remainder >= zero && remainder < denominator;
            }
            if !exact {
                index = integer::div(numerator, denominator);
            }
            if index < zero || index > limit {
                return fix32::from_words(65535, 65535);
            }
            value = trig_lookup::index(table, index.lo_bits());
            if complement {
                value = quarter - value;
            }
        }
    }
    if !den_negative {
        if num_negative {
            value = -value;
        }
    } else if num_negative {
        value = value - fix32::from_words(32768, 0);
    } else {
        value = fix32::from_words(32768, 0) - value;
    }
    value
}

pub fn rotate(m: Array<u16>, base: u16, axis: u16, a: fix32, table: Array<i16>) {
    if a == n(0) {
        return;
    }
    let mut first = 0u16;
    let mut second = 3u16;
    if axis == 0 {
        first = 3;
        second = 6;
    }
    if axis == 1 {
        second = 6;
    }
    let bits = a.lo_bits();
    let angles = trig_lookup::pair(table, 4096 + (bits >> 2), (0u16 - bits) >> 2);
    let cosine = angles.lo_bits();
    let sine = angles.hi_bits();
    let first = (base + first) * 2;
    let second = (base + second) * 2;
    // Keep only the raw coefficients live across the branch. Aligned signed
    // coefficients make VMULS preserve the wrapped integer products.
    if axis == 1 {
        let c = fix32::from_words(0, cosine);
        let s = fix32::from_words(0, sine);
        let x = vec3::load_words(m, first);
        let y = vec3::load_words(m, second);
        let a = x * c - y * s;
        let b = y * c + x * s;
        vec3::store_words(m, first, rotate_shift(a));
        vec3::store_words(m, second, rotate_shift(b));
    } else {
        let c = fix32::from_words(0, cosine);
        let s = fix32::from_words(0, sine);
        let x = vec3::load_words(m, first);
        let y = vec3::load_words(m, second);
        let a = x * c + y * s;
        let b = y * c - x * s;
        vec3::store_words(m, first, rotate_shift(a));
        vec3::store_words(m, second, rotate_shift(b));
    }
}
#[inline]
fn rotate_shift(v: vec3) -> vec3 {
    // ABS wraps INT_MIN. The multiply then arithmetic-shifts by 12,
    // preserving legacy signed truncation even at that boundary.
    let shift16 = fix32::from_words(1, 0);
    let sign = v * shift16 * shift16;
    // Convert raw -1/0 to Q16.16 1/0 without extracting the lanes.
    let half_mask = sign * fix32::from_words(0, 0x8000);
    let magnitude = v.abs() * fix32::from_words(16, 0);
    let negative = magnitude * (half_mask + half_mask);
    magnitude - negative - negative
}
fn transform(m: Array<u16>, base: u16, v: Array<u16>, vb: u16, i: u16) -> fix32 {
    let row = (base + i) * 2;
    let column = vb * 2;
    let dot = fmul_lo32(fix32::load_words(m, row), fix32::load_words(v, column))
        + fmul_lo32(
            fix32::load_words(m, row + 6),
            fix32::load_words(v, column + 2),
        )
        + fmul_lo32(
            fix32::load_words(m, row + 12),
            fix32::load_words(v, column + 4),
        );
    dot * fix32::from_words(16, 0)
}
#[inline]
fn normalize_component(value: fix32, denominator: fix32, reciprocal: fix32) -> fix32 {
    let numerator = fmul_lo32(value.abs(), fix32::from_words(4096, 0));
    let estimate = fmul_shr24(numerator, reciprocal);
    let mut quotient = estimate * fix32::from_words(256, 0);
    let mut remainder = numerator - fmul_lo32(quotient, denominator);
    let one = fix32::from_words(1, 0);
    if remainder < fix32::zero() {
        quotient = quotient - one;
        remainder = remainder + denominator;
    } else if remainder >= denominator {
        quotient = quotient + one;
        remainder = remainder - denominator;
    }
    if remainder < fix32::zero() || remainder >= denominator {
        return integer::div(fmul_lo32(value, fix32::from_words(4096, 0)), denominator);
    }
    if value < fix32::zero() {
        return -quotient;
    }
    quotient
}
// For |v| <= 8192 and |d - 4096| <= 45, replacing d by 4096
// in the correction leaves an error of |v|*(4096-d)^2/(4096*d).
// The maximum is 4050/4051. A residual test therefore corrects at most one.
#[inline]
fn normalize_near(value: vec3, denominator: fix32, difference: fix32) -> vec3 {
    let magnitude = value.abs();
    let product = magnitude * fix32::from_words(0, difference.lo_bits());
    let estimate = product * fix32::from_words(16, 0);
    let residual = product - estimate * fix32::from_words(0, denominator.lo_bits());
    let quotient = magnitude + estimate;
    let one = fix32::from_words(1, 0);
    let zero = fix32::zero();
    let x = if residual.x() >= denominator {
        quotient.x() + one
    } else {
        quotient.x()
    };
    let y = if residual.y() >= denominator {
        quotient.y() + one
    } else {
        quotient.y()
    };
    let z = if residual.z() >= denominator {
        quotient.z() + one
    } else {
        quotient.z()
    };
    vec3::new(
        if value.x() < zero { -x } else { x },
        if value.y() < zero { -y } else { y },
        if value.z() < zero { -z } else { z },
    )
}

/// Row pass, then columns of the updated matrix. Failure keeps earlier writes.
pub fn normalize(m: Array<u16>, base: u16) -> bool {
    let region = unsafe { m.as_ptr().add((base * 2) as i16).as_u16_array() };
    // Each narrow row stays narrow: |a| below 4096 uses d >= 2048;
    // |a| at or above 4096 has a squared term forcing d >= 4096.
    let narrow = narrow_q12(region);
    let mut transpose = 0u16;
    while transpose < 2 {
        let mut row = 0u16;
        while row < 3 {
            let mut start = row * 6;
            let mut stride = 2u16;
            if transpose != 0 {
                start = row * 2;
                stride = 6;
            }
            let a = fix32::load_words(region, start);
            let b = fix32::load_words(region, start + stride);
            let c = fix32::load_words(region, start + stride * 2);
            let sum = if narrow {
                // Multiplying each raw lane by 256 makes DOTSTORE's Q16
                // shift exact. Three squared 8192 lanes fit in signed i32.
                let vector = vec3::new(a, b, c) * fix32::from_words(0, 256);
                fdot(vector, vector)
            } else {
                fmul_lo32(a, a) + fmul_lo32(b, b) + fmul_lo32(c, c)
            };
            let denominator = sum * fix32::from_words(8, 0) + n(2048);
            if narrow {
                if denominator != fix32::from_words(4096, 0) {
                    if denominator >= fix32::from_words(4051, 0)
                        && denominator <= fix32::from_words(4141, 0)
                    {
                        let difference = fix32::from_words(4096, 0) - denominator;
                        let normalized =
                            normalize_near(vec3::new(a, b, c), denominator, difference);
                        fix32::store_words(region, start, normalized.x());
                        fix32::store_words(region, start + stride, normalized.y());
                        fix32::store_words(region, start + stride * 2, normalized.z());
                        row += 1;
                        continue;
                    }
                    let reciprocal = frcp(denominator);
                    fix32::store_words(
                        region,
                        start,
                        normalize_component(a, denominator, reciprocal),
                    );
                    fix32::store_words(
                        region,
                        start + stride,
                        normalize_component(b, denominator, reciprocal),
                    );
                    fix32::store_words(
                        region,
                        start + stride * 2,
                        normalize_component(c, denominator, reciprocal),
                    );
                }
                row += 1;
                continue;
            }
            if denominator == n(0) {
                return false;
            }
            // Rust checked_div rejects MIN/-1 as well as zero.
            let mut j = 0u16;
            while j < 3 {
                let word = start + j * stride;
                let numerator = integer::shl(fix32::load_words(region, word), 12);
                if numerator == fix32::from_words(0, 0x8000) && denominator == n(-1) {
                    return false;
                }
                fix32::store_words(region, word, integer::div(numerator, denominator));
                j += 1;
            }
            row += 1;
        }
        transpose += 1;
    }
    true
}

// Exact signed 64-bit multiply-add using existing 16-bit multiply windows.
// The four-limb accumulator has no hidden global scratch or ISA extension.
fn add_word(mut a: Array<u16>, at: u16, value: u16) {
    let mut i = at;
    let mut carry = value;
    while i < 4 && carry != 0 {
        let old = a[i];
        a[i] = old + carry;
        carry = (a[i] < old) as u16;
        i += 1;
    }
}
fn mac(a: Array<u16>, x: fix32, y: fix32) {
    let mut i = 0u16;
    while i < 2 {
        let mut xv = x.lo_bits();
        if i != 0 {
            xv = x.hi_bits();
        }
        let mut j = 0u16;
        while j < 2 {
            let mut yv = y.lo_bits();
            if j != 0 {
                yv = y.hi_bits();
            }
            add_word(a, i + j, xv * yv);
            add_word(a, i + j + 1, mul16(xv, yv));
            j += 1;
        }
        i += 1;
    }
    let mut hi = fix32::load_words(a, 2);
    if x < n(0) {
        hi = hi - y;
    }
    if y < n(0) {
        hi = hi - x;
    }
    fix32::store_words(a, 2, hi);
}
fn negate(mut a: Array<u16>) {
    let mut carry = 1u16;
    let mut i = 0u16;
    while i < 4 {
        let v = !a[i];
        a[i] = v + carry;
        carry = (a[i] < v) as u16;
        i += 1;
    }
}
fn rounded25(a: Array<u16>) -> fix32 {
    let negative = a[3u16] & 0x8000 != 0;
    if negative {
        negate(a);
    }
    add_word(a, 1, 256);
    let v = fix32::from_words(
        (a[1u16] >> 9) | (a[2u16] << 7),
        (a[2u16] >> 9) | (a[3u16] << 7),
    );
    if negative {
        return -v;
    }
    v
}
fn gram(m: Array<u16>, out: Array<u16>) {
    let mut row = 0u16;
    while row < 3 {
        let mut col = row;
        while col < 3 {
            let mut v = n(0);
            let mut k = 0u16;
            while k < 3 {
                v = v + integer::mul(get(m, row * 3 + k), get(m, col * 3 + k));
                k += 1;
            }
            put(out, row * 3 + col, v);
            put(out, col * 3 + row, v);
            col += 1;
        }
        row += 1;
    }
}
fn gram_bound(g: Array<u16>, bound: fix32, row_sum: bool, unit: fix32) -> bool {
    let x = (get(g, 0) - unit).abs();
    let y = (get(g, 4) - unit).abs();
    let z = (get(g, 8) - unit).abs();
    let xy = get(g, 1).abs();
    let xz = get(g, 2).abs();
    let yz = get(g, 5).abs();
    if row_sum {
        return x + xy + xz <= bound && xy + y + yz <= bound && xz + yz + z <= bound;
    }
    x <= bound && y <= bound && z <= bound && xy <= bound && xz <= bound && yz <= bound
}

// The narrow guard bounds every signed raw lane. Scaling by 256 leaves
// DOTSTORE's Gram result exact. Store I-G once for all three columns.
fn gram_defect(m: Array<u16>, g: Array<u16>) {
    let scale = fix32::from_words(0, 256);
    let diagonal = fix32::from_words(0, 256);
    let a = vec3::load_words(m, 0) * scale;
    let b = vec3::load_words(m, 6) * scale;
    let c = vec3::load_words(m, 12) * scale;
    put(g, 0, diagonal - fdot(a, a));
    let ab = -fdot(a, b);
    put(g, 1, ab);
    put(g, 3, ab);
    let ac = -fdot(a, c);
    put(g, 2, ac);
    put(g, 6, ac);
    put(g, 4, diagonal - fdot(b, b));
    let bc = -fdot(b, c);
    put(g, 5, bc);
    put(g, 7, bc);
    put(g, 8, diagonal - fdot(c, c));
}
fn polar_integral(r: fix32) -> fix32 {
    let high = r.hi_bits() as i16;
    fix32::from_words((high >> 5) as u16, (high >> 15) as u16)
}
// r=floor(d/16), residue=d mod16. Preserve nearest rounding with ties away.
pub fn polar_round(m: fix32, r: fix32, residue: u16) -> fix32 {
    let mut base = m + polar_integral(r);
    let high = r.hi_bits() & 31;
    if high > 16 || (high == 16 && r.lo_bits() != 0) {
        base = base + n(1);
    } else {
        if high == 16 && (base >= n(0) || residue & 15 != 0) {
            base = base + n(1);
        }
    }
    base
}
fn narrow_q12(matrix: Array<u16>) -> bool {
    let mut i = 0u16;
    while i < 9 {
        let v = get(matrix, i);
        if v < n(-8192) || v > n(8192) {
            return false;
        }
        i += 1;
    }
    true
}
// 0 uses wide arithmetic; 1 changed the input; 2 leaves it bit-identical.
fn polar_fpu(a: Array<u16>, b: Array<u16>, g: Array<u16>) -> u16 {
    if !narrow_q12(a) {
        return 0;
    }
    gram_defect(a, g);
    if !gram_bound(g, fix32::from_words(0, 32), true, fix32::zero()) {
        return 0;
    }
    // E = 4096²I - A Aᵀ. If each row of E has squared norm below
    // 255 * 65536, its absolute row sum is below 8193. Symmetry then
    // gives ||A||₂ <= 4097. Every entry of E A is strictly below
    // 2²⁴ in magnitude, so rounding the correction / 2²⁵ gives zero.
    let limit = fix32::from_words(255, 0);
    let mut row = 0u16;
    while row < 18 {
        let e = vec3::load_words(g, row);
        if fdot(e, e) >= limit {
            break;
        }
        row += 6;
    }
    if row == 18 {
        vec4::store_words(b, 0, vec4::load_words(a, 0));
        vec4::store_words(b, 8, vec4::load_words(a, 8));
        fix32::store_words(b, 16, fix32::load_words(a, 16));
        return 2;
    }
    if polar_apply(a, b, g) {
        return 2;
    }
    1
}
fn polar_apply(a: Array<u16>, b: Array<u16>, g: Array<u16>) -> bool {
    let mut unchanged = true;
    let mut column = 0u16;
    while column < 6 {
        // Keep only this source column live across the three dot products.
        let m = vec3::new(
            fix32::load_words(a, column),
            fix32::load_words(a, column + 6),
            fix32::load_words(a, column + 12),
        ) * fix32::from_words(0, 4096);
        let mut row = 0u16;
        while row < 3 {
            let word = row * 6;
            let e = vec3::load_words(g, word);
            let original = fix32::load_words(a, word + column);
            // The checked Gram bound guarantees |r| <= 2^30. Biasing by
            // 2^20 cannot wrap. Negative exact halves need the residue test.
            let bias = fdot(e, m) + fix32::from_words(0, 16);
            let high = bias.hi_bits() as i16;
            let mut rounded = original + fix32::from_words((high >> 5) as u16, (high >> 15) as u16);
            if bias.lo_bits() == 0 && bias.hi_bits() & 31 == 0 && rounded <= fix32::zero() {
                let residue = (e.x().lo_bits() * (m.x().lo_bits() >> 12)
                    + e.y().lo_bits() * (m.y().lo_bits() >> 12)
                    + e.z().lo_bits() * (m.z().lo_bits() >> 12))
                    & 15;
                if residue == 0 {
                    rounded = rounded - fix32::from_words(1, 0);
                }
            }
            fix32::store_words(b, word + column, rounded);
            if rounded != original {
                unchanged = false;
            }
            row += 1;
        }
        column += 2;
    }
    unchanged
}
pub fn polar_wide(a: Array<u16>, b: Array<u16>, g: Array<u16>, w: Array<u16>) {
    let mut i = 0u16;
    while i < 9 {
        let mut k = 0u16;
        let mut j = 0u16;
        while j < 4 {
            let mut ws = w;
            ws[j] = 0;
            j += 1;
        }
        while k < 3 {
            let mut coefficient = -get(g, (i / 3) * 3 + k);
            if i / 3 == k {
                coefficient = coefficient + fix32::from_words(0, 768);
            }
            mac(w, coefficient, get(a, k * 3 + i % 3));
            k += 1;
        }
        put(b, i, rounded25(w));
        i += 1;
    }
}

// This dispatch changes no caller state and uses the existing A/B/G/w buffers.
pub fn polar_iteration(a: Array<u16>, b: Array<u16>, g: Array<u16>, w: Array<u16>) {
    if polar_fpu(a, b, g) == 0 {
        gram(a, g);
        polar_wide(a, b, g, w);
    }
}

/// Both polar iterations and final Gram guard. Only success commits to caller.
pub fn restore(m: Array<u16>, base: u16) -> bool {
    let source = unsafe { m.as_ptr().add((base * 2) as i16).as_u16_array() };
    if !narrow_q12(source) {
        return false;
    }
    let local: Buf<u16, 18> = Buf::new([0; 18]);
    let a = local.as_array();
    let next: Buf<u16, 18> = Buf::new([0; 18]);
    let b = next.as_array();
    let grams: Buf<u16, 18> = Buf::new([0; 18]);
    let g = grams.as_array();
    let mut wide: Buf<u16, 4> = Buf::new([0; 4]);
    let w = wide.as_array();
    // The first pass borrows the input. A successful second pass is the
    // only path that publishes a changed matrix.
    gram_defect(source, g);
    if !gram_bound(g, fix32::from_words(0, 32), true, fix32::zero()) {
        return false;
    }
    if !positive_determinant(source, w) {
        return false;
    }
    // The first pass consumes the checked Gram matrix. The second writes
    // back to the first buffer. These passes have identical input and rounding
    // to two calls through polar_iteration.
    if polar_apply(source, b, g) {
        // The same integer inputs repeat the same rounded correction.
        return gram_bound(g, n(16384), false, fix32::zero());
    }
    let second = polar_fpu(b, a, g);
    if second == 0 {
        gram(b, g);
        polar_wide(b, a, g, w);
    }
    let mut diagonal = fix32::zero();
    if second != 2 {
        if narrow_q12(a) {
            gram_defect(a, g);
        } else {
            gram(a, g);
            diagonal = fix32::from_words(0, 256);
        }
    }
    if !gram_bound(g, n(16384), false, diagonal) {
        return false;
    }
    vec4::store_words(source, 0, vec4::load_words(a, 0));
    vec4::store_words(source, 8, vec4::load_words(a, 8));
    fix32::store_words(source, 16, fix32::load_words(a, 16));
    true
}

// With raw Q12 lanes at most 8192, each product fits after exact Q16
// multiplication of the lanes scaled by 256. Each cofactor fits in raw i32.
fn positive_determinant(matrix: Array<u16>, wide: Array<u16>) -> bool {
    let scale = fix32::from_words(0, 256);
    let middle = vec3::load_words(matrix, 6) * scale;
    let last = vec3::load_words(matrix, 12) * scale;
    let cofactor = vec3::new(middle.y(), middle.z(), middle.x())
        * vec3::new(last.z(), last.x(), last.y())
        - vec3::new(middle.z(), middle.x(), middle.y()) * vec3::new(last.y(), last.z(), last.x());
    let first = vec3::load_words(matrix, 0);
    let determinant = fdot(first, cofactor);
    if determinant != fix32::zero() {
        return determinant > fix32::zero();
    }
    // DOTSTORE also returns zero for a positive determinant below 65536.
    mac(wide, first.x(), cofactor.x());
    mac(wide, first.y(), cofactor.y());
    mac(wide, first.z(), cofactor.z());
    wide[3u16] & 0x8000 == 0 && (wide[0u16] | wide[1u16] | wide[2u16] | wide[3u16]) != 0
}

fn steep(table: Array<i16>, x: fix32, y: fix32, z: fix32, limit: u16) -> i16 {
    let vertical = y.abs();
    let horizontal = length2(x, z);
    if limit != 0
        && vertical >= fix32::zero()
        && vertical < fix32::from_words(0, 1)
        && horizontal >= fix32::zero()
    {
        if vertical <= horizontal {
            return 0;
        }
        // The small-divisor branch computes floor(horizontal * 256 / vertical).
        // Comparing the unrounded numerator also handles exact bin boundaries.
        if fmul_lo32(horizontal, fix32::from_words(256, 0))
            < fmul_lo32(vertical, fix32::from_words(limit, 0))
        {
            return 1;
        }
        return 0;
    }
    let angle = angle(table, vertical, horizontal);
    if angle < fix32::zero() {
        return -1;
    }
    if angle > n(12740) {
        return 1;
    }
    0
}

fn copy_mutable_attitude(out: Array<u16>, from: Array<u16>) {
    vec4::store_words(out, 0, vec4::load_words(from, 0));
    vec4::store_words(out, 8, vec4::load_words(from, 8));
    vec4::store_words(out, 16, vec4::load_words(from, 16));
    vec3::store_words(out, 24, vec3::load_words(from, 24));
}
/// The packed owner keeps only these mutable words uncommitted on failure.
pub fn step_with_rollback(
    state: Array<u16>,
    config: Array<u16>,
    control: Array<u16>,
    sine: Array<i16>,
    angle: Array<i16>,
    events: Array<u16>,
) -> bool {
    let old: Buf<u16, 30> = Buf::new([0; 30]);
    let changed = unsafe { state.as_ptr().add(18).as_u16_array() };
    copy_mutable_attitude(old.as_array(), changed);
    let ok = step(state, config, control, sine, angle, events);
    if !ok {
        copy_mutable_attitude(changed, old.as_array());
    }
    ok
}

/// Returns false at the original recoverable error boundary. `events[0]`
/// records guards and normalization/correction decisions for differential replay.
pub fn step(
    state: Array<u16>,
    config: Array<u16>,
    control: Array<u16>,
    sine_table: Array<i16>,
    angle_table: Array<i16>,
    mut events: Array<u16>,
) -> bool {
    let dt = get(control, 0);
    let frame = control[2u16];
    events[0u16] = 0;
    put(
        state,
        21,
        get(state, 21)
            + integer::trunc_shift(
                integer::mul(get(state, 24), fix32::from_words(config[0u16], 0)),
                config[1u16],
            ),
    );
    put(
        state,
        23,
        get(state, 23)
            - integer::trunc_shift(
                integer::mul(get(state, 25), fix32::from_words(config[2u16], 0)),
                config[3u16],
            ),
    );
    rotate(
        state,
        9,
        1,
        integer::trunc_shift(integer::mul(get(state, 22), dt), 14),
        sine_table,
    );
    let limit = trig_lookup::steep_angle_limit(angle_table);
    let first = steep(
        angle_table,
        get(state, 0),
        get(state, 1),
        get(state, 2),
        limit,
    );
    if first < 0 {
        return false;
    }
    if first > 0 {
        events[0u16] |= 1;
        let mut rate = get(state, 23);
        if get(state, 1) >= n(0) {
            if rate < n(0) {
                rate = integer::sar(-rate, 2);
                events[0u16] |= 2;
            }
            rate = rate + n(5000);
        } else {
            if rate > n(0) {
                rate = -integer::sar(rate, 2);
                events[0u16] |= 2;
            }
            rate = rate - n(5000);
        }
        put(state, 23, rate);
    }
    let second = steep(
        angle_table,
        get(state, 6),
        get(state, 7),
        get(state, 8),
        limit,
    );
    if second < 0 {
        return false;
    }
    if second > 0 {
        events[0u16] |= 4;
        let mut rate = get(state, 21);
        if get(state, 7) <= n(0) {
            if rate < n(0) {
                rate = -integer::trunc_shift(get(state, 23), 2);
                events[0u16] |= 8;
            }
            rate = rate + n(5000);
        } else {
            if rate > n(0) {
                rate = -integer::trunc_shift(get(state, 23), 2);
                events[0u16] |= 8;
            }
            rate = rate - n(5000);
        }
        put(state, 21, rate);
    }
    let pitch = integer::trunc_shift(fmul_lo32(get(state, 21), dt), 14);
    let roll = integer::trunc_shift(fmul_lo32(get(state, 23), dt), 14);
    if pitch != fix32::zero() || roll != fix32::zero() {
        let pivot = get(state, 26) != fix32::zero()
            || get(state, 27) != fix32::zero()
            || get(state, 28) != fix32::zero();
        let before: Buf<u16, 6> = Buf::new([0; 6]);
        let v = before.as_array();
        if pivot {
            let mut i = 0u16;
            while i < 3 {
                put(v, i, transform(state, 9, state, 26, i));
                i += 1;
            }
        }
        rotate(state, 9, 0, pitch, sine_table);
        rotate(state, 9, 2, roll, sine_table);
        if pivot {
            let mut i = 0u16;
            while i < 3 {
                put(
                    state,
                    18 + i,
                    get(state, 18 + i) + get(v, i) - transform(state, 9, state, 26, i),
                );
                i += 1;
            }
        }
    }
    if frame % 10 == 0 {
        events[0u16] |= 16;
        if !normalize(state, 9) {
            return false;
        }
        if config[4u16] != 0 {
            events[0u16] |= 32;
            if !restore(state, 9) {
                return false;
            }
        }
    }
    true
}
