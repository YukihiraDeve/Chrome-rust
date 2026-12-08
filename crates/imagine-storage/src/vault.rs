//! Coffre de mots de passe : chiffrement authentifié ChaCha20-Poly1305.

use std::fs;
use std::path::Path;

use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

use crate::{StorageError, StorageResult};

const KEY_FILE: &str = "vault.key";
const NONCE_LEN: usize = 12;

/// Clé maître 256 bits. Jamais affichée.
#[derive(Clone)]
pub struct VaultKey([u8; 32]);

impl std::fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VaultKey(***)")
    }
}

fn random_key() -> [u8; 32] {
    let key = ChaCha20Poly1305::generate_key(&mut OsRng);
    let mut out = [0u8; 32];
    out.copy_from_slice(&key);
    out
}

/// Charge `vault.key` dans `dir` (ou la crée, permissions 0600) ; clé éphémère si `dir` est `None`.
pub fn load_or_create_key(dir: Option<&Path>) -> StorageResult<VaultKey> {
    let Some(dir) = dir else {
        return Ok(VaultKey(random_key()));
    };
    let path = dir.join(KEY_FILE);
    if path.exists() {
        let bytes = fs::read(&path)?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| StorageError::Vault("vault.key invalide (32 octets attendus)".into()))?;
        return Ok(VaultKey(arr));
    }
    let key = random_key();
    let tmp = dir.join(format!("{KEY_FILE}.tmp"));
    {
        use std::io::Write;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(&key)?;
        f.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&tmp, &path)?;
    Ok(VaultKey(key))
}

fn aad(origin: &str, username: &str) -> String {
    format!("{origin}\0{username}")
}

impl VaultKey {
    fn cipher(&self) -> ChaCha20Poly1305 {
        ChaCha20Poly1305::new(Key::from_slice(&self.0))
    }

    /// Chiffre `plaintext` ; renvoie `(nonce, ciphertext)`.
    pub fn encrypt(
        &self,
        origin: &str,
        username: &str,
        plaintext: &str,
    ) -> StorageResult<(Vec<u8>, Vec<u8>)> {
        let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
        let aad = aad(origin, username);
        let ct = self
            .cipher()
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| StorageError::Vault("échec du chiffrement".into()))?;
        Ok((nonce.to_vec(), ct))
    }

    pub fn decrypt(
        &self,
        origin: &str,
        username: &str,
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> StorageResult<String> {
        if nonce.len() != NONCE_LEN {
            return Err(StorageError::Vault("nonce invalide".into()));
        }
        let aad = aad(origin, username);
        let pt = self
            .cipher()
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                StorageError::Vault("déchiffrement impossible (données altérées)".into())
            })?;
        String::from_utf8(pt).map_err(|_| StorageError::Vault("UTF-8 invalide".into()))
    }
}
