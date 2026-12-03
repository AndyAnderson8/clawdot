//! Update checks and confirmed updates (REQ-UPD-001 to REQ-UPD-010).
//!
//! ClawDot looks for a newer release about once a day (and whenever the person asks), tells them, and installs it
//! only when they confirm. The check is a plain `GET` of a public page that reveals nothing but the address the
//! request comes from. Installing needs a signed release: the release carries a `SHA256SUMS` file and its
//! `SHA256SUMS.sig`, an Ed25519 signature made with the maintainer's key, whose public half is compiled in or set
//! in the configuration. A build with no key never installs anything by itself; it only says a new version exists.
//! The old program is kept as `<name>.prev` so a bad update can be put back.

use crate::leanjson::{Flag, List, Num, OrSkip, Str};
use crate::transport::{Connector, Endpoint};
use http_body_util::{BodyExt, Full, Limited};
use hyper::Method;
use hyper::body::Bytes;
use hyper::header::{ACCEPT, LOCATION};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The version this program is.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Where releases are listed unless the configuration says otherwise.
pub const DEFAULT_URL: &str = "https://api.github.com/repos/AndyAnderson8/clawdot/releases/latest";

/// Ask for a newer release at most this often.
const CHECK_EVERY_SECS: u64 = 24 * 60 * 60;
/// The release listing is small; anything bigger is not one.
const MAX_FEED: usize = 512 * 1024;
/// The signed list of hashes and its signature are tiny.
const MAX_SMALL: usize = 64 * 1024;
/// The largest program file accepted.
const MAX_BINARY: usize = 16 * 1024 * 1024;
/// How long the install may take from start to finish.
const APPLY_DEADLINE: Duration = Duration::from_secs(15 * 60);
/// The names of the files a release must carry besides the program itself.
const SUMS_NAME: &str = "SHA256SUMS";
const SIG_NAME: &str = "SHA256SUMS.sig";
/// Marks an update that has not yet proved itself by running for a while.
const PENDING_FILE: &str = "update-pending";
/// The exit code after an install, so a supervisor that restarts only on failure starts the new version
/// (`EX_TEMPFAIL` from sysexits: "try again"). REQ-UPD-007.
pub const EXIT_RESTART: i32 = 75;
/// How long a new version must run before the old one is no longer needed.
const PROVE_SECS: u64 = 120;

/// One file attached to a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    /// File name, for example `clawdot-linux-armv7`.
    pub name: String,
    /// Where to download it (always https).
    pub url: String,
    /// Size in bytes, as the release says.
    pub size: u64,
}

/// A published version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// For example `0.2.0`, with no leading `v`.
    pub version: String,
    /// What changed, as text. Never interpreted as markup.
    pub notes: String,
    /// The page that describes the release.
    pub page: String,
    /// When it was published, as the release says.
    pub published: String,
    /// The files attached.
    pub assets: Vec<Asset>,
}

/// A version number: `1.2.3`, optionally with `-pre` and `+build`.
fn parse_version(s: &str) -> Option<([u64; 3], Option<String>)> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let s = s.split_once('+').map_or(s, |(a, _)| a);
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p.to_owned())),
        None => (s, None),
    };
    let mut n = [0_u64; 3];
    let mut parts = core.split('.');
    for slot in &mut n {
        *slot = parts.next()?.parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some((n, pre))
}

/// Whether `candidate` is a later version than `current`. Anything that is not a version number is never newer, and
/// a pre-release is older than the release it leads to.
#[must_use]
pub fn is_newer(current: &str, candidate: &str) -> bool {
    let (Some((a, ap)), Some((b, bp))) = (parse_version(current), parse_version(candidate)) else {
        return false;
    };
    match a.cmp(&b) {
        Ordering::Less => true,
        Ordering::Greater => false,
        Ordering::Equal => ap.is_some() && bp.is_none(),
    }
}

