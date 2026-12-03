//! Keys a person pastes into the portal. They are kept in one private file in the data directory (mode 0600 on Unix, in a
//! directory only the service user can open), never sent back whole, never logged, and never put in a settings export.
//! The page only ever sees a masked hint such as `sk-or-…c9f2`, so it can say which key is in use.
//!
//! This is the same protection the rest of ClawDot's data files have; it is not encryption at rest. Anyone who can read
//! the data directory as the service user can read the key, as they could read an environment file.
//!
//! The file is read once, when the store is created; after that [`Secrets::get`] and [`Secrets::hint`] answer from memory
//! and never touch the disk (they run on the voice path). `set` and `clear` write through. Changing `secrets.json` by hand
//! or from another process while ClawDot runs is not supported: the running program keeps the keys it loaded until it
//! restarts, and the next `set` or `clear` re-reads the file (to protect what it holds) and writes the result back.

use crate::store::{JsonStore, StoreError};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

/// The schema version of `secrets.json`.
pub const SCHEMA: u32 = 1;

/// The name the language-model key is kept under.
pub const LLM_KEY: &str = "llm_key";

/// The address of the language-model service the stored [`LLM_KEY`] was checked against. It is not a secret; it binds
/// the key to that one service, so a key kept for one provider is never sent to another (REQ-CFG-082).
pub const LLM_KEY_URL: &str = "llm_key_url";

/// Keys that were kept for a feature that was removed (`realtime_key`: realtime voice, REQ-RTV-008, removed). A file
/// written by an older version may still hold one. It is never offered, and the next change to the file drops it, so
/// a key nothing uses does not stay on the device.
pub const RETIRED: &[&str] = &["realtime_key"];
/// The name the speech-service key is kept under (REQ-VOI-023).
pub const SPEECH_KEY: &str = "speech_key";

/// The longest key accepted.
const MAX_KEY: usize = 512;

/// The keys held in memory. Its `Debug` names the keys and never shows a value, so a stray `{:?}` cannot leak one.
#[derive(Default)]
struct Keys(BTreeMap<String, String>);

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.keys().map(|k| format!("{k}: <redacted>")))
            .finish()
    }
}

/// The stored keys. A cheap handle: clones share one in-memory map and write the same file, and each
/// [`crate::app::Core`] owns its own, so two cores in one process (two data directories) never see each other's keys.
#[derive(Debug, Clone, Default)]
pub struct Secrets {
    /// Where the file lives; `None` keeps nothing (an in-memory core).
    store: Option<JsonStore>,
    /// The keys as of the last read or write. Also held from reading the file to writing it back, so two changes at
    /// once cannot lose one of them (the portal handlers run side by side, and the save goes through one temporary file).
    keys: Arc<Mutex<Keys>>,
}

impl Secrets {
    /// Keys kept in `secrets.json` under `dir`.
    #[must_use]
    pub fn in_dir(dir: &Path) -> Self {
        Self::at(JsonStore::new(dir.join("secrets.json"), SCHEMA))
    }

    /// Keys kept in this store.
    #[must_use]
    pub fn at(store: JsonStore) -> Self {
        // A file that cannot be read now (damaged, newer, unreadable) starts as no keys; `set` and `clear` still refuse
        // to overwrite one that could not be read.
        let keys = store
            .load::<BTreeMap<String, String>>()
            .map(|all| Keys(without_retired(all)))
            .unwrap_or_default();
        Self {
            store: Some(store),
            keys: Arc::new(Mutex::new(keys)),
        }
    }

