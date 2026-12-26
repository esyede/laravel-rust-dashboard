//! Passkeys (WebAuthn) as a second factor. The relying party is APP_URL's
//! host: the browser binds every passkey to it, so changing the domain
//! orphans existing passkeys. ES256, EdDSA and RS256 keys are accepted;
//! attestation is not requested ("none").

use std::io::Cursor;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use ciborium::Value as Cbor;
use laravel::db::{self, col, values};
use laravel::model::create;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::models::Passkey;
use crate::services::settings::Settings;
use crate::services::two_factor::{self, Account};
use crate::support::sql::write_once;

/// Passkeys of one account at most.
pub const LIMIT: usize = 10;

/// Why a passkey step failed; each is a lang key.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("auth.two_factor.passkey_none")]
    None,
    #[error("auth.two_factor.passkey_failed")]
    Failed,
    #[error("settings.two_factor.passkey_not_found")]
    NotFound,
    #[error("settings.two_factor.passkey_limit")]
    Limit,
    #[error("auth.two_factor.not_enabled")]
    NotEnabled,
}

/// Whether passkeys may be added: 2FA and its passkey switch are on. Like
/// the 2FA switch it hides enrolment only.
pub fn enabled(settings: &Settings) -> bool {
    two_factor::available(settings) && settings.bool("security.passkey_enabled")
}

/// What a ceremony in progress keeps in the session.
#[derive(Serialize, Deserialize)]
pub struct Ceremony {
    challenge: String,
    /// The credential ids the answer may come from (login only).
    #[serde(default)]
    allowed: Vec<String>,
}

/// The stored credential.
#[derive(Serialize, Deserialize)]
struct Record {
    id: String,
    /// The COSE key, base64url.
    public_key: String,
    sign_count: u32,
}

struct RelyingParty {
    id: String,
    origin: String,
}

fn relying_party() -> laravel::Result<RelyingParty> {
    let url = laravel::config().app.url.trim_end_matches('/').to_string();
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| laravel::Error::msg("passkey: APP_URL is not a valid URL"))?;
    let authority = rest.split('/').next().unwrap_or_default();
    let host = authority.rsplit_once(':').map_or(authority, |(host, _)| host);
    if host.is_empty() {
        return Err(laravel::Error::msg("passkey: APP_URL is not a valid URL"));
    }
    Ok(RelyingParty {
        id: host.to_string(),
        origin: format!("{scheme}://{authority}"),
    })
}

fn challenge() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    B64URL.encode(bytes)
}

fn descriptors(passkeys: &[Passkey]) -> Vec<Value> {
    passkeys
        .iter()
        .map(|passkey| json!({ "type": "public-key", "id": passkey.credential_id }))
        .collect()
}

/// The browser's creation options; passkeys add to an armed 2FA only.
pub async fn begin_registration(account: &Account) -> laravel::Result<Result<(Value, Ceremony), Error>> {
    if !account.confirmed() {
        return Ok(Err(Error::NotEnabled));
    }
    let passkeys = account.passkeys().await?;
    if passkeys.len() >= LIMIT {
        return Ok(Err(Error::Limit));
    }
    let rp = relying_party()?;
    let ceremony = Ceremony {
        challenge: challenge(),
        allowed: Vec::new(),
    };
    let handle = format!("{}:{}", account.kind(), account.id());
    let options = json!({ "publicKey": {
        "rp": { "name": Settings::load().await?.string("app.name"), "id": rp.id },
        "user": { "name": account.email(), "displayName": account.email(), "id": B64URL.encode(handle) },
        "challenge": ceremony.challenge,
        "pubKeyCredParams": [
            { "type": "public-key", "alg": -7 },
            { "type": "public-key", "alg": -8 },
            { "type": "public-key", "alg": -257 },
        ],
        "timeout": 300000,
        "excludeCredentials": descriptors(&passkeys),
        "authenticatorSelection": { "residentKey": "preferred", "requireResidentKey": false, "userVerification": "preferred" },
        "attestation": "none",
    }});
    Ok(Ok((options, ceremony)))
}

