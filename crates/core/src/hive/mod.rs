//! The hive, milestone H0 (docs/research/14-hive.md, docs/guides/hive.md): a device identity and discovery of
//! other ClawDot speakers on the home network. Optional (`hive` cargo feature, off by default) and silent
//! unless started with `--hive-discovery`. There is no pairing, no data sharing and no trust in anything heard
//! on the network yet: the peer list is advisory.

mod avahi;
mod discovery;
mod dns;
pub mod identity;

pub use avahi::{AvahiFile, DEFAULT_FILE as AVAHI_FILE};
pub use discovery::{Config as DiscoveryConfig, Discovery, bind_multicast};
pub use dns::Advert;
pub use identity::Identity;

use serde_json::{Value, json};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use std::time::Instant;

/// How this speaker is made findable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Discovery is off; the identity still exists.
    Off,
    /// ClawDot runs its own mDNS responder on UDP 5353.
    Native,
    /// The system's Avahi announces (service file at this path); ClawDot only browses.
    Avahi(PathBuf),
}

impl Mode {
    /// Parse the flag value: `off`, `native`, `avahi` or `avahi:/path/to/file.service`.
    ///
    /// # Errors
    /// A message naming the accepted values.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "off" => Ok(Self::Off),
            "native" => Ok(Self::Native),
            "avahi" => Ok(Self::Avahi(PathBuf::from(AVAHI_FILE))),
            _ => s
                .strip_prefix("avahi:")
                .filter(|p| !p.is_empty())
                .map(|p| Self::Avahi(PathBuf::from(p)))
                .ok_or_else(|| "expected off, native, avahi or avahi:PATH".to_owned()),
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Native => "native",
            Self::Avahi(_) => "avahi",
        }
    }
}

/// What `main` hands over at start-up.
#[derive(Debug, Clone)]
pub struct Options {
    /// Discovery mode.
    pub mode: Mode,
    /// The portal port other speakers should be told about.
    pub port: u16,
    /// Address for the A record, when the listen address is a specific one.
    pub addr: Option<Ipv4Addr>,
    /// Put the device name in the announcement. Off by default: the name is whatever the owner typed.
    pub publish_name: bool,
    /// The device name, used only when `publish_name` is on.
    pub name: String,
}

/// This speaker's hive state.
#[derive(Debug)]
pub struct Hive {
    identity: Identity,
    mode: Mode,
    port: u16,
    discovery: Option<Discovery>,
    /// The Avahi service file this speaker wrote, until [`Hive::stop`] removes it. Nothing removes it on a
    /// crash: Avahi then announces a speaker that is not running until the file is deleted.
    avahi: Mutex<Option<AvahiFile>>,
}

/// The advertisement for `id`. The TXT set is exactly `v`, `id`, `p`, plus `n` only if the owner opted in.
#[must_use]
pub fn advert_for(id: &str, port: u16, name: Option<&str>, addr: Option<Ipv4Addr>) -> Advert {
    let label = format!("clawdot-{}", id.get(..12).unwrap_or(id));
    let mut txt = vec![
        ("v".to_owned(), "1".to_owned()),
        ("id".to_owned(), id.to_owned()),
        ("p".to_owned(), port.to_string()),
    ];
    if let Some(n) = name {
        // One TXT string is at most 255 bytes; the setting is capped at 40 characters already.
        txt.push(("n".to_owned(), n.chars().take(40).collect()));
    }
    Advert {
        instance: label.clone(),
        host: label,
        port,
        txt,
        addr,
    }
}

/// What [`start`] made: the hive, if there is one to use, and a plain message about anything that went wrong.
#[derive(Debug)]
pub struct Started {
    /// The hive. `None` only when the identity could not be opened. A failed socket still leaves one, so the
    /// API works.
    pub hive: Option<Hive>,
    /// What failed, in a plain sentence.
    pub problem: Option<String>,
}

/// Open the identity in `dir` and, if `opts.mode` asks for it, start discovery. Call once, inside the runtime.
/// The caller owns the result (the core keeps it for the life of the process); nothing is global.
///
/// A failed socket is not fatal: the identity is still returned so the API works, and `problem` says why
/// discovery is not running.
#[must_use]
pub fn start(dir: &Path, opts: &Options) -> Started {
    let identity = match Identity::open(dir) {
        Ok(i) => i,
        Err(e) => {
            return Started {
                hive: None,
                problem: Some(format!("hive identity: {e}")),
            };
        }
    };
    let name = opts.publish_name.then_some(opts.name.as_str());
    let advert = advert_for(identity.id(), opts.port, name, opts.addr);
    let mut problem = None;
    let mut avahi = None;
    let discovery = match &opts.mode {
        Mode::Off => None,
        Mode::Native => match bind_multicast() {
            Ok(sock) => Some(Discovery::start(
                sock,
                DiscoveryConfig::multicast(Some(advert), Some(identity.id().to_owned())),
            )),
            Err(e) => {
                problem = Some(format!("cannot open the mDNS socket: {e}"));
                None
            }
        },
        Mode::Avahi(path) => {
            let mut file = AvahiFile::new(path);
            if let Err(e) = file.announce(&advert) {
                problem = Some(format!("cannot write {}: {e}", path.display()));
            } else {
                avahi = Some(file);
            }
            // Browsing shares the port with Avahi. If that is refused, the list stays empty.
            match bind_multicast() {
                Ok(sock) => Some(Discovery::start(
                    sock,
                    DiscoveryConfig::multicast(None, Some(identity.id().to_owned())),
                )),
                Err(e) => {
                    problem.get_or_insert(format!("cannot listen for other speakers: {e}"));
                    None
                }
            }
        }
    };
    Started {
        hive: Some(Hive {
            identity,
            mode: opts.mode.clone(),
            port: opts.port,
            discovery,
            avahi: Mutex::new(avahi),
        }),
        problem,
    }
}

