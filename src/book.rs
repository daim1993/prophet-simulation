//! Policy data: CSV intake, synthetic portfolios, and compression into cells.
use crate::esg::{Esg, Market, Scen, State};
use crate::project::{unit_values, Basis};
use crate::rng::Rng;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub const TERM: usize = 0;
pub const WHOLE: usize = 1;
pub const ANNUITY: usize = 2;
pub const UNIT: usize = 3;
pub const MOTOR: usize = 4;
pub const HEALTH: usize = 5;
pub const NAMES: [&str; 6] = ["Term life", "Whole life", "Annuity", "Unit-linked", "Motor", "Health"];
pub const MAX_AGE: usize = 111;

#[derive(Clone, Debug, Serialize)]
pub struct Policy {
    pub id: String,
    pub product: u8,
    pub age: u8,
    pub term: u8,
    pub premium: f64,
    pub claim: f64,
    pub reserve: f64,
    /// Death benefit, or yearly income for annuities.
    pub sum: f64,
    pub fund: f64,
    pub guarantee: f64,
    pub status: u8, // 0 active, 1 lapsed, 2 claimed
}

#[derive(Clone, Debug)]
pub struct Cell {
    pub product: usize,
    pub age: usize,
    pub term: usize,
    pub count: f64,
    pub premium: f64,
    pub sum: f64,
    pub fund: f64,
    pub guarantee: f64,
    pub reserve: f64,
}

#[derive(Clone, Default, Debug, Serialize)]
pub struct Line {
    pub policies: f64,
    pub premium: f64,
    pub claim: f64,
    pub reserve: f64,
    pub fund: f64,
    pub claims_count: f64,
}

#[derive(Clone, Default)]
pub struct Book {
    pub cells: Vec<Cell>,
    pub lines: [Line; 6],
    pub rows: usize,
    pub preview: Vec<Value>,
    pub checks: Vec<Value>,
    pub source: String,
}

impl Book {
    pub fn reserve_life(&self) -> f64 {
        self.lines[..4].iter().map(|l| l.reserve).sum()
    }
    pub fn reserve_nonlife(&self) -> f64 {
        self.lines[4..].iter().map(|l| l.reserve).sum()
    }
    pub fn summary(&self) -> Value {
        let tot = |f: fn(&Line) -> f64| self.lines.iter().map(f).sum::<f64>();
        json!({
            "source": self.source, "rows": self.rows, "cells": self.cells.len(),
            "policies": tot(|l| l.policies), "premium": tot(|l| l.premium), "claims": tot(|l| l.claim),
            "reserve": tot(|l| l.reserve), "fund": tot(|l| l.fund),
            "lines": NAMES.iter().zip(&self.lines).map(|(n, l)| json!({"name": n, "policies": l.policies, "premium": l.premium, "claims": l.claim, "reserve": l.reserve, "fund": l.fund})).collect::<Vec<_>>(),
            "preview": self.preview, "checks": self.checks,
        })
    }
}

struct Builder {
    map: HashMap<(u8, u8, u8, u16), Cell>,
    book: Book,
}
impl Builder {
    fn new(source: &str) -> Self {
        Builder { map: HashMap::new(), book: Book { source: source.into(), ..Default::default() } }
    }
    fn add(&mut self, p: &Policy) {
        self.book.rows += 1;
        if self.book.preview.len() < 100 {
            self.book.preview.push(json!({
                "id": p.id, "product": NAMES[p.product as usize], "age": p.age, "term": p.term, "premium": p.premium,
                "claim": p.claim, "reserve": p.reserve, "sum": p.sum, "fund": p.fund, "guarantee": p.guarantee,
                "status": (["Active", "Lapsed", "Claimed"][p.status as usize])
            }));
        }
        if p.status == 1 {
            return;
        }
        let k = p.product as usize;
        let l = &mut self.book.lines[k];
        l.claim += p.claim;
        if p.claim > 0.0 {
            l.claims_count += 1.0;
        }
        // A life policy that has already claimed has no future cash flows.
        if p.status == 2 && k < 4 {
            return;
        }
        l.policies += 1.0;
        l.premium += p.premium;
        l.reserve += p.reserve;
        l.fund += p.fund;
        if k >= 4 {
            return;
        }
        // Cash flows are linear in the amounts for a given age and term, so
        // merging identical ages and terms loses nothing. Guarantees are not
        // linear in moneyness, hence the extra 2% bucket for unit-linked.
        let m = if k == UNIT && p.fund > 0.0 { (p.guarantee / p.fund * 50.0).round().min(60000.0) as u16 } else { 0 };
        let c = self.map.entry((p.product, p.age, p.term, m)).or_insert(Cell {
            product: k, age: p.age as usize, term: p.term as usize, count: 0.0, premium: 0.0, sum: 0.0, fund: 0.0, guarantee: 0.0, reserve: 0.0,
        });
        c.count += 1.0;
        c.premium += p.premium;
        c.sum += p.sum;
        c.fund += p.fund;
        c.guarantee += p.guarantee;
        c.reserve += p.reserve;
    }
    fn finish(mut self) -> Book {
        let mut v: Vec<Cell> = self.map.into_values().collect();
        // Longest term first: projection can then shrink the active prefix.
        v.sort_by(|a, b| {
            (a.product, std::cmp::Reverse(a.term), a.age, (a.guarantee / a.fund.max(1e-9) * 1e6) as i64)
                .cmp(&(b.product, std::cmp::Reverse(b.term), b.age, (b.guarantee / b.fund.max(1e-9) * 1e6) as i64))
        });
        self.book.cells = v;
        self.book
    }
}

