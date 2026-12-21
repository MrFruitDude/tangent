//! WebAuthn (Level 2) relying-party checks for passkeys (SEC-03), written against the spec:
//! https://www.w3.org/TR/webauthn-2/#sctn-registering-a-new-credential and
//! https://www.w3.org/TR/webauthn-2/#sctn-verifying-assertion.
//!
//! Tangent asks for no attestation (`attestation: "none"`), so it trusts the credential public
//! key the browser hands over and does not check attestation statements. Supported keys: ES256
//! (P-256, what platform authenticators and password managers use) and RS256.

use super::cbor::{self, Cbor};
use base64::Engine;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

pub const ES256: i64 = -7;
pub const RS256: i64 = -257;

const UP: u8 = 0x01;
const UV: u8 = 0x04;
const AT: u8 = 0x40;
const ED: u8 = 0x80;

/// Who credentials are bound to: the server's host name (the RP ID) and the exact origin the
/// browser reports (`https://tangent.example.com`).
#[derive(Clone, Debug)]
pub struct RelyingParty {
    pub id: String,
    pub origin: String,
    pub name: String,
}

impl RelyingParty {
    /// From the server's public base URL (`TANGENT_PUBLIC_URL`).
    pub fn from_base(base: &str, name: &str) -> Option<RelyingParty> {
        let (scheme, rest) = base.split_once("://")?;
        let authority = rest.split('/').next()?.to_ascii_lowercase();
        let host = if authority.starts_with('[') { authority.split(']').next()?.trim_start_matches('[').to_string() } else { authority.split(':').next()?.to_string() };
        if host.is_empty() {
            return None;
        }
        Some(RelyingParty { id: host, origin: format!("{}://{authority}", scheme.to_ascii_lowercase()), name: name.to_string() })
    }
}

pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    URL_SAFE_NO_PAD.decode(s).or_else(|_| URL_SAFE.decode(s)).ok()
}

/// A credential that passed registration.
#[derive(Clone, Debug)]
pub struct Registered {
    pub credential_id: Vec<u8>,
    /// The COSE_Key as the authenticator sent it.
    pub public_key: Vec<u8>,
    pub alg: i64,
    pub sign_count: u32,
    pub user_verified: bool,
    pub aaguid: [u8; 16],
}

struct AuthData<'a> {
    flags: u8,
    sign_count: u32,
    attested: Option<(&'a [u8], &'a [u8], &'a [u8])>,
}

fn parse_auth_data<'a>(rp: &RelyingParty, data: &'a [u8]) -> Result<AuthData<'a>, String> {
    if data.len() < 37 {
        return Err("authenticator data is too short".into());
    }
    if data[..32] != Sha256::digest(rp.id.as_bytes())[..] {
        return Err(format!("the passkey belongs to a different site than {}", rp.id));
    }
    let flags = data[32];
    let sign_count = u32::from_be_bytes(data[33..37].try_into().unwrap());
    let mut attested = None;
    let mut pos = 37;
    if flags & AT != 0 {
        if data.len() < pos + 18 {
            return Err("attested credential data is too short".into());
        }
        let aaguid = &data[pos..pos + 16];
        let len = u16::from_be_bytes([data[pos + 16], data[pos + 17]]) as usize;
        pos += 18;
        let id = data.get(pos..pos + len).ok_or("credential id runs past the data")?;
        pos += len;
        let (_, used) = cbor::decode(&data[pos..]).map_err(|e| format!("credential public key: {e}"))?;
        let key = &data[pos..pos + used];
        pos += used;
        attested = Some((aaguid, id, key));
    }
    if flags & ED != 0 {
        let (_, used) = cbor::decode(&data[pos..]).map_err(|e| format!("extensions: {e}"))?;
        pos += used;
    }
    if pos != data.len() {
        return Err("unexpected bytes after the authenticator data".into());
    }
    Ok(AuthData { flags, sign_count, attested })
}

fn check_client_data(rp: &RelyingParty, raw: &[u8], kind: &str, challenge: &[u8]) -> Result<(), String> {
    let v: serde_json::Value = serde_json::from_slice(raw).map_err(|_| "clientDataJSON is not JSON".to_string())?;
    if v["type"] != kind {
        return Err(format!("clientDataJSON type is not {kind}"));
    }
    let got = v["challenge"].as_str().and_then(unb64).ok_or("clientDataJSON has no challenge")?;
    if got != challenge {
        return Err("the challenge does not match; start again".into());
    }
    if v["origin"].as_str() != Some(rp.origin.as_str()) {
        return Err(format!("the passkey was used on {}, not {}", v["origin"].as_str().unwrap_or("an unknown origin"), rp.origin));
    }
    if v["crossOrigin"].as_bool() == Some(true) {
        return Err("cross-origin passkey use is not accepted".into());
    }
    Ok(())
}