#[derive(Deserialize)]
struct Answer {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    response: AnswerResponse,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnswerResponse {
    #[serde(rename = "clientDataJSON")]
    client_data_json: String,
    attestation_object: Option<String>,
    authenticator_data: Option<String>,
    signature: Option<String>,
}

fn decode(text: &str) -> Option<Vec<u8>> {
    B64URL.decode(text.trim_end_matches('=')).ok()
}

/// Checks clientDataJSON: the ceremony, the challenge and the origin.
fn check_client_data(raw: &[u8], kind: &str, ceremony: &Ceremony, rp: &RelyingParty) -> Option<()> {
    let data: Value = serde_json::from_slice(raw).ok()?;
    let challenge = data.get("challenge")?.as_str()?.trim_end_matches('=');
    (data.get("type")?.as_str()? == kind
        && challenge == ceremony.challenge
        && data.get("origin")?.as_str()? == rp.origin)
        .then_some(())
}

/// The authenticator data: RP id hash, flags (user present), sign count.
struct AuthData<'a> {
    flags: u8,
    sign_count: u32,
    rest: &'a [u8],
}

fn parse_auth_data<'a>(raw: &'a [u8], rp: &RelyingParty) -> Option<AuthData<'a>> {
    if raw.len() < 37 || raw[..32] != Sha256::digest(rp.id.as_bytes())[..] || raw[32] & 0x01 == 0 {
        return None;
    }
    Some(AuthData {
        flags: raw[32],
        sign_count: u32::from_be_bytes(raw[33..37].try_into().ok()?),
        rest: &raw[37..],
    })
}

/// Verifies the browser's answer and stores the passkey.
pub async fn finish_registration(
    account: &Account,
    ceremony: Option<Ceremony>,
    credential: &str,
    name: &str,
) -> laravel::Result<Result<Passkey, Error>> {
    let rp = relying_party()?;
    let Some(record) = ceremony.and_then(|ceremony| registered(credential, &ceremony, &rp)) else {
        return Ok(Err(Error::Failed));
    };
    let name: String = match name.trim() {
        "" => "Passkey".into(),
        name => name.chars().take(100).collect(),
    };
    let stored = serde_json::to_string(&record)?;
    let (user_id, admin_id) = match account {
        Account::User(user) => (Some(user.id), None),
        Account::Admin(admin) => (None, Some(admin.id)),
    };
    // Re-checked under the account lock: 2FA may have been turned off (and
    // its passkeys deleted) in another tab since the ceremony began, and
    // two finishes at once must not pass the limit.
    db::transaction(async |_| {
        let Some(fresh) = account.locked().await? else {
            return Ok(Err(Error::Failed));
        };
        if !fresh.confirmed() {
            return Ok(Err(Error::NotEnabled));
        }
        if fresh.passkeys().await?.len() >= LIMIT {
            return Ok(Err(Error::Limit));
        }
        if Passkey::first_where(Passkey::credential_id.eq(&record.id))
            .await?
            .is_some()
        {
            return Ok(Err(Error::Failed));
        }
        let created = db::transaction(async |_| {
            create!(Passkey {
                user_id: user_id,
                admin_id: admin_id,
                name: name.clone(),
                credential_id: &record.id,
                credential: stored.clone()
            })
            .await
        })
        .await;
        match created {
            Ok(passkey) => Ok(Ok(passkey)),
            Err(error) if db::is_unique_violation(&error) => Ok(Err(Error::Failed)),
            Err(error) => Err(error),
        }
    })
    .await
}

