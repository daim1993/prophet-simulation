//! Cash-flow projection of life business along one scenario.
use crate::book::*;
use crate::esg::{Scen, HMAX};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Basis {
    /// Gompertz-Makeham mortality: A + B * c^age.
    pub mort_a: f64,
    pub mort_b: f64,
    pub mort_c: f64,
    pub mort_scale: f64,
    pub improvement: f64,
    pub lapse_term: f64,
    pub lapse_whole: f64,
    pub lapse_unit: f64,
    /// Lapse uplift per 1.00 of rate rise, and guarantee moneyness response.
    pub lapse_rate_sens: f64,
    pub lapse_money_sens: f64,
    pub exp_term: f64,
    pub exp_whole: f64,
    pub exp_annuity: f64,
    pub exp_unit: f64,
    pub unit_fee: f64,
    pub motor_loss: f64,
    pub health_loss: f64,
    pub motor_expense: f64,
    pub health_expense: f64,
}
impl Default for Basis {
    fn default() -> Self {
        Basis {
            mort_a: 0.0002, mort_b: 1.6e-5, mort_c: 1.105, mort_scale: 1.0, improvement: 0.012,
            lapse_term: 0.06, lapse_whole: 0.04, lapse_unit: 0.05, lapse_rate_sens: 25.0, lapse_money_sens: 1.25,
            exp_term: 45.0, exp_whole: 55.0, exp_annuity: 40.0, exp_unit: 70.0, unit_fee: 0.014,
            motor_loss: 0.70, health_loss: 0.76, motor_expense: 0.24, health_expense: 0.17,
        }
    }
}
impl Basis {
    pub fn validate(&self) -> Result<(), String> {
        let unit = |v: f64, n: &str| if (0.0..=0.9).contains(&v) { Ok(()) } else { Err(format!("{n} must be between 0% and 90%")) };
        unit(self.lapse_term, "Term lapse")?;
        unit(self.lapse_whole, "Whole life lapse")?;
        unit(self.lapse_unit, "Unit-linked lapse")?;
        unit(self.unit_fee, "Fund charge")?;
        if !(0.1..=10.0).contains(&self.mort_scale) { return Err("Mortality scale must be between 10% and 1000%".into()); }
        if !(-0.05..=0.10).contains(&self.improvement) { return Err("Mortality improvement must be between -5% and 10%".into()); }
        Ok(())
    }
    /// Central mortality rate at attained age x, t years from now.
    pub fn m(&self, x: usize, t: usize) -> f64 {
        let fade = ((105.0 - x as f64) / 20.0).clamp(0.0, 1.0);
        self.mort_scale * (self.mort_a + self.mort_b * self.mort_c.powi(x as i32)) * (-self.improvement * fade * t as f64).exp()
    }
}

/// Deaths over the year under uniform distribution: q = m / (1 + m/2).
#[inline(always)]
pub fn q_of(m: f64) -> f64 {
    let q = m / (1.0 + 0.5 * m);
    if q > 1.0 { 1.0 } else { q }
}
/// Surrender value after t+1 years as a multiple of the yearly premium.
#[inline]
pub fn sv_mult(t: usize) -> f64 {
    (t + 1) as f64 * (0.20 + 0.05 * t as f64).min(0.80)
}
#[inline]
fn lapse_rate_mult(dr: f64, sens: f64) -> f64 {
    (1.0 + sens * dr).clamp(0.4, 3.0)
}
#[inline(always)]
fn lapse_money(g_over_f: f64, sens: f64) -> f64 {
    (1.0 - sens * (g_over_f - 1.1)).clamp(0.3, 1.0)
}

/// Structure-of-arrays block for one product, longest term first.
pub struct Block {
    pub n: usize,
    pub product: usize,
    cnt: Vec<f64>, sum: Vec<f64>, prem: Vec<f64>, fund: Vec<f64>, gt: Vec<f64>,
    /// Base mortality, row per projection year.
    m0: Vec<f64>,
    /// Cells still in force at the start of year t.
    active: Vec<usize>,
}
pub struct Blocks {
    pub b: Vec<Block>,
    pub h: usize,
    pub h_eq: usize,
    max_n: usize,
}
pub struct Work { surv: Vec<f64>, tmp: Vec<f64> }

