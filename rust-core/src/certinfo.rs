//! Display metadata of X.509 certificates. A small, bounds-checked DER walk:
//! it never validates trust, and hostile input can only yield `None`.
use sha1::Digest as _;

/// What a certificate says about itself. All text is untrusted.
#[derive(uniffi::Record, Clone, Debug, PartialEq)]
pub struct CertificateInfo {
    /// `CN=…, O=…`.
    pub subject: String,
    pub subject_common_name: Option<String>,
    pub issuer: String,
    pub issuer_common_name: Option<String>,
    /// Subject alternative name or `emailAddress`.
    pub emails: Vec<String>,
    pub dns_names: Vec<String>,
    /// Upper-case hex, colon separated.
    pub serial: String,
    /// Seconds since the Unix epoch.
    pub not_before: Option<i64>,
    pub not_after: Option<i64>,
    pub is_ca: bool,
    pub is_self_issued: bool,
    /// Lower-case hex (Mumble's certificate hash).
    pub sha1: String,
    /// Upper-case hex, colon separated (as shown when trusting a server).
    pub sha256: String,
    pub der: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Tlv<'a> {
    tag: u8,
    value: &'a [u8],
    /// Tag, length and value.
    raw: &'a [u8],
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn next(&mut self) -> Option<Tlv<'a>> {
        let input = self.0;
        let (&tag, rest) = input.split_first()?;
        // Multi-byte tags do not occur in certificates.
        if tag & 0x1F == 0x1F {
            return None;
        }
        let (&first, mut rest) = rest.split_first()?;
        let length = if first < 0x80 {
            first as usize
        } else {
            let count = (first & 0x7F) as usize;
            if count == 0 || count > 4 || rest.len() < count {
                return None;
            }
            let (bytes, tail) = rest.split_at(count);
            rest = tail;
            bytes.iter().fold(0usize, |n, b| (n << 8) | *b as usize)
        };
        if rest.len() < length {
            return None;
        }
        let (value, tail) = rest.split_at(length);
        let raw = &input[..input.len() - tail.len()];
        self.0 = tail;
        Some(Tlv { tag, value, raw })
    }

    fn expect(&mut self, tag: u8) -> Option<Tlv<'a>> {
        self.next().filter(|t| t.tag == tag)
    }
}

const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const OID: u8 = 0x06;
const EMAIL_OID: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x01];

fn text(tlv: Tlv<'_>) -> Option<String> {
    let s = match tlv.tag {
        // BMPString
        0x1E => {
            let units: Vec<u16> = tlv
                .value
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        }
        // UTF8, Printable, IA5, Teletex, Visible
        0x0C | 0x13 | 0x16 | 0x14 | 0x1A => String::from_utf8_lossy(tlv.value).into_owned(),
        _ => return None,
    };
    Some(s.chars().filter(|c| !c.is_control()).take(512).collect())
}

struct Name {
    display: String,
    common_name: Option<String>,
    emails: Vec<String>,
}

