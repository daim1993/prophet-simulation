//! One-year capital by least-squares Monte Carlo, checked by full nested runs.
use crate::esg::{Esg, Market, Scen, State};
use crate::par;
use crate::project::{project, Basis, Blocks};
use crate::rng::Rng;
use crate::stats::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Factors 0..7 drive the life liability; 8 and 9 are non-life; 3 is assets only.
pub const NF: usize = 10;
pub const FACTORS: [&str; NF] = ["Interest rates", "Equity prices", "Equity volatility", "Credit spreads", "Mortality level", "Longevity trend", "Lapse rates", "Expenses", "Non-life claims", "Non-life reserves"];
/// Position of the seven liability factors inside the full vector.
const LF: [usize; 7] = [0, 1, 2, 4, 5, 6, 7];
const CLIP: f64 = 6.0;

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Capital {
    pub outer: usize,
    pub fit: usize,
    pub nested_states: usize,
    pub nested_inner: usize,
    pub tail_df: f64,
    pub eq_shock: f64,
    pub vol_shock: f64,
    pub spread: f64,
    pub spread_shock: f64,
    pub mort_shock: f64,
    pub trend_shock: f64,
    pub lapse_shock: f64,
    pub expense_shock: f64,
    pub claims_vol: f64,
    pub reserve_vol: f64,
    pub large_rate: f64,
    pub large_min: f64,
    pub large_alpha: f64,
    pub retention: f64,
    pub cat_rate: f64,
    pub cat_min: f64,
    pub cat_alpha: f64,
    pub cat_retention: f64,
    pub pandemic_rate: f64,
    pub pandemic_excess: f64,
    pub corr: Vec<f64>,
}
impl Default for Capital {
    fn default() -> Self {
        #[rustfmt::skip]
        let c = vec![
            1.00, 0.15,-0.20,-0.20, 0.00, 0.00, 0.20, 0.20, 0.00, 0.00,
            0.15, 1.00,-0.70,-0.50, 0.00, 0.00,-0.10, 0.00, 0.00, 0.00,
           -0.20,-0.70, 1.00, 0.50, 0.00, 0.00, 0.10, 0.00, 0.00, 0.00,
           -0.20,-0.50, 0.50, 1.00, 0.00, 0.00, 0.10, 0.00, 0.05, 0.05,
            0.00, 0.00, 0.00, 0.00, 1.00,-0.25, 0.00, 0.10, 0.10, 0.00,
            0.00, 0.00, 0.00, 0.00,-0.25, 1.00, 0.10, 0.10, 0.00, 0.00,
            0.20,-0.10, 0.10, 0.10, 0.00, 0.10, 1.00, 0.30, 0.00, 0.00,
            0.20, 0.00, 0.00, 0.00, 0.10, 0.10, 0.30, 1.00, 0.20, 0.20,
            0.00, 0.00, 0.00, 0.05, 0.10, 0.00, 0.00, 0.20, 1.00, 0.50,
            0.00, 0.00, 0.00, 0.05, 0.00, 0.00, 0.00, 0.20, 0.50, 1.00,
        ];
        Capital {
            outer: 1_000_000, fit: 16_384, nested_states: 24, nested_inner: 2_000, tail_df: 8.0,
            eq_shock: 0.18, vol_shock: 0.25, spread: 0.014, spread_shock: 0.35,
            mort_shock: 0.05, trend_shock: 0.003, lapse_shock: 0.20, expense_shock: 0.05,
            claims_vol: 0.08, reserve_vol: 0.08,
            large_rate: 4.0, large_min: 0.5e6, large_alpha: 1.6, retention: 5e6,
            cat_rate: 0.15, cat_min: 3e6, cat_alpha: 1.3, cat_retention: 20e6,
            pandemic_rate: 0.015, pandemic_excess: 0.0018,
            corr: c,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Mix { pub equity: f64, pub credit: f64, pub gov: f64, pub cash: f64, pub duration: f64 }
impl Default for Mix {
    fn default() -> Self { Mix { equity: 0.12, credit: 0.38, gov: 0.45, cash: 0.05, duration: 9.0 } }
}

fn rate_sd(m: &Market) -> f64 {
    m.hw_sigma * ((1.0 - (-2.0 * m.hw_a).exp()) / (2.0 * m.hw_a)).sqrt()
}
pub fn state(z: &[f64], m: &Market, c: &Capital) -> State {
    State {
        x0: rate_sd(m) * z[0],
        eq: (c.eq_shock * z[1] - 0.5 * c.eq_shock * c.eq_shock).exp(),
        vol: (c.vol_shock * z[2]).exp(),
        mort: (c.mort_shock * z[4]).exp(),
        trend: c.trend_shock * z[5],
        lapse: (c.lapse_shock * z[6]).exp(),
        expense: (c.expense_shock * z[7]).exp(),
    }
}
/// Change in backing assets as a fraction of total assets.
#[inline]
fn asset_move(x: f64, eq: f64, ds: f64, mix: &Mix, bd: f64, bc: f64) -> f64 {
    mix.equity * (eq - 1.0) + mix.gov * ((-bd * x).exp() - 1.0) + mix.credit * ((-bc * x - 5.0 * ds).exp() - 1.0)
}

/// Cubic Legendre proxy with every cross term, in seven factors.
pub struct Proxy { idx: Vec<[u8; 7]>, beta: Vec<f64> }
fn basis_set() -> Vec<[u8; 7]> {
    let mut v = Vec::new();
    fn rec(k: usize, left: u8, cur: &mut [u8; 7], v: &mut Vec<[u8; 7]>) {
        if k == 7 { v.push(*cur); return; }
        for d in 0..=left {
            cur[k] = d;
            rec(k + 1, left - d, cur, v);
        }
        cur[k] = 0;
    }
    rec(0, 3, &mut [0; 7], &mut v);
    v
}
#[inline]
fn terms(idx: &[[u8; 7]], z: &[f64; 7], out: &mut [f64]) {
    let mut p = [[1.0f64; 4]; 7];
    for k in 0..7 {
        let x = z[k].clamp(-CLIP, CLIP) / CLIP;
        p[k] = [1.0, x, 1.5 * x * x - 0.5, (2.5 * x * x - 1.5) * x];
    }
    for (o, i) in out.iter_mut().zip(idx) {
        let mut v = 1.0;
        for k in 0..7 { v *= p[k][i[k] as usize]; }
        *o = v;
    }
}
impl Proxy {
    fn raw(&self, z: &[f64; 7], buf: &mut [f64]) -> f64 {
        terms(&self.idx, z, buf);
        buf.iter().zip(&self.beta).map(|(a, b)| a * b).sum()
    }
    /// Change in liability value against the unstressed state. The fit is to
    /// differences already, so no re-centring is needed.
    pub fn eval(&self, z: &[f64], buf: &mut [f64]) -> f64 {
        self.raw(&std::array::from_fn(|k| z[LF[k]]), buf)
    }
}

/// Difference between stressed and base value on the *same* random path:
/// shared noise cancels, which is what makes a two-path fit usable.
fn delta(bl: &Blocks, esg: &Esg, b: &Basis, st: &State, seed: u64, stream: u64, idx: u64, flip: bool, s: &mut Scen, w: &mut crate::project::Work) -> f64 {
    esg.path(&mut Rng::new(seed, stream, idx, flip), st, s);
    let a: f64 = project(bl, s, b, st.lapse, w).iter().sum();
    let z = State::default();
    esg.path(&mut Rng::new(seed, stream, idx, flip), &z, s);
    a - project(bl, s, b, 1.0, w).iter().sum::<f64>()
}

pub fn fit(bl: &Blocks, m: &Market, b: &Basis, c: &Capital, seed: u64) -> Result<Proxy, String> {
    let esg = Esg::new(m, bl.h, bl.h_eq);
    let idx = basis_set();
    let k = idx.len();
    let per = 32;
    let res = par::map(c.fit.div_ceil(per), |ch| {
        let mut ata = vec![0.0; k * k];
        let mut aty = vec![0.0; k];
        let mut row = vec![0.0; k];
        let (mut s, mut w) = (Scen::new(), bl.work());
        for i in 0..per {
            let id = (ch * per + i) as u64;
            let mut r = Rng::new(seed, 21, id, false);
            // Wide t-distributed design: dense in the middle, real cover in the tail.
            let g = (5.0 / (2.0 * r.gamma(2.5))).sqrt() * 1.5;
            let z7: [f64; 7] = std::array::from_fn(|_| (r.n() * g).clamp(-CLIP, CLIP));
            let mut z = [0.0; NF];
            for j in 0..7 { z[LF[j]] = z7[j]; }
            let st = state(&z, m, c);
            let y = 0.5 * (delta(bl, &esg, b, &st, seed, 22, id, false, &mut s, &mut w) + delta(bl, &esg, b, &st, seed, 22, id, true, &mut s, &mut w));
            terms(&idx, &z7, &mut row);
            for a in 0..k {
                let ra = row[a];
                aty[a] += ra * y;
                for q in 0..=a { ata[a * k + q] += ra * row[q]; }
            }
        }
        (ata, aty)
    })?;
    let mut ata = vec![0.0; k * k];
    let mut aty = vec![0.0; k];
    for (a, y) in res {
        for (d, s) in ata.iter_mut().zip(a) { *d += s; }
        for (d, s) in aty.iter_mut().zip(y) { *d += s; }
    }
    for i in 0..k { ata[i * k + i] *= 1.0 + 1e-9; }
    let l = cholesky(&ata, k).ok_or("Proxy fit failed. Increase the number of fitting scenarios.")?;
    let p = Proxy { beta: chol_solve(&l, k, &aty), idx };
    Ok(p)
}

/// Mean of min(X, cap) for a Pareto(min, alpha) loss.
pub fn capped_pareto_mean(xm: f64, a: f64, cap: f64) -> f64 {
    if cap <= xm { return cap; }
    if (a - 1.0).abs() < 1e-9 { return xm * (1.0 + (cap / xm).ln()); }
    xm + xm / (a - 1.0) * (1.0 - (xm / cap).powf(a - 1.0))
}

pub struct NonLife { pub expected_claims: f64, pub reserve: f64, pub result: f64 }

pub struct Inputs<'a> {
    pub bl: &'a Blocks, pub m: &'a Market, pub b: &'a Basis, pub c: &'a Capital, pub mix: Mix,
    pub assets: f64, pub own_funds: f64, pub nl: NonLife, pub at_risk: f64, pub seed: u64,
}

/// Kept after a run so the optimiser can revalue any asset mix instantly.
#[derive(Default, Clone)]
pub struct Sample { pub x: Vec<f32>, pub eq: Vec<f32>, pub ds: Vec<f32>, pub other: Vec<f64>, pub assets: f64, pub own_funds: f64 }

struct Draw { z: [f64; NF], event: f64 }

struct Drawer<'a> { c: &'a Capital, l: Vec<f64>, nl_on: bool, seed: u64, exp_event: f64, at_risk: f64 }
impl<'a> Drawer<'a> {
    fn new(i: &'a Inputs) -> Result<Self, String> {
        let c = i.c;
        if c.corr.len() != NF * NF { return Err("Correlation matrix must be 10 by 10".into()); }
        let l = cholesky(&c.corr, NF).ok_or("These correlations contradict each other. Reduce the strongest ones.")?;
        let nl_on = i.nl.expected_claims > 0.0;
        let nl = if nl_on { c.large_rate * capped_pareto_mean(c.large_min, c.large_alpha, c.retention) + c.cat_rate * capped_pareto_mean(c.cat_min, c.cat_alpha, c.cat_retention) } else { 0.0 };
        Ok(Drawer { c, l, nl_on, seed: i.seed, exp_event: nl + c.pandemic_rate * c.pandemic_excess * 1.1331484530668263 * i.at_risk, at_risk: i.at_risk })
    }
    fn draw(&self, idx: u64) -> Draw {
        let c = self.c;
        let mut r = Rng::new(self.seed, 31, idx, false);
        let e: [f64; NF] = std::array::from_fn(|_| r.n());
        // Multivariate Student-t scaled to unit variance: joint tail events cluster.
        let g = if c.tail_df < 100.0 { ((c.tail_df - 2.0) / (2.0 * r.gamma(0.5 * c.tail_df))).sqrt() } else { 1.0 };
        let mut z = [0.0; NF];
        for a in 0..NF {
            for b in 0..=a { z[a] += self.l[a * NF + b] * e[b]; }
            z[a] *= g;
        }
        let mut ev = 0.0;
        if self.nl_on {
            for _ in 0..r.poisson(c.large_rate) { ev += (c.large_min * r.u().powf(-1.0 / c.large_alpha)).min(c.retention); }
            for _ in 0..r.poisson(c.cat_rate) { ev += (c.cat_min * r.u().powf(-1.0 / c.cat_alpha)).min(c.cat_retention); }
        }
        if r.u() < c.pandemic_rate { ev += self.at_risk * c.pandemic_excess * (0.5 * r.n()).exp(); }
        Draw { z, event: ev - self.exp_event }
    }
}
fn nonlife_move(z: &[f64; NF], c: &Capital, nl: &NonLife) -> f64 {
    let (a, b) = (c.claims_vol, c.reserve_vol);
    nl.expected_claims * ((a * z[8] - 0.5 * a * a).exp() - 1.0) + nl.reserve * ((b * z[9] - 0.5 * b * b).exp() - 1.0)
}

pub fn run(i: &Inputs) -> Result<(Value, Sample, f64), String> {
    let (m, c) = (i.m, i.c);
    let outer = c.outer.clamp(10_000, 5_000_000);
    let chunk = 4096;
    let nc = outer.div_ceil(chunk);
    let outer = nc * chunk;
    let states = c.nested_states.min(64);
    let inner_ch = (c.nested_inner / 2).div_ceil(32).max(4);
    par::begin(c.fit.div_ceil(32) + states * inner_ch + nc);

    let px = fit(i.bl, m, i.b, c, i.seed)?;
    let k = px.idx.len();
    let dr = Drawer::new(i)?;

    // Full nested check on states drawn from the outer distribution, half of
    // them chosen from the tail that sets the capital number.
    let esg = Esg::new(m, i.bl.h, i.bl.h_eq);
    let mut buf = vec![0.0; k];
    let mut pool: Vec<(f64, [f64; NF])> = (0..4000u64).map(|j| { let d = dr.draw(9_000_000_000 + j); (px.eval(&d.z, &mut buf), d.z) }).collect();
    pool.sort_by(|a, b| a.0.total_cmp(&b.0));
    let pick: Vec<[f64; NF]> = (0..states).map(|j| {
        let f = (j as f64 + 0.5) / states as f64;
        let q = if j % 2 == 0 { f } else { 0.97 + 0.03 * f };
        pool[((q * 4000.0) as usize).min(3999)].1
    }).collect();
    let nested = par::map(states * inner_ch, |j| {
        let (sidx, ch) = (j / inner_ch, j % inner_ch);
        let st = state(&pick[sidx], m, c);
        let (mut s, mut w, mut a) = (Scen::new(), i.bl.work(), Acc::default());
        for q in 0..32 {
            let id = (ch * 32 + q) as u64;
            a.add(0.5 * (delta(i.bl, &esg, i.b, &st, i.seed, 23, id, false, &mut s, &mut w) + delta(i.bl, &esg, i.b, &st, i.seed, 23, id, true, &mut s, &mut w)));
        }
        a
    })?;
    let mut checks = Vec::new();
    let (mut sse, mut sst, mut worst) = (0.0, 0.0, 0.0f64);
    let mut nest_mean = Vec::new();
    for s in 0..states {
        let mut a = Acc::default();
        for ch in 0..inner_ch { a.merge(&nested[s * inner_ch + ch]); }
        let p = px.eval(&pick[s], &mut buf);
        nest_mean.push(a.mean());
        sse += (p - a.mean()).powi(2);
        worst = worst.max((p - a.mean()).abs());
        checks.push(json!({"proxy": p, "nested": a.mean(), "se": a.se()}));
    }
    let nm = nest_mean.iter().sum::<f64>() / states.max(1) as f64;
    for v in &nest_mean { sst += (v - nm).powi(2); }

    let (bd, bc) = (m.b(i.mix.duration), m.b(5.0));
    let spread_of = |z: f64| c.spread * ((c.spread_shock * z - 0.5 * c.spread_shock.powi(2)).exp() - 1.0);
    // Stand-alone groups: which factors are switched on in each.
    const GROUPS: [(&str, u32); 10] = [
        ("Interest rates", 1), ("Equity and volatility", 0b110), ("Credit spreads", 1 << 3), ("Mortality and longevity", 0b110000),
        ("Lapse", 1 << 6), ("Expenses", 1 << 7), ("Non-life claims and reserves", 0b1100000000), ("Catastrophe and pandemic", 1 << 10), ("Insurance only", 0b11111110000), ("Life insurance only", 0b11110000),
    ];
    let loss_of = |z: &[f64; NF], ev: f64, mask: u32, buf: &mut [f64]| -> f64 {
        let y: [f64; NF] = std::array::from_fn(|f| if mask >> f & 1 == 1 { z[f] } else { 0.0 });
        let st = state(&y, m, c);
        let eqv = if mask >> 1 & 1 == 1 { st.eq } else { 1.0 };
        let ds = if mask >> 3 & 1 == 1 { spread_of(y[3]) } else { 0.0 };
        let mut l = -i.assets * asset_move(st.x0, eqv, ds, &i.mix, bd, bc);
        if mask & 0b11110111 != 0 { l += px.eval(&y, buf); }
        if mask >> 8 & 3 != 0 { l += nonlife_move(&y, c, &i.nl); }
        if mask >> 10 & 1 == 1 { l += ev; }
        l
    };
    let solo_n = (200_000 / chunk + 1).min(nc);
    struct Part { loss: Vec<f64>, solo: Vec<Vec<f64>>, x: Vec<f32>, eq: Vec<f32>, ds: Vec<f32>, other: Vec<f64>, best: (f64, f64, [f64; NF], f64), clipped: usize, tail: Vec<(f64, [f64; NF], f64)> }
    let parts = par::map(nc, |ch| {
        let mut buf = vec![0.0; k];
        let full = ch < solo_n;
        let mut p = Part { loss: Vec::with_capacity(chunk), solo: vec![Vec::new(); if full { GROUPS.len() } else { 0 }], x: vec![], eq: vec![], ds: vec![], other: vec![], best: (f64::MAX, 0.0, [0.0; NF], 0.0), clipped: 0, tail: vec![] };
        for q in 0..chunk {
            let d = dr.draw((ch * chunk + q) as u64);
            let st = state(&d.z, m, c);
            let ds = spread_of(d.z[3]);
            let other = px.eval(&d.z, &mut buf) + nonlife_move(&d.z, c, &i.nl) + d.event;
            let l = other - i.assets * asset_move(st.x0, st.eq, ds, &i.mix, bd, bc);
            if LF.iter().any(|&f| d.z[f].abs() > CLIP) { p.clipped += 1; }
            // Reverse stress looks for ordinary-looking failures, so it skips
            // scenarios that already contain an above-average catastrophe.
            if l >= i.own_funds && d.event <= 0.0 {
                let r = maha(&dr.l, &d.z);
                if r < p.best.0 { p.best = (r, l, d.z, d.event); }
            }
            p.tail.push((l, d.z, d.event));
            if full {
                for (g, (_, mask)) in GROUPS.iter().enumerate() { p.solo[g].push(loss_of(&d.z, d.event, *mask, &mut buf)); }
                p.x.push(st.x0 as f32);
                p.eq.push(st.eq as f32);
                p.ds.push(ds as f32);
                p.other.push(other);
            }
            p.loss.push(l);
        }
        // The worst 0.5% overall must sit inside the worst 5% of each chunk.
        let cut = chunk - chunk / 20;
        p.tail.select_nth_unstable_by(cut, |a, b| a.0.total_cmp(&b.0));
        p.tail.drain(..cut);
        p
    })?;
    let mut loss = Vec::with_capacity(outer);
    let mut solo = vec![Vec::new(); GROUPS.len()];
    let mut smp = Sample { assets: i.assets, own_funds: i.own_funds, ..Default::default() };
    let mut best = (f64::MAX, 0.0, [0.0; NF], 0.0);
    let mut clipped = 0;
    let mut tail = Vec::new();
    for p in parts {
        loss.extend(p.loss);
        for (a, b) in solo.iter_mut().zip(p.solo) { a.extend(b); }
        smp.x.extend(p.x);
        smp.eq.extend(p.eq);
        smp.ds.extend(p.ds);
        smp.other.extend(p.other);
        if p.best.0 < best.0 { best = p.best; }
        clipped += p.clipped;
        tail.extend(p.tail);
    }
    let mean = loss.iter().sum::<f64>() / outer as f64;
    let breach = loss.iter().filter(|l| **l > i.own_funds).count() as f64 / outer as f64;
    sort(&mut loss);
    let var = quantile(&loss, 0.995);
    // Distribution-free 95% interval for the quantile, from binomial ranks.
    let half = 1.96 * (0.995 * 0.005 / outer as f64).sqrt();
    let tv = tail_mean(&loss, 0.995);
    tail.retain(|t| t.0 >= var);
    let nt = tail.len().max(1) as f64;
    let mut drivers: Vec<Value> = Vec::new();
    for (f, name) in FACTORS.iter().enumerate() {
        drivers.push(json!({"name": name, "z": tail.iter().map(|t| t.1[f]).sum::<f64>() / nt}));
    }
    let solos: Vec<f64> = solo.iter_mut().map(|v| { sort(v); quantile(v, 0.995) }).collect();
    let insurance = solos[8];
    let life = solos[9];
    let sum_solo: f64 = solos[..8].iter().sum();
    let (lo, w, bins) = histogram(&loss, 80);
    let curve: Vec<Value> = [2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0].iter()
        .filter(|r| outer as f64 / **r >= 20.0).map(|r| json!([r, quantile(&loss, 1.0 - 1.0 / r)])).collect();
    let sp = |z: f64| spread_of(z);
    let reverse = if best.0 < f64::MAX {
        let s = state(&best.2, m, c);
        json!({"found": true, "loss": best.1, "event": best.3,
            "moves": [["Interest rates", s.x0 * 1e4, "bp"], ["Equity prices", (s.eq - 1.0) * 100.0, "%"], ["Equity volatility", (s.vol - 1.0) * 100.0, "%"], ["Credit spreads", sp(best.2[3]) * 1e4, "bp"],
                ["Mortality rates", (s.mort - 1.0) * 100.0, "%"], ["Longevity improvement", s.trend * 100.0, "% a year"], ["Lapse rates", (s.lapse - 1.0) * 100.0, "%"], ["Expenses", (s.expense - 1.0) * 100.0, "%"],
                ["Non-life claims", ((c.claims_vol * best.2[8]).exp() - 1.0) * 100.0, "%"], ["Non-life reserves", ((c.reserve_vol * best.2[9]).exp() - 1.0) * 100.0, "%"]]})
    } else { json!({"found": false}) };
    let v = json!({
        "outer": outer, "fit": c.fit, "terms": k, "assets": i.assets, "own_funds": i.own_funds,
        "mean": mean, "var": var, "var_lo": quantile(&loss, (0.995 - half).max(0.0)), "var_hi": quantile(&loss, (0.995 + half).min(1.0)),
        "tvar": tv, "breach": breach, "ratio": i.own_funds / var.max(1.0), "insurance_var": insurance, "life_var": life,
        "solo": GROUPS[..8].iter().zip(&solos).map(|(g, v)| json!({"name": g.0, "var": v})).collect::<Vec<_>>(),
        "diversification": var - sum_solo,
        "hist": {"lo": lo, "w": w, "bins": bins}, "curve": curve,
        "drivers": drivers, "reverse": reverse, "clipped": clipped as f64 / outer as f64,
        "nested": {"points": checks, "inner": inner_ch * 64, "r2": if sst > 0.0 { 1.0 - sse / sst } else { 1.0 }, "rmse": (sse / states.max(1) as f64).sqrt(), "worst": worst},
        "large_share": i.nl.expected_claims,
    });
    Ok((v, smp, var))
}

/// Squared radius of a scenario in independent-factor space (smaller = likelier).
fn maha(l: &[f64], z: &[f64; NF]) -> f64 {
    let mut y = [0.0; NF];
    for a in 0..NF {
        let mut s = z[a];
        for b in 0..a { s -= l[a * NF + b] * y[b]; }
        y[a] = s / l[a * NF + a];
    }
    y.iter().map(|v| v * v).sum()
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Returns { pub equity: f64, pub credit: f64, pub term: f64 }
impl Default for Returns {
    fn default() -> Self { Returns { equity: 0.045, credit: 0.009, term: 0.0007 } }
}

/// Revalue every asset mix on the stored scenarios and find the frontier.
pub fn frontier(s: &Sample, m: &Market, mix: &Mix, ret: &Returns, max_equity: f64, max_credit: f64) -> Result<Value, String> {
    if s.x.is_empty() { return Err("Run capital first. The optimiser reuses its scenarios.".into()); }
    let n = s.x.len().min(100_000);
    let mut mixes = vec![*mix];
    let step = 0.05;
    for d in [3.0, 5.0, 7.0, 9.0, 11.0, 13.0, 16.0, 20.0] {
        let mut e = 0.0;
        while e <= max_equity + 1e-9 {
            let mut c = 0.0;
            while c <= max_credit + 1e-9 {
                if e + c <= 0.95 + 1e-9 { mixes.push(Mix { equity: e, credit: c, gov: 0.95 - e - c, cash: 0.05, duration: d }); }
                c += step;
            }
            e += step;
        }
    }
    par::begin(mixes.len());
    let bc = m.b(5.0);
    let res = par::map(mixes.len(), |j| {
        let x = &mixes[j];
        let bd = m.b(x.duration);
        // Rate-only bond moves are cheap to vary; everything else is stored.
        let mut l: Vec<f64> = (0..n).map(|q| s.other[q] - s.assets * asset_move(s.x[q] as f64, s.eq[q] as f64, s.ds[q] as f64, x, bd, bc)).collect();
        let k = (n as f64 * 0.995) as usize;
        let (_, v, _) = l.select_nth_unstable_by(k, |a, b| a.total_cmp(b));
        let r = x.equity * ret.equity + x.credit * (ret.credit + bc * ret.term) + x.gov * ret.term * bd;
        (*v, r)
    })?;
    let row = |j: usize| json!({"equity": mixes[j].equity, "credit": mixes[j].credit, "gov": mixes[j].gov, "cash": mixes[j].cash, "duration": mixes[j].duration, "scr": res[j].0, "ret": res[j].1, "income": res[j].1 * s.assets, "ratio": s.own_funds / res[j].0.max(1.0)});
    let mut ord: Vec<usize> = (0..mixes.len()).collect();
    ord.sort_by(|a, b| res[*a].0.total_cmp(&res[*b].0).then(res[*b].1.total_cmp(&res[*a].1)));
    let (mut front, mut top) = (Vec::new(), f64::MIN);
    for &j in &ord {
        if res[j].1 > top + 1e-9 { top = res[j].1; front.push(row(j)); }
    }
    let same = ord.iter().copied().filter(|&j| res[j].0 <= res[0].0 + 1e-6).max_by(|a, b| res[*a].1.total_cmp(&res[*b].1)).unwrap();
    let safe = ord.iter().copied().find(|&j| res[j].1 >= res[0].1 - 1e-12).unwrap();
    let eff = ord.iter().copied().max_by(|a, b| (res[*a].1 / res[*a].0.max(1.0)).total_cmp(&(res[*b].1 / res[*b].0.max(1.0)))).unwrap();
    Ok(json!({"mixes": mixes.len(), "scenarios": n, "current": row(0), "frontier": front, "same_risk": row(same), "same_return": row(safe), "efficient": row(eff), "safest": row(ord[0]),
        "cloud": (1..mixes.len()).map(|j| json!([res[j].0, res[j].1, mixes[j].equity, mixes[j].credit, mixes[j].duration])).collect::<Vec<_>>() }))
}
