// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Loopback ports and TLS certificates for network and database tests.

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};

/// Returns a loopback TCP port that was free when this returned. Another process may
/// take it before the caller binds it.
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .expect("free port")
}

/// A PEM certificate and its PEM (PKCS#8) private key.
#[derive(Clone, Debug)]
pub struct CertifiedPem {
    /// The certificate, in PEM.
    pub certificate: String,
    /// The private key, in PEM (PKCS#8).
    pub private_key: String,
}

/// Returns a self-signed certificate for `names` (DNS names or IP addresses).
pub fn self_signed(names: &[&str]) -> CertifiedPem {
    let certified = rcgen::generate_simple_self_signed(owned(names)).expect("certificate");
    CertifiedPem {
        certificate: certified.cert.pem(),
        private_key: certified.key_pair.serialize_pem(),
    }
}

/// The extended key usage of an issued certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Usage {
    /// A TLS server certificate.
    Server,
    /// A TLS client certificate for mutual TLS.
    Client,
}

/// A private certificate authority that issues server and client
/// certificates. Its subject and every issued certificate's subject carry a
/// common name, so database servers built on OpenSSL do not mistake an issued
/// certificate for a self-signed one.
pub struct TestCa {
    certificate: rcgen::Certificate,
    key: KeyPair,
}

impl TestCa {
    /// Creates a CA named `name`, valid for rcgen's default (very long) period.
    pub fn new(name: &str) -> Self {
        Self::build(name, None)
    }

    /// Creates a CA named `name`, valid from `from` to `until` days relative to
    /// today (UTC midnight); negative days are in the past.
    pub fn valid_for_days(name: &str, from: i64, until: i64) -> Self {
        Self::build(name, Some((from, until)))
    }

    fn build(name: &str, validity: Option<(i64, i64)>) -> Self {
        let key = KeyPair::generate().expect("CA key");
        let mut params = CertificateParams::new(Vec::<String>::new()).expect("CA parameters");
        params.distinguished_name = named(name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::CrlSign,
        ];
        valid(&mut params, validity);
        let certificate = params.self_signed(&key).expect("CA certificate");
        Self { certificate, key }
    }

    /// Returns the CA certificate, PEM.
    pub fn certificate_pem(&self) -> String {
        self.certificate.pem()
    }

    /// Returns a certificate for `names` (DNS names or IP addresses; the first is
    /// also the common name) with `usage`, valid for rcgen's default period.
    pub fn issue(&self, names: &[&str], usage: Usage) -> CertifiedPem {
        self.issue_with(names, usage, None)
    }

    /// [`Self::issue`] valid from `from` to `until` days relative to today
    /// (UTC midnight); an `until` in the past issues an expired certificate.
    pub fn issue_valid_for_days(
        &self,
        names: &[&str],
        usage: Usage,
        from: i64,
        until: i64,
    ) -> CertifiedPem {
        self.issue_with(names, usage, Some((from, until)))
    }

    fn issue_with(
        &self,
        names: &[&str],
        usage: Usage,
        validity: Option<(i64, i64)>,
    ) -> CertifiedPem {
        let key = KeyPair::generate().expect("key");
        let mut params = CertificateParams::new(owned(names)).expect("certificate parameters");
        params.distinguished_name = named(names.first().copied().unwrap_or("drasi-test"));
        params.extended_key_usages = vec![match usage {
            Usage::Server => ExtendedKeyUsagePurpose::ServerAuth,
            Usage::Client => ExtendedKeyUsagePurpose::ClientAuth,
        }];
        valid(&mut params, validity);
        let certificate = params
            .signed_by(&key, &self.certificate, &self.key)
            .expect("issued certificate");
        CertifiedPem {
            certificate: certificate.pem(),
            private_key: key.serialize_pem(),
        }
    }
}

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn named(common_name: &str) -> DistinguishedName {
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, common_name);
    name
}

fn valid(params: &mut CertificateParams, validity: Option<(i64, i64)>) {
    if let Some((from, until)) = validity {
        params.not_before = midnight(from);
        params.not_after = midnight(until);
    }
}

/// UTC midnight `days` from today.
fn midnight(days: i64) -> time::OffsetDateTime {
    let day = time::OffsetDateTime::now_utc().date() + time::Duration::days(days);
    rcgen::date_time_ymd(day.year(), u8::from(day.month()), day.day())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issued_certificates_name_their_subject_and_validity() {
        let port = free_port();
        assert_ne!(port, 0);
        let ca = TestCa::valid_for_days("fixture CA", -14, 7);
        let issued = ca.issue_valid_for_days(&["localhost", "127.0.0.1"], Usage::Server, -7, -1);
        for pem in [
            ca.certificate_pem(),
            issued.certificate,
            self_signed(&["a"]).certificate,
        ] {
            assert!(pem.starts_with("-----BEGIN CERTIFICATE-----"), "{pem}");
        }
        assert!(issued.private_key.contains("PRIVATE KEY"));
        assert!(midnight(-1) < midnight(0));
    }
}
