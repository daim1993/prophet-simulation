//! Automatic updates from this project's GitHub releases.
//!
//! A release is installed only if all of these hold: it is newer than this
//! copy, it comes over HTTPS from this repository, its SHA-256 matches the one
//! GitHub publishes, and the downloaded program passes its own self-test here.
//! The running program is renamed aside, never overwritten, so a failure at any
//! step leaves the current version in place.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

const REPO: &str = "daim1993/prophet-simulation";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const PROGRAM: &str = "prophet.exe";
const PAGE: &str = "index.html";
const EVERY: Duration = Duration::from_secs(6 * 3600);
const MAX: u64 = 200 << 20;

struct State { phase: &'static str, latest: String, notes: String, error: String }
static STATE: Mutex<State> = Mutex::new(State { phase: "idle", latest: String::new(), notes: String::new(), error: String::new() });
/// One check at a time, whoever asked for it.
static WORK: Mutex<()> = Mutex::new(());

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|p| p.into_inner())
}
fn phase(p: &'static str) {
    state().phase = p;
}

fn home() -> Result<(PathBuf, PathBuf), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("Program folder not found")?.to_path_buf();
    // After an update this copy has been renamed aside, so use the fixed name.
    let program = dir.join(if cfg!(windows) { "prophet.exe" } else { "prophet" });
    Ok((dir, program))
}
fn settings() -> Option<PathBuf> {
    home().ok().map(|h| h.0.join("prophet-settings.json"))
}
fn auto() -> bool {
    settings().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v["auto_update"].as_bool()).unwrap_or(true)
}
pub fn set_auto(on: bool) {
    let saved = settings().map(|p| std::fs::write(p, json!({"auto_update": on}).to_string()));
    if !matches!(saved, Some(Ok(()))) {
        state().error = "The setting could not be saved in the Prophet folder.".into();
    } else if on {
        check_now();
    }
}
pub fn status() -> Value {
    let on = auto();
    let s = state();
    json!({"version": VERSION, "phase": s.phase, "latest": s.latest, "notes": s.notes, "error": s.error, "auto": on, "page": format!("https://github.com/{REPO}/releases/latest")})
}

pub fn start() {
    if std::env::args().any(|a| a == "--no-update") { return; }
    if let Ok((dir, _)) = home() { tidy(&dir); }
    std::thread::spawn(|| loop {
        if auto() { check(); }
        std::thread::sleep(EVERY);
    });
}
pub fn check_now() {
    std::thread::spawn(check);
}

/// Remove copies left by earlier updates. One still running cannot be deleted
/// and is picked up next time.
fn tidy(dir: &Path) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = f.file_name().to_string_lossy().into_owned();
        if n.starts_with("prophet.old-") || n.starts_with("prophet.new-") { let _ = std::fs::remove_file(f.path()); }
    }
}

fn check() {
    let Ok(_one) = WORK.try_lock() else { return };
    if state().phase == "ready" { return; }
    state().error.clear();
    phase("checking");
    match install() {
        Ok(true) => phase("ready"),
        Ok(false) => phase("current"),
        Err(e) => {
            let mut s = state();
            s.phase = "failed";
            s.error = e;
        }
    }
}

fn api() -> String {
    #[cfg(feature = "update-test")]
    if let Ok(u) = std::env::var("PROPHET_UPDATE_TEST") { return format!("{u}/latest"); }
    format!("https://api.github.com/repos/{REPO}/releases/latest")
}
fn trusted(url: &str) -> bool {
    #[cfg(feature = "update-test")]
    if std::env::var("PROPHET_UPDATE_TEST").is_ok_and(|u| url.starts_with(&u)) { return true; }
    url.starts_with(&format!("https://github.com/{REPO}/releases/download/"))
}

fn agent() -> ureq::Agent {
    let c = ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(15))).timeout_global(Some(Duration::from_secs(600))).user_agent(concat!("prophet/", env!("CARGO_PKG_VERSION")));
    #[cfg(windows)]
    let c = c.tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).root_certs(ureq::tls::RootCerts::PlatformVerifier).build());
    c.build().into()
}

/// "v1.2.3" as numbers. Anything else, such as a pre-release, is ignored.
fn parse(v: &str) -> Option<[u64; 3]> {
    let p: Vec<u64> = v.trim_start_matches('v').split('.').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    p.try_into().ok()
}

fn fetch(a: &ureq::Agent, asset: &Value) -> Result<Vec<u8>, String> {
    let url = asset["browser_download_url"].as_str().unwrap_or("");
    if !trusted(url) { return Err("The release points to an unexpected address, so it was not downloaded.".into()); }
    let want = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).ok_or("The release has no checksum, so it was not installed.")?;
    let mut r = a.get(url).call().map_err(|_| "The download failed. Prophet will try again later.")?;
    let data = r.body_mut().with_config().limit(MAX).read_to_vec().map_err(|_| "The download was interrupted. Prophet will try again later.")?;
    let got: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    if !got.eq_ignore_ascii_case(want) { return Err("The download did not match its checksum, so it was not installed.".into()); }
    Ok(data)
}