    /// Nowhere to keep a key: nothing is ever found and nothing can be stored.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// The stored secret called `name`, if any. Answers from memory.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<String> {
        let keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        keys.0.get(name).filter(|v| !v.is_empty()).cloned()
    }

    /// Store a secret, replacing any earlier one of that name.
    ///
    /// # Errors
    /// A plain reason when the value cannot be a key or the file cannot be written.
    pub fn set(&self, name: &str, value: &str) -> Result<(), String> {
        let value = checked_key(value)?;
        self.update(false, |all| {
            all.insert(name.to_owned(), value.to_owned());
        })
    }

    /// Store the language-model key together with the address of the service it is for (REQ-CFG-082). From then on
    /// the key is only ever sent to that service ([`Secrets::llm_key_for`]).
    ///
    /// # Errors
    /// As [`Secrets::set`].
    pub fn set_llm_key(&self, value: &str, url: &str) -> Result<(), String> {
        let value = checked_key(value)?;
        let url = service_id(url);
        if url.is_empty() {
            return Err("Choose a provider first.".into());
        }
        self.update(false, |all| {
            all.insert(LLM_KEY.to_owned(), value.to_owned());
            all.insert(LLM_KEY_URL.to_owned(), url);
        })
    }

    /// Forget the language-model key and the service it was for.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn clear_llm_key(&self) -> Result<(), String> {
        self.update(true, |all| {
            all.remove(LLM_KEY);
            all.remove(LLM_KEY_URL);
        })
    }

    /// The language-model key, only if it was stored for the service at `url`. A key stored for another service, or
    /// one that names no service, is never handed out for this one.
    #[must_use]
    pub fn llm_key_for(&self, url: &str) -> Option<String> {
        let bound = self.get(LLM_KEY_URL)?;
        (!url.trim().is_empty() && service_id(&bound) == service_id(url))
            .then(|| self.get(LLM_KEY))
            .flatten()
    }

    /// The address the language-model key was stored for, as it was stored (not a secret).
    #[must_use]
    pub fn llm_key_url(&self) -> Option<String> {
        self.get(LLM_KEY)?;
        self.get(LLM_KEY_URL)
    }

    /// A key stored by an older version names no service: bind it to `url`, the service that was saved alongside it,
    /// so it keeps working there and nowhere else. Does nothing when there is no key, it is already bound, or `url`
    /// is empty.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn bind_llm_key(&self, url: &str) -> Result<(), String> {
        if self.get(LLM_KEY).is_none() || self.get(LLM_KEY_URL).is_some() || url.trim().is_empty() {
            return Ok(());
        }
        let url = service_id(url);
        self.update(false, |all| {
            if all.contains_key(LLM_KEY) && !all.contains_key(LLM_KEY_URL) {
                all.insert(LLM_KEY_URL.to_owned(), url);
            }
        })
    }

    /// Re-read the file, change it with `f`, write it back and keep the result in memory, all under the lock.
    /// `removing` says what the change is, for the message when it cannot be written (and with nowhere to keep keys,
    /// removing one is done already).
    fn update(
        &self,
        removing: bool,
        f: impl FnOnce(&mut BTreeMap<String, String>),
    ) -> Result<(), String> {
        let Some(store) = self.store.as_ref() else {
            return if removing {
                Ok(())
            } else {
                Err("This ClawDot has nowhere to keep a key.".into())
            };
        };
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        let mut all = Self::load_for_update(store)?;
        let before = all.clone();
        f(&mut all);
        if all != before {
            store.save(&all).map_err(|e| {
                let done = if removing { "removed" } else { "saved" };
                format!("The key could not be {done}: {e}")
            })?;
        }
        keys.0 = all;
        Ok(())
    }

    /// The stored keys, to be changed and written back. A file that is damaged is replaced (there is nothing in it
    /// to keep), but one that cannot be read right now, or that a newer version wrote, is left alone: writing it
    /// back with one key would lose the others.
    fn load_for_update(store: &JsonStore) -> Result<BTreeMap<String, String>, String> {
        match store.load::<BTreeMap<String, String>>() {
            Ok(all) => Ok(without_retired(all)),
            Err(StoreError::Corrupt(_)) => Ok(BTreeMap::new()),
            Err(e) => Err(format!(
                "The stored keys could not be read, so none was changed: {e}"
            )),
        }
    }

    /// Forget a stored secret.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn clear(&self, name: &str) -> Result<(), String> {
        self.update(true, |all| {
            all.remove(name);
        })
    }

    /// The masked hint of the stored secret called `name`, if there is one.
    #[must_use]
    pub fn hint(&self, name: &str) -> Option<String> {
        self.get(name).map(|k| mask(&k))
    }
}

/// The stored keys without the retired ones ([`RETIRED`]).
fn without_retired(mut all: BTreeMap<String, String>) -> BTreeMap<String, String> {
    all.retain(|k, _| !RETIRED.contains(&k.as_str()));
    all
}

/// A key as pasted, trimmed, or the reason it cannot be one.
fn checked_key(value: &str) -> Result<&str, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("Paste the key first.".into());
    }
    if value.chars().count() > MAX_KEY || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("A key is one line of letters, digits and dashes, with no spaces.".into());
    }
    Ok(value)
}

