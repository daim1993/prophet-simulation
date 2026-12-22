//! IFRS 17, embedded value and sensitivities, all from the same cash flows.
use crate::book::*;
use crate::capital::Mix;
use crate::esg::{Esg, Market, State};
use crate::project::{flows, Basis, Blocks, Flow};
use crate::value;
use serde_json::{json, Value};

pub struct Ctx<'a> {
    pub book: &'a Book, pub bl: &'a Blocks, pub m: &'a Market, pub b: &'a Basis, pub mix: Mix,
    pub val: &'a value::Valuation,
    /// 99.5% stand-alone: all risks, all insurance, life insurance.
    pub scr: f64, pub scr_ins: f64, pub scr_life: f64,
    pub anw: f64, pub tax: f64, pub coc: f64, pub friction: f64, pub adverse: f64, pub paths: usize, pub seed: u64,
}

const CLASSES: [&str; 3] = ["Profitable", "Little margin", "Onerous"];

fn runoff(units: &[f64], df: &[f64]) -> f64 {
    let u0 = units.first().copied().unwrap_or(0.0).max(1e-9);
    units.iter().enumerate().map(|(t, u)| u / u0 * df[t + 1]).sum()
}

pub fn ifrs(c: &Ctx) -> Value {
    let esg = Esg::new(c.m, c.bl.h, 0);
    let s = esg.central(&State::default());
    let h = c.bl.h;
    struct G { product: usize, class: usize, f: Vec<Flow>, policies: f64, reserve: f64, bel: f64, ra: f64 }
    // Pass 1: cell values. Pass 2 needs portfolio totals to share out RA and TVOG.
    let mut cells = Vec::new();
    let mut units = vec![0.0; h];
    // Guarantee cost follows the guaranteed amount for unit-linked business and
    // the volume of benefits elsewhere.
    let mut tv_by = [0.0; 4];
    let tv_key = |x: &Cell, out: f64| if x.product == UNIT { x.guarantee } else { out };
    let mut out_by = [0.0; 4];
    for x in &c.book.cells {
        let f = flows(x, &s, c.b, 1.0);
        let bel: f64 = f.iter().map(|f| f.pv).sum();
        // Benefits plus expenses: the volume that carries insurance risk.
        let out: f64 = f.iter().enumerate().map(|(t, f)| f.claims * s.df[t + 1] + f.expense * s.df[t]).sum();
        for (t, f) in f.iter().enumerate() { units[t] += f.units; }
        out_by[x.product] += out;
        tv_by[x.product] += tv_key(x, out);
        cells.push((x, f, bel, out));
    }
    let run = runoff(&units, &s.df);
    let ra_total = c.coc * c.scr_life * run;
    let out_all: f64 = out_by.iter().sum::<f64>().max(1e-9);
    let mut gs: Vec<G> = Vec::new();
    for (x, f, bel, out) in cells {
        let ra = ra_total * out / out_all;
        let tv = (c.val.mean[x.product] - c.val.central[x.product]) * tv_key(x, out) / tv_by[x.product].max(1e-9);
        let bel = bel + tv;
        let margin = x.reserve - bel - ra;
        let scale = out + f.iter().enumerate().map(|(t, f)| f.surrender * s.df[t]).sum::<f64>();
        let class = if margin < 0.0 { 2 } else if margin < 0.02 * scale { 1 } else { 0 };
        let g = match gs.iter_mut().position(|g| g.product == x.product && g.class == class) {
            Some(i) => &mut gs[i],
            None => { gs.push(G { product: x.product, class, f: vec![Flow::default(); h], policies: 0.0, reserve: 0.0, bel: 0.0, ra: 0.0 }); gs.last_mut().unwrap() }
        };
        g.policies += x.count;
        g.reserve += x.reserve;
        g.bel += bel;
        g.ra += ra;
        for (a, b) in g.f.iter_mut().zip(&f) {
            a.premium += b.premium; a.claims += b.claims; a.expense += b.expense; a.surrender += b.surrender; a.fee += b.fee; a.units += b.units;
        }
    }
    gs.sort_by_key(|g| (g.product, g.class));
    let mut roll = vec![[0.0f64; 6]; h]; // open, interest, change, release, close, extra loss
    let mut year = vec![[0.0f64; 4]; h]; // revenue, service expense, csm release, ra release
    let mut groups = Vec::new();
    for g in &gs {
        let csm0 = (g.reserve - g.bel - g.ra).max(0.0);
        let loss0 = (g.bel + g.ra - g.reserve).max(0.0);
        let pv_out: f64 = g.f.iter().enumerate().map(|(t, f)| (f.claims + f.expense + f.surrender) * s.df[t + 1]).sum::<f64>().max(1e-9);
        let covered = 1.0 - (loss0 / pv_out).min(1.0);
        let mut csm = csm0;
        let mut left: f64 = g.f.iter().map(|f| f.units).sum();
        let u_all = left.max(1e-9);
        for t in 0..h {
            let f = &g.f[t];
            let open = csm;
            let int = open * (s.df[t] / s.df[t + 1] - 1.0);
            let change = if t == 0 { c.adverse * g.f.iter().enumerate().skip(1).map(|(t, f)| f.claims * s.df[t + 1]).sum::<f64>() } else { 0.0 };
            let before = open + int - change;
            let extra = (-before).max(0.0);
            let base = before.max(0.0);
            let rel = if left > 1e-9 { base * (f.units / left).min(1.0) } else { base };
            left -= f.units;
            csm = base - rel;
            let ra = g.ra * f.units / u_all;
            for (d, v) in roll[t].iter_mut().zip([open, int, -(change - extra), -rel, csm, extra]) { *d += v; }
            let svc = f.claims + f.expense;
            year[t][0] += svc * covered + ra + rel;
            year[t][1] += svc * covered + extra;
            year[t][2] += rel;
            year[t][3] += ra;
        }
        groups.push(json!({"product": NAMES[g.product], "class": CLASSES[g.class], "model": if g.product == UNIT { "Variable fee" } else { "General" },
            "policies": g.policies, "reserve": g.reserve, "bel": g.bel, "ra": g.ra, "csm": csm0, "loss": loss0}));
    }
    let nl_ra = c.coc * (c.scr_ins - c.scr_life).max(0.0);
    let nl_prem: f64 = c.book.lines[4..].iter().map(|l| l.premium).sum::<f64>().max(1e-9);
    let paa: Vec<Value> = [(MOTOR, c.b.motor_expense), (HEALTH, c.b.health_expense)].iter().filter(|(k, _)| c.book.lines[*k].premium > 0.0).map(|(k, e)| {
        let l = &c.book.lines[*k];
        let (ratio, cred) = loss_ratio(c.book, c.b, *k);
        let ra = nl_ra * l.premium / nl_prem;
        let (cl, ex) = (l.premium * ratio, l.premium * e);
        json!({"product": NAMES[*k], "revenue": l.premium, "claims": cl, "expenses": ex, "ra": ra, "result": l.premium - cl - ex, "combined": ratio + e, "credibility": cred,
            "loss": (cl + ex + ra - l.premium).max(0.0), "incurred": l.reserve})
    }).collect();
    let n = h.min(40);
    json!({
        "groups": groups, "paa": paa,
        "roll": roll[..n].iter().map(|r| json!({"open": r[0], "interest": r[1], "change": r[2], "release": r[3], "close": r[4], "loss": r[5]})).collect::<Vec<_>>(),
        "years": year[..n].iter().map(|y| json!({"revenue": y[0], "expense": y[1], "csm": y[2], "ra": y[3], "result": y[0] - y[1]})).collect::<Vec<_>>(),
        "ra": ra_total + nl_ra, "ra_life": ra_total,
    })
}

