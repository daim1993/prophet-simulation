//! Economic scenario generator (risk-neutral).
//!
//! * Rates: Hull-White one-factor, simulated from its exact joint law of the
//!   short rate and its integral, so it reprices the starting curve with no
//!   time-step error.
//! * Equity: Bates model (Heston stochastic variance + Merton jumps) with
//!   Andersen's quadratic-exponential scheme and its martingale correction.
//! * Bond fund: constant-duration fund driven by the same rate shocks.
//! * Inflation: mean-reverting, correlated to rates.
//! * Mortality: stochastic trend (random walk), mean-one.
use crate::rng::Rng;
use serde::{Deserialize, Serialize};

pub const HMAX: usize = 92;

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Market {
    pub short_rate: f64,
    pub long_rate: f64,
    pub curve_tau: f64,
    /// Parallel shift, used by sensitivities.
    pub shift: f64,
    pub hw_a: f64,
    pub hw_sigma: f64,
    pub eq_vol: f64,
    pub eq_vol_long: f64,
    pub eq_kappa: f64,
    pub eq_volvol: f64,
    pub eq_rho: f64,
    pub jump_rate: f64,
    pub jump_mean: f64,
    pub jump_sd: f64,
    pub rho_eq_rate: f64,
    pub infl_mean: f64,
    pub infl_kappa: f64,
    pub infl_sigma: f64,
    pub rho_infl_rate: f64,
    pub mort_sigma: f64,
    pub fund_equity: f64,
    pub fund_duration: f64,
    pub steps_per_year: usize,
}
impl Default for Market {
    fn default() -> Self {
        Market {
            short_rate: 0.042, long_rate: 0.05, curve_tau: 6.0, shift: 0.0,
            hw_a: 0.08, hw_sigma: 0.009,
            eq_vol: 0.18, eq_vol_long: 0.19, eq_kappa: 1.5, eq_volvol: 0.45, eq_rho: -0.7,
            jump_rate: 0.12, jump_mean: -0.12, jump_sd: 0.10,
            rho_eq_rate: 0.15,
            infl_mean: 0.025, infl_kappa: 0.35, infl_sigma: 0.010, rho_infl_rate: 0.4,
            mort_sigma: 0.015,
            fund_equity: 0.6, fund_duration: 6.0,
            steps_per_year: 12,
        }
    }
}
impl Market {
    /// Discount factor on the starting curve.
    pub fn p(&self, t: f64) -> f64 {
        let l = self.long_rate + self.shift;
        (-(l * t + (self.short_rate - self.long_rate) * self.curve_tau * (1.0 - (-t / self.curve_tau).exp()))).exp()
    }
    /// Instantaneous forward on the unshifted starting curve.
    pub fn fwd_ref(&self, t: f64) -> f64 {
        self.long_rate + (self.short_rate - self.long_rate) * (-t / self.curve_tau).exp()
    }
    pub fn b(&self, t: f64) -> f64 {
        (1.0 - (-self.hw_a * t).exp()) / self.hw_a
    }
    pub fn v(&self, t: f64) -> f64 {
        let a = self.hw_a;
        (self.hw_sigma / a).powi(2)
            * (t - 2.0 * (1.0 - (-a * t).exp()) / a + (1.0 - (-2.0 * a * t).exp()) / (2.0 * a))
    }
    pub fn validate(&self) -> Result<(), String> {
        let bad = |m: &str| Err(m.to_string());
        if !(0.005..=1.0).contains(&self.hw_a) { return bad("Rate mean reversion must be between 0.005 and 1"); }
        if !(0.0..=0.05).contains(&self.hw_sigma) { return bad("Rate volatility must be between 0% and 5%"); }
        if !(0.01..=1.0).contains(&self.eq_vol) || !(0.01..=1.0).contains(&self.eq_vol_long) { return bad("Equity volatility must be between 1% and 100%"); }
        if !(0.05..=10.0).contains(&self.eq_kappa) || !(0.0..=2.0).contains(&self.eq_volvol) { return bad("Volatility dynamics are out of range"); }
        if self.eq_rho.abs() > 0.98 || self.rho_eq_rate.abs() > 0.98 || self.rho_infl_rate.abs() > 0.98 { return bad("Correlations must be between -0.98 and 0.98"); }
        if !(0.0..=1.0).contains(&self.fund_equity) { return bad("Fund equity share must be between 0% and 100%"); }
        if self.curve_tau <= 0.0 || self.short_rate.abs() > 0.3 || self.long_rate.abs() > 0.3 { return bad("Curve rates must be within 30%"); }
        if !(1..=52).contains(&self.steps_per_year) { return bad("Steps per year must be between 1 and 52"); }
        Ok(())
    }
}