/// Default ages, terms and unit prices used to fill gaps in imported data.
pub struct Tables {
    /// [product][age][term] -> (PV outgo per unit benefit, PV of 1 a year premium, PV expenses per policy)
    cache: HashMap<(u8, u8, u8), (f64, f64, f64)>,
    central: Scen,
    basis: Basis,
}
impl Tables {
    pub fn new(m: &Market, b: &Basis) -> Self {
        let esg = Esg::new(m, crate::esg::HMAX, 0);
        Tables { cache: HashMap::new(), central: esg.central(&State::default()), basis: b.clone() }
    }
    pub fn get(&mut self, product: u8, age: u8, term: u8) -> (f64, f64, f64) {
        let (c, b) = (&self.central, &self.basis);
        *self.cache.entry((product, age, term)).or_insert_with(|| unit_values(product as usize, age as usize, term as usize, c, b))
    }
}

pub fn whole_term(age: u8) -> u8 {
    (MAX_AGE - 1).saturating_sub(age as usize).max(1) as u8
}

/// A realistic multi-line portfolio, reproducible from its seed.
pub fn generate(n: usize, seed: u64, m: &Market, basis: &Basis) -> Book {
    let mut t = Tables::new(m, basis);
    let mut b = Builder::new("Synthetic portfolio");
    let mut nl_claims = [0.0f64; 2];
    for i in 0..n {
        let r = &mut Rng::new(seed, 11, i as u64, false);
        let u = r.u();
        let product = match u { u if u < 0.28 => 0, u if u < 0.44 => 1, u if u < 0.52 => 2, u if u < 0.66 => 3, u if u < 0.86 => 4, _ => 5 };
        let mut p = Policy {
            id: format!("P-{:07}", i + 1), product: product as u8, age: 0, term: 1, premium: 0.0, claim: 0.0, reserve: 0.0,
            sum: 0.0, fund: 0.0, guarantee: 0.0, status: if r.u() < 0.03 { 1 } else { 0 },
        };
        match product {
            TERM => {
                p.age = (41.0 + 9.0 * r.n()).round().clamp(20.0, 65.0) as u8;
                p.term = [5, 10, 15, 20, 25, 30][(r.u() * 6.0) as usize];
                p.sum = ((12.1 + 0.55 * r.n()).exp() / 1000.0).round().max(10.0) * 1000.0;
                let (o, a, e) = t.get(0, p.age, p.term);
                p.premium = ((p.sum * o + e) / a * (0.14 + 0.13 * r.n()).exp()).round();
                p.reserve = (0.10 * p.sum * o).round();
            }
            WHOLE => {
                p.age = (47.0 + 11.0 * r.n()).round().clamp(20.0, 80.0) as u8;
                p.term = whole_term(p.age);
                p.sum = ((10.9 + 0.5 * r.n()).exp() / 1000.0).round().max(5.0) * 1000.0;
                let (o, a, e) = t.get(1, p.age, p.term);
                p.premium = ((p.sum * o + e) / a * (0.16 + 0.10 * r.n()).exp()).round();
                p.reserve = (0.22 * p.sum * o).round();
            }
            ANNUITY => {
                p.age = (71.0 + 7.0 * r.n()).round().clamp(55.0, 98.0) as u8;
                p.term = whole_term(p.age);
                p.sum = (8.7 + 0.5 * r.n()).exp().round();
                let (o, _, e) = t.get(2, p.age, p.term);
                p.reserve = ((p.sum * o + e) * (0.07 + 0.03 * r.n()).exp()).round();
            }
            UNIT => {
                p.age = (52.0 + 9.0 * r.n()).round().clamp(25.0, 74.0) as u8;
                p.term = [5, 7, 10, 12, 15, 20][(r.u() * 6.0) as usize];
                p.fund = (10.5 + 0.6 * r.n()).exp().round();
                p.guarantee = (p.fund * (0.90 + 0.12 * r.n()).clamp(0.5, 1.3)).round();
                p.reserve = (p.fund * 0.012).round();
            }
            MOTOR | _ => {
                p.age = (44.0 + 13.0 * r.n()).round().clamp(18.0, 88.0) as u8;
                let motor = product == MOTOR;
                let base: f64 = if motor { 6.6 } else { 7.6 };
                p.premium = (base + 0.35 * r.n()).exp().round();
                let (freq, ratio) = if motor { (0.11, basis.motor_loss) } else { (0.34, basis.health_loss) };
                if r.u() < freq {
                    p.claim = (p.premium * ratio / freq * (-0.32 + 0.8 * r.n()).exp()).round();
                    p.status = 2;
                }
                p.reserve = (p.premium * if motor { 0.55 } else { 0.30 }).round();
                nl_claims[product - 4] += p.claim;
            }
        }
        b.add(&p);
    }
    let mut book = b.finish();
    book.checks = vec![
        json!({"name": "Rows accepted", "count": n, "tone": "good", "detail": "Generated from a fixed seed, so every run is repeatable"}),
        json!({"name": "Lapsed, not projected", "count": n - book.lines.iter().map(|l| l.policies).sum::<f64>() as usize, "tone": "info", "detail": "Kept in the row count only"}),
    ];
    book
}

