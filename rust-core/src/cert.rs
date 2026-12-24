use crate::MumbleError;
use base64::Engine;
use rcgen::{CertificateParams, DnType, KeyPair};

#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct ClientIdentity {
    pub cert_pem: String,
    pub key_pem: String,
}

#[uniffi::export]
pub fn generate_client_identity(common_name: String) -> ClientIdentity {
    let mut params = CertificateParams::new(vec![common_name.clone()]).unwrap_or_default();
    params
        .distinguished_name
        .push(DnType::CommonName, common_name);
    let key_pair = KeyPair::generate().expect("Failed to generate client key pair");
    let cert = params
        .self_signed(&key_pair)
        .expect("Failed to generate client certificate");

    ClientIdentity {
        cert_pem: cert.pem(),
        key_pem: key_pair.serialize_pem(),
    }
}

/// The first block of a PEM text.
pub fn pem_to_der(pem: &str) -> Result<Vec<u8>, MumbleError> {
    let clean: String = pem
        .lines()
        .map(str::trim)
        .skip_while(|l| l.starts_with("-----BEGIN") || l.is_empty())
        .take_while(|l| !l.starts_with("-----"))
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(clean)
        .map_err(|e| MumbleError::CertificateError(format!("Invalid base64 in PEM: {}", e)))
}

/// Every certificate in a PEM text, in order.
pub fn pem_certificates(pem: &str) -> Vec<Vec<u8>> {
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    CertificateDer::pem_slice_iter(pem.as_bytes())
        .filter_map(|c| c.ok())
        .map(|c| c.to_vec())
        .collect()
}

pub fn der_to_pem(tag: &str, der: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = format!("-----BEGIN {}-----\n", tag);
    for chunk in b64.as_bytes().chunks(64) {
        if let Ok(s) = std::str::from_utf8(chunk) {
            out.push_str(s);
            out.push('\n');
        }
    }
    out.push_str(&format!("-----END {}-----\n", tag));
    out
}

// Homebrew installs OpenSSL in /opt/homebrew on Apple Silicon and in
// /usr/local on Intel Macs. Prefer a real OpenSSL over the system LibreSSL,
// and fall back to PATH if none of the known locations exist.
fn openssl_binary() -> std::ffi::OsString {
    const CANDIDATES: [&str; 3] = [
        "/opt/homebrew/bin/openssl",
        "/usr/local/bin/openssl",
        "/usr/bin/openssl",
    ];
    for candidate in CANDIDATES {
        if std::path::Path::new(candidate).exists() {
            return candidate.into();
        }
    }
    "openssl".into()
}

// Keep PKCS#12 passwords out of the process argument list. OpenSSL reads one
// line from stdin; passwords containing line breaks use the pure-Rust path.
fn openssl_with_password(
    command: &mut std::process::Command,
    password: &str,
) -> Result<std::process::Output, MumbleError> {
    use std::io::Write;
    use std::process::Stdio;
    if password.contains(['\r', '\n']) {
        return Err(MumbleError::CertificateError(
            "OpenSSL cannot accept a multiline password".into(),
        ));
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| MumbleError::CertificateError(format!("OpenSSL execution error: {e}")))?;
    if let Some(mut input) = child.stdin.take() {
        let _ = writeln!(input, "{password}");
    }
    child
        .wait_with_output()
        .map_err(|e| MumbleError::CertificateError(format!("OpenSSL execution error: {e}")))
}

