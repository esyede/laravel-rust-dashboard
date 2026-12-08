//! Uploaded images are judged by their bytes, never by name or the
//! browser's content type (Go `support/image.go`).

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Problem {
    Missing,
    TooLarge,
    BadType,
}

/// The content type of a JPG, PNG or WebP image of at most `max` bytes.
pub fn sniff(data: &[u8], max: usize) -> Result<&'static str, Problem> {
    if data.is_empty() {
        return Err(Problem::Missing);
    }
    if data.len() > max {
        return Err(Problem::TooLarge);
    }
    match data {
        [0xFF, 0xD8, 0xFF, ..] => Ok("image/jpeg"),
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Ok("image/png"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            b'V',
            b'P',
            ..,
        ] => Ok("image/webp"),
        _ => Err(Problem::BadType),
    }
}

/// A random file name: 32 hex characters and `ext`.
pub fn random_name(ext: &str) -> String {
    use rand::RngCore;
    let mut random = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut random);
    format!("{}.{ext}", hex::encode(random))
}

/// An image whose URL changes with its content: cached for a year.
pub fn immutable(data: Vec<u8>, mime: &str) -> laravel::http::Response {
    use laravel::prelude::*;
    data.into_response()
        .with_header("Content-Type", mime)
        .with_header("Cache-Control", "private, max-age=31536000, immutable")
        .with_header("X-Content-Type-Options", "nosniff")
}

#[cfg(test)]
mod tests {
    use super::{Problem, sniff};

    #[test]
    fn images_are_judged_by_their_bytes() {
        assert_eq!(sniff(b"", 10), Err(Problem::Missing));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0], 3), Err(Problem::TooLarge));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0], 10), Ok("image/jpeg"));
        assert_eq!(sniff(b"GIF89a", 10), Err(Problem::BadType));
    }
}
