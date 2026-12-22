//! New-business profit test, premium solver and profit distribution.
use crate::par;
use crate::project::{q_of, sv_mult, Basis};
use crate::rng::Rng;
use crate::stats::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Quote {
    pub product: usize, pub policies: f64, pub age: usize, pub term: usize, pub sum: f64, pub premium: f64, pub acquisition: f64, pub expense: f64,
    pub lapse: f64, pub claims_ratio: f64, pub invest: f64, pub hurdle: f64, pub inflation: f64, pub target: f64, pub sims: usize, pub seed: u64,
}
impl Default for Quote {
    fn default() -> Self {
        Quote { product: 0, policies: 42_000.0, age: 40, term: 20, sum: 350_000.0, premium: 940.0, acquisition: 420.0, expense: 52.0, lapse: 0.07, claims_ratio: 0.62, invest: 0.048, hurdle: 0.09, inflation: 0.025, target: 0.05, sims: 20_000, seed: 7 }
    }
}
#[derive(Clone, Copy)]
struct Shock { claims: f64, lapse: f64, expense: f64, rate: f64 }
const NONE: Shock = Shock { claims: 1.0, lapse: 1.0, expense: 1.0, rate: 0.0 };

#[derive(Default, Clone)]
struct Year { inforce: f64, premium: f64, claims: f64, expense: f64, surrender: f64, reserve: f64, profit: f64 }

fn signature(q: &Quote, b: &Basis, k: &Shock, noise: &mut dyn FnMut(f64) -> f64) -> (f64, Vec<Year>) {
    let life = q.product < 2;
    let n = if q.product == 1 { 110usize.saturating_sub(q.age).max(1) } else if life { q.term } else { q.term.min(10) };
    let i = q.invest + k.rate;
    let l = (q.lapse * k.lapse).min(0.9);
    let qx = |t: usize, m: f64| q_of(b.m(q.age + t, t) * m);
    let sv = |t: usize| if q.product == 1 { (q.premium * sv_mult(t)).min(0.9 * q.sum) } else { 0.0 };
    let ex = |t: usize, m: f64| q.expense * m * (1.0 + q.inflation).powi(t as i32);
    // Prudent reserve: 10% margins on mortality and expenses, never negative.
    let mut v = vec![0.0; n + 1];
    if life {
        let d = 1.0 / (1.0 + 0.9 * q.invest);
        for t in (0..n).rev() {
            let m = qx(t, 1.1);
            v[t] = (m * q.sum * d.sqrt() + ex(t, 1.1) - q.premium + (1.0 - m) * d * (q.lapse * sv(t) + (1.0 - q.lapse) * v[t + 1])).max(0.0);
        }
    }
    let cap = |t: usize| if life { 0.04 * v[t] + 0.003 * (q.sum - v[t]).max(0.0) * if t < n { 1.0 } else { 0.0 } } else if t < n { 0.25 * q.premium } else { 0.0 };
    let mut alive = 1.0;
    let mut out = Vec::with_capacity(n);
    let first = -(q.acquisition * k.expense + cap(0));
    for t in 0..n {
        let (cl, dead) = if life {
            let m = noise(qx(t, k.claims) * alive * q.policies) / (alive * q.policies).max(1e-9);
            let m = m.clamp(0.0, 1.0);
            (m * q.sum, m)
        } else { (q.premium * q.claims_ratio * k.claims, 0.0) };
        let e = ex(t, k.expense);
        let open = if t == 0 { 0.0 } else { v[t] };
        let stay = (1.0 - dead) * (1.0 - l);
        let sur = (1.0 - dead) * l * sv(t);
        let profit = (open + q.premium - e) * (1.0 + i) - cl * (1.0 + i).sqrt() - sur - stay * v[t + 1] + cap(t) * (1.0 + i) - stay * cap(t + 1);
        out.push(Year { inforce: alive * q.policies, premium: alive * q.premium, claims: alive * cl, expense: alive * e, surrender: alive * sur, reserve: alive * open, profit: alive * profit });
        alive *= stay;
    }
    (first, out)
}
fn npv(first: f64, y: &[Year], r: f64) -> f64 {
    first + y.iter().enumerate().map(|(t, y)| y.profit * (1.0 + r).powi(-(t as i32) - 1)).sum::<f64>()
}
fn pv_prem(y: &[Year], r: f64) -> f64 {
    y.iter().enumerate().map(|(t, y)| y.premium * (1.0 + r).powi(-(t as i32))).sum::<f64>().max(1e-9)
}
fn margin(q: &Quote, b: &Basis, k: &Shock) -> f64 {
    let (f, y) = signature(q, b, k, &mut |x| x);
    npv(f, &y, q.hurdle) / pv_prem(&y, q.hurdle)
}

