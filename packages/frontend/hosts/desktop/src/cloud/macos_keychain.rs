//! The credential cipher of the macOS Keychain.
//!
//! The Keychain keeps one generic-password item for each data directory: service
//! `app.affine.pro.desktop-credential-key`, account `v1|<installation ID>`. Its data is a
//! random 256-bit AES key and a random 256-bit HMAC key. A sealed record is
//! `[2] ‖ IV ‖ AES-256-CBC ciphertext ‖ HMAC-SHA-256 tag`; the tag covers the version, the
//! record ID, the IV, and the ciphertext, so a record opens only under its own ID and unchanged.
//!
//! Only `errSecItemNotFound` means that the key does not exist. Every other Keychain failure
//! is `VaultError::TemporarilyUnavailable`: the cipher never makes a new key over a key that it
//! cannot read, so the account stays signed in. `VaultError::Storage` means that the record can
//! never open: the key is missing or damaged, or the record fails its tag.

use std::{
    ffi::c_void,
    sync::{Mutex, PoisonError},
};

use affine_client::auth::{VaultError, VaultResult};
use affine_desktop::cloud::DesktopCredentialCipher;

type CFTypeRef = *const c_void;
type OSStatus = i32;

const VERSION: u8 = 2;
const IV_BYTES: usize = 16;
const KEY_BYTES: usize = 32;
const TAG_BYTES: usize = 32;
const BLOCK_BYTES: usize = 16;
const SERVICE: &str = "app.affine.pro.desktop-credential-key";