/// Read a GitHub-style "latest release" document.
///
/// # Errors
/// A plain description of what is wrong with it.
pub fn parse_release(body: &str) -> Result<Release, String> {
    // Typed, so the parts of the listing that are not read (uploaders, reactions, ...) are skipped as they are
    // read instead of becoming a `Value` tree (REQ-NFR-116).
    let v: FeedRelease = serde_json::from_str::<OrSkip<FeedRelease>>(body)
        .map_err(|_| "the release list is not readable")?
        .0
        .unwrap_or_default();
    if v.draft.0 || v.prerelease.0 {
        return Err("the newest release is a draft or a pre-release".into());
    }
    let version = v
        .tag_name
        .0
        .as_deref()
        .map(|t| t.trim().trim_start_matches(['v', 'V']).to_owned())
        .filter(|t| parse_version(t).is_some())
        .ok_or("the release has no version number")?;
    let page = Some(v.html_url.as_str())
        .filter(|u| url_ok(u))
        .unwrap_or("")
        .to_owned();
    let notes: String = v.body.as_str().trim().chars().take(4000).collect();
    let published = v.published_at.as_str().chars().take(40).collect();
    let assets = v
        .assets
        .items()
        .iter()
        .filter_map(|x| {
            let x = x.0.as_ref()?;
            let url = x.browser_download_url.0.as_deref()?;
            let name = x.name.0.as_deref()?;
            (url_ok(url) && !name.is_empty() && name.len() < 120).then(|| Asset {
                name: name.to_owned(),
                url: url.to_owned(),
                size: x.size.0.unwrap_or(0),
            })
        })
        .collect();
    Ok(Release {
        version,
        notes,
        page,
        published,
        assets,
    })
}

/// The fields of a GitHub-style release that are read.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct FeedRelease {
    draft: Flag,
    prerelease: Flag,
    tag_name: Str,
    html_url: Str,
    body: Str,
    published_at: Str,
    assets: List<OrSkip<FeedAsset>>,
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct FeedAsset {
    browser_download_url: Str,
    name: Str,
    size: Num,
}

/// The architecture word in a release file name, from the compiler's name for the build target
/// (`armv7-unknown-linux-musleabihf`, `aarch64-unknown-linux-gnu`) and the architecture the standard library
/// reports. 32-bit ARM is `armv7` only when the target says so; any other 32-bit ARM target (an ARMv6 board) is
/// `armv6`, which no release ships, so such a build is never offered an `armv7` file it cannot run. Other
/// architectures keep the name the compiler gives them.
fn arch_label<'a>(arch: &'a str, target: &str) -> &'a str {
    if arch != "arm" {
        return arch;
    }
    let first = target.split('-').next().unwrap_or("");
    if first.starts_with("armv7") || first.starts_with("thumbv7") {
        "armv7"
    } else {
        "armv6"
    }
}

/// The file name from its parts, for example `clawdot-linux-armv7`. Split out so any machine can be tested.
fn asset_name_for(os: &str, arch: &str, target: &str, windows: bool) -> String {
    let ext = if windows { ".exe" } else { "" };
    format!("clawdot-{os}-{}{ext}", arch_label(arch, target))
}

/// The name of the program file for this machine in a release, for example `clawdot-linux-armv7`. It is named
/// from the target the program was built for, not from what the machine reports.
#[must_use]
pub fn asset_name() -> String {
    asset_name_for(
        std::env::consts::OS,
        std::env::consts::ARCH,
        env!("CLAWDOT_BUILD_TARGET"),
        cfg!(windows),
    )
}

/// Read a `SHA256SUMS` file: lines of `<64 hex digits>  <file name>`.
#[must_use]
pub fn parse_sums(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let (hash, name) = l.trim().split_once(char::is_whitespace)?;
            let name = name.trim().trim_start_matches('*');
            (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && !name.is_empty())
                .then(|| (name.to_owned(), hash.to_ascii_lowercase()))
        })
        .collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// Whether `sig_hex` is the Ed25519 signature of `message` made by the holder of `key`.