/// The algorithm of a COSE key Tangent can verify with, or an error.
pub fn key_alg(cose: &[u8]) -> Result<i64, String> {
    let (k, _) = cbor::decode(cose).map_err(|e| format!("public key: {e}"))?;
    let alg = k.get_int(3).and_then(Cbor::as_int).ok_or("public key has no algorithm")? as i64;
    match (k.get_int(1).and_then(Cbor::as_int), alg) {
        (Some(2), ES256) if k.get_int(-1).and_then(Cbor::as_int) == Some(1) => {
            let x = k.get_int(-2).and_then(Cbor::as_bytes).ok_or("EC key without x")?;
            let y = k.get_int(-3).and_then(Cbor::as_bytes).ok_or("EC key without y")?;
            if x.len() != 32 || y.len() != 32 {
                return Err("EC key coordinates are not 32 bytes".into());
            }
            Ok(ES256)
        }
        (Some(3), RS256) => {
            k.get_int(-1).and_then(Cbor::as_bytes).ok_or("RSA key without n")?;
            k.get_int(-2).and_then(Cbor::as_bytes).ok_or("RSA key without e")?;
            Ok(RS256)
        }
        _ => Err("unsupported passkey algorithm (Tangent accepts ES256 and RS256)".into()),
    }
}

fn verify_signature(cose: &[u8], message: &[u8], signature: &[u8]) -> Result<(), String> {
    let (k, _) = cbor::decode(cose).map_err(|e| format!("public key: {e}"))?;
    let ok = match key_alg(cose)? {
        ES256 => {
            let mut point = vec![0x04];
            point.extend(k.get_int(-2).and_then(Cbor::as_bytes).unwrap_or_default());
            point.extend(k.get_int(-3).and_then(Cbor::as_bytes).unwrap_or_default());
            ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, point).verify(message, signature).is_ok()
        }
        _ => {
            let n = k.get_int(-1).and_then(Cbor::as_bytes).unwrap_or_default();
            let e = k.get_int(-2).and_then(Cbor::as_bytes).unwrap_or_default();
            ring::signature::RsaPublicKeyComponents { n, e }.verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, message, signature).is_ok()
        }
    };
    if ok { Ok(()) } else { Err("the passkey's signature does not verify".into()) }
}

/// Registration: the browser's `clientDataJSON` and `attestationObject` for `challenge`.
pub fn verify_registration(rp: &RelyingParty, challenge: &[u8], client_data: &[u8], attestation_object: &[u8], require_uv: bool) -> Result<Registered, String> {
    check_client_data(rp, client_data, "webauthn.create", challenge)?;
    let (att, _) = cbor::decode(attestation_object).map_err(|e| format!("attestationObject: {e}"))?;
    att.get_text("fmt").and_then(Cbor::as_text).ok_or("attestationObject has no fmt")?;
    let auth_data = att.get_text("authData").and_then(Cbor::as_bytes).ok_or("attestationObject has no authData")?;
    let ad = parse_auth_data(rp, auth_data)?;
    if ad.flags & UP == 0 {
        return Err("the authenticator did not confirm user presence".into());
    }
    if require_uv && ad.flags & UV == 0 {
        return Err("the authenticator did not verify the user".into());
    }
    let (aaguid, id, key) = ad.attested.ok_or("no credential in the attestation")?;
    if id.is_empty() || id.len() > 1023 {
        return Err("credential id has a bad length".into());
    }
    let alg = key_alg(key)?;
    Ok(Registered { credential_id: id.to_vec(), public_key: key.to_vec(), alg, sign_count: ad.sign_count, user_verified: ad.flags & UV != 0, aaguid: aaguid.try_into().unwrap() })
}

/// Sign-in: checks the assertion for `challenge` against the stored key and counter, and
/// returns the new signature counter.
pub fn verify_assertion(
    rp: &RelyingParty,
    challenge: &[u8],
    client_data: &[u8],
    authenticator_data: &[u8],
    signature: &[u8],
    public_key: &[u8],
    stored_count: u32,
    require_uv: bool,
) -> Result<u32, String> {
    check_client_data(rp, client_data, "webauthn.get", challenge)?;
    let ad = parse_auth_data(rp, authenticator_data)?;
    if ad.flags & UP == 0 {
        return Err("the authenticator did not confirm user presence".into());
    }
    if require_uv && ad.flags & UV == 0 {
        return Err("the authenticator did not verify the user".into());
    }
    let mut message = authenticator_data.to_vec();
    message.extend(Sha256::digest(client_data));
    verify_signature(public_key, &message, signature)?;
    // A counter that does not go up when both sides count means a cloned authenticator.
    if (ad.sign_count != 0 || stored_count != 0) && ad.sign_count <= stored_count {
        return Err("the passkey's counter went backwards; it may have been copied".into());
    }
    Ok(ad.sign_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relying_party_from_base_url() {
        let rp = RelyingParty::from_base("https://Tangent.Example.com/", "Acme").unwrap();
        assert_eq!((rp.id.as_str(), rp.origin.as_str()), ("tangent.example.com", "https://tangent.example.com"));
        let local = RelyingParty::from_base("http://localhost:7878", "T").unwrap();
        assert_eq!((local.id.as_str(), local.origin.as_str()), ("localhost", "http://localhost:7878"));
    }
}
