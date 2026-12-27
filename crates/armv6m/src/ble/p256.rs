//! The elliptic curve P-256 (FIPS 186-4 D.1.2.3), as far as a phone needs
//! it to pair: a public key from a private one, and the secret two of them
//! share. Nothing here takes care to hide how long it takes: the keys are a
//! simulation's.

type Number = [u64; 4];

/// The field's prime, least significant word first, and the curve's `b`
/// and base point.
const P: Number = [0xFFFF_FFFF_FFFF_FFFF, 0x0000_0000_FFFF_FFFF, 0, 0xFFFF_FFFF_0000_0001];
const B: Number = [0x3BCE_3C3E_27D2_604B, 0x651D_06B0_CC53_B0F6, 0xB3EB_BD55_7698_86BC, 0x5AC6_35D8_AA3A_93E7];
const G: Point = Point {
    x: [0xF4A1_3945_D898_C296, 0x7703_7D81_2DEB_33A0, 0xF8BC_E6E5_63A4_40F2, 0x6B17_D1F2_E12C_4247],
    y: [0xCBB6_4068_37BF_51F5, 0x2BCE_3357_6B31_5ECE, 0x8EE7_EB4A_7C0F_9E16, 0x4FE3_42E2_FE1A_7F9B],
};
/// The order of the base point.
const N: Number = [0xF3B9_CAC2_FC63_2551, 0xBCE6_FAAD_A717_9E84, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_0000_0000];

/// A point of the curve, other than the one at infinity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    x: Number,
    y: Number,
}

fn less(a: &Number, b: &Number) -> bool {
    a.iter().rev().lt(b.iter().rev())
}

fn subtract(a: &Number, b: &Number) -> (Number, bool) {
    let mut borrow = false;
    let out = std::array::from_fn(|i| {
        let (d, one) = a[i].overflowing_sub(b[i]);
        let (d, two) = d.overflowing_sub(u64::from(borrow));
        borrow = one | two;
        d
    });
    (out, borrow)
}

fn add(a: &Number, b: &Number) -> Number {
    let mut carry = false;
    let sum = std::array::from_fn(|i| {
        let (s, one) = a[i].overflowing_add(b[i]);
        let (s, two) = s.overflowing_add(u64::from(carry));
        carry = one | two;
        s
    });
    if carry || !less(&sum, &P) { subtract(&sum, &P).0 } else { sum }
}

fn sub(a: &Number, b: &Number) -> Number {
    match subtract(a, b) {
        (out, false) => out,
        // Below zero: the prime added, whose carry the borrow takes.
        (out, true) => subtract(&out, &subtract(&[0; 4], &P).0).0,
    }
}

/// Montgomery's product: `a * b / 2^256`. The prime is -1 modulo 2^64, so
/// the multiple of it that clears a word is that word itself.
fn product(a: &Number, b: &Number) -> Number {
    let mut t = [0u64; 6];
    for &word in b {
        let mut carry = 0u128;
        for i in 0..4 {
            let sum = u128::from(t[i]) + u128::from(a[i]) * u128::from(word) + carry;
            t[i] = sum as u64;
            carry = sum >> 64;
        }
        let sum = u128::from(t[4]) + carry;
        (t[4], t[5]) = (sum as u64, (sum >> 64) as u64);
        let m = t[0];
        let mut carry = (u128::from(t[0]) + u128::from(m) * u128::from(P[0])) >> 64;
        for i in 1..4 {
            let sum = u128::from(t[i]) + u128::from(m) * u128::from(P[i]) + carry;
            t[i - 1] = sum as u64;
            carry = sum >> 64;
        }
        let sum = u128::from(t[4]) + carry;
        t[3] = sum as u64;
        t[4] = t[5] + (sum >> 64) as u64;
    }
    let out = [t[0], t[1], t[2], t[3]];
    if t[4] != 0 || !less(&out, &P) { subtract(&out, &P).0 } else { out }
}

/// Into Montgomery's form, `a * 2^256`: doubled that many times.
fn dressed(a: &Number) -> Number {
    (0..256).fold(*a, |n, _| add(&n, &n))
}

fn undressed(a: &Number) -> Number {
    product(a, &[1, 0, 0, 0])
}

/// `1 / a`, which is `a` to the power of the prime less two.
fn inverse(a: &Number) -> Number {
    let power = subtract(&P, &[2, 0, 0, 0]).0;
    let mut out = dressed(&[1, 0, 0, 0]);
    for bit in (0..256).rev() {
        out = product(&out, &out);
        if power[bit / 64] >> (bit % 64) & 1 != 0 {
            out = product(&out, a);
        }
    }
    out
}

