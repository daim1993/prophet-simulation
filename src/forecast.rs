//! Whole-company forecast: thousands of possible futures, year by year.
use crate::capital::{Mix, Returns};
use crate::esg::Market;
use crate::par;
use crate::rng::Rng;
use crate::stats::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Plan {
    pub revenue: f64, pub years: usize, pub growth: f64, pub claims: f64, pub expenses: f64, pub reserve: f64, pub own_funds: f64,
    pub claims_vol: f64, pub cycle: f64, pub cat_rate: f64, pub cat_size: f64, pub tax: f64, pub payout: f64, pub target_ratio: f64,
    pub premium_factor: f64, pub reserve_factor: f64, pub asset_factor: f64, pub paths: usize, pub seed: u64,
}
impl Default for Plan {
    fn default() -> Self {
        Plan { revenue: 125e6, years: 15, growth: 0.042, claims: 0.72, expenses: 0.22, reserve: 84e6, own_funds: 90e6, claims_vol: 0.08, cycle: 0.55,
            cat_rate: 0.08, cat_size: 0.22, tax: 0.21, payout: 0.5, target_ratio: 1.6, premium_factor: 0.25, reserve_factor: 0.12, asset_factor: 0.08, paths: 100_000, seed: 5 }
    }
}
const PCT: [f64; 7] = [0.01, 0.05, 0.25, 0.5, 0.75, 0.95, 0.99];