#[must_use]
pub fn verify_signature(key: &[u8; 32], message: &[u8], sig_hex: &str) -> bool {
    let Some(sig) = unhex(sig_hex) else {
        return false;
    };
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(message, &sig)
        .is_ok()
}

/// Whether the output of `--version` names exactly `version`. Matching a whole word matters: a substring test
/// would accept an older `10.2.0` when `0.2.0` was asked for, which is the one check that ties a signed (but
/// possibly replayed) program to the version the feed announced.
fn reports_version(said: &str, version: &str) -> bool {
    said.split_whitespace()
        .any(|w| w.trim_start_matches(['v', 'V']) == version)
}

fn sha256_hex(data: &[u8]) -> String {
    use std::fmt::Write;
    Sha256::digest(data).iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// An address that may be fetched: https, or this machine (for tests and a local update server).
fn url_ok(u: &str) -> bool {
    u.starts_with("https://") || Endpoint::parse(u).is_ok_and(|e| !e.tls && is_loopback(&e.host))
}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "[::1]"
}

/// Settings for the updater that come from the configuration file.
#[derive(Debug, Clone)]
pub struct UpdateConfig {
    /// Where to ask for the newest release.
    pub url: String,
    /// The maintainer's public key; without it nothing is installed automatically.
    pub public_key: Option<[u8; 32]>,
    /// Whether something restarts the program when it exits (a service manager or the speaker's own supervisor).
    pub supervised: bool,
}

impl UpdateConfig {
    /// Build from the optional configuration values, falling back to the compiled-in address and key.
    ///
    /// # Errors
    /// A plain description of a bad key or address.
    pub fn new(
        url: Option<&str>,
        public_key_hex: Option<&str>,
        env: &crate::env::Env,
    ) -> Result<Self, String> {
        let url = url.map_or(DEFAULT_URL, str::trim).to_owned();
        let ep = Endpoint::parse(&url).map_err(|e| format!("updates.url: {e}"))?;
        if !ep.tls && !is_loopback(&ep.host) {
            return Err("updates.url must be an https:// address".into());
        }
        let key_text = public_key_hex.or(option_env!("CLAWDOT_UPDATE_PUBKEY"));
        let public_key = key_text
            .filter(|k| !k.trim().is_empty())
            .map(|k| {
                unhex(k).and_then(|b| <[u8; 32]>::try_from(b).ok()).ok_or(
                    "updates.public_key must be 64 hexadecimal digits (an Ed25519 public key)",
                )
            })
            .transpose()?;
        Ok(Self {
            url,
            public_key,
            supervised: env.is_set("CLAWDOT_SUPERVISED") || env.is_set("INVOCATION_ID"),
        })
    }
}

/// Where an install is. The status JSON carries [`Phase::as_str`], so these names are part of the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Idle,
    Downloading,
    Verifying,
    Installing,
    Installed,
    Restarting,
    Failed,
}

impl Phase {
    /// The wire name; empty when idle.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "",
            Self::Downloading => "downloading",
            Self::Verifying => "verifying",
            Self::Installing => "installing",
            Self::Installed => "installed",
            Self::Restarting => "restarting",
            Self::Failed => "failed",
        }
    }

    /// Whether a new install may start: nothing is running (a failed one may be retried).
    const fn can_start(self) -> bool {
        matches!(self, Self::Idle | Self::Failed)
    }
}

#[derive(Debug, Clone, Default)]
struct State {
    last_checked: Option<u64>,
    latest: Option<Release>,
    error: Option<String>,
    phase: Phase,
    apply_error: Option<String>,
    installed: Option<String>,
}