/// The sum of two points in Montgomery's form; `None` is infinity.
fn sum(a: Option<Point>, b: Option<Point>) -> Option<Point> {
    let (Some(p), Some(q)) = (a, b) else { return a.or(b) };
    let slope = if p.x != q.x {
        product(&sub(&q.y, &p.y), &inverse(&sub(&q.x, &p.x)))
    } else if p.y == q.y && p.y != [0; 4] {
        // The tangent: (3x² + a) / 2y, and a is -3.
        let square = product(&p.x, &p.x);
        let three = dressed(&[3, 0, 0, 0]);
        product(&sub(&add(&add(&square, &square), &square), &three), &inverse(&add(&p.y, &p.y)))
    } else {
        return None;
    };
    let x = sub(&sub(&product(&slope, &slope), &p.x), &q.x);
    Some(Point { x, y: sub(&product(&slope, &sub(&p.x, &x)), &p.y) })
}

fn number(bytes: &[u8]) -> Number {
    std::array::from_fn(|i| u64::from_be_bytes(bytes[24 - 8 * i..32 - 8 * i].try_into().unwrap()))
}

fn bytes(n: &Number) -> [u8; 32] {
    let mut out = [0; 32];
    for (i, word) in n.iter().rev().enumerate() {
        out[8 * i..8 * i + 8].copy_from_slice(&word.to_be_bytes());
    }
    out
}

impl Point {
    /// A point from its coordinates, most significant byte first, if it is
    /// on the curve.
    pub fn new(x: &[u8; 32], y: &[u8; 32]) -> Option<Point> {
        let point = Point { x: number(x), y: number(y) };
        if !less(&point.x, &P) || !less(&point.y, &P) {
            return None;
        }
        let (x, y) = (dressed(&point.x), dressed(&point.y));
        let three = dressed(&[3, 0, 0, 0]);
        // x³ - 3x + b, as x(x² - 3) + b.
        let right = add(&product(&x, &sub(&product(&x, &x), &three)), &dressed(&B));
        (product(&y, &y) == right).then_some(point)
    }

    pub fn x(&self) -> [u8; 32] {
        bytes(&self.x)
    }

    pub fn y(&self) -> [u8; 32] {
        bytes(&self.y)
    }

    /// This point, `scalar` times.
    pub fn times(&self, scalar: &[u8; 32]) -> Option<Point> {
        let scalar = number(scalar);
        let point = Point { x: dressed(&self.x), y: dressed(&self.y) };
        let mut out = None;
        for bit in (0..256).rev() {
            out = sum(out, out);
            if scalar[bit / 64] >> (bit % 64) & 1 != 0 {
                out = sum(out, Some(point));
            }
        }
        out.map(|p| Point { x: undressed(&p.x), y: undressed(&p.y) })
    }
}

/// The public key of a private one, which must be from 1 to the order of
/// the curve less one.
pub fn public(private: &[u8; 32]) -> Option<Point> {
    let n = number(private);
    if n == [0; 4] || !less(&n, &N) {
        return None;
    }
    G.times(private)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub fn hex<const N: usize>(text: &str) -> [u8; N] {
        std::array::from_fn(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap())
    }

    /// The Core Specification's sample data (3.H.D, 2.G.7.1.2.1).
    #[test]
    fn keys_agree_as_the_specification_says() {
        let a = hex("3f49f6d4a3c55f3874c9b3e3d2103f504aff607beb40b7995899b8a6cd3c1abd");
        let b = hex("55188b3d32f6bb9a900afcfbeed4e72a59cb9ac2f19d7cfb6b4fdd49f47fc5fd");
        let (pa, pb) = (public(&a).unwrap(), public(&b).unwrap());
        assert_eq!(pa.x(), hex("20b003d2f297be2c5e2c83a7e9f9a5b9eff49111acf4fddbcc0301480e359de6"));
        assert_eq!(pa.y(), hex("dc809c49652aeb6d63329abf5a52155c766345c28fed3024741c8ed01589d28b"));
        assert_eq!(pb.x(), hex("1ea1f0f01faf1d9609592284f19e4c0047b58afd8615a69f559077b22faaa190"));
        assert_eq!(pb.y(), hex("4c55f33e429dad377356703a9ab85160472d1130e28e36765f89aff915b1214a"));
        let secret = hex("ec0234a357c8ad05341010a60a397d9b99796b13b4f866f1868d34f373bfa698");
        assert_eq!(pb.times(&a).unwrap().x(), secret);
        assert_eq!(pa.times(&b).unwrap().x(), secret);
    }

    #[test]
    fn a_point_off_the_curve_is_refused() {
        let point = public(&[1; 32]).unwrap();
        assert_eq!(Point::new(&point.x(), &point.y()), Some(point));
        let mut y = point.y();
        y[31] ^= 1;
        assert_eq!(Point::new(&point.x(), &y), None);
        assert_eq!(public(&[0; 32]), None);
        assert_eq!(public(&[0xFF; 32]), None);
    }
}
