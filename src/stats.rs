/// Inverse normal CDF, Wichura AS241 (about 1e-16 relative accuracy).
#[inline]
pub fn norm_inv(p: f64) -> f64 {
    let q = p - 0.5;
    if q.abs() <= 0.425 {
        let r = 0.180625 - q * q;
        return q
            * (((((((2509.0809287301226727 * r + 33430.575583588128105) * r + 67265.770927008700853) * r
                + 45921.953931549871457) * r + 13731.693765509461125) * r + 1971.5909503065514427) * r
                + 133.14166789178437745) * r + 3.387132872796366608)
            / (((((((5226.495278852854561 * r + 28729.085735721942674) * r + 39307.89580009271061) * r
                + 21213.794301586595867) * r + 5394.1960214247511077) * r + 687.1870074920579083) * r
                + 42.313330701600911252) * r + 1.0);
    }
    let mut r = if q < 0.0 { p } else { 1.0 - p };
    r = (-r.ln()).sqrt();
    let v = if r <= 5.0 {
        r -= 1.6;
        (((((((7.7454501427834140764e-4 * r + 0.0227238449892691845833) * r + 0.24178072517745061177) * r
            + 1.27045825245236838258) * r + 3.64784832476320460504) * r + 5.7694972214606914055) * r
            + 4.6303378461565452959) * r + 1.42343711074968357734)
            / (((((((1.05075007164441684324e-9 * r + 5.475938084995344946e-4) * r + 0.0151986665636164571966) * r
                + 0.14810397642748007459) * r + 0.68976733498510000455) * r + 1.6763848301838038494) * r
                + 2.05319162663775882187) * r + 1.0)
    } else {
        r -= 5.0;
        (((((((2.01033439929228813265e-7 * r + 2.71155556874348757815e-5) * r + 0.0012426609473880784386) * r
            + 0.026532189526576123093) * r + 0.29656057182850489123) * r + 1.7848265399172913358) * r
            + 5.4637849111641143699) * r + 6.6579046435011037772)
            / (((((((2.04426310338993978564e-15 * r + 1.4215117583164458887e-7) * r + 1.8463183175100546818e-5) * r
                + 7.868691311456132591e-4) * r + 0.0148753612908506148525) * r + 0.13692988092273580531) * r
                + 0.59983220655588793769) * r + 1.0)
    };
    if q < 0.0 { -v } else { v }
}

/// Normal CDF through erfc (W. J. Cody style continued fraction / series).
pub fn norm_cdf(x: f64) -> f64 {
    let a = x.abs();
    let t = if a < 3.0 {
        let (mut term, mut sum, mut k) = (a, a, 1.0);
        while term > 1e-17 * sum && k < 200.0 {
            term *= a * a / (2.0 * k + 1.0);
            sum += term;
            k += 1.0;
        }
        0.5 - sum * (-0.5 * a * a).exp() / (2.0 * std::f64::consts::PI).sqrt()
    } else {
        let mut f = 0.0;
        for k in (1..=60).rev() {
            f = k as f64 / (a + f);
        }
        (-0.5 * a * a).exp() / (2.0 * std::f64::consts::PI).sqrt() / (a + f)
    };
    if x > 0.0 { 1.0 - t } else { t }
}

/// Running mean / variance.
#[derive(Clone, Copy, Default, Debug)]
pub struct Acc {
    pub n: f64,
    pub s: f64,
    pub s2: f64,
}
impl Acc {
    #[inline]
    pub fn add(&mut self, x: f64) {
        self.n += 1.0;
        self.s += x;
        self.s2 += x * x;
    }
    pub fn merge(&mut self, o: &Acc) {
        self.n += o.n;
        self.s += o.s;
        self.s2 += o.s2;
    }
    pub fn mean(&self) -> f64 {
        self.s / self.n.max(1.0)
    }
    pub fn var(&self) -> f64 {
        let m = self.mean();
        ((self.s2 / self.n.max(1.0) - m * m) * self.n / (self.n - 1.0).max(1.0)).max(0.0)
    }
    pub fn se(&self) -> f64 {
        (self.var() / self.n.max(1.0)).sqrt()
    }
}

pub fn sort(v: &mut [f64]) {
    v.sort_unstable_by(|a, b| a.total_cmp(b));
}
/// Quantile of a sorted slice (order-statistic, linear interpolation).
pub fn quantile(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let h = p * (v.len() - 1) as f64;
    let i = h.floor() as usize;
    let j = (i + 1).min(v.len() - 1);
    v[i] + (v[j] - v[i]) * (h - i as f64)
}
pub fn tail_mean(v: &[f64], p: f64) -> f64 {
    let i = ((v.len() as f64 * p) as usize).min(v.len().saturating_sub(1));
    let t = &v[i..];
    t.iter().sum::<f64>() / t.len().max(1) as f64
}

pub fn cholesky(a: &[f64], n: usize) -> Option<Vec<f64>> {
    let mut l = vec![0.0; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut s = a[i * n + j];
            for k in 0..j {
                s -= l[i * n + k] * l[j * n + k];
            }
            if i == j {
                if s <= 1e-12 {
                    return None;
                }
                l[i * n + i] = s.sqrt();
            } else {
                l[i * n + j] = s / l[j * n + j];
            }
        }
    }
    Some(l)
}
pub fn chol_solve(l: &[f64], n: usize, b: &[f64]) -> Vec<f64> {
    let mut y = b.to_vec();
    for i in 0..n {
        for k in 0..i {
            y[i] -= l[i * n + k] * y[k];
        }
        y[i] /= l[i * n + i];
    }
    for i in (0..n).rev() {
        for k in i + 1..n {
            y[i] -= l[k * n + i] * y[k];
        }
        y[i] /= l[i * n + i];
    }
    y
}

/// Histogram between trimmed quantiles so one freak path cannot flatten it.
pub fn histogram(sorted: &[f64], bins: usize) -> (f64, f64, Vec<u32>) {
    let lo = quantile(sorted, 0.0005);
    let hi = quantile(sorted, 0.9998);
    let w = ((hi - lo) / bins as f64).max(1e-12);
    let mut c = vec![0u32; bins];
    for &x in sorted {
        let k = ((x - lo) / w).floor();
        if k >= 0.0 && (k as usize) < bins {
            c[k as usize] += 1;
        }
    }
    (lo, w, c)
}
