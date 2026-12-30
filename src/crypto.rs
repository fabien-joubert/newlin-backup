use crate::{
    Id, invalid,
    record::{array, encode},
};
use libsodium_rs::{
    crypto_aead::xchacha20poly1305 as aead, crypto_generichash as gh, crypto_kdf,
    crypto_sign as sig, random,
};
use std::io::{self, Result};
use zeroize::Zeroizing;

pub type Key = Zeroizing<Id>;

/// Root material is neither copyable nor printable. Export explicitly for escrow.
pub(crate) struct Secret(Key);
impl Secret {
    pub fn new(seed: &Id) -> Result<Self> {
        init()?;
        Ok(Self(Zeroizing::new(*seed)))
    }
    pub fn generate() -> Result<Self> {
        init()?;
        Ok(Self(Zeroizing::new(random_id())))
    }
    pub fn expose(&self) -> &Id {
        &self.0
    }
    pub fn derive(&self, ctx: &[u8; 8]) -> Result<Key> {
        let k = crypto_kdf::Key::from_slice(self.0.as_ref()).map_err(failure)?;
        let b = Zeroizing::new(crypto_kdf::derive_from_key(32, 1, ctx, &k).map_err(failure)?);
        Ok(Zeroizing::new(array(&b)?))
    }
}
/// Owner-wide decryption capability. Does not contain the publication seed.
pub struct ViewKey {
    pub(crate) repository: Id,
    pub(crate) seed: Secret,
}
impl ViewKey {
    pub(crate) fn chunk_seed(&self) -> Result<u64> {
        Ok(u64::from_be_bytes(array(&self.derive(b"GEARSEED")?[..8])?))
    }
    pub(crate) fn derive(&self, ctx: &[u8; 8]) -> Result<Key> {
        self.seed.derive(ctx)
    }
    /// Bind a fixed read seed to a supplied identity in O(1). Repository access is checked when
    /// used.
    pub fn from_secret(repository: Id, seed: &Id) -> Result<Self> {
        Ok(Self {
            repository,
            seed: Secret::new(seed)?,
        })
    }
    /// Borrow the repository-wide reading seed in O(1). Keep it confidential.
    pub fn secret(&self) -> &Id {
        self.seed.expose()
    }
    /// Copy the bound public repository ID in O(1) without contacting storage.
    pub fn repository(&self) -> Id {
        self.repository
    }
}
/// A 32-byte BLAKE2b digest of the complete plaintext.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Digest(pub [u8; 32]);
impl Digest {
    /// Compute the unkeyed 32-byte BLAKE2b content digest. O(bytes) time and O(1) auxiliary
    /// space. This alone proves no authorship.
    pub fn of(bytes: &[u8]) -> Result<Self> {
        init()?;
        Ok(Self(hash(bytes, None)?))
    }
}
pub type Plain = Zeroizing<Vec<u8>>;

pub fn failure(_: libsodium_rs::SodiumError) -> io::Error {
    invalid("cryptographic operation failed")
}
pub fn init() -> Result<()> {
    libsodium_rs::ensure_init().map_err(failure)
}
pub fn random_id() -> Id {
    let mut b = [0; 32];
    random::fill_bytes(&mut b);
    b
}
pub fn hash(data: &[u8], key: Option<&[u8]>) -> Result<Id> {
    array(&gh::generichash(data, key, 32).map_err(failure)?)
}