pub fn run(q: &Quote, b: &Basis) -> Result<Value, String> {
    if ![0, 1, 4, 5].contains(&q.product) { return Err("Choose term life, whole life, motor or health".into()); }
    if !(18..=85).contains(&q.age) { return Err("Age must be between 18 and 85".into()); }
    if q.term < 1 || q.term > 40 || q.term + q.age > 110 { return Err("Term must be 1 to 40 years and end before age 110".into()); }
    if q.premium <= 0.0 || q.policies < 1.0 || q.sum < 0.0 { return Err("Premium and policies must be above zero".into()); }
    if !(0.0..=0.9).contains(&q.lapse) || !(-0.05..=0.3).contains(&q.invest) || !(0.0..=0.5).contains(&q.hurdle) { return Err("Lapse, investment return or hurdle rate is out of range".into()); }
    let (f, y) = signature(q, b, &NONE, &mut |x| x);
    let base = npv(f, &y, q.hurdle);
    let irr = {
        let (mut lo, mut hi) = (-0.5, 2.0);
        if npv(f, &y, lo) * npv(f, &y, hi) < 0.0 {
            for _ in 0..80 { let m = 0.5 * (lo + hi); if npv(f, &y, m) > 0.0 { lo = m } else { hi = m } }
            Some(lo)
        } else { None }
    };
    let solve = |target: f64| {
        let (mut lo, mut hi) = (0.01, q.premium.max(10.0) * 50.0);
        let at = |p: f64| margin(&Quote { premium: p, ..q.clone() }, b, &NONE) - target;
        if at(hi) < 0.0 { return None; }
        for _ in 0..70 { let m = 0.5 * (lo + hi); if at(m) < 0.0 { lo = m } else { hi = m } }
        Some(hi)
    };
    let grid: Vec<Vec<f64>> = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0].iter().map(|l| [0.7, 0.8, 0.9, 1.0, 1.1, 1.2, 1.3].iter().map(|c| margin(q, b, &Shock { claims: *c, lapse: *l, ..NONE })).collect()).collect();
    let sims = q.sims.clamp(1000, 200_000);
    let per = 500;
    par::begin(sims.div_ceil(per));
    let mut d: Vec<f64> = par::map(sims.div_ceil(per), |c| {
        (0..per).map(|j| {
            let mut r = Rng::new(q.seed, 41, (c * per + j) as u64, false);
            let k = Shock { claims: (0.08 * r.n() - 0.0032).exp(), lapse: (0.2 * r.n() - 0.02).exp(), expense: (0.06 * r.n() - 0.0018).exp(), rate: 0.007 * r.n() };
            // Random deaths around the expected number, on top of assumption risk.
            let (f, y) = signature(q, b, &k, &mut |e| if e > 60.0 { (e + e.sqrt() * r.n()).max(0.0) } else { r.poisson(e) as f64 });
            npv(f, &y, q.hurdle) * q.policies
        }).collect::<Vec<_>>()
    })?.into_iter().flatten().collect();
    sort(&mut d);
    let loss = d.iter().filter(|v| **v < 0.0).count() as f64 / d.len() as f64;
    let (lo, w, bins) = histogram(&d, 60);
    let mut cum = f;
    let mut even = None;
    let n = q.policies;
    let years: Vec<Value> = y.iter().enumerate().map(|(t, y)| {
        cum += y.profit;
        if even.is_none() && cum > 0.0 { even = Some(t + 1); }
        json!({"inforce": y.inforce, "premium": y.premium * n, "claims": y.claims * n, "expense": y.expense * n, "surrender": y.surrender * n, "reserve": y.reserve * n, "profit": y.profit * n, "cumulative": cum * n})
    }).collect();
    Ok(json!({"npv": base * n, "margin": base / pv_prem(&y, q.hurdle), "irr": irr, "break_even": even, "initial": f * n, "years": years,
        "premium_zero": solve(0.0), "premium_target": solve(q.target), "grid": grid,
        "sim": {"n": d.len(), "loss": loss, "p5": quantile(&d, 0.05), "p50": quantile(&d, 0.5), "p95": quantile(&d, 0.95), "lo": lo, "w": w, "bins": bins}}))
}