impl Blocks {
    pub fn new(cells: &[Cell], basis: &Basis) -> Self {
        let mut out = Vec::new();
        let (mut h, mut h_eq, mut max_n) = (1, 0, 0);
        for p in 0..4 {
            let c: Vec<&Cell> = cells.iter().filter(|c| c.product == p).collect();
            if c.is_empty() { continue; }
            let n = c.len();
            let hp = c.iter().map(|c| c.term).max().unwrap().min(HMAX);
            h = h.max(hp);
            if p == UNIT { h_eq = hp; }
            max_n = max_n.max(n);
            let mut m0 = Vec::with_capacity(hp * n);
            for t in 0..hp {
                for x in &c { m0.push(basis.m((x.age + t).min(MAX_AGE), t)); }
            }
            let f = |g: fn(&Cell) -> f64| c.iter().map(|c| g(c)).collect::<Vec<f64>>();
            out.push(Block { n, product: p, cnt: f(|c| c.count), sum: f(|c| c.sum), prem: f(|c| c.premium), fund: f(|c| c.fund), gt: f(|c| c.guarantee),
                m0, active: (0..=hp).map(|t| c.iter().filter(|c| c.term > t).count()).collect() });
        }
        Blocks { b: out, h, h_eq, max_n }
    }
    pub fn work(&self) -> Work {
        Work { surv: vec![0.0; self.max_n], tmp: vec![0.0; self.max_n] }
    }
}

#[inline(always)]
fn lane_sum(v: &[f64]) -> f64 {
    let mut a = [0.0f64; 8];
    let mut it = v.chunks_exact(8);
    for c in &mut it {
        for k in 0..8 { a[k] += c[k]; }
    }
    a.iter().sum::<f64>() + it.remainder().iter().sum::<f64>()
}

/// Present value of outgo less income, per life product, on one scenario.
pub fn project(bl: &Blocks, s: &Scen, b: &Basis, lapse_mult: f64, w: &mut Work) -> [f64; 4] {
    let mut out = [0.0; 4];
    for k in &bl.b {
        let surv = &mut w.surv[..k.n];
        surv.fill(1.0);
        let mut pv = 0.0;
        let hp = k.active.len() - 1;
        for t in 0..hp {
            let a = k.active[t];
            if a == 0 { break; }
            let mm = s.mort[t];
            let (d0, d1) = (s.df[t], s.df[t + 1]);
            let dm = 0.5 * (d0 + d1);
            let m0 = &k.m0[t * k.n..t * k.n + a];
            let (sv, tmp) = (&mut surv[..a], &mut w.tmp[..a]);
            let (cnt, sum, prem) = (&k.cnt[..a], &k.sum[..a], &k.prem[..a]);
            match k.product {
                TERM => {
                    let e = b.exp_term * s.infl[t] * d0;
                    let keep = 1.0 - (b.lapse_term * lapse_mult).min(0.95);
                    for i in 0..a {
                        let q = q_of(m0[i] * mm);
                        tmp[i] = sv[i] * (q * sum[i] * dm + cnt[i] * e - prem[i] * d0);
                        sv[i] *= (1.0 - q) * keep;
                    }
                }
                WHOLE => {
                    let e = b.exp_whole * s.infl[t] * d0;
                    let l = (b.lapse_whole * lapse_mult * lapse_rate_mult(s.dr[t], b.lapse_rate_sens)).min(0.95);
                    let csv = l * sv_mult(t) * d1;
                    for i in 0..a {
                        let q = q_of(m0[i] * mm);
                        let p = 1.0 - q;
                        // Surrender value never exceeds the death benefit.
                        let sval = (prem[i] * csv).min(0.9 * l * d1 * sum[i]);
                        tmp[i] = sv[i] * (q * sum[i] * dm + cnt[i] * e - prem[i] * d0 + p * sval);
                        sv[i] *= p * (1.0 - l);
                    }
                }
                ANNUITY => {
                    let e = b.exp_annuity * s.infl[t] * d0;
                    for i in 0..a {
                        let q = q_of(m0[i] * mm);
                        tmp[i] = sv[i] * (sum[i] * (1.0 - 0.5 * q) * dm + cnt[i] * e);
                        sv[i] *= 1.0 - q;
                    }
                }
                _ => {
                    let e = b.exp_unit * s.infl[t] * d0;
                    let k0 = s.fund[t] * (1.0 - b.unit_fee).powi(t as i32);
                    let k1 = s.fund[t + 1] * (1.0 - b.unit_fee).powi(t as i32 + 1);
                    let f1 = k1 / d1;
                    let base = b.lapse_unit * lapse_mult;
                    let (fund, gt) = (&k.fund[..a], &k.gt[..a]);
                    let live = k.active[t + 1];
                    for i in 0..a {
                        let q = q_of(m0[i] * mm);
                        let p = 1.0 - q;
                        let f = fund[i] * f1;
                        let short = (gt[i] - f).max(0.0) * d1;
                        let l = (base * lapse_money(gt[i] / f, b.lapse_money_sens)).min(0.95);
                        let mature = if i >= live { p } else { 0.0 };
                        tmp[i] = sv[i] * (cnt[i] * e - fund[i] * k0 * b.unit_fee + (q + mature) * short);
                        sv[i] *= p * (1.0 - l);
                    }
                }
            }
            pv += lane_sum(tmp);
        }
        out[k.product] = pv;
    }
    out
}