/// A PKCS#12 file with the leaf's key and the whole chain, built in memory so
/// that the private key never touches the disk.
///
/// Everything is encrypted with PBE-SHA1-3DES, which Mumble, macOS and every
/// OpenSSL read. The library's own output uses 40-bit RC2 for the
/// certificates, which OpenSSL 3 (and so current Mumble builds) refuses.
fn build_pkcs12(leaf: &[u8], key: &[u8], issuers: &[Vec<u8>], password: &str) -> Option<Vec<u8>> {
    use p12::{ContentInfo, EncryptedContentInfo, EncryptedData, MacData, SafeBagKind, PFX};
    const NAME: &str = "Mumble Identity";
    let bags_der = |bags: &[p12::SafeBag]| {
        yasna::construct_der(|w| {
            w.write_sequence_of(|w| {
                for bag in bags {
                    bag.write(w.next());
                }
            })
        })
    };
    let issuers: Vec<&[u8]> = issuers.iter().map(Vec::as_slice).collect();
    let bags = PFX::new_with_cas(leaf, key, &issuers, password, NAME)?
        .bags(password)
        .ok()?;
    let (keys, certs): (Vec<_>, Vec<_>) = bags
        .into_iter()
        .partition(|b| matches!(b.bag, SafeBagKind::Pkcs8ShroudedKeyBag(_)));
    // The only way to the library's 3DES is through a key bag.
    let carrier = PFX::new(leaf, &bags_der(&certs), None, password, NAME)?
        .bags(password)
        .ok()?;
    let encrypted = carrier.into_iter().find_map(|b| match b.bag {
        SafeBagKind::Pkcs8ShroudedKeyBag(e) => Some(e),
        _ => None,
    })?;
    let certs = ContentInfo::EncryptedData(EncryptedData {
        encrypted_content_info: EncryptedContentInfo {
            content_encryption_algorithm: encrypted.encryption_algorithm,
            encrypted_content: encrypted.encrypted_data,
        },
    });
    let keys = ContentInfo::Data(bags_der(&keys));
    let contents = yasna::construct_der(|w| {
        w.write_sequence_of(|w| {
            certs.write(w.next());
            keys.write(w.next());
        })
    });
    // Zero-terminated UTF-16BE, as PKCS#12 defines it.
    let password: Vec<u8> = password
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_be_bytes)
        .collect();
    let mac_data = Some(MacData::new(&contents, &password));
    let pfx = PFX {
        version: 3,
        auth_safe: ContentInfo::Data(contents),
        mac_data,
    };
    Some(pfx.to_der())
}