impl Hive {
    /// Take this speaker off the network on an orderly stop (REQ-CFG-085): the native responder sends its goodbye
    /// (TTL 0), so other speakers forget this one at once, and in `avahi` mode the service file is removed, so the
    /// system's Avahi stops announcing a speaker that is gone. Takes `&self` because the core keeps the hive for
    /// the life of the process; a second call does nothing.
    pub fn stop(&self) {
        if let Some(d) = &self.discovery {
            d.stop();
        }
        let file = self
            .avahi
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut f) = file
            && let Err(e) = f.withdraw()
        {
            crate::diag::warn(&format!("hive: cannot remove the Avahi service file: {e}"));
        }
    }

    /// The body of `GET /api/hive/peers`. No secret is in it: the private key never leaves `identity`, and the
    /// public key and id are public by design.
    #[must_use]
    pub fn peers_json(&self, device_name: &str) -> Value {
        let now = Instant::now();
        let peers: Vec<Value> = self
            .discovery
            .as_ref()
            .map(Discovery::peers)
            .unwrap_or_default()
            .iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "name": p.name,
                    "address": p.address.to_string(),
                    "port": p.port,
                    "last_seen_secs": now.saturating_duration_since(p.last_seen).as_secs(),
                })
            })
            .collect();
        json!({
            "self": {
                "id": self.identity.id(),
                "name": device_name,
                "public_key": self.identity.public_key_hex(),
                "port": self.port,
            },
            "discovery": self.mode.label(),
            "peers": peers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_parse() {
        assert_eq!(Mode::parse("off"), Ok(Mode::Off));
        assert_eq!(Mode::parse("native"), Ok(Mode::Native));
        assert_eq!(Mode::parse("avahi"), Ok(Mode::Avahi(AVAHI_FILE.into())));
        assert_eq!(
            Mode::parse("avahi:/x/y.service"),
            Ok(Mode::Avahi("/x/y.service".into()))
        );
        assert!(Mode::parse("avahi:").is_err());
        assert!(Mode::parse("on").is_err());
    }

    // REQ-CFG-085: an orderly stop takes the speaker off the network: the native responder's goodbye goes out
    // and the Avahi service file is removed. A second stop does nothing.
    #[tokio::test]
    async fn stop_sends_the_goodbye_and_removes_the_avahi_file() {
        use std::time::Duration;
        let dir = crate::store::testutil::TempDir::new("hive-stop");
        let identity = Identity::open(&dir.0).unwrap();
        let advert = advert_for(identity.id(), 3335, None, None);
        let path = dir.0.join("clawdot.service");
        let mut file = AvahiFile::new(&path);
        file.announce(&advert).unwrap();
        let ears = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let sock = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let discovery = Discovery::start(
            sock,
            DiscoveryConfig {
                advert: Some(advert),
                own_id: Some(identity.id().to_owned()),
                dests: vec![ears.local_addr().unwrap()],
                browse: false,
                query_cap: Duration::from_secs(1),
            },
        );
        let hive = Hive {
            identity,
            mode: Mode::Avahi(path.clone()),
            port: 3335,
            discovery: Some(discovery),
            avahi: Mutex::new(Some(file)),
        };
        assert!(path.exists());
        hive.stop();
        assert!(!path.exists(), "the service file is gone");
        let mut buf = [0u8; 2048];
        let goodbye = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let n = ears.recv(&mut buf).await.unwrap();
                if let Some(m) = dns::parse(&buf[..n])
                    && m.records.iter().any(|r| r.ttl == 0)
                {
                    return m;
                }
            }
        })
        .await
        .expect("the goodbye arrives");
        assert!(goodbye.response);
        hive.stop();
    }

    #[test]
    fn the_advert_publishes_only_the_agreed_set() {
        let id = "ab".repeat(32);
        let keys = |a: &Advert| a.txt.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>();
        let a = advert_for(&id, 3335, None, None);
        assert_eq!(keys(&a), ["v", "id", "p"]);
        assert_eq!(a.instance, "clawdot-abababababab");
        assert_eq!(
            keys(&advert_for(&id, 3335, Some("Den"), None)),
            ["v", "id", "p", "n"]
        );
    }
}