/// The newest published release, or None if there is none.
fn latest(a: &ureq::Agent) -> Result<Option<Value>, String> {
    let mut r = match a.get(api()).header("Accept", "application/vnd.github+json").call() {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(404)) => return Ok(None), // nothing released yet
        Err(ureq::Error::StatusCode(403 | 429)) => return Err("GitHub is limiting requests. Prophet will try again later.".into()),
        Err(_) => return Err("GitHub could not be reached. Prophet will try again later.".into()),
    };
    let text = r.body_mut().read_to_string().map_err(|_| "GitHub's answer was cut short.")?;
    serde_json::from_str(&text).map(Some).map_err(|_| "GitHub's answer could not be read.".into())
}

/// `prophet check-update`: report without installing anything.
pub fn report() -> bool {
    match latest(&agent()) {
        Ok(Some(r)) => println!("This is {VERSION}. The latest release is {}.", r["tag_name"].as_str().unwrap_or("unknown")),
        Ok(None) => println!("This is {VERSION}. Nothing has been released yet."),
        Err(e) => { println!("{e}"); return false; }
    }
    true
}

fn install() -> Result<bool, String> {
    let a = agent();
    let Some(rel) = latest(&a)? else { return Ok(false) };
    let tag = rel["tag_name"].as_str().unwrap_or("");
    let (Some(new), Some(cur)) = (parse(tag), parse(VERSION)) else { return Ok(false) };
    if new <= cur { return Ok(false); }
    let version = tag.trim_start_matches('v').to_string();
    {
        let mut s = state();
        s.latest = version.clone();
        s.notes = rel["body"].as_str().unwrap_or("").chars().take(2000).collect();
        s.phase = "downloading";
    }
    let asset = |n: &str| rel["assets"].as_array().and_then(|a| a.iter().find(|x| x["name"] == n));
    let program = fetch(&a, asset(PROGRAM).ok_or("The new release has no Windows program yet.")?)?;
    let page = asset(PAGE).map(|p| fetch(&a, p)).transpose()?;

    phase("testing");
    let (dir, target) = home()?;
    let id = std::process::id();
    let fresh = dir.join(if cfg!(windows) { format!("prophet.new-{id}.exe") } else { format!("prophet.new-{id}") });
    let result = (|| {
        std::fs::write(&fresh, &program).map_err(|_| "The update could not be saved. Check that the Prophet folder is not read-only.")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
        let out = Command::new(&fresh).arg("selftest").output().map_err(|_| "The new version would not start here, so it was not installed.")?;
        if !out.status.success() || String::from_utf8_lossy(&out.stdout).trim() != format!("prophet {version}") {
            return Err("The new version failed its self-test here, so it was not installed.".to_string());
        }
        let old = dir.join(if cfg!(windows) { format!("prophet.old-{id}.exe") } else { format!("prophet.old-{id}") });
        let had = target.exists();
        if had { std::fs::rename(&target, &old).map_err(|_| "The current program could not be replaced. Prophet will try again later.")?; }
        if std::fs::rename(&fresh, &target).is_err() {
            if had { let _ = std::fs::rename(&old, &target); }
            return Err("The new program could not be put in place. The current version was kept.".to_string());
        }
        Ok(())
    })();
    if result.is_err() { let _ = std::fs::remove_file(&fresh); }
    result?;
    // The standalone page follows the program, if this folder has one.
    if let Some(p) = page {
        let at = dir.join(PAGE);
        if at.exists() {
            let tmp = dir.join(format!("prophet.new-{id}.html"));
            let _ = std::fs::write(&tmp, p).and_then(|_| std::fs::rename(&tmp, &at));
        }
    }
    Ok(true)
}

/// Start the installed version on the same address. The caller then exits.
pub fn relaunch(port: u16) -> Result<(), String> {
    if state().phase != "ready" { return Err("No update is waiting.".into()); }
    let (dir, target) = home()?;
    let mut c = Command::new(target);
    c.args(["--no-browser", "--port", &port.to_string()]).current_dir(dir);
    // A window of its own: the launcher's window closes with the old copy.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x10);
    c.spawn().map(|_| ()).map_err(|_| "The new version would not start. Close Prophet and open it again.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        assert!(parse("v1.10.0") > parse("1.9.9"));
        assert_eq!(parse("v2.0.0-beta"), None);
        assert_eq!(parse("v2.0"), None);
        assert_eq!(parse(""), None);
    }
    #[test]
    fn only_this_repository() {
        assert!(trusted("https://github.com/daim1993/prophet-simulation/releases/download/v1.2.0/prophet.exe"));
        assert!(!trusted("http://github.com/daim1993/prophet-simulation/releases/download/v1.2.0/prophet.exe"));
        assert!(!trusted("https://github.com/other/prophet-simulation/releases/download/v1/prophet.exe"));
        assert!(!trusted("https://github.com.evil.com/daim1993/prophet-simulation/releases/download/x"));
    }
}