/// Limited-fluctuation credibility: the portfolio's own claims count for more
/// as their number approaches 1,082 (full credibility, 5% error at 90%).
pub fn loss_ratio(book: &Book, b: &Basis, k: usize) -> (f64, f64) {
    let l = &book.lines[k];
    let prior = if k == MOTOR { b.motor_loss } else { b.health_loss };
    if l.premium <= 0.0 { return (prior, 0.0); }
    let z = (l.claims_count / 1082.0).sqrt().min(1.0);
    (z * l.claim / l.premium + (1.0 - z) * prior, z)
}

pub fn embedded(c: &Ctx) -> Value {
    let esg = Esg::new(c.m, c.bl.h, 0);
    let s = esg.central(&State::default());
    let mut units = vec![0.0; c.bl.h];
    for x in &c.book.cells {
        for (t, f) in flows(x, &s, c.b, 1.0).iter().enumerate() { units[t] += f.units; }
    }
    let run = runoff(&units, &s.df);
    let net = |v: f64| if v > 0.0 { v * (1.0 - c.tax) } else { v };
    let pvfp_gross = c.book.reserve_life() - c.val.central[4];
    let pvfp = net(pvfp_gross);
    let tvog = (c.val.mean[4] - c.val.central[4]) * (1.0 - c.tax);
    let fric = c.friction * c.scr * run;
    let cnhr = c.coc * c.scr_life * run;
    let ev = c.anw + pvfp - tvog - fric - cnhr;
    let by: Vec<Value> = (0..4).filter(|k| c.book.lines[*k].policies > 0.0).map(|k| json!({"name": NAMES[k], "value": net(c.book.lines[k].reserve - c.val.central[k]) - (c.val.mean[k] - c.val.central[k]) * (1.0 - c.tax)})).collect();
    let pol: f64 = c.book.lines.iter().map(|l| l.policies).sum();
    json!({"anw": c.anw, "pvfp_gross": pvfp_gross, "pvfp": pvfp, "tvog": tvog, "friction": fric, "nonhedge": cnhr, "ev": ev, "vif": ev - c.anw, "run_years": run, "by_product": by, "per_policy": ev / pol.max(1.0)})
}

