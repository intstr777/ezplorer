//! Site passwords and key passphrases in the operating system's own credential store (Windows
//! Credential Manager, macOS Keychain) through `keyring`. Settings never hold them.

const SERVICE: &str = "Ezplorer";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Secret {
    Password,
    Passphrase,
}

fn account(site_id: &str, which: Secret) -> String {
    match which {
        Secret::Password => format!("{site_id}:password"),
        Secret::Passphrase => format!("{site_id}:passphrase"),
    }
}

fn entry(site_id: &str, which: Secret) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, &account(site_id, which)).map_err(|e| format!("보안 저장소를 열 수 없습니다: {e}"))
}

pub fn save(site_id: &str, which: Secret, value: &str) -> Result<(), String> {
    entry(site_id, which)?.set_password(value).map_err(|e| format!("보안 저장소에 저장하지 못했습니다: {e}"))
}

pub fn load(site_id: &str, which: Secret) -> Option<String> {
    entry(site_id, which).ok()?.get_password().ok()
}

/// Removes what is kept for a site (nothing there is fine).
pub fn forget(site_id: &str) {
    for which in [Secret::Password, Secret::Passphrase] {
        if let Ok(e) = entry(site_id, which) {
            let _ = e.delete_credential();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Against keyring's in-memory store, so the person's real store is never touched.
    #[test]
    fn kept_and_forgotten() {
        keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
        // the mock keeps nothing between Entry values, so only the calls themselves are checked
        assert!(save("s1", Secret::Password, "비밀").is_ok());
        forget("s1");
        assert_eq!(account("s1", Secret::Passphrase), "s1:passphrase");
    }
}