fn import_pkcs12_via_openssl(p12_bytes: &[u8], password: &str) -> Result<String, MumbleError> {
    use std::io::Write;
    use std::process::Command;

    let mut temp = tempfile::Builder::new()
        .prefix("swimble_import_")
        .suffix(".p12")
        .tempfile()
        .map_err(|e| MumbleError::CertificateError(format!("Tempfile error: {}", e)))?;
    temp.write_all(p12_bytes).map_err(|e| {
        MumbleError::CertificateError(format!("Failed to write p12 tempfile: {}", e))
    })?;

    let openssl_bin = openssl_binary();

    let run = |extra: &[&str]| {
        openssl_with_password(
            Command::new(&openssl_bin)
                .args(["pkcs12", "-in", temp.path().to_str().unwrap_or("")])
                .args(["-nodes", "-passin", "stdin"])
                .args(extra),
            password,
        )
    };
    let mut output = run(&[])?;
    if !output.status.success() {
        // OpenSSL 3 needs to be asked for the ciphers old backups use.
        // LibreSSL does not know the option (and does not need it).
        let legacy = run(&["-legacy"])?;
        if legacy.status.success() {
            output = legacy;
        }
    }

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(MumbleError::CertificateError(format!(
            "OpenSSL import failed: {}",
            err
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[uniffi::export]
pub fn export_identity_to_pkcs12(
    cert_pem: String,
    key_pem: String,
    password: String,
) -> Result<Vec<u8>, MumbleError> {
    let chain = pem_certificates(&cert_pem);
    let Some((leaf, rest)) = chain.split_first() else {
        return Err(MumbleError::NoCertificate);
    };
    let key = private_key_der(&key_pem)?;
    if !key_matches(leaf, &key)? {
        return Err(MumbleError::KeyMismatch);
    }
    build_pkcs12(leaf, &key, rest, &password)
        .ok_or_else(|| MumbleError::CertificateError("The backup could not be created".into()))
}

fn private_key_der(pem: &str) -> Result<Vec<u8>, MumbleError> {
    use rustls::pki_types::{pem::PemObject, PrivateKeyDer};
    PrivateKeyDer::from_pem_slice(pem.as_bytes())
        .map(|k| k.secret_der().to_vec())
        .map_err(|_| MumbleError::NoPrivateKey)
}

/// Whether the private `key` (DER) belongs to the certificate.
fn key_matches(cert: &[u8], key: &[u8]) -> Result<bool, MumbleError> {
    let key = rustls::pki_types::PrivateKeyDer::try_from(key.to_vec())
        .map_err(|e| MumbleError::UnsupportedKey(e.to_string()))?;
    let key = rustls::crypto::aws_lc_rs::sign::any_supported_type(&key)
        .map_err(|e| MumbleError::UnsupportedKey(e.to_string()))?;
    let (Some(public), Some(spki)) = (
        key.public_key(),
        crate::certinfo::subject_public_key_info(cert),
    ) else {
        return Ok(false);
    };
    Ok(public.as_ref() == spki)
}

/// Whether an identity can be used to log in: a readable certificate and the
/// private key that belongs to it.
#[uniffi::export]
pub fn validate_client_identity(cert_pem: String, key_pem: String) -> Result<(), MumbleError> {
    let chain = pem_certificates(&cert_pem);
    let leaf = chain.first().ok_or(MumbleError::NoCertificate)?;
    let key = private_key_der(&key_pem)?;
    if key_matches(leaf, &key)? {
        Ok(())
    } else {
        Err(MumbleError::KeyMismatch)
    }
}

/// Pick the certificate/key pair of a PKCS#12 bundle and keep its issuers.
fn select_identity(
    mut certs: Vec<Vec<u8>>,
    mut keys: Vec<Vec<u8>>,
) -> Result<ClientIdentity, MumbleError> {
    let mut seen = std::collections::HashSet::new();
    certs.retain(|c| seen.insert(c.clone()));
    seen.clear();
    keys.retain(|k| seen.insert(k.clone()));
    if keys.is_empty() {
        return Err(MumbleError::NoPrivateKey);
    }
    if certs.is_empty() {
        return Err(MumbleError::NoCertificate);
    }
    let mut pairs = Vec::new();
    let mut unsupported = None;
    for key in &keys {
        for (i, cert) in certs.iter().enumerate() {
            match key_matches(cert, key) {
                Ok(true) => pairs.push((i, key.clone())),
                Ok(false) => {}
                Err(e) => unsupported = Some(e),
            }
        }
    }
    let (leaf, key) = match pairs.as_slice() {
        [] => return Err(unsupported.unwrap_or(MumbleError::KeyMismatch)),
        [one] => one.clone(),
        _ => return Err(MumbleError::MultipleIdentities),
    };
    // Leaf first, then each issuer; unrelated certificates are left out.
    let leaf = certs.remove(leaf);
    let mut cert_pem = der_to_pem("CERTIFICATE", &leaf);
    let mut current = crate::certinfo::parse_certificate(&leaf);
    while let Some(info) = current.filter(|c| !c.is_self_issued) {
        let issuer = certs.iter().position(|c| {
            crate::certinfo::parse_certificate(c).is_some_and(|c| c.subject == info.issuer)
        });
        current = issuer.and_then(|i| {
            let der = certs.remove(i);
            cert_pem.push_str(&der_to_pem("CERTIFICATE", &der));
            crate::certinfo::parse_certificate(&der)
        });
    }
    Ok(ClientIdentity {
        cert_pem,
        key_pem: der_to_pem("PRIVATE KEY", &key),
    })
}

type Pkcs12Bags = (Vec<Vec<u8>>, Vec<Vec<u8>>);

/// The certificates and keys of a bundle, `None` when `password` does not
/// open it (or no parser understands it).
fn pkcs12_contents(bytes: &[u8], password: &str) -> Option<Pkcs12Bags> {
    // PBES2/AES as written by OpenSSL 3+ and Mumble, and SHA1/3DES.
    if let Ok(parsed) = ribergshamra_pkcs12::parse_pkcs12(bytes, password) {
        if !parsed.certificates.is_empty() || !parsed.private_keys.is_empty() {
            return Some((
                parsed.certificates,
                parsed.private_keys.iter().map(|k| k.to_vec()).collect(),
            ));
        }
    }
    // Old bundles (40-bit RC2). This parser asserts on malformed input.
    let legacy = std::panic::catch_unwind(|| {
        let pfx = p12::PFX::parse(bytes).ok()?;
        let certs = pfx.cert_x509_bags(password).ok()?;
        let keys = pfx.key_bags(password).ok()?;
        Some((certs, keys))
    });
    if let Ok(Some((certs, keys))) = legacy {
        if !certs.is_empty() || !keys.is_empty() {
            return Some((certs, keys));
        }
    }
    let pem = import_pkcs12_via_openssl(bytes, password).ok()?;
    Some((pem_certificates(&pem), pem_private_keys(&pem)))
}

fn pem_private_keys(pem: &str) -> Vec<Vec<u8>> {
    use rustls::pki_types::{pem::PemObject, PrivateKeyDer};
    PrivateKeyDer::pem_slice_iter(pem.as_bytes())
        .filter_map(|k| k.ok())
        .map(|k| k.secret_der().to_vec())
        .collect()
}

/// `PFX ::= SEQUENCE { version INTEGER (3), … }`
fn looks_like_pkcs12(bytes: &[u8]) -> bool {
    bytes.first() == Some(&0x30)
        && bytes
            .get(..16.min(bytes.len()))
            .is_some_and(|head| head.windows(3).any(|w| w == [0x02, 0x01, 0x03]))
}

#[uniffi::export]
pub fn import_identity_from_pkcs12(
    p12_bytes: Vec<u8>,
    password: String,
) -> Result<ClientIdentity, MumbleError> {
    if !looks_like_pkcs12(&p12_bytes) {
        return Err(MumbleError::InvalidPkcs12);
    }
    let contents = pkcs12_contents(&p12_bytes, &password).or_else(|| {
        // Mumble exports without a password by default; accept such a file
        // even when something was typed.
        (!password.is_empty())
            .then(|| pkcs12_contents(&p12_bytes, ""))
            .flatten()
    });
    let (certs, keys) = contents.ok_or(MumbleError::WrongPassword)?;
    select_identity(certs, keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pkcs12_export_import_roundtrip() {
        let identity = generate_client_identity("Swimble Test User".to_string());
        let password = "TestPassword123!".to_string();

        let p12_bytes = export_identity_to_pkcs12(
            identity.cert_pem.clone(),
            identity.key_pem.clone(),
            password.clone(),
        )
        .expect("Export failed");
        assert!(!p12_bytes.is_empty());

        let imported = import_identity_from_pkcs12(p12_bytes, password).expect("Import failed");

        assert!(!imported.cert_pem.is_empty());
        assert!(!imported.key_pem.is_empty());
        assert_eq!(
            pem_to_der(&identity.cert_pem).unwrap(),
            pem_to_der(&imported.cert_pem).unwrap()
        );
        assert_eq!(
            pem_to_der(&identity.key_pem).unwrap(),
            pem_to_der(&imported.key_pem).unwrap()
        );
    }

    #[test]
    fn test_pkcs12_empty_password_roundtrip() {
        let identity = generate_client_identity("NoPassword User".to_string());
        let password = "".to_string();

        let p12_bytes = export_identity_to_pkcs12(
            identity.cert_pem.clone(),
            identity.key_pem.clone(),
            password.clone(),
        )
        .expect("Export failed");

        let imported =
            import_identity_from_pkcs12(p12_bytes.clone(), password).expect("Import failed");

        assert_eq!(
            pem_to_der(&identity.cert_pem).unwrap(),
            pem_to_der(&imported.cert_pem).unwrap()
        );
    }

    fn der(pem: &str) -> Vec<u8> {
        pem_to_der(pem).unwrap()
    }

    /// A CA and a client certificate it issued.
    fn issued() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let mut ca = CertificateParams::new(vec![]).unwrap();
        ca.distinguished_name.push(DnType::CommonName, "Test CA");
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca_key = KeyPair::generate().unwrap();
        let ca = ca.self_signed(&ca_key).unwrap();
        let mut leaf = CertificateParams::new(vec!["ann".to_string()]).unwrap();
        leaf.distinguished_name.push(DnType::CommonName, "Ann");
        let key = KeyPair::generate().unwrap();
        let leaf = leaf.signed_by(&key, &ca, &ca_key).unwrap();
        (ca.der().to_vec(), leaf.der().to_vec(), key.serialize_der())
    }

    #[test]
    fn import_picks_the_matching_pair_and_keeps_the_chain() {
        let (ca, leaf, key) = issued();
        let stranger = der(&generate_client_identity("other".into()).cert_pem);
        // The issuer comes first in the bundle, as some tools write it.
        let id =
            select_identity(vec![ca.clone(), stranger, leaf.clone()], vec![key.clone()]).unwrap();
        assert_eq!(
            pem_certificates(&id.cert_pem),
            vec![leaf.clone(), ca.clone()]
        );
        assert_eq!(der(&id.key_pem), key);
        assert!(validate_client_identity(id.cert_pem.clone(), id.key_pem.clone()).is_ok());
        // The chain survives export and import.
        let p12 = export_identity_to_pkcs12(id.cert_pem.clone(), id.key_pem.clone(), "pw".into())
            .unwrap();
        assert_eq!(import_identity_from_pkcs12(p12, "pw".into()).unwrap(), id);
    }

    #[test]
    fn import_errors_say_what_is_wrong() {
        let (ca, leaf, key) = issued();
        let other = generate_client_identity("other".into());
        let (other_cert, other_key) = (der(&other.cert_pem), der(&other.key_pem));
        assert_eq!(
            select_identity(vec![leaf.clone()], vec![]),
            Err(MumbleError::NoPrivateKey)
        );
        assert_eq!(
            select_identity(vec![], vec![key.clone()]),
            Err(MumbleError::NoCertificate)
        );
        assert_eq!(
            select_identity(vec![ca, leaf.clone()], vec![other_key.clone()]),
            Err(MumbleError::KeyMismatch)
        );
        assert_eq!(
            select_identity(vec![leaf, other_cert], vec![key, other_key]),
            Err(MumbleError::MultipleIdentities)
        );
        let p12 = export_identity_to_pkcs12(
            other.cert_pem.clone(),
            other.key_pem.clone(),
            "right".into(),
        )
        .unwrap();
        assert_eq!(
            import_identity_from_pkcs12(p12, "wrong".into()),
            Err(MumbleError::WrongPassword)
        );
        assert_eq!(
            import_identity_from_pkcs12(b"not a bundle".to_vec(), String::new()),
            Err(MumbleError::InvalidPkcs12)
        );
        let third = generate_client_identity("third".into());
        assert_eq!(
            validate_client_identity(third.cert_pem, other.key_pem),
            Err(MumbleError::KeyMismatch)
        );
    }

    /// Bundles written by OpenSSL, as Mumble does (AES and legacy ciphers,
    /// with and without a password), and ours read by OpenSSL.
    #[test]
    fn pkcs12_interoperates_with_openssl() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let id = generate_client_identity("Interop".into());
        let path = |n: &str| dir.path().join(n).to_str().unwrap().to_string();
        std::fs::write(path("c.pem"), &id.cert_pem).unwrap();
        std::fs::write(path("k.pem"), &id.key_pem).unwrap();
        for (password, extra) in [
            ("", vec![]),
            ("Secret123!", vec![]),
            (
                "legacy",
                vec!["-certpbe", "PBE-SHA1-3DES", "-keypbe", "PBE-SHA1-3DES"],
            ),
        ] {
            let out = path("o.p12");
            let ok = Command::new(openssl_binary())
                .args([
                    "pkcs12",
                    "-export",
                    "-in",
                    &path("c.pem"),
                    "-inkey",
                    &path("k.pem"),
                ])
                .args(["-out", &out, "-passout", &format!("pass:{password}")])
                .args(&extra)
                .output()
                .expect("openssl is needed for this test");
            assert!(
                ok.status.success(),
                "{}",
                String::from_utf8_lossy(&ok.stderr)
            );
            let got =
                import_identity_from_pkcs12(std::fs::read(&out).unwrap(), password.into()).unwrap();
            assert_eq!(der(&got.cert_pem), der(&id.cert_pem));
            assert_eq!(der(&got.key_pem), der(&id.key_pem));

            let ours =
                export_identity_to_pkcs12(id.cert_pem.clone(), id.key_pem.clone(), password.into())
                    .unwrap();
            let pem = import_pkcs12_via_openssl(&ours, password).unwrap();
            assert_eq!(pem_certificates(&pem), vec![der(&id.cert_pem)]);
            assert_eq!(pem_private_keys(&pem).len(), 1);
        }
        // A chain of any length survives, without any legacy cipher.
        let issuers: Vec<String> = ["One", "Two", "Three"]
            .map(|n| generate_client_identity(n.into()).cert_pem)
            .into();
        let chain = format!("{}{}", id.cert_pem, issuers.concat());
        let ours =
            export_identity_to_pkcs12(chain.clone(), id.key_pem.clone(), "p".into()).unwrap();
        std::fs::write(path("chain.p12"), &ours).unwrap();
        let read = Command::new(openssl_binary())
            .args(["pkcs12", "-in", &path("chain.p12"), "-nodes", "-passin"])
            .arg("pass:p")
            .output()
            .unwrap();
        assert!(
            read.status.success(),
            "{}",
            String::from_utf8_lossy(&read.stderr)
        );
        let mut got = pem_certificates(&String::from_utf8_lossy(&read.stdout));
        let mut want = pem_certificates(&chain);
        got.sort();
        want.sort();
        assert_eq!(got, want);
        let back = import_identity_from_pkcs12(ours, "p".into()).unwrap();
        // They did not issue this certificate, so the import leaves them out.
        assert_eq!(pem_certificates(&back.cert_pem), [der(&id.cert_pem)]);
    }
}
