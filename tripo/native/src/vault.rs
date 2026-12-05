//! No plaintext fallback. Tests inject an in-memory vault and never touch Keychain.
use super::{fail, Result};
pub(super) trait Vault: Send + Sync {
    fn read(&self) -> Result<Option<Vec<u8>>>;
    fn write(&self, value: Option<&[u8]>) -> Result<()>;
}
pub(super) struct Keychain(pub String);
#[cfg(target_os = "macos")]
impl Vault for Keychain {
    fn read(&self) -> Result<Option<Vec<u8>>> {
        match security_framework::passwords::get_generic_password("ai.cadre.tripo", &self.0) {
            Ok(value) => Ok(Some(value)),
            Err(e) if e.code() == -25300 => Ok(None),
            Err(_) => Err(fail(
                "TRIPO_VAULT",
                "Unlock macOS Keychain to connect your Tripo account.",
            )),
        }
    }
    fn write(&self, value: Option<&[u8]>) -> Result<()> {
        use security_framework::passwords::{delete_generic_password, set_generic_password};
        let result = match value {
            Some(value) => set_generic_password("ai.cadre.tripo", &self.0, value),
            None => delete_generic_password("ai.cadre.tripo", &self.0),
        };
        result.or_else(|e| if value.is_none() && e.code() == -25300 {Ok(())} else {Err(e)})
            .map_err(|_| fail("TRIPO_VAULT", "Unlock macOS Keychain to save or forget the Tripo session. No plaintext copy was written."))
    }
}
#[cfg(windows)]
impl Vault for Keychain {
    fn read(&self) -> Result<Option<Vec<u8>>> {
        let target = format!("ai.cadre.tripo:{}", self.0);
        cadre_daemon_support::win_cred::read_generic(&target).map_err(|_| {
            fail(
                "TRIPO_VAULT",
                "Windows Credential Manager could not be read for your Tripo account.",
            )
        })
    }
    fn write(&self, value: Option<&[u8]>) -> Result<()> {
        let target = format!("ai.cadre.tripo:{}", self.0);
        let result = match value {
            Some(bytes) => cadre_daemon_support::win_cred::write_generic(&target, &self.0, bytes),
            None => cadre_daemon_support::win_cred::delete_generic(&target),
        };
        result.map_err(|err| {
            let message = if err.kind() == std::io::ErrorKind::InvalidInput {
                "Tripo session exceeds Windows Credential Manager's 2,560-byte limit. No plaintext copy was written."
            } else {
                "Windows Credential Manager could not save or forget the Tripo session. No plaintext copy was written."
            };
            fail("TRIPO_VAULT", message)
        })
    }
}
#[cfg(not(any(target_os = "macos", windows)))]
impl Vault for Keychain {
    fn read(&self) -> Result<Option<Vec<u8>>> {
        let _ = &self.0;
        Err(fail(
            "TRIPO_PLATFORM",
            "Tripo membership sign-in currently requires the local macOS or Windows desktop.",
        ))
    }
    fn write(&self, _: Option<&[u8]>) -> Result<()> {
        self.read().map(|_| ())
    }
}