/// Instantaneous stress applied at time zero.
#[derive(Clone, Copy, Debug)]
pub struct State {
    pub x0: f64,
    pub eq: f64,
    pub vol: f64,
    pub mort: f64,
    pub trend: f64,
    pub lapse: f64,
    pub expense: f64,
}
impl Default for State {
    fn default() -> Self {
        State { x0: 0.0, eq: 1.0, vol: 1.0, mort: 1.0, trend: 0.0, lapse: 1.0, expense: 1.0 }
    }
}

/// One scenario at annual nodes 0..=h.
#[derive(Clone)]
pub struct Scen {
    pub h: usize,
    pub df: [f64; HMAX + 1],
    /// Short rate minus the starting forward: drives policyholder behaviour.
    pub dr: [f64; HMAX + 1],
    /// Discounted equity index and discounted fund, both martingales from 1.
    pub eq: [f64; HMAX + 1],
    pub bond: [f64; HMAX + 1],
    pub fund: [f64; HMAX + 1],
    pub infl: [f64; HMAX + 1],
    pub mort: [f64; HMAX + 1],
}
impl Scen {
    pub fn new() -> Self {
        Scen {
            h: 0, df: [1.0; HMAX + 1], dr: [0.0; HMAX + 1], eq: [1.0; HMAX + 1], bond: [1.0; HMAX + 1],
            fund: [1.0; HMAX + 1], infl: [1.0; HMAX + 1], mort: [1.0; HMAX + 1],
        }
    }
}

struct RateStep { decay: f64, b: f64, s1: f64, s2a: f64, s2b: f64 }
impl RateStep {
    fn new(m: &Market, dt: f64) -> Self {
        let a = m.hw_a;
        let v1 = m.hw_sigma.powi(2) * (1.0 - (-2.0 * a * dt).exp()) / (2.0 * a);
        let v2 = m.v(dt);
        let b = m.b(dt);
        let cov = 0.5 * m.hw_sigma.powi(2) * b * b;
        let s1 = v1.max(0.0).sqrt();
        let s2a = if s1 > 0.0 { cov / s1 } else { 0.0 };
        RateStep { decay: (-a * dt).exp(), b, s1, s2a, s2b: (v2 - s2a * s2a).max(0.0).sqrt() }
    }
}

pub struct Esg {
    pub m: Market,
    pub h: usize,
    /// Years needing the monthly equity grid; rates jump annually after that.
    pub h_eq: usize,
    sub: RateStep,
    year: RateStep,
    dt: f64,
    disc0: Vec<f64>,
    drift: Vec<f64>,
    e_kdt: f64,
    c1: f64,
    c2: f64,
    k: [f64; 3],
    jcomp: f64,
    sig_b: f64,
}

impl Esg {
    pub fn new(m: &Market, h: usize, h_eq: usize) -> Self {
        let h = h.min(HMAX);
        let h_eq = h_eq.min(h);
        let dt = 1.0 / m.steps_per_year as f64;
        let (kap, th, xi, rho) = (m.eq_kappa, m.eq_vol_long.powi(2), m.eq_volvol.max(1e-4), m.eq_rho);
        let e = (-kap * dt).exp();
        let base = 0.5 * dt * (kap * rho / xi - 0.5);
        let a = m.hw_a;
        Esg {
            h, h_eq, dt,
            sub: RateStep::new(m, dt),
            year: RateStep::new(m, 1.0),
            disc0: (0..=h).map(|t| m.p(t as f64) * (-0.5 * m.v(t as f64)).exp()).collect(),
            drift: (0..=h).map(|t| m.shift + 0.5 * (m.hw_sigma / a).powi(2) * (1.0 - (-a * t as f64).exp()).powi(2)).collect(),
            e_kdt: e,
            c1: xi * xi * e * (1.0 - e) / kap,
            c2: th * xi * xi * (1.0 - e).powi(2) / (2.0 * kap),
            k: [base + rho / xi, 0.5 * dt * (1.0 - rho * rho), 0.5 * dt * (1.0 - rho * rho)],
            jcomp: m.jump_rate * dt * ((m.jump_mean + 0.5 * m.jump_sd.powi(2)).exp() - 1.0),
            sig_b: m.hw_sigma * m.b(m.fund_duration) * dt.sqrt(),
            m: m.clone(),
        }
    }

    /// Certainty-equivalent path: forwards are realised, nothing is random.
    pub fn central(&self, st: &State) -> Scen {
        let mut s = Scen::new();
        s.h = self.h;
        let f0 = self.fund_jump(st);
        for t in 0..=self.h {
            let tt = t as f64;
            s.df[t] = self.m.p(tt) * (-self.m.b(tt) * st.x0).exp();
            s.dr[t] = self.m.shift + st.x0 * (-self.m.hw_a * tt).exp();
            s.fund[t] = f0;
            s.eq[t] = st.eq;
            s.infl[t] = st.expense * (self.m.infl_mean * tt).exp();
            s.mort[t] = st.mort * (-st.trend * tt).exp();
        }
        s
    }
    fn fund_jump(&self, st: &State) -> f64 {
        let w = self.m.fund_equity;
        w * st.eq + (1.0 - w) * (-self.m.b(self.m.fund_duration) * st.x0).exp()
    }

