//! Checks of the engine against answers known without simulation.
use crate::book::*;
use crate::esg::{Esg, Market, Scen, State};
use crate::par;
use crate::project::{flows, project, Basis, Blocks};
use crate::rng::Rng;
use crate::stats::*;
use serde_json::{json, Value};
use std::f64::consts::PI;
use std::ops::{Add, Div, Mul, Sub};

#[derive(Clone, Copy)]
struct C(f64, f64);
impl Add for C { type Output = C; fn add(self, o: C) -> C { C(self.0 + o.0, self.1 + o.1) } }
impl Sub for C { type Output = C; fn sub(self, o: C) -> C { C(self.0 - o.0, self.1 - o.1) } }
impl Mul for C { type Output = C; fn mul(self, o: C) -> C { C(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0) } }
impl Div for C { type Output = C; fn div(self, o: C) -> C { let d = o.0 * o.0 + o.1 * o.1; C((self.0 * o.0 + self.1 * o.1) / d, (self.1 * o.0 - self.0 * o.1) / d) } }
impl C {
    fn exp(self) -> C { let e = self.0.exp(); C(e * self.1.cos(), e * self.1.sin()) }
    fn ln(self) -> C { C(self.0.hypot(self.1).ln(), self.1.atan2(self.0)) }
    fn sqrt(self) -> C { let r = self.0.hypot(self.1); let a = ((r + self.0) / 2.0).max(0.0).sqrt(); let b = ((r - self.0) / 2.0).max(0.0).sqrt(); C(a, if self.1 < 0.0 { -b } else { b }) }
    fn k(self, s: f64) -> C { C(self.0 * s, self.1 * s) }
}

/// Undiscounted put on a forward of 1 under the Bates model (Lewis integral).
pub fn bates_put(m: &Market, t: f64, k: f64) -> f64 {
    let (kap, th, xi, rho, v0) = (m.eq_kappa, m.eq_vol_long.powi(2), m.eq_volvol, m.eq_rho, m.eq_vol.powi(2));
    let one = C(1.0, 0.0);
    let phi = |u: C| -> C {
        let iu = C(-u.1, u.0);
        let a = C(kap, 0.0) - iu.k(rho * xi);
        let d = (a * a + (iu + u * u).k(xi * xi)).sqrt();
        let g = (a - d) / (a + d);
        let e = d.k(-t).exp();
        let c = ((a - d).k(t) - ((one - g * e) / (one - g)).ln().k(2.0)).k(kap * th / (xi * xi));
        let dd = (a - d).k(1.0 / (xi * xi)) * ((one - e) / (one - g * e));
        let j = ((iu.k(m.jump_mean) - (u * u).k(0.5 * m.jump_sd.powi(2))).exp() - one).k(m.jump_rate * t);
        let comp = iu.k(m.jump_rate * t * ((m.jump_mean + 0.5 * m.jump_sd.powi(2)).exp() - 1.0));
        (c + dd.k(v0) + j - comp).exp()
    };
    let x = -k.ln();
    let (n, h) = (20_000, 0.01);
    let mut s = 0.0;
    for i in 0..n {
        let u = (i as f64 + 0.5) * h;
        let v = C(0.0, u * x).exp() * phi(C(u, -0.5));
        s += v.0 / (u * u + 0.25) * h;
    }
    1.0 - k.sqrt() / PI * s - 1.0 + k
}
fn bs_put(k: f64, f: f64, sd: f64) -> f64 {
    let d = ((f / k).ln() + 0.5 * sd * sd) / sd;
    k * norm_cdf(sd - d) - f * norm_cdf(-d)
}