pub fn seal(key: &Id, aad: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let nonce = aead::Nonce::generate();
    let mut result = nonce.as_bytes().to_vec();
    let key = aead::Key::from_bytes(key).map_err(failure)?;
    result.extend(aead::encrypt(data, Some(aad), &nonce, &key).map_err(failure)?);
    Ok(result)
}
pub fn open(key: &Id, aad: &[u8], bytes: &[u8]) -> Result<Plain> {
    let (n, c) = bytes
        .split_at_checked(24)
        .ok_or_else(|| invalid("missing nonce"))?;
    let nonce = aead::Nonce::from_bytes(array(n)?);
    let key = aead::Key::from_bytes(key).map_err(failure)?;
    aead::decrypt(c, Some(aad), &nonce, &key)
        .map(Zeroizing::new)
        .map_err(failure)
}
pub fn verify(pk: &Id, body: &[u8], signature: &[u8]) -> Result<()> {
    let public = sig::PublicKey::from_bytes(pk).map_err(failure)?;
    if !sig::verify_detached(&array(signature)?, body, &public) {
        return Err(invalid("invalid signature"));
    }
    Ok(())
}
/// A unique high-entropy secret per repository. Keep its backup outside the store.
pub struct Owner(Secret);
impl Owner {
    /// Draw a fresh 32-byte signing and decryption seed from the system-backed generator. O(1).
    /// Preserve it outside the repository.
    pub fn generate() -> Result<Self> {
        Ok(Self(Secret::generate()?))
    }
    /// Restore a randomly generated secret. Never pass a password or a content hash.
    /// Copy a fixed seed into zeroizing storage in O(1). Opening validates the repository
    /// binding.
    pub fn from_secret(secret: &Id) -> Result<Self> {
        Ok(Self(Secret::new(secret)?))
    }
    /// Explicitly borrow the full owner seed in O(1). Anyone with these bytes can read and sign.
    pub fn secret(&self) -> &Id {
        self.0.expose()
    }
    /// Derive a separate owner-wide reading secret and bind the public identity. O(1) fixed-size
    /// key work. The result cannot publish.
    pub fn view_key(&self) -> Result<ViewKey> {
        Ok(ViewKey {
            repository: self.identity()?,
            seed: Secret(self.0.derive(b"VIEWKEY2")?),
        })
    }
    pub(crate) fn derive(&self, ctx: &[u8; 8]) -> Result<Key> {
        self.0.derive(ctx)
    }
    fn signing(&self) -> Result<sig::KeyPair> {
        sig::KeyPair::from_seed(self.derive(b"SIGKEY01")?.as_ref()).map_err(failure)
    }
    /// Derive the Ed25519 verification key deterministically from the owner seed. O(1), no I/O.
    pub fn identity(&self) -> Result<Id> {
        Ok(*self.signing()?.public_key.as_bytes())
    }
    pub(crate) fn sign(&self, body: &[u8]) -> Result<Vec<u8>> {
        let signature = sig::sign_detached(body, &self.signing()?.secret_key).map_err(failure)?;
        Ok(encode(2, &[body, &signature]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separated_authority() -> Result<()> {
        let owner = Owner::generate()?;
        let key = owner.view_key()?;
        assert_ne!(key.secret(), owner.secret());
        assert_ne!(
            Owner::from_secret(key.secret())?.identity()?,
            owner.identity()?
        );
        assert_eq!(
            *key.seed.derive(b"ROOTKEY2")?,
            *ViewKey::from_secret(key.repository(), key.secret())?
                .seed
                .derive(b"ROOTKEY2")?
        );
        Ok(())
    }
    #[test]
    fn vectors() -> Result<()> {
        init()?;
        assert_eq!(
            libsodium_rs::utils::bin2hex(&hash(b"", None)?),
            "0e5751c026e543b2e8ab2eb06099daa1d1e5df47778f7787faab45cdf12fe3a8"
        );
        // RFC 8032, section 7.1, empty message.
        let key = sig::KeyPair::from_seed(
            &libsodium_rs::utils::hex2bin(
                "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            )
            .unwrap(),
        )
        .unwrap();
        let signature = sig::sign_detached(b"", &key.secret_key).unwrap();
        assert_eq!(
            libsodium_rs::utils::bin2hex(&signature),
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        );
        Ok(())
    }
    #[test]
    fn integrity() -> Result<()> {
        let owner = Owner::generate()?;
        let k = owner.derive(b"TESTKEY1")?;
        let mut bytes = seal(&k, b"kind", b"data")?;
        assert_eq!(&*open(&k, b"kind", &bytes)?, b"data");
        assert!(open(&k, b"other", &bytes).is_err());
        assert!(open(&*owner.derive(b"TESTKEY2")?, b"kind", &bytes).is_err());
        bytes[29] ^= 1;
        assert!(open(&k, b"kind", &bytes).is_err());
        Ok(())
    }
}