fn registered(credential: &str, ceremony: &Ceremony, rp: &RelyingParty) -> Option<Record> {
    let answer: Answer = serde_json::from_str(credential).ok()?;
    if answer.kind != "public-key" {
        return None;
    }
    check_client_data(
        &decode(&answer.response.client_data_json)?,
        "webauthn.create",
        ceremony,
        rp,
    )?;
    let object: Cbor =
        ciborium::from_reader(decode(answer.response.attestation_object.as_deref()?)?.as_slice()).ok()?;
    let auth_data = map_get(&object, "authData")?.as_bytes()?.clone();
    let parsed = parse_auth_data(&auth_data, rp)?;
    if parsed.flags & 0x40 == 0 || parsed.rest.len() < 18 {
        return None;
    }
    let id_len = u16::from_be_bytes([parsed.rest[16], parsed.rest[17]]) as usize;
    let id = parsed.rest.get(18..18 + id_len)?;
    let key_bytes = &parsed.rest[18 + id_len..];
    let mut cursor = Cursor::new(key_bytes);
    let key: Cbor = ciborium::from_reader(&mut cursor).ok()?;
    let key_bytes = &key_bytes[..cursor.position() as usize];
    verify_key(&key)?;
    let id = B64URL.encode(id);
    (id == answer.id.trim_end_matches('=')).then(|| Record {
        id,
        public_key: B64URL.encode(key_bytes),
        sign_count: parsed.sign_count,
    })
}

fn map_get<'a>(value: &'a Cbor, key: &str) -> Option<&'a Cbor> {
    value
        .as_map()?
        .iter()
        .find(|(k, _)| k.as_text() == Some(key))
        .map(|(_, v)| v)
}

fn cose(key: &Cbor, label: i64) -> Option<&Cbor> {
    key.as_map()?
        .iter()
        .find(|(k, _)| k.as_integer().and_then(|n| i64::try_from(n).ok()) == Some(label))
        .map(|(_, v)| v)
}

fn cose_int(key: &Cbor, label: i64) -> Option<i64> {
    cose(key, label)?.as_integer().and_then(|n| i64::try_from(n).ok())
}

/// A public key the signatures can be checked with.
enum PublicKey {
    Es256(p256::ecdsa::VerifyingKey),
    EdDsa(ed25519_dalek::VerifyingKey),
    Rs256(rsa::PublicKey),
}

fn verify_key(key: &Cbor) -> Option<PublicKey> {
    match (cose_int(key, 1)?, cose_int(key, 3)?) {
        (2, -7) if cose_int(key, -1)? == 1 => {
            let mut point = vec![0x04];
            point.extend_from_slice(cose(key, -2)?.as_bytes()?);
            point.extend_from_slice(cose(key, -3)?.as_bytes()?);
            p256::ecdsa::VerifyingKey::from_sec1_bytes(&point)
                .ok()
                .map(PublicKey::Es256)
        }
        (1, -8) if cose_int(key, -1)? == 6 => {
            let x: [u8; 32] = cose(key, -2)?.as_bytes()?.as_slice().try_into().ok()?;
            ed25519_dalek::VerifyingKey::from_bytes(&x).ok().map(PublicKey::EdDsa)
        }
        (3, -257) => {
            let n = rsa::BoxedUint::from_be_slice_vartime(cose(key, -1)?.as_bytes()?);
            let e = rsa::BoxedUint::from_be_slice_vartime(cose(key, -2)?.as_bytes()?);
            rsa::PublicKey::new(n, e).ok().map(PublicKey::Rs256)
        }
        _ => None,
    }
}

fn verify_signature(key: &PublicKey, message: &[u8], signature: &[u8]) -> bool {
    use rsa::signature::Verifier;
    match key {
        PublicKey::Es256(key) => {
            p256::ecdsa::Signature::from_der(signature).is_ok_and(|signature| key.verify(message, &signature).is_ok())
        }
        PublicKey::EdDsa(key) => ed25519_dalek::Signature::from_slice(signature)
            .is_ok_and(|signature| key.verify(message, &signature).is_ok()),
        PublicKey::Rs256(key) => rsa::pkcs1v15::Signature::try_from(signature).is_ok_and(|signature| {
            rsa::pkcs1v15::VerifyingKey::<rsa::sha2::Sha256>::new(key.clone())
                .verify(message, &signature)
                .is_ok()
        }),
    }
}