/// Looks for updates and installs one when told to.
pub struct Updater {
    cfg: UpdateConfig,
    state: Mutex<State>,
    enabled: AtomicBool,
    busy: AtomicBool,
    data_dir: Option<PathBuf>,
    exe: PathBuf,
    connector: Connector,
    /// Run the new program with `--version` before it replaces the old one (off in tests).
    probe: bool,
    /// Exit after installing so the supervisor starts the new version (off in tests).
    exit_after: bool,
    /// How to ask the owner for an orderly stop once the update is installed; without one the program just exits.
    stop: Option<StopFn>,
}

/// Asks the owner of the program for an orderly stop with this exit code (flush what is queued, then exit). The
/// updater only knows this one function; it does not know what the owner has to save. The function should not return;
/// it runs on a blocking thread, and the updater exits by itself if it has not finished in [`STOP_WAIT`].
pub type StopFn = Arc<dyn Fn(i32) + Send + Sync>;

/// How long the owner gets to stop in order before the program exits anyway.
const STOP_WAIT: Duration = Duration::from_secs(10);

impl std::fmt::Debug for Updater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Updater")
            .field("url", &self.cfg.url)
            .finish_non_exhaustive()
    }
}

/// Make the updater of this run, start its daily check, and settle any update that was waiting to prove itself.
/// The caller keeps the returned handle (the core holds it); the check task holds its own clone.
///
/// `stop` is called (with [`EXIT_RESTART`]) when an installed update needs the program to restart; see [`StopFn`].
///
/// # Errors
/// The updater could not be made (a TLS configuration failure).
pub fn start(
    cfg: UpdateConfig,
    enabled: bool,
    data_dir: Option<PathBuf>,
    stop: StopFn,
) -> Result<Arc<Updater>, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let mut u = Updater::new(cfg, enabled, data_dir, exe, true, true)?;
    u.stop = Some(stop);
    u.load();
    u.settle_pending();
    let u = Arc::new(u);
    tokio::spawn(Arc::clone(&u).run());
    Ok(u)
}

impl Updater {
    /// Turn the daily check on or off (the person's choice in the portal).
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, AtomicOrdering::Relaxed);
    }
}

struct Busy<'a>(&'a AtomicBool);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, AtomicOrdering::Relaxed);
    }
}

