//! Desktop launcher: a local-only web server around the engine.
mod update;

use prophet_engine::{api::Engine, par};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

const PAGE: &str = include_str!("../ui/index.html");

fn main() {
    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    if !std::is_x86_feature_detected!("avx2") {
        eprintln!("This processor does not support AVX2. Open index.html in a browser instead.");
        std::process::exit(1);
    }
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("bundle") {
        return bundle(&args[2], &args[3]);
    }
    // The updater runs this on a fresh download before trusting it.
    if args.get(1).map(String::as_str) == Some("selftest") {
        return selftest();
    }
    if args.get(1).map(String::as_str) == Some("check-update") {
        std::process::exit(if update::report() { 0 } else { 1 });
    }
    if args.get(1).map(String::as_str) == Some("run") {
        return batch(args.get(2).map(String::as_str));
    }
    let quiet = args.iter().any(|a| a == "--no-browser");
    // After an update the new copy takes over the old copy's port, which also
    // keeps the saved assumptions: browsers store them per address.
    let keep: Option<u16> = args.iter().position(|a| a == "--port").and_then(|i| args.get(i + 1)?.parse().ok());
    let bind = |p: u16| TcpListener::bind(("127.0.0.1", p)).ok();
    let same = keep.and_then(|p| (0..100).find_map(|_| bind(p).or_else(|| { std::thread::sleep(std::time::Duration::from_millis(100)); None })));
    let Some(l) = same.or_else(|| (7317..7337).find_map(bind)) else {
        eprintln!("Ports 7317 to 7336 are all in use. Close another copy of Prophet and try again.");
        std::process::exit(1);
    };
    let port = l.local_addr().unwrap().port();
    let url = format!("http://127.0.0.1:{port}/");
    println!("\n  Prophet {} is running on {} threads.\n\n  {url}\n\n  Keep this window open while you work. Close it to stop.\n", env!("CARGO_PKG_VERSION"), par::threads());
    if !quiet { open(&url); }
    update::start();
    let engine = Arc::new(Mutex::new(Engine::default()));
    for s in l.incoming().flatten() {
        let e = engine.clone();
        std::thread::spawn(move || { let _ = serve(s, e, port); });
    }
}

