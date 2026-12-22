use prophet_engine::{api::*, book, capital, esg::*, project::*, stats::*, value, verify};
use serde_json::json;

fn engine() -> (Engine, String) {
    let mut p = Params::default();
    p.settings.policies = 5000;
    p.settings.paths = 2048;
    p.capital.fit = 2048;
    p.capital.outer = 100_000;
    p.capital.nested_states = 6;
    p.capital.nested_inner = 400;
    let s = serde_json::to_string(&p).unwrap();
    let mut e = Engine::default();
    e.call("generate", &s).unwrap();
    (e, s)
}

/// 14 checks over several seeds: failures at 3.29 standard errors should be rare.
#[test]
fn closed_forms_hold_over_many_seeds() {
    let (m, b) = (Market::default(), Basis::default());
    let bk = book::generate(3000, 1, &m, &b);
    let bl = Blocks::new(&bk.cells, &b);
    let (mut z2, mut n, mut fails) = (std::collections::BTreeMap::<String, (f64, f64)>::new(), 0, 0);
    for seed in 0..12 {
        let v = verify::run(&m, &b, &bl, &bk, seed, false).unwrap();
        for r in v["rows"].as_array().unwrap() {
            n += 1;
            if r["pass"] != true { fails += 1; println!("{} seed {seed} z {}", r["name"], r["z"]); }
            let e = z2.entry(r["name"].as_str().unwrap().into()).or_default();
            e.0 += r["z"].as_f64().unwrap();
            e.1 += r["z"].as_f64().unwrap().powi(2);
        }
    }
    for (k, v) in &z2 {
        let t = v.0 / 12f64.sqrt();
        println!("{k:<40} combined z {t:.2}");
        assert!(t.abs() < 4.0, "{k} is biased: {t}");
    }
    assert!(fails <= 1, "{fails} of {n} failed");
}

#[test]
fn answers_do_not_depend_on_thread_count() {
    let run = |t: usize| {
        rayon::ThreadPoolBuilder::new().num_threads(t).build().unwrap().install(|| {
            let (mut e, s) = engine();
            let v = e.call("value", &s).unwrap();
            let c = e.call("capital", &s).unwrap();
            (v["mean"].clone(), c["var"].clone(), c["tvar"].clone())
        })
    };
    assert_eq!(run(1), run(7));
}

#[test]
fn compression_loses_nothing() {
    let (m, b) = (Market::default(), Basis::default());
    // One cell of three identical-age policies equals the three valued alone.
    let mk = |sum: f64, prem: f64| book::Cell { product: 0, age: 41, term: 17, count: 1.0, premium: prem, sum, fund: 0.0, guarantee: 0.0, reserve: 0.0 };
    let v = |c: Vec<book::Cell>| value::central(&Blocks::new(&c, &b), &m, &b, &State::default())[4];
    let apart: f64 = [(1e5, 200.0), (2e5, 380.0), (7e4, 190.0)].iter().map(|(s, p)| v(vec![mk(*s, *p)])).sum();
    let mut one = mk(3.7e5, 770.0);
    one.count = 3.0;
    assert!((apart - v(vec![one])).abs() < 1e-7);
}

#[test]
fn normal_functions() {
    for p in [1e-12, 1e-5, 0.02, 0.3, 0.5, 0.9, 0.99999] {
        assert!((norm_cdf(norm_inv(p)) / p - 1.0).abs() < 1e-9, "{p}");
    }
}

#[test]
fn capped_pareto_matches_integration() {
    let (xm, a, cap) = (0.5e6, 1.6, 5e6);
    let n = 200_000;
    let mc: f64 = (0..n).map(|i| (xm * ((i as f64 + 0.5) / n as f64).powf(-1.0 / a)).min(cap)).sum::<f64>() / n as f64;
    assert!((capital::capped_pareto_mean(xm, a, cap) / mc - 1.0).abs() < 1e-4);
}

#[test]
fn csv_rules() {
    let mut e = Engine::default();
    let mut go = |t: &str| e.call("csv", &format!("{}\n{t}", json!({"name": "t.csv", "params": {}})));
    let v = go("policy_id,product,premium,claim,reserve,status\nP-1,Term life,1240,0,18000,Active\n\"P,2\",Motor,\"1,100\",50,10,Claimed\nP-3,Yacht,10,0,0,Active\nP-4,Health,-5,0,0,Active\nP-5,Health,oops,0,0,Active\nP-6,Whole life,900,0,100,Lapsed\n").unwrap();
    assert_eq!(v["rows"], 3);
    assert_eq!(v["policies"], 2.0);
    assert_eq!(v["premium"], 2340.0);
    assert!(go("").is_err());
    assert!(go("a,b\n1,2").unwrap_err().contains("product"));
    assert_eq!(go("product;premium\nMotor;10\n").unwrap()["rows"], 1);
}

#[test]
fn full_suite_reconciles() {
    let (mut e, s) = engine();
    let v = e.call("value", &s).unwrap();
    let c = e.call("capital", &s).unwrap();
    assert!(c["nested"]["r2"].as_f64().unwrap() > 0.98);
    let r = e.call("reports", &s).unwrap();
    // IFRS 17 best estimates add back to the stochastic valuation.
    let g = r["ifrs"]["groups"].as_array().unwrap();
    let bel: f64 = g.iter().map(|g| g["bel"].as_f64().unwrap()).sum();
    assert!((bel / v["mean"].as_f64().unwrap() - 1.0).abs() < 1e-6);
    // The service margin rolls forward exactly and runs off.
    for y in r["ifrs"]["roll"].as_array().unwrap() {
        let f = |k: &str| y[k].as_f64().unwrap();
        assert!((f("open") + f("interest") + f("change") + f("release") - f("close")).abs() < 1.0);
    }
    let f = |k: &str| r["ev"][k].as_f64().unwrap();
    assert!((f("anw") + f("pvfp") - f("tvog") - f("friction") - f("nonhedge") - f("ev")).abs() < 1e-3);
    let fr = e.call("frontier", &s).unwrap();
    // The optimiser revalues the current mix on the same scenarios as capital.
    assert!((fr["current"]["scr"].as_f64().unwrap() / c["var"].as_f64().unwrap() - 1.0).abs() < 0.02);
    assert!(fr["same_risk"]["ret"].as_f64() >= fr["current"]["ret"].as_f64());
    e.call("sens", &s).unwrap();
    e.call("forecast", &s).unwrap();
    let q = e.call("price", &s).unwrap();
    // The solved premium really does deliver the target margin.
    let mut p: Params = serde_json::from_str(&s).unwrap();
    p.quote.premium = q["premium_target"].as_f64().unwrap();
    let q2 = e.call("price", &serde_json::to_string(&p).unwrap()).unwrap();
    assert!((q2["margin"].as_f64().unwrap() - p.quote.target).abs() < 1e-6);
}

#[test]
fn bad_input_is_explained_not_crashed() {
    let (mut e, _) = engine();
    for (path, val) in [("/market/hw_a", json!(0)), ("/market/eq_vol", json!(-1)), ("/basis/lapse_term", json!(5)), ("/mix/equity", json!(0.9))] {
        let mut v = serde_json::to_value(Params::default()).unwrap();
        *v.pointer_mut(path).unwrap() = val;
        assert!(e.call("value", &v.to_string()).is_err(), "{path}");
    }
}