const ERR_SEC_SUCCESS: OSStatus = 0;
const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;
const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFBooleanTrue: CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFStringCreateWithBytes(
        allocator: CFTypeRef,
        bytes: *const u8,
        count: isize,
        encoding: u32,
        external: bool,
    ) -> CFTypeRef;
    fn CFDataCreate(allocator: CFTypeRef, bytes: *const u8, length: isize) -> CFTypeRef;
    fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
    fn CFDataGetLength(data: CFTypeRef) -> isize;
    fn CFGetTypeID(object: CFTypeRef) -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFRelease(object: CFTypeRef);
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: CFTypeRef;
    static kSecClassGenericPassword: CFTypeRef;
    static kSecAttrService: CFTypeRef;
    static kSecAttrAccount: CFTypeRef;
    static kSecAttrLabel: CFTypeRef;
    static kSecReturnData: CFTypeRef;
    static kSecMatchLimit: CFTypeRef;
    static kSecMatchLimitOne: CFTypeRef;
    static kSecValueData: CFTypeRef;
    static kSecRandomDefault: CFTypeRef;
    fn SecItemCopyMatching(query: CFTypeRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemAdd(attributes: CFTypeRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecRandomCopyBytes(random: CFTypeRef, count: usize, bytes: *mut u8) -> i32;
}

#[link(name = "System")]
unsafe extern "C" {
    fn CCCrypt(
        op: u32,
        algorithm: u32,
        options: u32,
        key: *const u8,
        key_length: usize,
        iv: *const u8,
        data_in: *const u8,
        data_in_length: usize,
        data_out: *mut u8,
        data_out_available: usize,
        data_out_moved: *mut usize,
    ) -> i32;
    fn CCHmac(
        algorithm: u32,
        key: *const u8,
        key_length: usize,
        data: *const u8,
        data_length: usize,
        mac_out: *mut u8,
    );
}

const CC_ENCRYPT: u32 = 0;
const CC_DECRYPT: u32 = 1;
const CC_AES: u32 = 0;
const CC_PKCS7_PADDING: u32 = 1;
const CC_HMAC_SHA256: u32 = 2;
const CF_UTF8: u32 = 0x0800_0100;

/// The keys of the data directory.
#[derive(Clone)]
struct Keys {
    cipher: [u8; KEY_BYTES],
    mac: [u8; KEY_BYTES],
}

impl Keys {
    fn from_bytes(bytes: &[u8]) -> VaultResult<Self> {
        if bytes.len() != 2 * KEY_BYTES {
            return Err(storage("the credential key in the Keychain is damaged"));
        }
        let (cipher, mac) = bytes.split_at(KEY_BYTES);
        Ok(Self {
            cipher: cipher.try_into().map_err(storage)?,
            mac: mac.try_into().map_err(storage)?,
        })
    }
}

pub struct KeychainCipher {
    account: String,
    keys: Mutex<Option<Keys>>,
}

impl KeychainCipher {
    pub fn new(installation_id: &str) -> Self {
        Self {
            account: format!("v1|{installation_id}"),
            keys: Mutex::new(None),
        }
    }

    /// The keys of the data directory. `create` makes them when the Keychain has no item.
    fn keys(&self, create: bool) -> VaultResult<Keys> {
        let mut cached = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(keys) = cached.as_ref() {
            return Ok(keys.clone());
        }
        let bytes = match read_item(&self.account) {
            Ok(bytes) => bytes,
            Err(VaultError::NotFound) if create => {
                let fresh = random(2 * KEY_BYTES)?;
                match add_item(&self.account, &fresh) {
                    // Another process of this data directory added its key first.
                    Err(VaultError::GenerationConflict { .. }) => read_item(&self.account)?,
                    added => added.map(|()| fresh)?,
                }
            }
            Err(VaultError::NotFound) => {
                return Err(storage("the credential key is not in the Keychain"));
            }
            Err(error) => return Err(error),
        };
        let keys = Keys::from_bytes(&bytes)?;
        *cached = Some(keys.clone());
        Ok(keys)
    }
}

impl DesktopCredentialCipher for KeychainCipher {
    fn seal(&self, record_id: &str, bytes: &[u8]) -> VaultResult<Vec<u8>> {
        let keys = self.keys(true)?;
        let mut iv = [0u8; IV_BYTES];
        iv.copy_from_slice(&random(IV_BYTES)?);
        seal_with(&keys, &iv, record_id, bytes)
    }

    fn open(&self, record_id: &str, sealed: &[u8]) -> VaultResult<Vec<u8>> {
        open_with(&self.keys(false)?, record_id, sealed)
    }
}

fn storage(error: impl std::fmt::Display) -> VaultError {
    VaultError::Storage(error.to_string())
}

fn damaged() -> VaultError {
    storage("damaged credential record")
}

/// The vault error of a Keychain status. Only `errSecItemNotFound` says that the key does not
/// exist; every other failure can pass (a locked Keychain, a prompt, a dark wake, a status this
/// code does not know), so it keeps the account signed in.
fn status_error(status: OSStatus) -> VaultError {
    match status {
        ERR_SEC_ITEM_NOT_FOUND => VaultError::NotFound,
        ERR_SEC_DUPLICATE_ITEM => VaultError::GenerationConflict { current: None },
        _ => VaultError::TemporarilyUnavailable,
    }
}

fn tag(keys: &Keys, record_id: &str, iv: &[u8], ciphertext: &[u8]) -> [u8; TAG_BYTES] {
    let mut message = Vec::with_capacity(9 + record_id.len() + iv.len() + ciphertext.len());
    message.push(VERSION);
    message.extend_from_slice(&(record_id.len() as u64).to_le_bytes());
    message.extend_from_slice(record_id.as_bytes());
    message.extend_from_slice(iv);
    message.extend_from_slice(ciphertext);
    let mut mac = [0u8; TAG_BYTES];
    // SAFETY: the key and the message outlive the call, and `mac` holds a SHA-256 digest.
    unsafe {
        CCHmac(
            CC_HMAC_SHA256,
            keys.mac.as_ptr(),
            KEY_BYTES,
            message.as_ptr(),
            message.len(),
            mac.as_mut_ptr(),
        );
    }
    mac
}

fn aes(op: u32, keys: &Keys, iv: &[u8; IV_BYTES], input: &[u8]) -> VaultResult<Vec<u8>> {
    let mut output = vec![0u8; input.len() + BLOCK_BYTES];
    let mut moved = 0usize;
    // SAFETY: every buffer has the length that the call gets, and `output` has room for one
    // more block of padding.
    let status = unsafe {
        CCCrypt(
            op,
            CC_AES,
            CC_PKCS7_PADDING,
            keys.cipher.as_ptr(),
            KEY_BYTES,
            iv.as_ptr(),
            input.as_ptr(),
            input.len(),
            output.as_mut_ptr(),
            output.len(),
            &mut moved,
        )
    };
    if status != 0 {
        return Err(damaged());
    }
    output.truncate(moved);
    Ok(output)
}

fn seal_with(
    keys: &Keys,
    iv: &[u8; IV_BYTES],
    record_id: &str,
    bytes: &[u8],
) -> VaultResult<Vec<u8>> {
    let ciphertext = aes(CC_ENCRYPT, keys, iv, bytes)?;
    let mut sealed = Vec::with_capacity(1 + IV_BYTES + ciphertext.len() + TAG_BYTES);
    sealed.push(VERSION);
    sealed.extend_from_slice(iv);
    sealed.extend_from_slice(&ciphertext);
    sealed.extend_from_slice(&tag(keys, record_id, iv, &ciphertext));
    Ok(sealed)
}

fn open_with(keys: &Keys, record_id: &str, sealed: &[u8]) -> VaultResult<Vec<u8>> {
    let (&version, rest) = sealed.split_first().ok_or_else(damaged)?;
    if version != VERSION || rest.len() < IV_BYTES + BLOCK_BYTES + TAG_BYTES {
        return Err(damaged());
    }
    let (iv, rest) = rest.split_at(IV_BYTES);
    let (ciphertext, stored) = rest.split_at(rest.len() - TAG_BYTES);
    let expected = tag(keys, record_id, iv, ciphertext);
    // Compare in constant time.
    if stored
        .iter()
        .zip(expected)
        .fold(0u8, |diff, (a, b)| diff | (a ^ b))
        != 0
    {
        return Err(damaged());
    }
    aes(
        CC_DECRYPT,
        keys,
        iv.try_into().map_err(storage)?,
        ciphertext,
    )
}

fn random(count: usize) -> VaultResult<Vec<u8>> {
    let mut bytes = vec![0u8; count];
    // SAFETY: `bytes` has `count` bytes.
    match unsafe { SecRandomCopyBytes(kSecRandomDefault, count, bytes.as_mut_ptr()) } {
        0 => Ok(bytes),
        _ => Err(storage("the system random source failed")),
    }
}

/// A Core Foundation object that this code owns.
struct Cf(CFTypeRef);

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self` owns one reference.
            unsafe { CFRelease(self.0) }
        }
    }
}

fn cf_string(text: &str) -> Cf {
    // SAFETY: the bytes are UTF-8 and outlive the call, which copies them.
    Cf(unsafe {
        CFStringCreateWithBytes(
            std::ptr::null(),
            text.as_ptr(),
            text.len() as isize,
            CF_UTF8,
            false,
        )
    })
}

fn cf_data(bytes: &[u8]) -> Cf {
    // SAFETY: the bytes outlive the call, which copies them.
    Cf(unsafe { CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize) })
}

fn dictionary(pairs: &[(CFTypeRef, CFTypeRef)]) -> Cf {
    let keys: Vec<_> = pairs.iter().map(|(key, _)| *key).collect();
    let values: Vec<_> = pairs.iter().map(|(_, value)| *value).collect();
    // SAFETY: the keys and values are live Core Foundation objects, which the dictionary
    // retains with the standard callbacks.
    Cf(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            pairs.len() as isize,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        )
    })
}

fn read_item(account: &str) -> VaultResult<Vec<u8>> {
    let (service, account) = (cf_string(SERVICE), cf_string(account));
    // SAFETY: the constants are live for the process, and the query is a dictionary; a found
    // item is one `CFData`, which this code then owns.
    unsafe {
        let query = dictionary(&[
            (kSecClass, kSecClassGenericPassword),
            (kSecAttrService, service.0),
            (kSecAttrAccount, account.0),
            (kSecReturnData, kCFBooleanTrue),
            (kSecMatchLimit, kSecMatchLimitOne),
        ]);
        let mut result: CFTypeRef = std::ptr::null();
        let status = SecItemCopyMatching(query.0, &mut result);
        let result = Cf(result);
        if status != ERR_SEC_SUCCESS {
            return Err(status_error(status));
        }
        if result.0.is_null() || CFGetTypeID(result.0) != CFDataGetTypeID() {
            return Err(storage("the credential key in the Keychain is damaged"));
        }
        let (bytes, length) = (CFDataGetBytePtr(result.0), CFDataGetLength(result.0));
        if bytes.is_null() || length != (2 * KEY_BYTES) as isize {
            return Err(storage("the credential key in the Keychain is damaged"));
        }
        Ok(std::slice::from_raw_parts(bytes, 2 * KEY_BYTES).to_vec())
    }
}

fn add_item(account: &str, key: &[u8]) -> VaultResult<()> {
    let (service, account, data, label) = (
        cf_string(SERVICE),
        cf_string(account),
        cf_data(key),
        cf_string("AFFiNE credential key"),
    );
    // SAFETY: the constants are live for the process, and the attributes are a dictionary.
    let status = unsafe {
        let attributes = dictionary(&[
            (kSecClass, kSecClassGenericPassword),
            (kSecAttrService, service.0),
            (kSecAttrAccount, account.0),
            (kSecAttrLabel, label.0),
            (kSecValueData, data.0),
        ]);
        SecItemAdd(attributes.0, std::ptr::null_mut())
    };
    match status {
        ERR_SEC_SUCCESS => Ok(()),
        status => Err(status_error(status)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(seed: u8) -> Keys {
        Keys {
            cipher: [seed; KEY_BYTES],
            mac: [seed.wrapping_add(1); KEY_BYTES],
        }
    }

    #[test]
    fn a_record_opens_only_with_its_keys_under_its_own_id_and_unchanged() {
        let iv = [7u8; IV_BYTES];
        let secret = br#"{"tokens":{"access":"a","refresh":"r"}}"#;
        let sealed = seal_with(&keys(1), &iv, "a", secret).expect("seal");
        assert!(
            !sealed.windows(6).any(|window| window == b"tokens"),
            "the sealed record holds plain text"
        );
        assert_eq!(open_with(&keys(1), "a", &sealed).expect("open"), secret);
        let mut flipped = sealed.clone();
        flipped[1 + IV_BYTES] ^= 1;
        let mut versioned = sealed.clone();
        versioned[0] = 1;
        let mut tagged = sealed.clone();
        if let Some(last) = tagged.last_mut() {
            *last ^= 1;
        }
        for (case, keys, id, bytes) in [
            ("other ID", keys(1), "b", sealed.as_slice()),
            ("other keys", keys(3), "a", sealed.as_slice()),
            ("changed ciphertext", keys(1), "a", flipped.as_slice()),
            ("changed tag", keys(1), "a", tagged.as_slice()),
            ("older version", keys(1), "a", versioned.as_slice()),
            ("cut short", keys(1), "a", &sealed[..40]),
            ("empty", keys(1), "a", &[][..]),
        ] {
            assert!(
                matches!(open_with(&keys, id, bytes), Err(VaultError::Storage(_))),
                "{case}"
            );
        }
    }

    #[test]
    fn only_a_missing_key_item_is_not_found_and_other_keychain_failures_pass() {
        for (status, expected) in [
            (-25300, VaultError::NotFound),
            (-25299, VaultError::GenerationConflict { current: None }),
            // Interaction not allowed, authorization failed, no default keychain, not
            // available, user canceled, interaction required, dark wake, missing entitlement.
            (-25308, VaultError::TemporarilyUnavailable),
            (-25293, VaultError::TemporarilyUnavailable),
            (-25307, VaultError::TemporarilyUnavailable),
            (-25291, VaultError::TemporarilyUnavailable),
            (-128, VaultError::TemporarilyUnavailable),
            (-25315, VaultError::TemporarilyUnavailable),
            (-25320, VaultError::TemporarilyUnavailable),
            (-34018, VaultError::TemporarilyUnavailable),
        ] {
            assert_eq!(status_error(status), expected, "{status}");
        }
    }
}
