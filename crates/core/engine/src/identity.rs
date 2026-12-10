//! Storage of this installation's key pair, next to the settings file.
//!
//! The private key is kept in its own file, `identity.key`, so that sharing
//! or posting `settings.json` (for a bug report, say) never leaks it.

use crate::net::Identity;
use anyhow::Context;
use std::path::{Path, PathBuf};

/// `%APPDATA%\audio_turbo\identity.key`.
pub fn default_path() -> PathBuf {
    crate::Settings::default_path().with_file_name("identity.key")
}

/// Loads the key pair, or creates and saves a new one when the file does not
/// exist yet.
///
/// # Errors
///
/// Fails when the file exists but cannot be read or parsed. It is never
/// replaced silently: a new key would make every friend reject us.
pub fn load_or_create(path: &Path) -> anyhow::Result<Identity> {
    match std::fs::read_to_string(path) {
        Ok(code) => Identity::from_secret_code(&code)
            .with_context(|| format!("{} is damaged", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let id = Identity::generate()?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("key.tmp");
            std::fs::write(&tmp, id.secret_code())?;
            std::fs::rename(&tmp, path)?;
            Ok(id)
        }
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn created_once_then_loaded() {
        let dir = std::env::temp_dir().join(format!("audio_turbo_id_{}", std::process::id()));
        let path = dir.join("identity.key");
        let _ = std::fs::remove_file(&path);
        let a = load_or_create(&path).unwrap();
        let b = load_or_create(&path).unwrap();
        assert_eq!(a.public_key(), b.public_key());
        std::fs::write(&path, "garbage").unwrap();
        assert!(
            load_or_create(&path).is_err(),
            "a damaged key is not replaced"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