fn open(url: &str) {
    #[cfg(windows)]
    let _ = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

fn reply(s: &mut TcpStream, code: &str, kind: &str, body: &[u8]) -> std::io::Result<()> {
    write!(s, "HTTP/1.1 {code}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n", body.len())?;
    s.write_all(body)
}

fn serve(mut s: TcpStream, engine: Arc<Mutex<Engine>>, port: u16) -> std::io::Result<()> {
    s.set_read_timeout(Some(std::time::Duration::from_secs(30)))?;
    let mut r = BufReader::new(s.try_clone()?);
    let mut line = String::new();
    (&mut r).take(8192).read_line(&mut line)?;
    let mut it = line.split_whitespace();
    let (method, path) = (it.next().unwrap_or("").to_string(), it.next().unwrap_or("/").to_string());
    let (mut len, mut host_ok, mut marked) = (0usize, false, false);
    for _ in 0..100 {
        let mut h = String::new();
        (&mut r).take(16384).read_line(&mut h)?;
        let h = h.trim();
        if h.is_empty() { break; }
        let Some((k, v)) = h.split_once(':') else { continue };
        match k.to_ascii_lowercase().as_str() {
            "content-length" => len = v.trim().parse().unwrap_or(0),
            "host" => host_ok = v.trim() == format!("127.0.0.1:{port}") || v.trim() == format!("localhost:{port}"),
            "x-prophet" => marked = true,
            _ => {}
        }
    }
    // Only this page may talk to the engine: the Host check stops DNS rebinding
    // and the custom header cannot be sent by another site.
    if !host_ok { return reply(&mut s, "403 Forbidden", "text/plain", b"Forbidden"); }
    if method == "GET" {
        return match path.split('?').next().unwrap() {
            "/" | "/index.html" => reply(&mut s, "200 OK", "text/html; charset=utf-8", PAGE.as_bytes()),
            "/api/progress" => reply(&mut s, "200 OK", "application/json", json!({"done": par::DONE.load(Relaxed), "total": par::TOTAL.load(Relaxed)}).to_string().as_bytes()),
            "/api/update" => reply(&mut s, "200 OK", "application/json", update::status().to_string().as_bytes()),
            _ => reply(&mut s, "404 Not Found", "text/plain", b"Not found"),
        };
    }
    if method != "POST" || !marked { return reply(&mut s, "403 Forbidden", "text/plain", b"Forbidden"); }
    if len > 1 << 30 { return reply(&mut s, "413 Payload Too Large", "application/json", br#"{"error":"File is larger than 1 GB"}"#); }
    let mut body = Vec::new();
    r.take(len as u64).read_to_end(&mut body)?;
    let cmd = path.trim_start_matches("/api/").to_string();
    if cmd == "stop" {
        par::CANCEL.store(true, Relaxed);
        return reply(&mut s, "200 OK", "application/json", br#"{"ok":true}"#);
    }
    let text = String::from_utf8_lossy(&body);
    match cmd.as_str() {
        "update-check" => {
            update::check_now();
            return reply(&mut s, "200 OK", "application/json", update::status().to_string().as_bytes());
        }
        "update-auto" => {
            update::set_auto(text.trim() == "true");
            return reply(&mut s, "200 OK", "application/json", update::status().to_string().as_bytes());
        }
        "restart" => {
            let r = update::relaunch(port);
            let ok = r.is_ok();
            reply(&mut s, "200 OK", "application/json", match r { Ok(()) => json!({"ok": true}), Err(e) => json!({"error": e}) }.to_string().as_bytes())?;
            s.flush()?;
            if ok {
                std::thread::sleep(std::time::Duration::from_millis(200));
                std::process::exit(0);
            }
            return Ok(());
        }
        _ => {}
    }
    let mut e = engine.lock().unwrap_or_else(|p| p.into_inner());
    par::CANCEL.store(false, Relaxed);
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.call(&cmd, &text)));
    drop(e);
    let v = match out {
        Ok(Ok(v)) => json!({"ok": v}),
        Ok(Err(e)) => json!({"error": e}),
        Err(_) => json!({"error": "The engine hit an unexpected problem with these inputs. Reset the assumptions and try again."}),
    };
    reply(&mut s, "200 OK", "application/json", v.to_string().as_bytes())
}

/// Prove this program works on this computer: value a small book, then print the version.
fn selftest() {
    let p = r#"{"settings":{"policies":500,"paths":256}}"#;
    let mut e = Engine::default();
    let ok = e.call("generate", p).and_then(|_| e.call("value", p)).map(|v| v["mean"].as_f64().is_some_and(f64::is_finite));
    if ok != Ok(true) || !PAGE.contains("</html>") { std::process::exit(1); }
    println!("prophet {}", env!("CARGO_PKG_VERSION"));
}

/// `prophet run [params.json]`: the whole suite without a browser.
fn batch(file: Option<&str>) {
    let text = file.map(|f| std::fs::read_to_string(f).unwrap_or_else(|e| { eprintln!("Cannot read {f}: {e}"); std::process::exit(1) })).unwrap_or("{}".into());
    let mut e = Engine::default();
    let mut out = serde_json::Map::new();
    for c in ["generate", "value", "capital", "reports", "sens", "frontier", "forecast", "price", "verify"] {
        match e.call(c, &text) {
            Ok(v) => { eprintln!("{c:<10} {:>9.0} ms", v["ms"].as_f64().unwrap_or(0.0)); out.insert(c.into(), v); }
            Err(m) => { eprintln!("{c}: {m}"); std::process::exit(1); }
        }
    }
    println!("{}", serde_json::Value::Object(out));
}

/// Embed the browser engine into the page so one file works on its own.
fn bundle(wasm: &str, out: &str) {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let w = std::fs::read(wasm).expect("wasm file");
    let mut s = String::with_capacity(w.len() * 4 / 3 + 4);
    for c in w.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 { s.push(if k <= c.len() { T[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' }); }
    }
    let mark = "/*ENGINE*/";
    assert!(PAGE.contains(mark));
    std::fs::write(out, PAGE.replacen(mark, &s, 1)).expect("write page");
}
