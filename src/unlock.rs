//! The unlock record lives inside the signed genesis, so a repository can
//! never be initialized with a key file belonging to a different publication.
use crate::{
    crypto::{self, Key},
    record::{array, decode, encode},
    *,
};
use libsodium_rs::crypto_pwhash as pwhash;
use zeroize::Zeroizing;

/// The original key or password bytes that unlock a repository. Pass S3 credentials to the store separately.
/// Generate a fresh key with `Owner::generate` and retain it before initialization.
#[derive(Clone, Copy)]
pub enum Credentials<'a> {
    Key(&'a Id),
    Password(&'a [u8]),
}

fn password_key(password: &[u8], salt: &[u8]) -> Result<Key> {
    if password.is_empty() || salt.len() != pwhash::SALTBYTES {
        return Err(invalid("invalid password or salt length"));
    }
    // V3 fixes the profile. Never allocate according to untrusted header fields.
    let bytes = Zeroizing::new(
        pwhash::pwhash(
            32,
            password,
            salt,
            3,
            64 * 1024 * 1024,
            pwhash::ALG_ARGON2ID13,
        )
        .map_err(crypto::failure)?,
    );
    Ok(Zeroizing::new(array(&bytes)?))
}

pub(crate) const KEY: &[u8] = &[0];

pub(crate) fn validate(record: &[u8]) -> Result<()> {
    if record != KEY {
        let [salt, envelope] = decode(record, 39)?;
        if salt.len() != pwhash::SALTBYTES || envelope.len() != 72 {
            return Err(invalid("invalid password envelope"));
        }
    }
    Ok(())
}

impl Credentials<'_> {
    pub(crate) fn create(self) -> Result<(Owner, Vec<u8>)> {
        match self {
            Self::Key(key) => Ok((Owner::from_secret(key)?, KEY.to_vec())),
            Self::Password(password) => {
                let owner = Owner::generate()?;
                let mut salt = [0; pwhash::SALTBYTES];
                libsodium_rs::random::fill_bytes(&mut salt);
                let key = password_key(password, &salt)?;
                let aad = encode(39, &[&owner.identity()?, &salt]);
                let wrapped = crypto::seal(&key, &aad, owner.secret())?;
                Ok((owner, encode(39, &[&salt, &wrapped])))
            }
        }
    }
    pub(crate) fn unlock(self, repo: Id, record: &[u8]) -> Result<Owner> {
        let denied = || {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "incorrect repository credentials",
            )
        };
        let owner = match self {
            Self::Key(key) if record == KEY => Owner::from_secret(key)?,
            Self::Password(password) if record != KEY => {
                let [salt, wrapped] = decode(record, 39)?;
                let key = password_key(password, salt)?;
                let aad = encode(39, &[&repo, salt]);
                let plain = crypto::open(&key, &aad, wrapped).map_err(|_| denied())?;
                Owner::from_secret(plain.as_slice().try_into().map_err(|_| denied())?)?
            }
            _ => return Err(denied()),
        };
        if owner.identity()? != repo {
            return Err(denied());
        }
        Ok(owner)
    }
}