pub fn run(m: &Market, b: &Basis, bl: &Blocks, book: &Book, seed: u64, quick: bool) -> Result<Value, String> {
    let per = 256;
    let nc = if quick { 100 } else { 400 };
    par::begin(nc * 2);
    let mut rows = Vec::new();
    let mut push = |group: &str, name: &str, detail: &str, exact: f64, got: f64, se: f64, unit: &str| {
        let pass = if se > 0.0 { (got - exact).abs() <= 3.29 * se + 1e-12 } else { (got - exact).abs() <= 1e-9 * exact.abs().max(1.0) };
        rows.push(json!({"group": group, "name": name, "detail": detail, "exact": exact, "got": got, "se": se, "unit": unit, "pass": pass, "z": if se > 0.0 { (got - exact) / se } else { 0.0 }}));
    };
    let esg = Esg::new(m, 30, 10);
    // Bond option: the right at year 5 to buy a bond maturing at year 10.
    let (te, tm) = (5usize, 10usize);
    let kz = m.p(10.0) / m.p(5.0);
    let tau = (tm - te) as f64;
    let conv = 0.5 * m.v(tau) - 0.5 * m.v(10.0) + 0.5 * m.v(5.0);
    let bt = m.b(tau);
    let drift5 = m.shift + 0.5 * (m.hw_sigma / m.hw_a).powi(2) * (1.0 - (-m.hw_a * 5.0).exp()).powi(2);
    let ks = [0.8, 1.0, 1.2];
    let res = par::map(nc, |c| {
        let mut a = [Acc::default(); 12];
        let mut s = Scen::new();
        for i in 0..per {
            let mut p = [0.0; 12];
            for flip in [false, true] {
                esg.path(&mut Rng::new(seed, 61, (c * per + i) as u64, flip), &State::default(), &mut s);
                p[0] += 0.5 * s.df[10];
                p[1] += 0.5 * s.df[30];
                p[2] += 0.5 * s.eq[10];
                p[3] += 0.5 * s.fund[10];
                let z = m.p(10.0) / m.p(5.0) * (-bt * (s.dr[te] - drift5) + conv).exp();
                p[4] += 0.5 * s.df[te] * (z - kz).max(0.0);
                for (j, k) in ks.iter().enumerate() { p[5 + j] += 0.5 * (k - s.eq[5]).max(0.0); }
                p[8] += 0.5 * s.mort[30];
            }
            for (x, y) in a.iter_mut().zip(p) { x.add(y); }
        }
        a
    })?;
    let mut a = [Acc::default(); 12];
    for r in &res { for (x, y) in a.iter_mut().zip(r) { x.merge(y); } }
    push("Market model", "10-year discount factor", "Average simulated discount factor against the starting curve", m.p(10.0), a[0].mean(), a[0].se(), "");
    push("Market model", "30-year discount factor", "Same test at the long end", m.p(30.0), a[1].mean(), a[1].se(), "");
    push("Market model", "Equity is fairly priced", "Discounted equity must average exactly 1 at year 10", 1.0, a[2].mean(), a[2].se(), "");
    push("Market model", "Mixed fund is fairly priced", "Discounted fund must average exactly 1 at year 10", 1.0, a[3].mean(), a[3].se(), "");
    if m.hw_sigma > 0.0 {
        let sp = m.hw_sigma * ((1.0 - (-10.0 * m.hw_a).exp()) / (2.0 * m.hw_a)).sqrt() * bt;
        let h = (m.p(10.0) / (m.p(5.0) * kz)).ln() / sp + 0.5 * sp;
        push("Option prices", "Bond option", "Hull-White closed formula: 5-year option on a 10-year bond", m.p(10.0) * norm_cdf(h) - kz * m.p(5.0) * norm_cdf(h - sp), a[4].mean(), a[4].se(), "");
    }
    if m.eq_volvol > 0.01 {
        for (j, k) in ks.iter().enumerate() {
            push("Option prices", &format!("Equity put, strike {:.0}%", k * 100.0), "Fourier integral of the Bates model, 5 years", bates_put(m, 5.0, *k), a[5 + j].mean(), a[5 + j].se(), "");
        }
    }
    push("Market model", "Mortality trend is unbiased", "Random mortality multiplier must average 1 at year 30", 1.0, a[8].mean(), a[8].se(), "");

    // A guaranteed fund reduced to Black-Scholes: constant volatility and rates.
    let sm = Market { hw_sigma: 0.0, eq_volvol: 0.001, eq_rho: 0.0, eq_vol: 0.2, eq_vol_long: 0.2, jump_rate: 0.0, fund_equity: 1.0, mort_sigma: 0.0, infl_sigma: 0.0, ..m.clone() };
    let bb = Basis { mort_a: 0.0, mort_b: 0.0, lapse_unit: 0.0, exp_unit: 0.0, ..b.clone() };
    let cell = vec![Cell { product: UNIT, age: 50, term: 10, count: 1.0, premium: 0.0, sum: 0.0, fund: 100.0, guarantee: 110.0, reserve: 0.0 }];
    let bl1 = Blocks::new(&cell, &bb);
    let e1 = Esg::new(&sm, bl1.h, bl1.h_eq);
    let res = par::map(nc, |c| {
        let (mut a, mut s, mut w) = (Acc::default(), Scen::new(), bl1.work());
        for i in 0..per {
            let mut v = 0.0;
            for flip in [false, true] {
                e1.path(&mut Rng::new(seed, 62, (c * per + i) as u64, flip), &State::default(), &mut s);
                v += 0.5 * project(&bl1, &s, &bb, 1.0, &mut w)[UNIT];
            }
            a.add(v);
        }
        a
    })?;
    let mut g = Acc::default();
    for r in &res { g.merge(r); }
    let keep = (1.0 - bb.unit_fee).powi(10);
    let fees: f64 = (0..10).map(|t| 100.0 * bb.unit_fee * (1.0 - bb.unit_fee).powi(t)).sum();
    push("Liabilities", "Fund guarantee", "10-year guarantee less charges, against Black-Scholes", bs_put(110.0 * sm.p(10.0), 100.0 * keep, 0.2 * 10f64.sqrt()) - fees, g.mean(), g.se(), "");

    // The fast vectorised projection against the plain one-cell version.
    if !book.cells.is_empty() {
        let ef = Esg::new(m, bl.h, bl.h_eq);
        let mut s = Scen::new();
        ef.path(&mut Rng::new(seed, 63, 1, false), &State::default(), &mut s);
        let fast: f64 = project(bl, &s, b, 1.0, &mut bl.work()).iter().sum();
        let slow: f64 = book.cells.iter().flat_map(|c| flows(c, &s, b, 1.0)).map(|f| f.pv).sum();
        push("Liabilities", "Two independent projections agree", "Your portfolio on one random path, fast code against plain code", slow, fast, 0.0, "money");
    }
    // Annuity-certain by hand: no deaths, flat rate.
    let flat = Market { short_rate: 0.04, long_rate: 0.04, shift: 0.0, ..m.clone() };
    let bz = Basis { mort_a: 0.0, mort_b: 0.0, exp_annuity: 0.0, ..b.clone() };
    let c = vec![Cell { product: ANNUITY, age: 60, term: 20, count: 1.0, premium: 0.0, sum: 1000.0, fund: 0.0, guarantee: 0.0, reserve: 0.0 }];
    let bz1 = Blocks::new(&c, &bz);
    let v = (-0.04f64).exp();
    let hand = 1000.0 * (1.0 + v) / 2.0 * (1.0 - v.powi(20)) / (1.0 - v);
    push("Liabilities", "Annuity by hand", "20 yearly payments at a flat 4%, no deaths", hand, crate::value::central(&bz1, &flat, &bz, &State::default())[ANNUITY], 0.0, "");
    let ok = rows.iter().filter(|r| r["pass"] == true).count();
    Ok(json!({"rows": rows, "passed": ok, "total": rows.len(), "paths": nc * per * 2}))
}
