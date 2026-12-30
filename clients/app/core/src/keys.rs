//! Provider keys in the OS credential store (Keychain, Credential Manager,
//! Secret Service), the same service and account scheme as the macOS app:
//! service `ai.freefall.app`, account = the env var name the brain reads.
//!
//! Rules: a key is written by the UI and then never read back into the UI
//! (only "is set" is). The only reader is [`KeyStore::brain_env`], which
//! builds the environment of the brain this app starts. Values are never
//! logged: [`Secret`] prints as `<redacted>`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::models::{SERVER_KEY, SERVER_URL_ENV};

pub const SERVICE: &str = "ai.freefall.app";

/// The env var names the brain reads keys from (`freefall.cli`).
pub const KEY_NAMES: &[&str] = &[
    "OPENROUTER_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "DEEPSEEK_API_KEY",
    "AI_GATEWAY_API_KEY",
    SERVER_KEY,
];

/// Names the brain is told about (`FREEFALL_APP_KEYS`), never values.
pub const APP_KEYS_ENV: &str = "FREEFALL_APP_KEYS";

#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(v: impl Into<String>) -> Self {
        Secret(v.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

impl std::fmt::Display for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Where keys live. Errors carry no key material.
pub trait Backing: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<Secret>, String>;
    fn set(&self, name: &str, value: &Secret) -> Result<(), String>;
    fn delete(&self, name: &str) -> Result<(), String>;
}

/// The OS store: the `keyring` crate, and on Linux the Secret Service.
pub struct OsBacking;

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;

    use secret_service::blocking::{Item, SecretService};
    use secret_service::{EncryptionType, Error};

    use super::{Backing, OsBacking, SERVICE, Secret};

    /// What finds a key again: the attributes the `keyring` crate writes, so
    /// a key saved through it is still found.
    fn attributes(name: &str) -> HashMap<&str, &str> {
        HashMap::from([
            ("service", SERVICE),
            ("username", name),
            ("target", "default"),
            ("application", "rust-keyring"),
        ])
    }

    /// Runs `f` on the entries of this name, unlocked (the desktop may ask for
    /// the password). None when there is none.
    fn with_items<T>(name: &str, f: impl Fn(&Item) -> Result<T, Error>) -> Result<Option<T>, Error> {
        let store = SecretService::connect(EncryptionType::Dh)?;
        let found = store.search_items(attributes(name))?;
        let mut last = None;
        for item in &found.locked {
            item.unlock()?;
        }
        for item in found.unlocked.iter().chain(&found.locked) {
            last = Some(f(item)?);
        }
        Ok(last)
    }

    fn said(e: Error) -> String {
        format!("credential store: {e}")
    }

    impl Backing for OsBacking {
        fn get(&self, name: &str) -> Result<Option<Secret>, String> {
            let Some(raw) = with_items(name, |i| i.get_secret()).map_err(said)? else {
                return Ok(None);
            };
            let text = String::from_utf8(raw).map_err(|_| "credential store: the key is not text".to_string())?;
            Ok(Some(Secret::new(text)))
        }
        fn set(&self, name: &str, value: &Secret) -> Result<(), String> {
            let secret = value.expose().as_bytes();
            let there = with_items(name, |i| i.set_secret(secret, "text/plain")).map_err(said)?;
            if there.is_some() {
                return Ok(());
            }
            let create = || -> Result<(), Error> {
                let store = SecretService::connect(EncryptionType::Dh)?;
                let collection = match store.get_default_collection() {
                    Err(Error::NoResult) => store.create_collection("default", "default")?,
                    found => found?,
                };
                if collection.is_locked()? {
                    collection.unlock()?;
                }
                let label = format!("{name}@{SERVICE}");
                collection.create_item(&label, attributes(name), secret, true, "text/plain")?;
                Ok(())
            };
            create().map_err(said)
        }
        fn delete(&self, name: &str) -> Result<(), String> {
            with_items(name, |i| i.delete()).map(|_| ()).map_err(said)
        }
    }
}

#[cfg(not(target_os = "linux"))]
impl OsBacking {
    fn entry(name: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, name).map_err(|e| format!("credential store: {e}"))
    }
}

#[cfg(not(target_os = "linux"))]
impl Backing for OsBacking {
    fn get(&self, name: &str) -> Result<Option<Secret>, String> {
        match Self::entry(name)?.get_password() {
            Ok(v) => Ok(Some(Secret::new(v))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("credential store: {e}")),
        }
    }
    fn set(&self, name: &str, value: &Secret) -> Result<(), String> {
        Self::entry(name)?
            .set_password(value.expose())
            .map_err(|e| format!("credential store: {e}"))
    }
    fn delete(&self, name: &str) -> Result<(), String> {
        match Self::entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("credential store: {e}")),
        }
    }
}

