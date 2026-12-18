// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Webhook deliveries: their headers and the `X-Hub-Signature-256` HMAC,
//! which is compared in constant time.

use hmac::{Hmac, Mac};
use sha2::Sha256;

/// The HMAC-SHA256 of the body, as `sha256=<hex>`.
pub const SIGNATURE_HEADER: &str = "x-hub-signature-256";
/// The event's name, such as `pull_request`.
pub const EVENT_HEADER: &str = "x-github-event";
/// The delivery's GUID, which a redelivery keeps.
pub const DELIVERY_HEADER: &str = "x-github-delivery";
/// The ID of the webhook that sent the delivery.
pub const HOOK_ID_HEADER: &str = "x-github-hook-id";

/// The largest payload GitHub delivers: larger ones are dropped by GitHub.
pub const MAX_PAYLOAD_BYTES: usize = 25 * 1024 * 1024;

/// The longest delivery ID accepted. GitHub's are GUIDs.
const MAX_DELIVERY_ID: usize = 64;

/// `sha256=<hex>`, the signature GitHub sends for `body` with `secret`.
pub fn signature(secret: &[u8], body: &[u8]) -> String {
    let mut mac = hmac(secret);
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// Whether `header` is the signature of `body` with `secret`. The
/// comparison takes the same time wherever the signatures differ.
pub fn verify(secret: &[u8], header: Option<&str>, body: &[u8]) -> bool {
    let Some(Ok(expected)) = header
        .and_then(|value| value.trim().strip_prefix("sha256="))
        .map(hex::decode)
    else {
        return false;
    };
    let mut mac = hmac(secret);
    mac.update(body);
    mac.verify_slice(&expected).is_ok()
}

/// Whether `header` is the signature of `body` with any of `secrets`: a
/// secret being rotated is accepted alongside its successor.
pub fn verify_any<'a>(
    secrets: impl IntoIterator<Item = &'a [u8]>,
    header: Option<&str>,
    body: &[u8],
) -> bool {
    // Every secret is tried, so the time taken does not reveal which matched.
    secrets.into_iter().fold(false, |matched, secret| {
        verify(secret, header, body) | matched
    })
}

fn hmac(secret: &[u8]) -> Hmac<Sha256> {
    // INVARIANT: HMAC accepts a key of any length.
    #[allow(clippy::expect_used)]
    Hmac::<Sha256>::new_from_slice(secret).expect("HMAC takes keys of any length")
}

/// Whether `delivery` is an acceptable delivery ID: 1 to 64 letters, digits
/// and `-`.
pub fn valid_delivery_id(delivery: &str) -> bool {
    (1..=MAX_DELIVERY_ID).contains(&delivery.len())
        && delivery
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Whether `event` is an acceptable event name: 1 to 64 lowercase letters
/// and `_`.
pub fn valid_event_name(event: &str) -> bool {
    (1..=64).contains(&event.len())
        && event
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_authenticate_the_exact_body() {
        let body = br#"{"action":"labeled"}"#;
        let header = signature(b"test-secret", body);
        assert!(verify(b"test-secret", Some(&header), body));
        assert!(!verify(b"wrong-secret", Some(&header), body));
        assert!(!verify(b"test-secret", Some(&header), b"changed"));
        assert!(verify_any(
            [b"old".as_slice(), b"test-secret".as_slice()],
            Some(&header),
            body
        ));
        assert!(!verify_any([b"old".as_slice()], Some(&header), body));
    }

    #[test]
    fn missing_malformed_or_short_signatures_are_refused() {
        for header in [
            None,
            Some("sha1=00"),
            Some("sha256=zz"),
            Some("sha256=00"),
            Some(""),
        ] {
            assert!(!verify(b"test-secret", header, b"body"), "{header:?}");
        }
        let body = b"body";
        let header = signature(b"test-secret", body);
        let uppercase = format!(
            "sha256={}",
            header.strip_prefix("sha256=").unwrap().to_ascii_uppercase()
        );
        assert!(verify(b"test-secret", Some(&uppercase), body));
        assert!(!verify(
            b"test-secret",
            Some(&header.to_ascii_uppercase()),
            body
        ));
    }

    #[test]
    fn rotation_tries_every_secret_even_after_a_match() {
        let body = b"body";
        let header = signature(b"current", body);
        let tried = std::cell::Cell::new(0);
        let secrets = [b"old".as_slice(), b"current".as_slice(), b"next".as_slice()];
        assert!(verify_any(
            secrets.into_iter().inspect(|_| tried.set(tried.get() + 1)),
            Some(&header),
            body
        ));
        assert_eq!(tried.get(), 3);
        assert!(!verify_any(
            [b"old".as_slice(), b"next".as_slice()],
            Some(&header),
            body
        ));
        assert!(!verify_any(std::iter::empty(), Some(&header), body));
    }

    #[test]
    fn delivery_ids_and_event_names_are_bounded() {
        assert!(valid_delivery_id("72d3162e-cc78-11e3-81ab-4c9367dc0958"));
        assert!(!valid_delivery_id(""));
        assert!(!valid_delivery_id("a/b"));
        assert!(!valid_delivery_id(&"a".repeat(65)));
        assert!(valid_event_name("pull_request_review"));
        assert!(!valid_event_name("Pull-Request"));
    }
}