/// The assertion options of the login challenge.
pub async fn begin_login(account: &Account) -> laravel::Result<Result<(Value, Ceremony), Error>> {
    let passkeys = account.passkeys().await?;
    if passkeys.is_empty() {
        return Ok(Err(Error::None));
    }
    let rp = relying_party()?;
    let ceremony = Ceremony {
        challenge: challenge(),
        allowed: passkeys.iter().map(|passkey| passkey.credential_id.clone()).collect(),
    };
    let options = json!({ "publicKey": {
        "challenge": ceremony.challenge,
        "timeout": 300000,
        "rpId": rp.id,
        "allowCredentials": descriptors(&passkeys),
        "userVerification": "preferred",
    }});
    Ok(Ok((options, ceremony)))
}

/// Verifies a signed challenge and records the new sign count; an
/// authenticator whose count went back (a clone) is refused.
pub async fn finish_login(
    account: &Account,
    ceremony: Option<Ceremony>,
    credential: &str,
) -> laravel::Result<Result<(), Error>> {
    let rp = relying_party()?;
    let (Some(ceremony), Ok(answer)) = (ceremony, serde_json::from_str::<Answer>(credential)) else {
        return Ok(Err(Error::Failed));
    };
    let id = answer.id.trim_end_matches('=').to_string();
    let passkey = account
        .passkeys()
        .await?
        .into_iter()
        .find(|passkey| passkey.credential_id == id);
    let Some(passkey) = passkey.filter(|_| ceremony.allowed.contains(&id)) else {
        return Ok(Err(Error::Failed));
    };
    let Ok(mut record) = serde_json::from_str::<Record>(&passkey.credential) else {
        return Ok(Err(Error::Failed));
    };
    let Some(count) = asserted(&answer, &ceremony, &rp, &record) else {
        return Ok(Err(Error::Failed));
    };
    record.sign_count = count;
    let stored = serde_json::to_string(&record)?;
    // Only over the record the answer was checked against: of two sign-ins
    // with one answer (a replay) or one count (a clone), one passes, and a
    // passkey deleted meanwhile signs no one in.
    let updated = write_once(
        db::table("passkeys")
            .filter(col("id").eq(passkey.id) & col("credential").eq(passkey.credential.as_str()))
            .update(values! { credential: stored, last_used_at: laravel::now().timestamp() }),
    )
    .await?;
    if updated == 0 {
        return Ok(Err(Error::Failed));
    }
    Ok(Ok(()))
}

fn asserted(answer: &Answer, ceremony: &Ceremony, rp: &RelyingParty, record: &Record) -> Option<u32> {
    let client_data = decode(&answer.response.client_data_json)?;
    check_client_data(&client_data, "webauthn.get", ceremony, rp)?;
    let auth_data = decode(answer.response.authenticator_data.as_deref()?)?;
    let parsed = parse_auth_data(&auth_data, rp)?;
    let key: Cbor = ciborium::from_reader(decode(&record.public_key)?.as_slice()).ok()?;
    let mut message = auth_data.clone();
    message.extend_from_slice(&Sha256::digest(&client_data));
    if !verify_signature(
        &verify_key(&key)?,
        &message,
        &decode(answer.response.signature.as_deref()?)?,
    ) {
        return None;
    }
    if (parsed.sign_count != 0 || record.sign_count != 0) && parsed.sign_count <= record.sign_count {
        return None;
    }
    Some(parsed.sign_count)
}

