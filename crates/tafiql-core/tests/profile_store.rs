//! The Connection Profile store, driven through the public API.
//!
//! Profile metadata lives in a TOML file; the password lives only in a
//! secret store (the OS keyring in the app). Tests use an in-memory
//! secret store so they run anywhere.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use tafiql_core::{ConnectionProfile, ProfileStore, SecretStore, SslMode, StoreError};

/// An in-memory stand-in for the OS keyring, shared between store
/// instances the way the real keyring outlives an app restart.
#[derive(Clone, Default)]
struct MemorySecrets(Rc<RefCell<HashMap<String, String>>>);

impl SecretStore for MemorySecrets {
    fn password(&self, profile: &str) -> Result<Option<String>, StoreError> {
        Ok(self.0.borrow().get(profile).cloned())
    }
    fn set_password(&self, profile: &str, password: &str) -> Result<(), StoreError> {
        self.0
            .borrow_mut()
            .insert(profile.to_string(), password.to_string());
        Ok(())
    }
    fn delete_password(&self, profile: &str) -> Result<(), StoreError> {
        self.0.borrow_mut().remove(profile);
        Ok(())
    }
}

fn local_dev() -> ConnectionProfile {
    ConnectionProfile {
        name: "local dev".into(),
        host: "localhost".into(),
        port: 5432,
        user: "postgres".into(),
        database: "app".into(),
        sslmode: SslMode::Prefer,
        read_only: false,
    }
}

#[test]
fn a_saved_profile_and_its_password_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.toml");
    let secrets = MemorySecrets::default();

    ProfileStore::new(&path, secrets.clone())
        .save(&local_dev(), Some("s3cret!"))
        .unwrap();

    let reopened = ProfileStore::new(&path, secrets);
    assert_eq!(reopened.load().unwrap(), vec![local_dev()]);
    assert_eq!(
        reopened.password("local dev").unwrap().as_deref(),
        Some("s3cret!")
    );
}

#[test]
fn the_password_is_never_written_to_the_profile_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.toml");

    ProfileStore::new(&path, MemorySecrets::default())
        .save(&local_dev(), Some("s3cret!"))
        .unwrap();

    let file = std::fs::read_to_string(&path).unwrap();
    assert!(file.contains("localhost"), "metadata is in the file");
    assert!(!file.contains("s3cret!"), "password leaked:\n{file}");
}

#[test]
fn no_profile_file_yet_means_no_profiles() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles.toml"), MemorySecrets::default());
    assert_eq!(store.load().unwrap(), vec![]);
}

#[test]
fn saving_under_an_existing_name_edits_that_profile_and_keeps_its_password() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles.toml"), MemorySecrets::default());
    store.save(&local_dev(), Some("s3cret!")).unwrap();

    let edited = ConnectionProfile {
        port: 6543,
        read_only: true,
        ..local_dev()
    };
    store.save(&edited, None).unwrap();

    assert_eq!(store.load().unwrap(), vec![edited]);
    assert_eq!(
        store.password("local dev").unwrap().as_deref(),
        Some("s3cret!")
    );
}

/// The real OS keyring (Windows Credential Manager) round-trips a password.
#[cfg(windows)]
#[test]
fn the_os_keyring_stores_and_forgets_a_password() {
    use tafiql_core::KeyringSecrets;

    let profile = format!("tafiql-test-{}", std::process::id());
    let keyring = KeyringSecrets;
    keyring.set_password(&profile, "pässwörd").unwrap();
    assert_eq!(
        keyring.password(&profile).unwrap().as_deref(),
        Some("pässwörd")
    );
    keyring.delete_password(&profile).unwrap();
    assert_eq!(keyring.password(&profile).unwrap(), None);
}
