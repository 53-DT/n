//! Crypto primitives for NTLM and SMB signing.
use aes::Aes128;
use cmac::Cmac;
use cmac::Mac as _;
use hmac::{Hmac, Mac as _};
use md4::{Digest as _, Md4};
use md5::Md5;
use sha2::Sha256;

pub fn md4_of(data: &[u8]) -> Vec<u8> {
    let mut h = Md4::new();
    h.update(data);
    h.finalize().to_vec()
}

pub fn md5_of(parts: &[&[u8]]) -> Vec<u8> {
    use md5::Digest as _;
    let mut h = Md5::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().to_vec()
}

pub fn hmac_md5(key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut m = Hmac::<Md5>::new_from_slice(key).expect("hmac key");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().to_vec()
}

pub fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("hmac key");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().to_vec()
}

pub fn aes_cmac(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut m = Cmac::<Aes128>::new_from_slice(key).expect("cmac key");
    m.update(msg);
    m.finalize().into_bytes().to_vec()
}

/// SP800-108 counter-mode KDF with HMAC-SHA256, 128-bit output (MS-SMB2 3.1.4.2)
pub fn kdf(key: &[u8], label: &[u8], context: &[u8]) -> Vec<u8> {
    let out = hmac_sha256(key, &[&[0, 0, 0, 1], label, &[0], context, &[0, 0, 0, 128]]);
    out[..16].to_vec()
}