/// Removes one passkey of the account.
pub async fn delete(account: &Account, id: u64) -> laravel::Result<Result<Passkey, Error>> {
    let Some(passkey) = account.passkeys().await?.into_iter().find(|passkey| passkey.id == id) else {
        return Ok(Err(Error::NotFound));
    };
    passkey.clone().delete().await?;
    Ok(Ok(passkey))
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::signature::Signer;

    fn rp() -> RelyingParty {
        RelyingParty {
            id: "saas.test".into(),
            origin: "https://saas.test".into(),
        }
    }

    fn cbor(value: &Cbor) -> Vec<u8> {
        let mut out = Vec::new();
        ciborium::into_writer(value, &mut out).unwrap();
        out
    }

    fn cose_key(signing: &p256::ecdsa::SigningKey) -> Vec<u8> {
        let point = signing.verifying_key().to_sec1_point(false);
        cbor(&Cbor::Map(vec![
            (1.into(), 2.into()),
            (3.into(), (-7).into()),
            ((-1).into(), 1.into()),
            ((-2).into(), Cbor::Bytes(point.x().unwrap().to_vec())),
            ((-3).into(), Cbor::Bytes(point.y().unwrap().to_vec())),
        ]))
    }

    fn client_data(kind: &str, challenge: &str) -> Vec<u8> {
        json!({ "type": kind, "challenge": challenge, "origin": "https://saas.test" })
            .to_string()
            .into_bytes()
    }

    #[test]
    fn a_registration_and_a_login_round_trip() {
        // A fixed test key: any scalar below the curve order is a valid key.
        let signing = p256::ecdsa::SigningKey::from_slice(&[7u8; 32]).unwrap();
        let ceremony = Ceremony {
            challenge: challenge(),
            allowed: Vec::new(),
        };
        let mut auth_data = Sha256::digest(b"saas.test").to_vec();
        auth_data.push(0x41);
        auth_data.extend_from_slice(&0u32.to_be_bytes());
        auth_data.extend_from_slice(&[0u8; 16]);
        auth_data.extend_from_slice(&3u16.to_be_bytes());
        auth_data.extend_from_slice(&[7, 8, 9]);
        auth_data.extend_from_slice(&cose_key(&signing));
        let object = cbor(&Cbor::Map(vec![
            ("fmt".into(), "none".into()),
            ("attStmt".into(), Cbor::Map(vec![])),
            ("authData".into(), Cbor::Bytes(auth_data)),
        ]));
        let credential = json!({
            "id": B64URL.encode([7, 8, 9]), "type": "public-key",
            "response": {
                "clientDataJSON": B64URL.encode(client_data("webauthn.create", &ceremony.challenge)),
                "attestationObject": B64URL.encode(object),
            }
        })
        .to_string();
        let record = registered(&credential, &ceremony, &rp()).expect("registered");
        assert_eq!(record.id, B64URL.encode([7, 8, 9]));

        let login = Ceremony {
            challenge: challenge(),
            allowed: vec![record.id.clone()],
        };
        let mut auth_data = Sha256::digest(b"saas.test").to_vec();
        auth_data.push(0x01);
        auth_data.extend_from_slice(&5u32.to_be_bytes());
        let data = client_data("webauthn.get", &login.challenge);
        let mut message = auth_data.clone();
        message.extend_from_slice(&Sha256::digest(&data));
        let signature: p256::ecdsa::Signature = signing.sign(&message);
        let answer = |data: &[u8]| Answer {
            id: record.id.clone(),
            kind: "public-key".into(),
            response: AnswerResponse {
                client_data_json: B64URL.encode(data),
                attestation_object: None,
                authenticator_data: Some(B64URL.encode(&auth_data)),
                signature: Some(B64URL.encode(signature.to_der())),
            },
        };
        assert_eq!(asserted(&answer(&data), &login, &rp(), &record), Some(5));
        let replayed = client_data("webauthn.get", &challenge());
        assert_eq!(asserted(&answer(&replayed), &login, &rp(), &record), None);
        let cloned = Record {
            sign_count: 9,
            id: record.id.clone(),
            public_key: record.public_key.clone(),
        };
        assert_eq!(asserted(&answer(&data), &login, &rp(), &cloned), None);
    }
}