/// A service address in one spelling, for comparing two: trimmed, without trailing slashes, and with the scheme and
/// host in lower case (the path keeps its case). `https://API.example.com/v1/` and `https://api.example.com/v1` are
/// the same service.
#[must_use]
pub fn service_id(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    let Some((scheme, rest)) = u.split_once("://") else {
        return u.to_owned();
    };
    let (host, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    format!(
        "{}://{}{path}",
        scheme.to_ascii_lowercase(),
        host.to_ascii_lowercase()
    )
}

/// Whether two addresses name the same service (see [`service_id`]).
#[must_use]
pub fn same_service(a: &str, b: &str) -> bool {
    !a.trim().is_empty() && service_id(a) == service_id(b)
}

/// The first and last few characters of a key, with the middle left out. A short key shows less, so the hint never gives
/// away most of it.
#[must_use]
pub fn mask(key: &str) -> String {
    let c: Vec<char> = key.chars().collect();
    let (head, tail) = match c.len() {
        0..=9 => (0, 2),
        10..=19 => (3, 3),
        _ => (6, 4),
    };
    let start: String = c.iter().take(head).collect();
    let end: String = c.iter().skip(c.len().saturating_sub(tail)).collect();
    format!("{start}…{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hint_shows_the_ends_and_never_most_of_the_key() {
        let k = "sk-or-v1-0123456789abcdef0123456789abcdef";
        let m = mask(k);
        assert_eq!(m, "sk-or-…cdef");
        assert!(!m.contains("0123456789"));
        assert_eq!(mask("abcdefghijkl"), "abc…jkl");
        assert_eq!(mask("short"), "…rt", "a short key shows almost nothing");
        assert_eq!(mask(""), "…");
    }

    #[test]
    fn keys_are_stored_privately_replaced_and_forgotten() {
        let dir = std::env::temp_dir().join(format!("clawdot-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Secrets::in_dir(&dir);
        assert!(s.get(LLM_KEY).is_none());
        assert!(s.set(LLM_KEY, "  ").is_err(), "an empty key is refused");
        assert!(s.set(LLM_KEY, "has space").is_err());
        s.set(LLM_KEY, "sk-first-0123456789").unwrap();
        assert_eq!(s.get(LLM_KEY).as_deref(), Some("sk-first-0123456789"));
        s.set(LLM_KEY, "sk-second-9876543210").unwrap();
        assert_eq!(
            s.get(LLM_KEY).as_deref(),
            Some("sk-second-9876543210"),
            "replaced"
        );
        assert_eq!(s.hint(LLM_KEY).as_deref(), Some("sk-sec…3210"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("secrets.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "only the owner can read the file");
        }
        s.clear(LLM_KEY).unwrap();
        assert!(s.get(LLM_KEY).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_overwritten_with_one_key() {
        let dir = std::env::temp_dir().join(format!("clawdot-secrets-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Written by a newer build: this one cannot read it, so it must not rewrite it and lose the other keys.
        let newer = JsonStore::new(dir.join("secrets.json"), SCHEMA + 1);
        let mut kept = BTreeMap::new();
        kept.insert(LLM_KEY.to_owned(), "sk-kept-0123456789".to_owned());
        newer.save(&kept).unwrap();
        let before = std::fs::read(dir.join("secrets.json")).unwrap();
        let s = Secrets::in_dir(&dir);
        assert!(s.set(SPEECH_KEY, "sk-other-0123456789").is_err());
        assert!(s.clear(LLM_KEY).is_err());
        assert_eq!(std::fs::read(dir.join("secrets.json")).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_set_at_the_same_moment_are_all_kept() {
        let dir = std::env::temp_dir().join(format!("clawdot-secrets-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Secrets::in_dir(&dir);
        let names: Vec<String> = (0..12).map(|i| format!("key_{i}")).collect();
        std::thread::scope(|scope| {
            for name in &names {
                let s = s.clone();
                scope.spawn(move || s.set(name, "sk-value-0123456789").unwrap());
            }
        });
        for name in &names {
            assert!(
                s.get(name).is_some(),
                "{name} was lost to a concurrent save"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // REQ-RTV-008 (removed): the realtime key an older version kept loads quietly, is never offered, and the next
    // write leaves it out of the file.
    #[test]
    fn a_retired_key_is_never_offered_and_the_next_write_drops_it() {
        let dir =
            std::env::temp_dir().join(format!("clawdot-secrets-retired-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = JsonStore::new(dir.join("secrets.json"), SCHEMA);
        let mut old = BTreeMap::new();
        old.insert(
            "realtime_key".to_owned(),
            "sk-realtime-0123456789".to_owned(),
        );
        old.insert(SPEECH_KEY.to_owned(), "sk-speech-0123456789".to_owned());
        file.save(&old).unwrap();
        let s = Secrets::in_dir(&dir);
        assert!(s.get("realtime_key").is_none() && s.hint("realtime_key").is_none());
        assert!(s.get(SPEECH_KEY).is_some());
        s.set(LLM_KEY, "sk-llm-0123456789").unwrap();
        let kept: BTreeMap<String, String> = file.load().unwrap();
        assert_eq!(
            kept.keys().map(String::as_str).collect::<Vec<_>>(),
            [LLM_KEY, SPEECH_KEY]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_and_hint_never_touch_the_disk_after_the_first_load() {
        let dir = std::env::temp_dir().join(format!("clawdot-secrets-mem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Secrets::in_dir(&dir)
            .set(LLM_KEY, "sk-memory-0123456789")
            .unwrap();
        let s = Secrets::in_dir(&dir);
        let file = dir.join("secrets.json");
        std::fs::write(&file, b"{ not json").unwrap();
        assert_eq!(s.get(LLM_KEY).as_deref(), Some("sk-memory-0123456789"));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(s.get(LLM_KEY).as_deref(), Some("sk-memory-0123456789"));
        assert_eq!(s.hint(LLM_KEY).as_deref(), Some("sk-mem…6789"));
        // A damaged file is repaired by the next set, as before; the memory follows the write.
        std::fs::write(&file, b"{ not json").unwrap();
        s.set(SPEECH_KEY, "sk-speech-0123456789").unwrap();
        assert!(s.get(SPEECH_KEY).is_some());
        assert!(
            s.get(LLM_KEY).is_none(),
            "the repaired file holds only the new key"
        );
        // An unreadable (newer) file is refused and memory is unchanged.
        let newer = JsonStore::new(file.clone(), SCHEMA + 1);
        newer.save(&BTreeMap::<String, String>::new()).unwrap();
        assert!(s.set(LLM_KEY, "sk-again-0123456789").is_err());
        assert!(s.get(LLM_KEY).is_none());
        assert!(s.get(SPEECH_KEY).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // REQ-CFG-082: a language-model key is bound to the service it was stored for.
    #[test]
    fn a_language_model_key_is_only_handed_out_for_its_own_service() {
        let dir =
            std::env::temp_dir().join(format!("clawdot-secrets-bound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Secrets::in_dir(&dir);
        assert!(
            s.set_llm_key("sk-or-0123456789", " ").is_err(),
            "a key needs a service"
        );
        s.set_llm_key("sk-or-0123456789", "https://OpenRouter.ai/api/v1/")
            .unwrap();
        for same in [
            "https://openrouter.ai/api/v1",
            " HTTPS://openrouter.AI/api/v1// ",
        ] {
            assert_eq!(
                s.llm_key_for(same).as_deref(),
                Some("sk-or-0123456789"),
                "{same}"
            );
        }
        for other in [
            "https://api.openai.com/v1",
            "https://openrouter.ai/api/v2",
            "https://openrouter.ai.evil/api/v1",
            "",
        ] {
            assert_eq!(s.llm_key_for(other), None, "{other}");
        }
        assert_eq!(
            s.llm_key_url().as_deref(),
            Some("https://openrouter.ai/api/v1")
        );
        // Kept across a restart.
        let again = Secrets::in_dir(&dir);
        assert!(again.llm_key_for("https://openrouter.ai/api/v1").is_some());
        again.clear_llm_key().unwrap();
        assert!(again.get(LLM_KEY).is_none() && again.get(LLM_KEY_URL).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // REQ-CFG-082: a key an older version stored names no service; it is used nowhere until it is bound.
    #[test]
    fn an_older_unbound_key_is_bound_to_the_saved_service() {
        let dir = std::env::temp_dir().join(format!("clawdot-secrets-bind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Secrets::in_dir(&dir);
        s.set(LLM_KEY, "sk-old-0123456789").unwrap();
        assert_eq!(s.llm_key_for("https://api.openai.com/v1"), None);
        s.bind_llm_key("https://openrouter.ai/api/v1").unwrap();
        assert!(s.llm_key_for("https://openrouter.ai/api/v1").is_some());
        // Binding again never moves a bound key.
        s.bind_llm_key("https://api.openai.com/v1").unwrap();
        assert_eq!(s.llm_key_for("https://api.openai.com/v1"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn debug_output_never_shows_a_value() {
        let dir = std::env::temp_dir().join(format!("clawdot-secrets-dbg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Secrets::in_dir(&dir);
        s.set(LLM_KEY, "sk-secret-0123456789").unwrap();
        let shown = format!("{s:?}");
        assert!(!shown.contains("sk-secret"), "{shown}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_stores_in_one_process_do_not_see_each_other() {
        let base = std::env::temp_dir().join(format!("clawdot-secrets-two-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (
            Secrets::in_dir(&base.join("a")),
            Secrets::in_dir(&base.join("b")),
        );
        a.set(LLM_KEY, "sk-only-in-a-0123").unwrap();
        assert_eq!(a.get(LLM_KEY).as_deref(), Some("sk-only-in-a-0123"));
        assert!(b.get(LLM_KEY).is_none(), "b must not see a's key");
        assert!(Secrets::none().get(LLM_KEY).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
