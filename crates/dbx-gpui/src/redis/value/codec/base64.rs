//! The Base64 codec (`lib/redis/codec/base64.ts:1-16`): strict text check, then `atob`'s forgiving decode.

use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine;

use super::js::decode_text_lossy;

/// Standard alphabet, no padding on decode (the `=` are stripped first), non-zero trailing bits accepted
/// (`atob("YR")` is `a`).
const ATOB: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireNone)
        .with_decode_allow_trailing_bits(true),
);

/// `decodeBase64RedisValue`: the decoded content as text, or `None` when the stored bytes are not clean
/// Base64. `"ab="` passes Vue's pattern but `atob` throws, and Vue's computed has no catch; GPUI answers
/// `None` (R8).
pub fn decode_base64_redis_value(bytes: &[u8]) -> Option<String> {
    let decoded = decode_text_lossy(bytes);
    let source: String = decoded.chars().filter(|c| !matches!(c, '\r' | '\n')).collect();
    if source.is_empty() || source.len() % 4 == 1 {
        return None;
    }
    // ^[A-Za-z0-9+/]+={0,2}$
    let body = source.trim_end_matches('=');
    let padding = source.len() - body.len();
    if body.is_empty() || padding > 2 || !body.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/') {
        return None;
    }
    // atob: padding is only legal when the length is a multiple of four; a leftover `=` is an error.
    if padding > 0 && source.len() % 4 != 0 {
        return None;
    }
    let raw = ATOB.decode(body).ok()?;
    Some(decode_text_lossy(&raw))
}

pub fn encode_base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_unpadded_and_wrapped() {
        assert_eq!(decode_base64_redis_value(b"eyJpZCI6MX0=").as_deref(), Some("{\"id\":1}"));
        assert_eq!(decode_base64_redis_value(b"eyJpZCI6MX0").as_deref(), Some("{\"id\":1}"));
        assert_eq!(decode_base64_redis_value(b"eyJpZA\n==").as_deref(), Some("{\"id"));
    }

    #[test]
    fn rejects_text_and_odd_padding() {
        for input in [&b"hello world!"[..], b"{", b"", b"ab=", b"a", b"YQ===", b"=", b"-_-_"] {
            assert_eq!(decode_base64_redis_value(input), None, "{input:?}");
        }
        assert_eq!(decode_base64_redis_value(b"YR").as_deref(), Some("a"));
    }
}
