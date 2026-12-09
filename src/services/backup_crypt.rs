//! The stored form of a backup: the zip sealed with AES-256-GCM in 64 KiB
//! chunks, under a key derived from APP_KEY.
//!
//! Layout: an 8-byte magic and a 7-byte random nonce prefix (the 15-byte
//! header), then each chunk's ciphertext followed by its 16-byte tag. A
//! chunk's nonce is the prefix, its 4-byte big-endian counter and a byte
//! set to 1 on the final chunk only; every chunk authenticates the header.
//! The final chunk may be short or empty, so a cut, reordered or edited
//! archive fails to open.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{AeadInOut, KeyInit, Nonce, Tag};
use hmac::{Hmac, Mac};
use laravel::crypt::Encrypter;
use rand::RngCore;
use sha2::Sha256;

pub const MAGIC: &[u8; 8] = b"BKENC\0\0\x01";
const HEADER: usize = 15;
const CHUNK: usize = 64 * 1024;
const TAG: usize = 16;
const SEALED_CHUNK: usize = CHUNK + TAG;

/// What a file starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sealed,
    Zip,
    Unknown,
}

pub fn kind(path: &Path) -> laravel::Result<Kind> {
    let mut start = [0u8; 8];
    let read = read_full(&mut File::open(path)?, &mut start)?;
    Ok(match &start[..read] {
        start if start == MAGIC => Kind::Sealed,
        [b'P', b'K', ..] => Kind::Zip,
        _ => Kind::Unknown,
    })
}

/// The current APP_KEY's bytes, as the encrypter decodes them.
pub fn current_key() -> laravel::Result<Vec<u8>> {
    Ok(encrypter()?.key().to_vec())
}

/// APP_KEY, then each key of APP_PREVIOUS_KEYS, then OLD_APP_KEY when
/// set (an `app:rotate-key` in progress).
fn app_keys() -> laravel::Result<Vec<Vec<u8>>> {
    let mut keys: Vec<Vec<u8>> = encrypter()?.keys().map(<[u8]>::to_vec).collect();
    if let Ok(old) = std::env::var("OLD_APP_KEY")
        && !old.is_empty()
        && let Ok(old) = Encrypter::new(&old, laravel::config().app.cipher)
    {
        keys.push(old.key().to_vec());
    }
    Ok(keys)
}

fn encrypter() -> laravel::Result<Encrypter> {
    Encrypter::from_config(&laravel::config().app).map_err(|error| laravel::Error::msg(format!("APP_KEY: {error}")))
}

fn cipher(app_key: &[u8]) -> Aes256Gcm {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(app_key).expect("HMAC takes any key length");
    mac.update(b"backup-archive");
    Aes256Gcm::new_from_slice(&mac.finalize().into_bytes()).expect("HMAC-SHA256 gives 32 bytes")
}

fn nonce(header: &[u8; HEADER], counter: u32, last: bool) -> Nonce<Aes256Gcm> {
    let mut nonce = [0u8; 12];
    nonce[..7].copy_from_slice(&header[8..]);
    nonce[7..11].copy_from_slice(&counter.to_be_bytes());
    nonce[11] = u8::from(last);
    nonce.into()
}

/// Reads until `buf` is full or the file ends; the bytes read.
fn read_full(input: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match input.read(&mut buf[filled..])? {
            0 => break,
            read => filled += read,
        }
    }
    Ok(filled)
}

fn damaged() -> laravel::Error {
    laravel::Error::msg("the backup archive is damaged or cut short: it fails its authentication check")
}

/// Seals the zip at `zip` into `out` under the key derived from `app_key`.
pub fn seal(zip: &Path, out: &Path, app_key: &[u8]) -> laravel::Result<()> {
    let cipher = cipher(app_key);
    let mut header = [0u8; HEADER];
    header[..8].copy_from_slice(MAGIC);
    rand::thread_rng().fill_bytes(&mut header[8..]);
    let mut input = BufReader::new(File::open(zip)?);
    let mut output = BufWriter::new(File::create(out)?);
    output.write_all(&header)?;

    let mut chunk = vec![0u8; CHUNK];
    let mut counter: u32 = 0;
    loop {
        let len = read_full(&mut input, &mut chunk)?;
        let last = len < CHUNK;
        let tag = cipher
            .encrypt_inout_detached(&nonce(&header, counter, last), &header, (&mut chunk[..len]).into())
            .map_err(|_| laravel::Error::msg("backup encryption failed"))?;
        output.write_all(&chunk[..len])?;
        output.write_all(&tag)?;
        if last {
            break;
        }
        counter = counter
            .checked_add(1)
            .ok_or_else(|| laravel::Error::msg("backup archive too large"))?;
    }
    output.into_inner().map_err(|error| error.into_error())?.sync_all()?;
    Ok(())
}

/// Opens the sealed archive at `sealed` into `out`, a chunk at a time. The
/// first chunk picks the key; `out` is complete only when this returns Ok.
pub fn open(sealed: &Path, out: &Path) -> laravel::Result<()> {
    let mut input = BufReader::new(File::open(sealed)?);
    let mut header = [0u8; HEADER];
    if read_full(&mut input, &mut header)? < HEADER || &header[..8] != MAGIC {
        return Err(damaged());
    }
    let mut output = BufWriter::new(File::create(out)?);
    let mut chunk = vec![0u8; SEALED_CHUNK];
    let mut next = vec![0u8; SEALED_CHUNK];
    let mut len = read_full(&mut input, &mut chunk)?;
    let mut cipher: Option<Aes256Gcm> = None;
    let mut counter: u32 = 0;
    loop {
        // The chunk that ends the file must be the final one; one that does
        // not end it must not be.
        let next_len = if len == SEALED_CHUNK {
            read_full(&mut input, &mut next)?
        } else {
            0
        };
        let last = next_len == 0;
        if len < TAG {
            return Err(damaged());
        }
        let (body, tag) = chunk[..len].split_at_mut(len - TAG);
        let tag = Tag::<Aes256Gcm>::try_from(&*tag).map_err(|_| damaged())?;
        let nonce = nonce(&header, counter, last);
        match &cipher {
            Some(cipher) => cipher
                .decrypt_inout_detached(&nonce, &header, (&mut *body).into(), &tag)
                .map_err(|_| damaged())?,
            None => cipher = Some(first_key(&header, &nonce, body, &tag)?),
        }
        output.write_all(body)?;
        if last {
            break;
        }
        std::mem::swap(&mut chunk, &mut next);
        len = next_len;
        counter = counter.checked_add(1).ok_or_else(damaged)?;
    }
    output.into_inner().map_err(|error| error.into_error())?.sync_all()?;
    Ok(())
}

/// Opens the first chunk in place with the first app key that
/// authenticates it, and returns that key's cipher.
fn first_key(
    header: &[u8; HEADER],
    nonce: &Nonce<Aes256Gcm>,
    body: &mut [u8],
    tag: &Tag<Aes256Gcm>,
) -> laravel::Result<Aes256Gcm> {
    for key in app_keys()? {
        let cipher = cipher(&key);
        let mut attempt = body.to_vec();
        if cipher
            .decrypt_inout_detached(nonce, header, attempt.as_mut_slice().into(), tag)
            .is_ok()
        {
            body.copy_from_slice(&attempt);
            return Ok(cipher);
        }
    }
    Err(laravel::Error::msg(
        "the backup archive opens with neither APP_KEY nor a previous key: it was made with another key, or it is damaged",
    ))
}