pub fn run(p: &Plan, m: &Market, mix: &Mix, ret: &Returns) -> Result<Value, String> {
    if p.revenue <= 0.0 || !(1..=40).contains(&p.years) { return Err("Premium must be above zero and the horizon 1 to 40 years".into()); }
    if !(0.0..=3.0).contains(&p.claims) || !(0.0..=2.0).contains(&p.expenses) || p.growth.abs() > 0.5 { return Err("A ratio or growth rate is out of range".into()); }
    let per = 1000;
    let nc = p.paths.clamp(1000, 1_000_000).div_ceil(per);
    let y = p.years;
    par::begin(nc);
    let decay = (-m.hw_a).exp();
    let rsd = m.hw_sigma * ((1.0 - (-2.0 * m.hw_a).exp()) / (2.0 * m.hw_a)).sqrt();
    let (bg, bc) = (m.b(mix.duration), m.b(5.0));
    let eqv = m.eq_vol_long;
    struct Out { own: Vec<f32>, net: Vec<f32>, ratio: Vec<f32>, sums: Vec<[f64; 7]>, ruin: Vec<u32>, below: Vec<u32>, demo: Vec<Vec<f64>> }
    let res = par::map(nc, |c| {
        let mut o = Out { own: vec![0.0; per * y], net: vec![0.0; per * y], ratio: vec![0.0; per * y], sums: vec![[0.0; 7]; y], ruin: vec![0; y], below: vec![0; y], demo: vec![] };
        for j in 0..per {
            let mut r = Rng::new(p.seed, 51, (c * per + j) as u64, false);
            let (mut own, mut rev, mut res) = (p.own_funds, p.revenue, p.reserve);
            let (mut x, mut u, mut infl, mut cost) = (0.0, 0.0, 0.0, 1.0);
            let mut dead = false;
            let mut below = false;
            let mut demo = vec![own];
            for t in 0..y {
                let z: [f64; 5] = std::array::from_fn(|_| r.n());
                let shock_sp = r.n();
                let was = rev;
                if t > 0 { rev *= (1.0 + p.growth + 0.025 * z[0] + 0.5 * infl).max(0.5); }
                let sd = p.claims_vol;
                u = p.cycle * u + sd * (1.0 - p.cycle * p.cycle).sqrt() * z[1];
                let cat = if r.u() < p.cat_rate { p.cat_size * (0.5 * r.n() - 0.125).exp() } else { 0.0 };
                infl = 0.7 * infl + m.infl_sigma * z[4];
                cost *= 1.0 + infl;
                let claims = rev * (p.claims * (u - 0.5 * sd * sd).exp() * (1.0 + infl) + cat);
                let exp = rev * p.expenses * cost.clamp(0.5, 2.0);
                let r0 = m.fwd_ref(t as f64 + 0.5) + m.shift + x;
                let nx = x * decay + rsd * z[2];
                let dx = nx - x * decay;
                x = nx;
                let ze = m.rho_eq_rate * z[2] + (1.0 - m.rho_eq_rate.powi(2)).sqrt() * z[3];
                let eq = (r0 + ret.equity - 0.5 * eqv * eqv + eqv * ze).exp() - 1.0;
                let gov = r0 + ret.term * bg - bg * dx;
                let cr = r0 + ret.credit + bc * ret.term - bc * dx + 5.0 * 0.004 * (0.6 * ze + 0.8 * shock_sp);
                let y_ = mix.equity * eq + mix.gov * gov + mix.credit * cr + mix.cash * r0;
                let nres = res * rev / was;
                let assets = own + res + 0.4 * (rev - exp);
                let inv = assets * y_;
                // Insurers credit interest on reserves; this is that unwind.
                let unwind = res * r0;
                let pre = rev - claims - exp + inv - unwind;
                let net = if pre > 0.0 { pre * (1.0 - p.tax) } else { pre };
                res = nres;
                let need = (p.premium_factor * rev).hypot(p.reserve_factor * res).hypot(p.asset_factor * (own.max(0.0) + res)).max(1.0);
                let i = j * y + t;
                if !dead {
                    own += net;
                    let spare = own - p.target_ratio * need;
                    let div = if net > 0.0 && spare > 0.0 { (p.payout * net).min(spare) } else { 0.0 };
                    own -= div;
                    for (s, v) in o.sums[t].iter_mut().zip([rev, claims, exp, inv - unwind, net, div, 1.0]) { *s += v; }
                    o.net[i] = net as f32;
                    if own <= 0.0 { dead = true; own = 0.0; }
                    if own < need { below = true; }
                }
                o.own[i] = own as f32;
                o.ratio[i] = (own / need) as f32;
                o.ruin[t] += dead as u32;
                o.below[t] += below as u32;
                demo.push(own);
            }
            if c == 0 && j < 40 { o.demo.push(demo); }
        }
        o
    })?;
    let n = nc * per;
    let bands = |g: fn(&Out) -> &Vec<f32>| -> Vec<Vec<f64>> {
        (0..y).map(|t| {
            let mut v: Vec<f64> = res.iter().flat_map(|o| (0..per).map(move |j| g(o)[j * y + t] as f64)).collect();
            sort(&mut v);
            PCT.iter().map(|q| quantile(&v, *q)).collect()
        }).collect()
    };
    let rows: Vec<Value> = (0..y).map(|t| {
        let mut s = [0.0; 7];
        for o in &res { for k in 0..7 { s[k] += o.sums[t][k]; } }
        let d = s[6].max(1.0);
        json!({"revenue": s[0] / d, "claims": s[1] / d, "expenses": s[2] / d, "investment": s[3] / d, "net": s[4] / d, "dividend": s[5] / d,
            "ruin": res.iter().map(|o| o.ruin[t] as f64).sum::<f64>() / n as f64, "below": res.iter().map(|o| o.below[t] as f64).sum::<f64>() / n as f64})
    }).collect();
    let pv_div: f64 = rows.iter().enumerate().map(|(t, r)| r["dividend"].as_f64().unwrap() * m.p(t as f64 + 1.0)).sum();
    Ok(json!({"paths": n, "start": p.own_funds, "own": bands(|o| &o.own), "net": bands(|o| &o.net), "ratio": bands(|o| &o.ratio), "rows": rows, "demo": res[0].demo, "pv_dividends": pv_div}))
}
