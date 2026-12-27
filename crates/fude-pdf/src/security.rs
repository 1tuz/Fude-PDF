//! Password handling. The session keeps passwords in memory only; they are never
//! written into the command log that could be persisted.
use std::collections::BTreeMap;
use std::sync::Arc;

use fude_core::Security;
use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::{EncryptionState, EncryptionVersion, Permissions};
use lopdf::Document;

use crate::{PdfError, PdfResult};

/// Keeps the encryption of the source file (same passwords and restrictions) when the
/// user did not ask to change it.
pub fn preserve(doc: &mut Document) -> PdfResult<()> {
    if let Some(state) = doc.encryption_state.take() {
        doc.encrypt(&state)?;
    }
    Ok(())
}

/// Removes the encryption of the loaded file or applies AES-256 with new passwords.
/// `key` is 32 bytes of entropy from the interface.
pub fn apply(doc: &mut Document, security: &Security, key: &[u8]) -> PdfResult<()> {
    doc.encryption_state = None;
    doc.trailer.remove(b"Encrypt");
    let user = security.user.as_deref().unwrap_or("");
    let owner = security.owner.as_deref().unwrap_or("");
    if user.is_empty() && owner.is_empty() {
        return Ok(());
    }
    if key.len() < 32 {
        return Err(PdfError::new("internal", "Не хватает случайных данных для шифрования"));
    }
    let permissions = if security.permissions == 0 { Permissions::all() } else { Permissions::from_bits_retain(u64::from(security.permissions)) };
    let filters: BTreeMap<Vec<u8>, Arc<dyn CryptFilter>> = BTreeMap::from([(b"StdCF".to_vec(), Arc::new(Aes256CryptFilter) as Arc<dyn CryptFilter>)]);
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: filters,
        file_encryption_key: &key[..32],
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: owner,
        user_password: user,
        permissions,
    })
    .map_err(|_| PdfError::new("unsupported", "Не удалось настроить шифрование документа"))?;
    doc.encrypt(&state).map_err(|_| PdfError::new("unsupported", "Не удалось зашифровать документ"))
}

/// Permission bits as PDF `/P` flags from simple yes/no choices.
pub fn permission_bits(print: bool, copy: bool, modify: bool, annotate: bool) -> u32 {
    let mut bits = 0xFFFF_FFFCu32;
    for (allowed, bit) in [(print, 1 << 2), (copy, 1 << 4), (modify, 1 << 3), (annotate, 1 << 5), (true, 1 << 9), (true, 1 << 6), (true, 1 << 7)] {
        if allowed {
            bits |= bit;
        } else {
            bits &= !bit;
        }
    }
    bits
}
