//! Deterministic random streams. Every path owns its own stream derived from
//! (seed, stream, index), so results are bit-identical on 1 thread or 64.

#[derive(Clone)]
pub struct Rng {
    s: [u64; 4],
    /// Antithetic mirror: every uniform u becomes 1 - u.
    flip: bool,
}

#[inline]
fn splitmix(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl Rng {
    pub fn new(seed: u64, stream: u64, index: u64, flip: bool) -> Self {
        let mut a = seed ^ 0x5851_F42D_4C95_7F2D;
        let mut b = splitmix(&mut a) ^ stream.wrapping_mul(0xD6E8_FEB8_6659_FD93);
        let mut c = splitmix(&mut b) ^ index.wrapping_mul(0xA076_1D64_78BD_642F);
        let s = [splitmix(&mut c), splitmix(&mut c), splitmix(&mut c), splitmix(&mut c)];
        Rng { s, flip }
    }
    #[inline]
    fn next(&mut self) -> u64 {
        // xoshiro256++
        let s = &mut self.s;
        let r = s[0].wrapping_add(s[3]).rotate_left(23).wrapping_add(s[0]);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        r
    }
    /// Uniform strictly inside (0, 1).
    #[inline]
    pub fn u(&mut self) -> f64 {
        let v = ((self.next() >> 12) as f64 + 0.5) * (1.0 / (1u64 << 52) as f64);
        if self.flip { 1.0 - v } else { v }
    }
    #[inline]
    pub fn n(&mut self) -> f64 {
        crate::stats::norm_inv(self.u())
    }
    pub fn poisson(&mut self, lambda: f64) -> u32 {
        if lambda <= 0.0 {
            return 0;
        }
        if lambda > 60.0 {
            return (lambda + lambda.sqrt() * self.n()).round().max(0.0) as u32;
        }
        let u = self.u();
        let mut p = (-lambda).exp();
        let mut c = p;
        let mut k = 0;
        while u > c && k < 400 {
            k += 1;
            p *= lambda / k as f64;
            c += p;
        }
        k
    }
    /// Gamma(shape, 1), Marsaglia-Tsang. shape >= 1.
    pub fn gamma(&mut self, shape: f64) -> f64 {
        let d = shape - 1.0 / 3.0;
        let c = 1.0 / (9.0 * d).sqrt();
        loop {
            let x = self.n();
            let v = (1.0 + c * x).powi(3);
            if v > 0.0 && self.u().ln() < 0.5 * x * x + d - d * v + d * v.ln() {
                return d * v;
            }
        }
    }
}