impl Updater {
    fn new(
        cfg: UpdateConfig,
        enabled: bool,
        data_dir: Option<PathBuf>,
        exe: PathBuf,
        probe: bool,
        exit_after: bool,
    ) -> Result<Self, String> {
        Ok(Self {
            cfg,
            state: Mutex::new(State::default()),
            enabled: AtomicBool::new(enabled),
            busy: AtomicBool::new(false),
            data_dir,
            exe,
            connector: Connector::new()?,
            probe,
            exit_after,
            stop: None,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn file(&self, name: &str) -> Option<PathBuf> {
        self.data_dir.as_ref().map(|d| d.join(name))
    }

    /// Wake once an hour; ask for the newest release when it has been a day.
    async fn run(self: Arc<Self>) {
        tokio::time::sleep(Duration::from_secs(90)).await;
        loop {
            let due = self
                .lock()
                .last_checked
                .is_none_or(|t| now_secs().saturating_sub(t) >= CHECK_EVERY_SECS);
            if due && self.enabled.load(AtomicOrdering::Relaxed) {
                let _ = self.check().await;
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    }

    /// Fetch a web address with a size limit, following a few redirects (a download address hands over to a file
    /// server) but only to https, or to this machine in tests.
    async fn fetch(
        &self,
        url: &str,
        max: usize,
        accept: &str,
        deadline: Duration,
    ) -> Result<Vec<u8>, String> {
        let mut url = url.to_owned();
        for _ in 0..6 {
            let ep = Endpoint::parse(&url)?;
            if !ep.tls && !is_loopback(&ep.host) {
                return Err("updates are only fetched over https".into());
            }
            let path = if ep.base.is_empty() {
                "/"
            } else {
                ep.base.as_str()
            };
            let req = ep
                .request_builder(Method::GET, path, &format!("clawdot/{CURRENT}"))
                .header(ACCEPT, accept)
                .body(Full::new(Bytes::new()))
                .map_err(|e| format!("bad request: {e}"))?;
            let resp = tokio::time::timeout(deadline, self.connector.request(&ep, req))
                .await
                .map_err(|_| "the update server did not answer in time".to_owned())??;
            let status = resp.status();
            if status.is_redirection() {
                let to = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or("the update server sent a redirect with nowhere to go")?;
                url = if to.starts_with('/') {
                    format!(
                        "{}://{}:{}{}",
                        if ep.tls { "https" } else { "http" },
                        ep.host,
                        ep.port,
                        to
                    )
                } else {
                    to.to_owned()
                };
                continue;
            }
            if !status.is_success() {
                return Err(format!("the update server answered {}", status.as_u16()));
            }
            let body =
                tokio::time::timeout(deadline, Limited::new(resp.into_body(), max).collect())
                    .await
                    .map_err(|_| "the download took too long".to_owned())?
                    .map_err(|_| "the download was larger than allowed or broke off".to_owned())?;
            return Ok(body.to_bytes().to_vec());
        }
        Err("the update server redirected too many times".into())
    }

    /// Ask for the newest release now.
    ///
    /// # Errors
    /// A plain description of why it could not be found out; the same text is kept for the portal.
    pub async fn check(&self) -> Result<(), String> {
        if self.busy.swap(true, AtomicOrdering::Relaxed) {
            return Err("a check is already running".into());
        }
        let _busy = Busy(&self.busy);
        let result = self
            .fetch(
                &self.cfg.url,
                MAX_FEED,
                "application/vnd.github+json",
                Duration::from_secs(20),
            )
            .await
            .and_then(|b| parse_release(&String::from_utf8_lossy(&b)));
        {
            let mut s = self.lock();
            s.last_checked = Some(now_secs());
            match &result {
                Ok(r) => {
                    s.latest = Some(r.clone());
                    s.error = None;
                }
                Err(e) => s.error = Some(format!("Could not check for updates: {e}.")),
            }
        }
        self.save();
        result.map(|_| ())
    }

    fn save(&self) {
        let Some(path) = self.file("update.json") else {
            return;
        };
        let s = self.lock();
        let doc = json!({
            "last_checked": s.last_checked,
            "latest": s.latest.as_ref().map(release_json),
        });
        drop(s);
        let tmp = crate::store::temp_path(&path);
        if std::fs::write(&tmp, doc.to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    fn load(&self) {
        // The temporary file of a save cut short, and the name older versions gave it.
        if let Some(p) = self.file("update.json") {
            let _ = std::fs::remove_file(crate::store::temp_path(&p));
            let _ = std::fs::remove_file(p.with_extension("tmp"));
        }
        let Some(text) = self
            .file("update.json")
            .and_then(|p| std::fs::read_to_string(p).ok())
        else {
            return;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        let mut s = self.lock();
        s.last_checked = v["last_checked"].as_u64();
        s.latest = v.get("latest").and_then(release_from_json);
    }

    /// What the portal shows.
    #[must_use]
    pub fn status(&self) -> Value {
        let s = self.lock();
        let available = s
            .latest
            .as_ref()
            .is_some_and(|r| is_newer(CURRENT, &r.version));
        let (can_apply, why_not) = match (&s.latest, available) {
            (Some(r), true) => self.can_apply(r),
            _ => (false, None),
        };
        json!({
            "current": CURRENT,
            "enabled": self.enabled.load(AtomicOrdering::Relaxed),
            "source": Endpoint::parse(&self.cfg.url).map_or(String::new(), |e| e.host),
            "checking": self.busy.load(AtomicOrdering::Relaxed),
            "last_checked": s.last_checked,
            "error": s.error,
            "available": available,
            "latest": s.latest.as_ref().map(release_json),
            "can_apply": can_apply,
            "cannot_apply_because": why_not,
            "supervised": self.cfg.supervised,
            "phase": s.phase.as_str(),
            "apply_error": s.apply_error,
            "installed": s.installed,
        })
    }

    fn can_apply(&self, r: &Release) -> (bool, Option<String>) {
        if self.cfg.public_key.is_none() {
            return (
                false,
                Some("This build has no update key, so an update cannot be checked for authenticity here. Download the new version from the release page instead.".into()),
            );
        }
        let have = |n: &str| r.assets.iter().any(|a| a.name == n);
        if !have(&asset_name()) || !have(SUMS_NAME) || !have(SIG_NAME) {
            return (
                false,
                Some(format!(
                    "The release does not carry a signed file for this device ({}).",
                    asset_name()
                )),
            );
        }
        (true, None)
    }

    /// Start installing the newest release, after the person confirmed. It runs in the background; the portal watches
    /// [`Updater::status`].
    ///
    /// # Errors
    /// A plain reason why nothing was started.
    pub fn start_apply(self: &Arc<Self>, version: &str) -> Result<(), String> {
        // Check and claim under one lock, so two requests cannot both start an install.
        let release = {
            let mut s = self.lock();
            if !s.phase.can_start() {
                return Err("An update is already being installed.".into());
            }
            let release = s
                .latest
                .clone()
                .ok_or("No update has been found yet. Check for updates first.")?;
            if release.version != version.trim_start_matches(['v', 'V'])
                || !is_newer(CURRENT, &release.version)
            {
                return Err(
                    "That version is not a newer one than this. Check for updates again.".into(),
                );
            }
            if let (false, Some(why)) = self.can_apply(&release) {
                return Err(why);
            }
            s.phase = Phase::Downloading;
            s.apply_error = None;
            release
        };
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let r = tokio::time::timeout(APPLY_DEADLINE, this.apply(&release)).await;
            let mut s = this.lock();
            match r {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    crate::diag::error(&format!("update to {} failed: {e}", release.version));
                    s.phase = Phase::Failed;
                    s.apply_error = Some(format!("The update was not installed: {e}"));
                }
                Err(_) => {
                    s.phase = Phase::Failed;
                    s.apply_error = Some(
                        "The update took too long and was stopped. Nothing was changed.".into(),
                    );
                }
            }
        });
        Ok(())
    }

    fn set_phase(&self, p: Phase) {
        self.lock().phase = p;
    }

    /// Fetch the release's program and check it: the list of hashes against the project's key, then the program
    /// against its entry in that list. Moves through the Verifying and Downloading phases.
    async fn download_verified(&self, r: &Release) -> Result<Vec<u8>, String> {
        let key = self.cfg.public_key.ok_or("this build has no update key")?;
        let asset = |name: &str| {
            r.assets
                .iter()
                .find(|a| a.name == name)
                .ok_or_else(|| format!("the release has no {name}"))
        };
        let (bin, sums, sig) = (asset(&asset_name())?, asset(SUMS_NAME)?, asset(SIG_NAME)?);
        let small = Duration::from_secs(60);
        let sums_bytes = self
            .fetch(&sums.url, MAX_SMALL, "application/octet-stream", small)
            .await?;
        let sig_text = self
            .fetch(&sig.url, MAX_SMALL, "application/octet-stream", small)
            .await?;
        self.set_phase(Phase::Verifying);
        if !verify_signature(&key, &sums_bytes, &String::from_utf8_lossy(&sig_text)) {
            return Err("the list of file hashes is not signed by the project's key".into());
        }
        let expected = parse_sums(&String::from_utf8_lossy(&sums_bytes))
            .remove(&bin.name)
            .ok_or_else(|| format!("the signed list has no hash for {}", bin.name))?;
        self.set_phase(Phase::Downloading);
        let data = self
            .fetch(
                &bin.url,
                MAX_BINARY,
                "application/octet-stream",
                Duration::from_secs(10 * 60),
            )
            .await?;
        self.set_phase(Phase::Verifying);
        if sha256_hex(&data) != expected {
            return Err("the downloaded file does not match its signed hash".into());
        }
        Ok(data)
    }

    async fn apply(&self, r: &Release) -> Result<(), String> {
        let data = self.download_verified(r).await?;
        self.install(data, r).await?;
        if self.exit_after && self.cfg.supervised {
            self.restart().await;
        }
        Ok(())
    }

    /// Write the verified program in place of this one, then record the version as installed.
    async fn install(&self, data: Vec<u8>, r: &Release) -> Result<(), String> {
        self.set_phase(Phase::Installing);
        // Writing, fsyncing and running the new program (`--version`) take real time and block; keep them off the
        // runtime thread, which also runs the voice loop, the timers and the portal.
        let (exe, pending, probe) = (self.exe.clone(), self.file(PENDING_FILE), self.probe);
        let version = r.version.clone();
        tokio::task::spawn_blocking(move || {
            install_program(
                &exe,
                pending.as_deref(),
                probe,
                &data,
                &version,
                &|from, to| std::fs::rename(from, to),
            )
        })
        .await
        .map_err(|e| format!("the install stopped unexpectedly: {e}"))??;
        self.set_phase(Phase::Installed);
        {
            let mut s = self.lock();
            s.installed = Some(r.version.clone());
        }
        crate::diag::warn(&format!(
            "updated to {}; the previous program is kept as .prev",
            r.version
        ));
        Ok(())
    }

    /// Stop the program so the supervisor starts the new one. The exit code is [`EXIT_RESTART`], not 0: a
    /// systemd unit with `Restart=on-failure` (or a script that restarts only on failure) restarts only a program
    /// that did not exit cleanly, and a clean exit would leave the device off with the portal waiting for it.
    async fn restart(&self) {
        self.set_phase(Phase::Restarting);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        match self.stop.clone() {
            // An orderly stop: the owner flushes what it has queued, then exits with this code. It runs off
            // the runtime thread (it may wait for the disk); if it takes too long the program exits anyway,
            // because the supervisor must get its restart.
            Some(stop) => {
                let asked = tokio::task::spawn_blocking(move || stop(EXIT_RESTART));
                if tokio::time::timeout(STOP_WAIT, asked).await.is_err() {
                    std::process::exit(EXIT_RESTART);
                }
            }
            None => std::process::exit(EXIT_RESTART),
        }
    }

    /// At start: an update that was just installed must run for a while before the old program is let go.
    fn settle_pending(&self) {
        let Some(path) = self.file(PENDING_FILE) else {
            return;
        };
        let Ok(version) = std::fs::read_to_string(&path) else {
            return;
        };
        if version.trim() != CURRENT {
            let _ = std::fs::remove_file(&path);
            return;
        }
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(PROVE_SECS));
            let _ = std::fs::remove_file(&path);
        });
    }
}

/// Put the new program `data` next to the running one `exe`, check that it starts (when `probe`), and swap them. The old
/// one stays as `<name>.prev`. A failure at any step leaves the running program exactly as it was. `rename` is the
/// file rename, passed in so a test can make a step fail. Blocking: call it from a blocking thread.
fn install_program(
    exe: &Path,
    pending: Option<&Path>,
    probe: bool,
    data: &[u8],
    version: &str,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("cannot tell where this program is")?
        .to_owned();
    let new = exe.with_file_name(format!("{name}.new"));
    let prev = exe.with_file_name(format!("{name}.prev"));
    // Flush it to the disk before the rename below makes it the program: after a power cut a renamed but
    // unflushed file can come back empty, and the speaker would then have no program at all.
    let written = std::fs::File::create(&new).and_then(|mut f| {
        std::io::Write::write_all(&mut f, data)?;
        f.sync_all()
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&new);
        return Err(format!(
            "cannot write the new program next to this one: {e}"
        ));
    }
    let cleanup = |e: String| {
        let _ = std::fs::remove_file(&new);
        e
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| cleanup(format!("cannot make the new program runnable: {e}")))?;
    }
    if probe {
        let out = std::process::Command::new(&new)
            .arg("--version")
            .output()
            .map_err(|e| {
                cleanup(format!(
                    "the new program does not start on this device: {e}"
                ))
            })?;
        let said = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() || !reports_version(&said, version) {
            return Err(cleanup(
                "the new program did not report the expected version".into(),
            ));
        }
    }
    if let Some(p) = pending {
        let _ = std::fs::write(p, version);
    }
    swap_in(exe, &new, &prev, rename).map_err(cleanup)
}

/// Make `new` the program at `exe` without a moment when there is no program there: first keep the running program
/// as `prev` (a hard link, so no second copy of it on a small flash; a copy where linking is not possible), then
/// rename `new` over `exe` in one step, then sync the directory so both names survive a power cut. If a step fails,
/// `exe` still holds the old program.
fn swap_in(
    exe: &Path,
    new: &Path,
    prev: &Path,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    // Built under a temporary name and renamed over `prev`, so an earlier `.prev` is replaced in one step too.
    let holding = prev.with_extension("prev-new");
    let _ = std::fs::remove_file(&holding);
    if std::fs::hard_link(exe, &holding).is_err() {
        let copied = std::fs::copy(exe, &holding)
            .and_then(|_| std::fs::File::open(&holding)?.sync_all())
            .map_err(|e| {
                let _ = std::fs::remove_file(&holding);
                format!("cannot keep the old program aside: {e}")
            });
        copied?;
    }
    if let Err(e) = rename(&holding, prev) {
        let _ = std::fs::remove_file(&holding);
        return Err(format!("cannot keep the old program aside: {e}"));
    }
    if let Err(e) = rename(new, exe) {
        #[cfg(windows)]
        {
            // Windows will not replace a running program; it does allow renaming it away first.
            let aside = exe.with_extension("running-old");
            let _ = std::fs::remove_file(&aside);
            if rename(exe, &aside).is_ok() {
                if rename(new, exe).is_ok() {
                    let _ = std::fs::remove_file(&aside);
                    return Ok(());
                }
                let _ = rename(&aside, exe);
            }
        }
        return Err(format!("cannot put the new program in place: {e}"));
    }
    sync_dir(exe);
    Ok(())
}

/// Flush the directory that holds `file`, so a rename in it is on the disk (best effort; not possible on Windows).
fn sync_dir(file: &Path) {
    #[cfg(unix)]
    if let Some(dir) = file.parent() {
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = file;
}

/// Read back what [`release_json`] wrote. Anything that is not a version number or an https address is dropped.
fn release_from_json(v: &Value) -> Option<Release> {
    let version = v["version"]
        .as_str()
        .filter(|t| parse_version(t).is_some())?
        .to_owned();
    let text = |k: &str, max: usize| {
        v[k].as_str()
            .unwrap_or("")
            .chars()
            .take(max)
            .collect::<String>()
    };
    Some(Release {
        version,
        notes: text("notes", 4000),
        page: v["page"]
            .as_str()
            .filter(|u| url_ok(u))
            .unwrap_or("")
            .to_owned(),
        published: text("published", 40),
        assets: v["assets"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        let (name, url) = (x["name"].as_str()?, x["url"].as_str()?);
                        (url_ok(url) && !name.is_empty() && name.len() < 120).then(|| Asset {
                            name: name.to_owned(),
                            url: url.to_owned(),
                            size: x["size"].as_u64().unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
    })
}

fn release_json(r: &Release) -> Value {
    json!({
        "version": r.version,
        "notes": r.notes,
        "page": r.page,
        "published": r.published,
        "assets": r.assets.iter().map(|a| json!({"name": a.name, "url": a.url, "size": a.size})).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod swap_tests;
#[cfg(test)]
mod tests;