/// In memory, for tests and `--fake` runs. Never touches the OS store.
#[derive(Default)]
pub struct MemoryBacking(Mutex<BTreeMap<String, Secret>>);

impl Backing for MemoryBacking {
    fn get(&self, name: &str) -> Result<Option<Secret>, String> {
        Ok(self.0.lock().unwrap().get(name).cloned())
    }
    fn set(&self, name: &str, value: &Secret) -> Result<(), String> {
        self.0.lock().unwrap().insert(name.to_string(), value.clone());
        Ok(())
    }
    fn delete(&self, name: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(name);
        Ok(())
    }
}

#[derive(Clone)]
pub struct KeyStore {
    backing: Arc<dyn Backing>,
    /// What the store last said about each key ("is set", or why it could not
    /// say). Reading a locked store can open a password prompt: it is asked
    /// again only when a key changes or a brain starts.
    seen: Arc<Mutex<BTreeMap<String, Result<bool, String>>>>,
}

impl KeyStore {
    pub fn new(backing: Arc<dyn Backing>) -> Self {
        KeyStore {
            backing,
            seen: Arc::default(),
        }
    }
    pub fn os() -> Self {
        Self::new(Arc::new(OsBacking))
    }
    pub fn memory() -> Self {
        Self::new(Arc::new(MemoryBacking::default()))
    }

    fn check(name: &str) -> Result<(), String> {
        if KEY_NAMES.contains(&name) {
            Ok(())
        } else {
            Err(format!("unknown key name {name}"))
        }
    }

    pub fn set(&self, name: &str, value: &str) -> Result<(), String> {
        if name == SERVER_KEY {
            return Err("this key is saved together with its address".into());
        }
        self.put(name, value)
    }

    /// The key of the user's own server, kept with its address in one entry: it
    /// can never go to another address, whatever the settings say later.
    pub fn set_server(&self, url: &str, key: &str) -> Result<(), String> {
        Self::check_server(key)?;
        self.put(SERVER_KEY, &format!("{url} {}", key.trim()))
    }