fn name(der: &[u8]) -> Name {
    let mut parts = Vec::new();
    let mut common_name = None;
    let mut emails = Vec::new();
    let mut sets = Reader(der);
    while let Some(set) = sets.next().filter(|t| t.tag == SET) {
        let mut attributes = Reader(set.value);
        while let Some(attribute) = attributes.next().filter(|t| t.tag == SEQUENCE) {
            let mut fields = Reader(attribute.value);
            let (Some(oid), Some(value)) = (fields.expect(OID), fields.next().and_then(text))
            else {
                continue;
            };
            let label = match oid.value {
                [0x55, 0x04, 0x03] => {
                    common_name.get_or_insert_with(|| value.clone());
                    "CN"
                }
                [0x55, 0x04, 0x06] => "C",
                [0x55, 0x04, 0x07] => "L",
                [0x55, 0x04, 0x08] => "ST",
                [0x55, 0x04, 0x0A] => "O",
                [0x55, 0x04, 0x0B] => "OU",
                EMAIL_OID => {
                    emails.push(value.clone());
                    "E"
                }
                _ => continue,
            };
            parts.push(format!("{label}={value}"));
        }
    }
    Name {
        display: parts.join(", "),
        common_name,
        emails,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// UTCTime / GeneralizedTime (both must be in UTC in certificates).
fn time(tlv: Tlv<'_>) -> Option<i64> {
    let s = std::str::from_utf8(tlv.value).ok()?.strip_suffix('Z')?;
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (year, rest) = match (tlv.tag, s.len()) {
        (0x17, 12) => {
            let y: i64 = s[..2].parse().ok()?;
            (if y >= 50 { 1900 + y } else { 2000 + y }, &s[2..])
        }
        (0x18, 14) => (s[..4].parse().ok()?, &s[4..]),
        _ => return None,
    };
    let n = |i: usize| rest[i..i + 2].parse::<i64>().ok();
    let (month, day, h, m, sec) = (n(0)?, n(2)?, n(4)?, n(6)?, n(8)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || h > 23 || m > 59 || sec > 60 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + h * 3600 + m * 60 + sec)
}

fn colon_hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Metadata of one DER certificate, `None` when it is not one.
pub fn parse_certificate(der: &[u8]) -> Option<CertificateInfo> {
    let certificate = Reader(der).expect(SEQUENCE)?;
    let mut tbs = Reader(Reader(certificate.value).expect(SEQUENCE)?.value);
    let mut field = tbs.next()?;
    if field.tag == 0xA0 {
        field = tbs.next()?;
    }
    if field.tag != 0x02 {
        return None;
    }
    let serial = colon_hex(&field.value[..field.value.len().min(64)]);
    tbs.expect(SEQUENCE)?;
    let issuer_tlv = tbs.expect(SEQUENCE)?;
    let mut validity = Reader(tbs.expect(SEQUENCE)?.value);
    let not_before = validity.next().and_then(time);
    let not_after = validity.next().and_then(time);
    let subject_tlv = tbs.expect(SEQUENCE)?;
    tbs.expect(SEQUENCE)?;
    let issuer = name(issuer_tlv.value);
    let subject = name(subject_tlv.value);

    let mut emails = Vec::new();
    let mut dns_names = Vec::new();
    let mut is_ca = false;
    while let Some(tlv) = tbs.next() {
        if tlv.tag != 0xA3 {
            continue;
        }
        let Some(list) = Reader(tlv.value).expect(SEQUENCE) else {
            break;
        };
        let mut extensions = Reader(list.value);
        while let Some(extension) = extensions.expect(SEQUENCE) {
            let mut parts = Reader(extension.value);
            let Some(oid) = parts.expect(OID) else {
                continue;
            };
            let mut value = parts.next();
            // Optional `critical` flag.
            if value.is_some_and(|v| v.tag == 0x01) {
                value = parts.next();
            }
            let Some(value) = value.filter(|v| v.tag == 0x04) else {
                continue;
            };
            let Some(inner) = Reader(value.value).expect(SEQUENCE) else {
                continue;
            };
            match oid.value {
                // subjectAltName
                [0x55, 0x1D, 0x11] => {
                    let mut names = Reader(inner.value);
                    while let Some(n) = names.next() {
                        let list = match n.tag {
                            0x81 => &mut emails,
                            0x82 => &mut dns_names,
                            _ => continue,
                        };
                        if list.len() < 64 {
                            list.extend(text(Tlv { tag: 0x16, ..n }));
                        }
                    }
                }
                // basicConstraints
                [0x55, 0x1D, 0x13] => {
                    is_ca = Reader(inner.value)
                        .next()
                        .is_some_and(|v| v.tag == 0x01 && v.value.first().is_some_and(|b| *b != 0));
                }
                _ => {}
            }
        }
    }
    for email in subject.emails {
        if !emails.contains(&email) {
            emails.push(email);
        }
    }
    // Ignore anything after the certificate itself.
    let der = certificate.raw;
    Some(CertificateInfo {
        subject: subject.display,
        subject_common_name: subject.common_name,
        issuer: issuer.display,
        issuer_common_name: issuer.common_name,
        emails,
        dns_names,
        serial,
        not_before,
        not_after,
        is_ca,
        is_self_issued: issuer_tlv.raw == subject_tlv.raw,
        sha1: crate::state::hex_lower(&sha1::Sha1::digest(der)),
        sha256: crate::connection::certificate_fingerprint(der),
        der: der.to_vec(),
    })
}

/// The `SubjectPublicKeyInfo` of a certificate.
pub fn subject_public_key_info(der: &[u8]) -> Option<&[u8]> {
    let mut tbs = Reader(
        Reader(Reader(der).expect(SEQUENCE)?.value)
            .expect(SEQUENCE)?
            .value,
    );
    let first = tbs.next()?;
    if first.tag == 0xA0 {
        tbs.expect(0x02)?;
    }
    // Signature algorithm, issuer, validity, subject.
    for _ in 0..4 {
        tbs.expect(SEQUENCE)?;
    }
    Some(tbs.expect(SEQUENCE)?.raw)
}

/// Metadata of every certificate in `chain`; entries that do not parse are
/// left out.
pub fn parse_chain<T: AsRef<[u8]>>(chain: &[T]) -> Vec<CertificateInfo> {
    chain
        .iter()
        .take(16)
        .filter_map(|der| parse_certificate(der.as_ref()))
        .collect()
}

/// Certificates in a PEM text (an identity's certificate and its chain).
#[uniffi::export]
pub fn inspect_certificates_pem(pem: String) -> Vec<CertificateInfo> {
    parse_chain(&crate::cert::pem_certificates(&pem))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, SanType};

    fn sample() -> Vec<u8> {
        let mut params = CertificateParams::new(vec!["voice.example.org".to_string()]).unwrap();
        params
            .subject_alt_names
            .push(SanType::Rfc822Name("ann@example.org".try_into().unwrap()));
        params.distinguished_name.push(DnType::CommonName, "Ann Ö");
        params
            .distinguished_name
            .push(DnType::OrganizationName, "Example");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.not_before = rcgen::date_time_ymd(2020, 2, 29);
        params.not_after = rcgen::date_time_ymd(2051, 1, 2);
        let key = KeyPair::generate().unwrap();
        params.self_signed(&key).unwrap().der().to_vec()
    }

    #[test]
    fn reads_names_dates_and_extensions() {
        let der = sample();
        let c = parse_certificate(&der).unwrap();
        assert_eq!(c.subject_common_name.as_deref(), Some("Ann Ö"));
        assert!(c.subject.contains("O=Example"));
        assert_eq!(c.issuer, c.subject);
        assert!(c.is_self_issued && c.is_ca);
        assert_eq!(c.emails, vec!["ann@example.org"]);
        assert_eq!(c.dns_names, vec!["voice.example.org"]);
        assert_eq!(c.not_before, Some(1_582_934_400));
        // GeneralizedTime (after 2049).
        assert_eq!(c.not_after, Some(2_556_230_400));
        assert_eq!(c.sha1, crate::client::cert_sha1_hex(&der));
        assert_eq!(c.der, der);
    }

    #[test]
    fn damaged_input_never_panics() {
        let der = sample();
        for end in 0..der.len() {
            assert!(parse_certificate(&der[..end]).is_none());
        }
        let mut seed = 0x9E37_79B9u32;
        for _ in 0..20_000 {
            let mut copy = der.clone();
            for _ in 0..3 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let i = seed as usize % copy.len();
                copy[i] = (seed >> 24) as u8;
            }
            let _ = parse_certificate(&copy);
        }
    }
}