fn split_csv(line: &str, sep: char, out: &mut Vec<String>) {
    out.clear();
    let mut cur = String::new();
    let mut quoted = false;
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => {
                cur.push('"');
                it.next();
            }
            '"' => quoted = !quoted,
            c if c == sep && !quoted => out.push(std::mem::take(&mut cur).trim().to_string()),
            c => cur.push(c),
        }
    }
    out.push(cur.trim().to_string());
}

fn number(s: &str) -> Option<f64> {
    let t: String = s.chars().filter(|c| !matches!(c, ',' | '$' | '€' | '£' | ' ' | '\u{a0}')).collect();
    let t = if t.starts_with('(') && t.ends_with(')') { format!("-{}", &t[1..t.len() - 1]) } else { t };
    if t.is_empty() { return None; }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn product_of(s: &str) -> Option<u8> {
    let s = s.to_lowercase();
    let has = |k: &[&str]| k.iter().any(|w| s.contains(w));
    Some(if has(&["annuit", "pension"]) { 2 }
        else if has(&["unit", "variable", "linked", "ulip"]) { 3 }
        else if has(&["whole", "endow", "permanent"]) { 1 }
        else if has(&["term"]) { 0 }
        else if has(&["motor", "auto", "car", "vehicle"]) { 4 }
        else if has(&["health", "medical", "sick"]) { 5 }
        else { return None; })
}

pub fn from_csv(text: &str, name: &str, m: &Market, basis: &Basis) -> Result<Book, String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let head = lines.next().ok_or("The file is empty. It needs a header row and at least one policy.")?;
    let sep = [',', ';', '\t'].into_iter().max_by_key(|c| head.matches(*c).count()).unwrap();
    let mut cells = Vec::new();
    split_csv(head, sep, &mut cells);
    let headers: Vec<String> = cells.iter().map(|h| h.to_lowercase().replace([' ', '-'], "_")).collect();
    let col = |names: &[&str]| headers.iter().position(|h| names.contains(&h.as_str()));
    let c_id = col(&["policy_id", "policy", "id", "policy_number"]);
    let c_prod = col(&["product", "line", "line_of_business", "lob", "product_type"]).ok_or("No product column found. Add a column named product.")?;
    let c_prem = col(&["premium", "annual_premium"]).ok_or("No premium column found. Add a column named premium.")?;
    let c_claim = col(&["claim", "claims", "claim_amount"]);
    let c_res = col(&["reserve", "reserves"]);
    let c_stat = col(&["status"]);
    let c_age = col(&["age", "attained_age"]);
    let c_term = col(&["term", "remaining_term", "term_years"]);
    let c_sum = col(&["sum_assured", "sum_insured", "benefit", "face_amount", "annual_income"]);
    let c_fund = col(&["fund_value", "fund", "account_value"]);
    let c_g = col(&["guarantee", "guaranteed_amount"]);

    let mut t = Tables::new(m, basis);
    let mut b = Builder::new(name);
    let (mut unmapped, mut bad, mut negative, mut derived, mut lapsed, mut dup) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let mut seen = std::collections::HashSet::new();
    for (i, line) in lines.enumerate() {
        split_csv(line, sep, &mut cells);
        let get = |c: Option<usize>| c.and_then(|c| cells.get(c)).map(|s| s.as_str()).unwrap_or("");
        let num = |c: Option<usize>| number(get(c));
        let Some(k) = product_of(get(Some(c_prod))) else { unmapped += 1; continue };
        let Some(prem) = num(Some(c_prem)) else { bad += 1; continue };
        if prem < 0.0 { negative += 1; continue }
        let id = get(c_id);
        let id = if id.is_empty() { format!("Row {}", i + 2) } else { id.to_string() };
        if !seen.insert(id.clone()) { dup += 1; }
        let st = get(c_stat).to_lowercase();
        let status = if st.contains("lapse") || st.contains("surrend") || st.contains("cancel") || st.contains("inactive") { lapsed += 1; 1 }
            else if st.contains("claim") || st.contains("death") { 2 } else { 0 };
        let age = num(c_age).unwrap_or([42.0, 50.0, 70.0, 50.0, 42.0, 42.0][k as usize]).clamp(18.0, 105.0) as u8;
        let whole = k == 1 || k == 2;
        let term = if whole { whole_term(age) } else { (num(c_term).unwrap_or([15.0, 1.0, 1.0, 10.0, 1.0, 1.0][k as usize]).round().clamp(1.0, 40.0) as u8).min(whole_term(age)) };
        let reserve = num(c_res).unwrap_or(0.0).max(0.0);
        let mut p = Policy { id, product: k, age, term, premium: prem, claim: num(c_claim).unwrap_or(0.0).max(0.0), reserve,
            sum: num(c_sum).unwrap_or(0.0).max(0.0), fund: num(c_fund).unwrap_or(0.0).max(0.0), guarantee: num(c_g).unwrap_or(0.0).max(0.0), status };
        let mut filled = c_age.is_none() && k < 4;
        match k as usize {
            TERM | WHOLE if p.sum == 0.0 => {
                let (o, a, e) = t.get(k, age, term);
                p.sum = ((prem * a * 0.88 + if k == 1 { reserve } else { 0.0 } - e) / o).max(0.0).round();
                filled = true;
            }
            ANNUITY if p.sum == 0.0 => {
                let (o, _, e) = t.get(2, age, term);
                p.sum = ((if reserve > 0.0 { reserve } else { prem } - e) / o).max(0.0).round();
                filled = true;
            }
            UNIT => {
                if p.fund == 0.0 { p.fund = if reserve > 0.0 { reserve } else { prem }; p.reserve = p.fund * 0.012; filled = true; }
                if p.guarantee == 0.0 && c_g.is_none() { p.guarantee = p.fund * 0.9; filled = true; }
            }
            _ => {}
        }
        // Annuities and unit-linked are single premium: nothing further is due.
        if k == 2 || k == 3 { p.premium = 0.0; }
        if filled { derived += 1; }
        b.add(&p);
    }
    if b.book.rows == 0 {
        return Err("No usable rows. Check that product names one of term, whole life, annuity, unit-linked, motor or health, and that premium is a number.".into());
    }
    let mut book = b.finish();
    let row = |name: &str, c: usize, tone: &str, d: &str| json!({"name": name, "count": c, "tone": if c == 0 && name != "Rows accepted" { "good" } else { tone }, "detail": d});
    book.checks = vec![
        row("Rows accepted", book.rows, "good", "Ready for the model"),
        row("Product not recognised", unmapped, "bad", "Skipped. Rename to a supported product to include them"),
        row("Premium missing or unreadable", bad, "bad", "Skipped"),
        row("Negative premium", negative, "bad", "Skipped"),
        row("Duplicate policy IDs", dup, "warn", "Included. Check that they are separate policies"),
        row("Gaps filled with assumptions", derived, "warn", "Age, sum assured, fund or guarantee was missing, so a value was inferred"),
        row("Lapsed", lapsed, "info", "Not projected"),
    ];
    Ok(book)
}
