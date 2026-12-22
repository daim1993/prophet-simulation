//! Stochastic valuation of the life book, with live martingale tests.
use crate::esg::{Esg, Market, Scen, State};
use crate::par;
use crate::project::{project, Basis, Blocks};
use crate::rng::Rng;
use crate::stats::Acc;

pub const CHUNK: usize = 64;

pub struct Valuation {
    pub paths: usize,
    /// Mean over scenarios, by product and in total (index 4).
    pub mean: [f64; 5],
    pub se: [f64; 5],
    pub central: [f64; 5],
    pub totals: Vec<f64>,
    pub mart: Vec<Mart>,
    pub h: usize,
}
#[derive(Clone, Default)]
pub struct Mart { pub t: usize, pub df: Acc, pub df_exact: f64, pub eq: Acc, pub bond: Acc, pub fund: Acc }

pub fn chunks(paths: usize) -> usize {
    (paths / 2).div_ceil(CHUNK).max(1)
}

pub fn central(bl: &Blocks, m: &Market, b: &Basis, st: &State) -> [f64; 5] {
    let esg = Esg::new(m, bl.h, bl.h_eq);
    let v = project(bl, &esg.central(st), b, st.lapse, &mut bl.work());
    [v[0], v[1], v[2], v[3], v.iter().sum()]
}

pub fn run(bl: &Blocks, m: &Market, b: &Basis, st: &State, paths: usize, seed: u64, keep: bool) -> Result<Valuation, String> {
    let esg = Esg::new(m, bl.h, bl.h_eq);
    let nodes: Vec<usize> = [1, 2, 3, 5, 7, 10, 15, 20, 25, 30, 40, 50].into_iter().filter(|t| *t <= bl.h).collect();
    let nc = chunks(paths);
    let res = par::map(nc, |c| {
        let mut w = bl.work();
        let mut s = Scen::new();
        let mut acc = [Acc::default(); 5];
        let mut mart: Vec<[Acc; 4]> = vec![[Acc::default(); 4]; nodes.len()];
        let mut tot = Vec::with_capacity(if keep { CHUNK * 2 } else { 0 });
        for i in 0..CHUNK {
            let idx = (c * CHUNK + i) as u64;
            let mut pair = [0.0; 5];
            let mut mp = vec![[0.0f64; 4]; nodes.len()];
            for flip in [false, true] {
                esg.path(&mut Rng::new(seed, 1, idx, flip), st, &mut s);
                let v = project(bl, &s, b, st.lapse, &mut w);
                let t: f64 = v.iter().sum();
                for k in 0..4 { pair[k] += 0.5 * v[k]; }
                pair[4] += 0.5 * t;
                if keep { tot.push(t); }
                for (j, &n) in nodes.iter().enumerate() {
                    mp[j][0] += 0.5 * s.df[n];
                    mp[j][1] += 0.5 * s.eq[n];
                    mp[j][2] += 0.5 * s.bond[n];
                    mp[j][3] += 0.5 * s.fund[n];
                }
            }
            for k in 0..5 { acc[k].add(pair[k]); }
            for (a, p) in mart.iter_mut().zip(&mp) {
                for k in 0..4 { a[k].add(p[k]); }
            }
        }
        (acc, mart, tot)
    })?;
    let mut acc = [Acc::default(); 5];
    let mut mart: Vec<Mart> = nodes.iter().map(|&t| Mart { t, df_exact: m.p(t as f64), ..Default::default() }).collect();
    let mut totals = Vec::new();
    for (a, mt, t) in res {
        for k in 0..5 { acc[k].merge(&a[k]); }
        for (d, s) in mart.iter_mut().zip(&mt) {
            d.df.merge(&s[0]);
            d.eq.merge(&s[1]);
            d.bond.merge(&s[2]);
            d.fund.merge(&s[3]);
        }
        totals.extend(t);
    }
    Ok(Valuation {
        paths: nc * CHUNK * 2,
        mean: acc.map(|a| a.mean()),
        se: acc.map(|a| a.se()),
        central: central(bl, m, b, st),
        totals, mart, h: bl.h,
    })
}
