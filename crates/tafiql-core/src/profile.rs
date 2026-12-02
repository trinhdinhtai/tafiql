//! Connection Profiles and their store.
//!
//! A Connection Profile (see GLOSSARY) is plain metadata saved in a TOML
//! file in the user's config directory. Its password is never part of the
//! profile: it lives in a [`SecretStore`] — the OS keyring in the app.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// How the connection negotiates TLS, with libpq's meaning: `Prefer` and
/// `Require` encrypt but do not verify the server certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SslMode {
    Disable,
    #[default]
    Prefer,
    Require,
}

/// A saved description of how to reach a database. The name identifies
/// the profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    #[serde(default)]
    pub sslmode: SslMode,
    /// A Read-Only Profile refuses every data-modifying statement.
    #[serde(default)]
    pub read_only: bool,
}

/// Errors from reading or writing profiles and their passwords.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("could not access the profile file: {0}")]
    Io(#[from] std::io::Error),
    #[error("the profile file is not valid TOML: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("could not serialize profiles: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("the OS keyring refused the request: {0}")]
    Keyring(String),
}

/// Where profile passwords live, keyed by profile name.
pub trait SecretStore {
    fn password(&self, profile: &str) -> Result<Option<String>, StoreError>;
    fn set_password(&self, profile: &str, password: &str) -> Result<(), StoreError>;
    fn delete_password(&self, profile: &str) -> Result<(), StoreError>;
}

/// The on-disk shape of the profile file.
#[derive(Debug, Default, Serialize, Deserialize)]
struct ProfileFile {
    #[serde(default, rename = "profile")]
    profiles: Vec<ConnectionProfile>,
}

/// Profiles in a TOML file plus passwords in a [`SecretStore`].
pub struct ProfileStore<S> {
    path: PathBuf,
    secrets: S,
}

impl<S: SecretStore> ProfileStore<S> {
    /// A store over `path`; nothing is read until [`ProfileStore::load`].
    pub fn new(path: impl Into<PathBuf>, secrets: S) -> Self {
        Self {
            path: path.into(),
            secrets,
        }
    }

    /// All saved profiles, in the order they were first saved.
    pub fn load(&self) -> Result<Vec<ConnectionProfile>, StoreError> {
        Ok(self.read_file()?.profiles)
    }

    /// Save `profile`, replacing any profile with the same name. A
    /// `Some` password goes to the secret store; `None` keeps the stored one.
    pub fn save(
        &self,
        profile: &ConnectionProfile,
        password: Option<&str>,
    ) -> Result<(), StoreError> {
        let mut file = self.read_file()?;
        match file.profiles.iter_mut().find(|p| p.name == profile.name) {
            Some(existing) => *existing = profile.clone(),
            None => file.profiles.push(profile.clone()),
        }
        self.write_file(&file)?;
        if let Some(password) = password {
            self.secrets.set_password(&profile.name, password)?;
        }
        Ok(())
    }

    /// The stored password for the named profile, if any.
    pub fn password(&self, profile: &str) -> Result<Option<String>, StoreError> {
        self.secrets.password(profile)
    }

    fn read_file(&self) -> Result<ProfileFile, StoreError> {
        match fs::read_to_string(&self.path) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ProfileFile::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Write via a temporary file and rename, so a crash never leaves a
    /// half-written profile file behind.
    fn write_file(&self, file: &ProfileFile) -> Result<(), StoreError> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("toml.tmp");
        fs::write(&tmp, toml::to_string_pretty(file)?)?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

/// The default profile file: `<config dir>/tafiql/profiles.toml`, or
/// `$TAFIQL_CONFIG_DIR/profiles.toml` when that variable is set (manual
/// testing against a scratch directory, portable setups).
pub fn default_profiles_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("TAFIQL_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join("profiles.toml"));
    }
    dirs::config_dir().map(|dir| dir.join("tafiql").join("profiles.toml"))
}

/// Passwords in the OS keyring (Windows Credential Manager, macOS
/// Keychain, Linux keyutils), under the service name `tafiql`.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyringSecrets;

impl KeyringSecrets {
    const SERVICE: &'static str = "tafiql";

    fn entry(profile: &str) -> Result<keyring::Entry, StoreError> {
        keyring::Entry::new(Self::SERVICE, profile).map_err(keyring_error)
    }
}

impl SecretStore for KeyringSecrets {
    fn password(&self, profile: &str) -> Result<Option<String>, StoreError> {
        match Self::entry(profile)?.get_password() {
            Ok(password) => Ok(Some(password)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_error(e)),
        }
    }

    fn set_password(&self, profile: &str, password: &str) -> Result<(), StoreError> {
        Self::entry(profile)?
            .set_password(password)
            .map_err(keyring_error)
    }

    fn delete_password(&self, profile: &str) -> Result<(), StoreError> {
        match Self::entry(profile)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keyring_error(e)),
        }
    }
}

fn keyring_error(e: keyring::Error) -> StoreError {
    StoreError::Keyring(e.to_string())
}