    /// Whether [`KeyStore::set_server`] would take this key, before anything changes.
    pub fn check_server(key: &str) -> Result<(), String> {
        let key = key.trim();
        if key.is_empty() || key.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return Err("bad key".into());
        }
        Ok(())
    }

    fn put(&self, name: &str, value: &str) -> Result<(), String> {
        Self::check(name)?;
        let value = value.trim();
        if value.is_empty() {
            return Err("empty key".into());
        }
        if value.chars().any(|c| c.is_control()) {
            return Err("a key has no control characters".into());
        }
        self.backing.set(name, &Secret::new(value))?;
        self.seen.lock().unwrap().insert(name.into(), Ok(true));
        Ok(())
    }

    pub fn remove(&self, name: &str) -> Result<(), String> {
        Self::check(name)?;
        self.backing.delete(name)?;
        self.seen.lock().unwrap().insert(name.into(), Ok(false));
        Ok(())
    }

    /// Whether this key is set. The value stays here.
    pub fn has(&self, name: &str) -> Result<bool, String> {
        Self::check(name)?;
        let mut seen = self.seen.lock().unwrap();
        if let Some(known) = seen.get(name) {
            return known.clone();
        }
        let now = self.backing.get(name).map(|v| v.is_some());
        seen.insert(name.into(), now.clone());
        now
    }

    /// Which known keys are set. Names only.
    pub fn status(&self) -> Result<BTreeMap<String, bool>, String> {
        KEY_NAMES.iter().map(|n| Ok((n.to_string(), self.has(n)?))).collect()
    }

    /// The environment for the brain this app starts: each stored key, and
    /// `FREEFALL_APP_KEYS` with the names only. The one place values leave.
    /// `server`: the address of the user's own server when it is in use; only
    /// then its key goes along, and only the one saved for that address.
    pub fn brain_env(&self, server: Option<&str>) -> Result<Vec<(String, Secret)>, String> {
        let mut env = Vec::new();
        if let Some(url) = server {
            env.push((SERVER_URL_ENV.to_string(), Secret::new(url)));
            // One in the environment was meant for another server.
            env.push((SERVER_KEY.to_string(), Secret::new("")));
        }
        let mut names = Vec::new();
        for n in KEY_NAMES {
            let read = self.backing.get(n);
            let set = read.as_ref().map(|v| v.is_some()).map_err(String::clone);
            self.seen.lock().unwrap().insert(n.to_string(), set);
            if let Some(mut v) = read? {
                if *n == SERVER_KEY {
                    match v.expose().split_once(' ') {
                        Some((url, key)) if server == Some(url) => v = Secret::new(key),
                        _ => continue,
                    }
                }
                env.push((n.to_string(), v));
                names.push(*n);
            }
        }
        env.push((APP_KEYS_ENV.to_string(), Secret::new(names.join(","))));
        Ok(env)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_out_only_as_brain_environment() {
        let s = KeyStore::memory();
        assert!(s.status().unwrap().values().all(|set| !set));
        s.set("OPENAI_API_KEY", "  <OPENAI_KEY>\n").unwrap();
        assert!(s.status().unwrap()["OPENAI_API_KEY"] && s.has("OPENAI_API_KEY").unwrap());
        assert!(!s.has("GEMINI_API_KEY").unwrap() && s.has("PATH").is_err());
        let env = s.brain_env(None).unwrap();
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.expose().to_string());
        assert_eq!(get("OPENAI_API_KEY").as_deref(), Some("<OPENAI_KEY>"));
        assert_eq!(get(APP_KEYS_ENV).as_deref(), Some("OPENAI_API_KEY"));
        s.remove("OPENAI_API_KEY").unwrap();
        assert_eq!(s.brain_env(None).unwrap().len(), 1, "only the names variable");
    }

    #[test]
    fn the_key_of_an_own_server_goes_only_to_its_own_address() {
        let s = KeyStore::memory();
        assert!(s.set(SERVER_KEY, "k").is_err(), "never without its address");
        s.set_server("https://a.example/v1", " <OWN_KEY> ").unwrap();
        assert!(s.has(SERVER_KEY).unwrap());
        // The last value of a name is the one a process gets.
        let sent = |server: Option<&str>| {
            let env = s.brain_env(server).unwrap();
            let last = |k: &str| {
                env.iter()
                    .rev()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v.expose().to_string())
            };
            (last(SERVER_KEY), last(SERVER_URL_ENV), last(APP_KEYS_ENV).unwrap())
        };
        let a = Some("https://a.example/v1");
        assert_eq!(
            sent(a),
            (Some("<OWN_KEY>".into()), a.map(str::to_string), SERVER_KEY.into())
        );
        let b = Some("https://b.example/v1");
        assert_eq!(sent(b), (Some(String::new()), b.map(str::to_string), String::new()));
        assert_eq!(sent(None), (None, None, String::new()), "another provider is in use");
    }

    /// A store that cannot be read, counting how often it was asked.
    #[derive(Default)]
    struct Locked(std::sync::atomic::AtomicUsize);
    impl Backing for Locked {
        fn get(&self, _: &str) -> Result<Option<Secret>, String> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err("credential store: locked".into())
        }
        fn set(&self, _: &str, _: &Secret) -> Result<(), String> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_locked_store_is_asked_once_until_a_key_changes() {
        let locked = Arc::new(Locked::default());
        let s = KeyStore::new(locked.clone());
        assert!(s.has("OPENAI_API_KEY").is_err() && s.has("OPENAI_API_KEY").is_err());
        assert_eq!(locked.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        s.set("OPENAI_API_KEY", "k").unwrap();
        assert_eq!(s.has("OPENAI_API_KEY"), Ok(true));
        assert!(s.brain_env(None).is_err(), "a brain start asks the store again");
        assert!(s.clone().has(KEY_NAMES[0]).is_err());
    }

    #[test]
    fn unknown_or_bad_values_are_refused() {
        let s = KeyStore::memory();
        assert!(s.set("PATH", "x").is_err());
        assert!(s.set("OPENAI_API_KEY", "   ").is_err());
        assert!(s.set("OPENAI_API_KEY", "a\nb").is_err());
        assert!(s.remove("HOME").is_err());
    }

    /// Writes to the credential store of whoever runs it, so only by hand:
    /// `dbus-run-session` with an unlocked `gnome-keyring-daemon` and an empty
    /// home folder, then `cargo test -p freefall-app-core secret_service -- --ignored`.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "writes to the real credential store"]
    fn the_secret_service_keeps_replaces_and_deletes_a_key() {
        let name = "FREEFALL_STORE_TEST";
        let get = || OsBacking.get(name).unwrap().map(|v| v.expose().to_string());
        assert_eq!(get(), None, "a store of its own");
        OsBacking.delete(name).unwrap();
        for value in ["<FIRST>", "<SECOND é>"] {
            OsBacking.set(name, &Secret::new(value)).unwrap();
            assert_eq!(get().as_deref(), Some(value));
        }
        let store = secret_service::blocking::SecretService::connect(secret_service::EncryptionType::Dh).unwrap();
        let all = store.search_items([("username", name)].into()).unwrap();
        assert_eq!(all.unlocked.len() + all.locked.len(), 1, "replaced, not added");
        OsBacking.delete(name).unwrap();
        assert_eq!(get(), None);
    }

    #[test]
    fn secrets_never_print() {
        let s = Secret::new("<SECRET_VALUE>");
        assert_eq!(format!("{s:?} {s}"), "<redacted> <redacted>");
        let env = vec![("K".to_string(), s)];
        assert!(!format!("{env:?}").contains("SECRET_VALUE"));
    }
}