pub fn sensitivities(c: &Ctx) -> Result<Value, String> {
    type Mod = fn(&mut Market, &mut Basis, &mut State);
    let list: Vec<(&str, Mod, f64, f64, f64)> = vec![
        // name, change, parallel rate move, equity move, spread move (for the assets)
        ("Rates down 1%", |m, _, _| m.shift -= 0.01, -0.01, 0.0, 0.0),
        ("Rates up 1%", |m, _, _| m.shift += 0.01, 0.01, 0.0, 0.0),
        ("Equities down 25%", |_, _, s| s.eq = 0.75, 0.0, -0.25, 0.0),
        ("Volatility up by half", |m, _, _| { m.eq_vol *= 1.5; m.eq_vol_long *= 1.5; }, 0.0, 0.0, 0.0),
        ("Rate volatility up by half", |m, _, _| m.hw_sigma *= 1.5, 0.0, 0.0, 0.0),
        ("Credit spreads up 1%", |_, _, _| {}, 0.0, 0.0, 0.01),
        ("Mortality up 10%", |_, b, _| b.mort_scale *= 1.1, 0.0, 0.0, 0.0),
        ("Mortality down 10%", |_, b, _| b.mort_scale *= 0.9, 0.0, 0.0, 0.0),
        ("Lapses up 25%", |_, _, s| s.lapse = 1.25, 0.0, 0.0, 0.0),
        ("Lapses down 25%", |_, _, s| s.lapse = 0.75, 0.0, 0.0, 0.0),
        ("Expenses up 10%", |_, _, s| s.expense = 1.1, 0.0, 0.0, 0.0),
        ("Inflation up 1%", |m, _, _| m.infl_mean += 0.01, 0.0, 0.0, 0.0),
    ];
    let paths = c.paths.clamp(1024, 8192);
    crate::par::begin((list.len() + 1) * value::chunks(paths));
    let base = value::run(c.bl, c.m, c.b, &State::default(), paths, c.seed, false)?;
    let assets = c.anw + c.book.reserve_life() + c.book.reserve_nonlife();
    let mut out = Vec::new();
    for (name, f, dr, de, ds) in list {
        let (mut m, mut b, mut s) = (c.m.clone(), c.b.clone(), State::default());
        f(&mut m, &mut b, &mut s);
        let bl2;
        let bl = if b.mort_scale != c.b.mort_scale { bl2 = Blocks::new(&c.book.cells, &b); &bl2 } else { c.bl };
        let v = value::run(bl, &m, &b, &s, paths, c.seed, false)?;
        let da = assets * (c.mix.equity * de + c.mix.gov * ((-dr * c.mix.duration).exp() - 1.0) + c.mix.credit * ((-5.0 * (dr + ds)).exp() - 1.0));
        let dl = v.mean[4] - base.mean[4];
        out.push(json!({"name": name, "assets": da, "liabilities": dl, "own_funds": da - dl}));
    }
    Ok(json!({"paths": base.paths, "rows": out}))
}