/// Yearly cash flows of one cell, written independently of `project` so that
/// the two can be checked against each other.
#[derive(Clone, Default)]
pub struct Flow { pub premium: f64, pub claims: f64, pub expense: f64, pub surrender: f64, pub fee: f64, pub units: f64, pub pv: f64 }

pub fn flows(c: &Cell, s: &Scen, b: &Basis, lapse_mult: f64) -> Vec<Flow> {
    let mut alive = 1.0;
    let mut v = Vec::with_capacity(c.term);
    for t in 0..c.term.min(HMAX) {
        let q = q_of(b.m((c.age + t).min(MAX_AGE), t) * s.mort[t]);
        let (d0, d1) = (s.df[t], s.df[t + 1]);
        let dm = 0.5 * (d0 + d1);
        let mut f = Flow::default();
        let lapse;
        match c.product {
            TERM | WHOLE => {
                let whole = c.product == WHOLE;
                f.premium = alive * c.premium;
                f.claims = alive * q * c.sum;
                f.expense = alive * c.count * if whole { b.exp_whole } else { b.exp_term } * s.infl[t];
                lapse = (if whole { b.lapse_whole * lapse_rate_mult(s.dr[t], b.lapse_rate_sens) } else { b.lapse_term } * lapse_mult).min(0.95);
                if whole { f.surrender = alive * (1.0 - q) * lapse * (c.premium * sv_mult(t)).min(0.9 * c.sum); }
                f.units = alive * c.sum;
                f.pv = f.claims * dm + f.expense * d0 + f.surrender * d1 - f.premium * d0;
            }
            ANNUITY => {
                f.claims = alive * (1.0 - 0.5 * q) * c.sum;
                f.expense = alive * c.count * b.exp_annuity * s.infl[t];
                lapse = 0.0;
                f.units = alive * c.sum * 12.0;
                f.pv = f.claims * dm + f.expense * d0;
            }
            _ => {
                let f0 = c.fund * s.fund[t] * (1.0 - b.unit_fee).powi(t as i32) / d0;
                let f1 = c.fund * s.fund[t + 1] * (1.0 - b.unit_fee).powi(t as i32 + 1) / d1;
                let short = (c.guarantee - f1).max(0.0);
                let last = t + 1 == c.term;
                f.claims = alive * (q + if last { 1.0 - q } else { 0.0 }) * short;
                f.expense = alive * c.count * b.exp_unit * s.infl[t];
                f.fee = alive * f0 * b.unit_fee;
                lapse = (b.lapse_unit * lapse_mult * lapse_money(c.guarantee / f1, b.lapse_money_sens)).min(0.95);
                f.units = alive * f0;
                f.pv = f.claims * d1 + (f.expense - f.fee) * d0;
            }
        }
        alive *= (1.0 - q) * (1.0 - lapse);
        v.push(f);
    }
    v
}

/// PV of outgo per unit benefit, of 1 a year of premium, and of expenses for one policy.
pub fn unit_values(product: usize, age: usize, term: usize, s: &Scen, b: &Basis) -> (f64, f64, f64) {
    let c = Cell { product, age, term, count: 1.0, premium: 1.0, sum: 1.0, fund: 0.0, guarantee: 0.0, reserve: 0.0 };
    let (mut o, mut a, mut e) = (0.0, 0.0, 0.0);
    for (t, f) in flows(&c, s, b, 1.0).iter().enumerate() {
        o += f.claims * 0.5 * (s.df[t] + s.df[t + 1]);
        a += f.premium * s.df[t];
        e += f.expense * s.df[t];
    }
    (o.max(1e-9), a.max(1e-9), e)
}