    pub fn path(&self, rng: &mut Rng, st: &State, s: &mut Scen) {
        let m = &self.m;
        s.h = self.h;
        let (mut x, mut int) = (st.x0, 0.0);
        let mut v = m.eq_vol * m.eq_vol * st.vol * st.vol;
        let th = m.eq_vol_long * m.eq_vol_long;
        let (mut le, mut lb) = (st.eq.ln(), 0.0f64);
        let mut fund = self.fund_jump(st);
        let (mut infl, mut infl_x) = (st.expense, 0.0);
        let mut kap = 0.0f64;
        let nsub = m.steps_per_year;
        let w = m.fund_equity;
        let rer = m.rho_eq_rate;
        let rec = (1.0 - rer * rer).sqrt();
        let [k2, k3, k4] = self.k;
        let aa = k2 + 0.5 * k4;
        let ri = m.rho_infl_rate;
        let ric = (1.0 - ri * ri).sqrt();
        let infl_decay = (-m.infl_kappa).exp();
        let infl_sd = m.infl_sigma * ((1.0 - infl_decay * infl_decay) / (2.0 * m.infl_kappa.max(1e-6))).sqrt();
        let p_jump0 = (-m.jump_rate * self.dt).exp();

        s.df[0] = 1.0;
        s.dr[0] = m.shift + x;
        s.eq[0] = st.eq;
        s.bond[0] = 1.0;
        s.fund[0] = fund;
        s.infl[0] = infl;
        s.mort[0] = st.mort;
        for t in 0..self.h {
            let zr;
            if t < self.h_eq {
                let mut zsum = 0.0;
                for _ in 0..nsub {
                    let z1 = rng.n();
                    let z2 = rng.n();
                    zsum += z1;
                    int += x * self.sub.b + self.sub.s2a * z1 + self.sub.s2b * z2;
                    x = x * self.sub.decay + self.sub.s1 * z1;

                    // Variance: Andersen QE
                    let mean = th + (v - th) * self.e_kdt;
                    let s2 = v * self.c1 + self.c2;
                    let psi = s2 / (mean * mean);
                    let uv = rng.u();
                    let (vn, lnm);
                    if psi <= 1.5 {
                        let i = 2.0 / psi;
                        let b2 = i - 1.0 + (i * (i - 1.0)).sqrt();
                        let a = mean / (1.0 + b2);
                        let q = b2.sqrt() + crate::stats::norm_inv(uv);
                        vn = a * q * q;
                        let d = 1.0 - 2.0 * aa * a;
                        lnm = if d > 0.0 { aa * b2 * a / d - 0.5 * d.ln() } else { 0.0 };
                    } else {
                        let p = (psi - 1.0) / (psi + 1.0);
                        let beta = (1.0 - p) / mean;
                        vn = if uv <= p { 0.0 } else { ((1.0 - p) / (1.0 - uv)).ln() / beta };
                        lnm = (p + beta * (1.0 - p) / (beta - aa)).ln();
                    }
                    let ze = rer * z1 + rec * rng.n();
                    let mut de = -lnm - 0.5 * k3 * v + k2 * vn + (k3 * v + k4 * vn).sqrt() * ze;
                    // Merton jumps; one uniform decides whether anything happened.
                    let uj = rng.u();
                    let zj = rng.n();
                    if uj > p_jump0 {
                        let l = m.jump_rate * self.dt;
                        let (mut c, mut p, mut k) = (p_jump0, p_jump0, 0.0);
                        while uj > c && k < 20.0 {
                            k += 1.0;
                            p *= l / k;
                            c += p;
                        }
                        de += k * m.jump_mean + k.sqrt() * m.jump_sd * zj;
                    }
                    de -= self.jcomp;
                    v = vn;
                    let db = -self.sig_b * z1 - 0.5 * self.sig_b * self.sig_b;
                    le += de;
                    lb += db;
                    fund *= w * de.exp() + (1.0 - w) * db.exp();
                }
                zr = zsum / (nsub as f64).sqrt();
            } else {
                let z1 = rng.n();
                let z2 = rng.n();
                int += x * self.year.b + self.year.s2a * z1 + self.year.s2b * z2;
                x = x * self.year.decay + self.year.s1 * z1;
                zr = z1;
            }
            let n = t + 1;
            infl_x = infl_x * infl_decay + infl_sd * (ri * zr + ric * rng.n());
            infl *= (m.infl_mean + infl_x).exp();
            kap += m.mort_sigma * rng.n();
            s.df[n] = self.disc0[n] * (-int).exp();
            s.dr[n] = x + self.drift[n];
            s.eq[n] = le.exp();
            s.bond[n] = lb.exp();
            s.fund[n] = fund;
            s.infl[n] = infl;
            s.mort[n] = st.mort * (kap - 0.5 * m.mort_sigma * m.mort_sigma * n as f64 - st.trend * n as f64).exp();
        }
    }
}
