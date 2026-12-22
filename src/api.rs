//! One entry point for the desktop server and the browser build.
use crate::book::{self, Book};
use crate::capital::{self, Capital, Mix, Returns, Sample};
use crate::esg::{Market, State};
use crate::project::{Basis, Blocks};
use crate::{forecast, par, pricing, reports, value, verify};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Settings { pub paths: usize, pub seed: u64, pub anw: f64, pub tax: f64, pub coc: f64, pub friction: f64, pub adverse: f64, pub policies: usize, pub max_equity: f64, pub max_credit: f64 }
impl Default for Settings {
    fn default() -> Self {
        Settings { paths: 20_000, seed: 2026, anw: 90e6, tax: 0.21, coc: 0.06, friction: 0.02, adverse: 0.0, policies: 100_000, max_equity: 0.4, max_credit: 0.6 }
    }
}
#[derive(Clone, Default, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Params { pub market: Market, pub basis: Basis, pub capital: Capital, pub mix: Mix, pub returns: Returns, pub settings: Settings, pub plan: forecast::Plan, pub quote: pricing::Quote }

#[derive(Default)]
pub struct Engine { book: Book, val: Option<value::Valuation>, scr: Option<[f64; 3]>, sample: Sample }

#[cfg(target_arch = "wasm32")]
fn clock() -> f64 { 0.0 }
#[cfg(not(target_arch = "wasm32"))]
fn clock() -> f64 {
    use std::time::Instant;
    static T: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

impl Engine {
    pub fn call(&mut self, cmd: &str, body: &str) -> Result<Value, String> {
        let t = clock();
        let mut v = self.route(cmd, body)?;
        if let Value::Object(o) = &mut v { o.insert("ms".into(), json!(clock() - t)); }
        Ok(v)
    }
    fn route(&mut self, cmd: &str, body: &str) -> Result<Value, String> {
        if cmd == "info" {
            return Ok(json!({"version": env!("CARGO_PKG_VERSION"), "threads": par::threads(), "native": cfg!(feature = "native"), "rows": self.book.rows, "defaults": Params::default()}));
        }
        // CSV arrives as: one line of JSON parameters, then the raw file.
        if cmd == "csv" {
            let (head, text) = body.split_once('\n').ok_or("No file content received")?;
            let h: Value = serde_json::from_str(head).map_err(|e| e.to_string())?;
            let p: Params = serde_json::from_value(h["params"].clone()).map_err(|e| e.to_string())?;
            self.set(book::from_csv(text, h["name"].as_str().unwrap_or("Imported file"), &p.market, &p.basis)?);
            return Ok(self.book.summary());
        }
        let p: Params = serde_json::from_str(body).map_err(|e| format!("Input not understood: {e}"))?;
        p.market.validate()?;
        p.basis.validate()?;
        let (m, b, s) = (&p.market, &p.basis, &p.settings);
        if cmd == "generate" {
            self.set(book::generate(s.policies.clamp(100, 2_000_000), s.seed, m, b));
            return Ok(self.book.summary());
        }
        if cmd == "price" { return pricing::run(&p.quote, b); }
        let mx = p.mix;
        let tot = mx.equity + mx.credit + mx.gov + mx.cash;
        if (tot - 1.0).abs() > 0.005 || [mx.equity, mx.credit, mx.gov, mx.cash].iter().any(|v| *v < 0.0) { return Err(format!("Asset mix must add up to 100%. It is {:.0}% now.", tot * 100.0)); }
        if cmd == "forecast" { return forecast::run(&p.plan, m, &p.mix, &p.returns); }
        let bl = Blocks::new(&self.book.cells, b);
        if cmd == "verify" { return verify::run(m, b, &bl, &self.book, s.seed, s.paths < 10_000); }
        if self.book.rows == 0 { return Err("Load or generate a portfolio first.".into()); }
        let own = |v: &value::Valuation, bk: &Book| s.anw + bk.reserve_life() - v.mean[4];
        match cmd {
            "value" => {
                let n = s.paths.clamp(256, 1_000_000);
                par::begin(value::chunks(n));
                let mut v = value::run(&bl, m, b, &State::default(), n, s.seed, true)?;
                let mut tot = std::mem::take(&mut v.totals);
                crate::stats::sort(&mut tot);
                let (lo, w, bins) = crate::stats::histogram(&tot, 70);
                let q = |x| crate::stats::quantile(&tot, x);
                let lines: Vec<Value> = (0..4).map(|k| json!({"name": book::NAMES[k], "mean": v.mean[k], "se": v.se[k], "central": v.central[k], "reserve": self.book.lines[k].reserve, "policies": self.book.lines[k].policies})).collect();
                let out = json!({
                    "paths": v.paths, "horizon": v.h, "cells": self.book.cells.len(), "mean": v.mean[4], "se": v.se[4], "central": v.central[4], "lines": lines,
                    "own_funds": own(&v, &self.book), "anw": s.anw, "reserve": self.book.reserve_life(),
                    "p1": q(0.01), "p5": q(0.05), "p50": q(0.5), "p95": q(0.95), "p99": q(0.99), "hist": {"lo": lo, "w": w, "bins": bins},
                    "cashflows_valued": v.paths as f64 * self.book.cells.iter().map(|c| c.count * c.term as f64).sum::<f64>(),
                    "martingale": v.mart.iter().map(|x| json!({"t": x.t, "df": x.df.mean() / x.df_exact - 1.0, "df_se": x.df.se() / x.df_exact, "eq": x.eq.mean() - 1.0, "eq_se": x.eq.se(), "bond": x.bond.mean() - 1.0, "bond_se": x.bond.se(), "eq_on": x.t <= bl.h_eq})).collect::<Vec<_>>(),
                });
                self.val = Some(v);
                self.scr = None;
                Ok(out)
            }
            "capital" => {
                let v = self.val.as_ref().ok_or("Value the portfolio first.")?;
                let ln = &self.book.lines;
                let exp = |k: usize| ln[k].premium * reports::loss_ratio(&self.book, b, k).0;
                let nl = capital::NonLife { expected_claims: exp(4) + exp(5), reserve: self.book.reserve_nonlife(), result: 0.0 };
                let at_risk: f64 = self.book.cells.iter().filter(|c| c.product < 2).map(|c| c.sum).sum();
                let (out, smp, var) = capital::run(&capital::Inputs { bl: &bl, m, b, c: &p.capital, mix: p.mix, assets: (s.anw + self.book.reserve_life() + self.book.reserve_nonlife()).max(1.0), own_funds: own(v, &self.book), nl, at_risk, seed: s.seed })?;
                self.sample = smp;
                self.scr = Some([var, out["insurance_var"].as_f64().unwrap(), out["life_var"].as_f64().unwrap()]);
                Ok(out)
            }
            "frontier" => capital::frontier(&self.sample, m, &p.mix, &p.returns, s.max_equity, s.max_credit),
            "reports" | "sens" => {
                let val = self.val.as_ref().ok_or("Value the portfolio first.")?;
                let k = self.scr.ok_or("Run capital first. These reports need the capital number.")?;
                let c = reports::Ctx { book: &self.book, bl: &bl, m, b, mix: p.mix, val, scr: k[0], scr_ins: k[1], scr_life: k[2], anw: s.anw, tax: s.tax, coc: s.coc, friction: s.friction, adverse: s.adverse, paths: s.paths, seed: s.seed };
                if cmd == "sens" { reports::sensitivities(&c) } else { Ok(json!({"ifrs": reports::ifrs(&c), "ev": reports::embedded(&c)})) }
            }
            _ => Err(format!("Unknown command {cmd}")),
        }
    }
    fn set(&mut self, b: Book) {
        *self = Engine { book: b, ..Default::default() };
    }
}
