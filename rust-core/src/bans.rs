//! Ban-list entries: conversion between the wire format (IPv6 based, IPv4 as
//! `::ffff:a.b.c.d` with 96 added to the prefix) and what the editor shows.
use crate::proto::ban_list::BanEntry;
use crate::{BanEntryInfo, MumbleError};
use std::net::{IpAddr, Ipv6Addr};

fn octets(address: &[u8]) -> Option<[u8; 16]> {
    match address.len() {
        16 => address.try_into().ok(),
        4 => Some(
            std::net::Ipv4Addr::new(address[0], address[1], address[2], address[3])
                .to_ipv6_mapped()
                .octets(),
        ),
        _ => None,
    }
}

/// Text form of a peer address (`UserStats.address`), `None` when absent.
pub fn address_text(address: &[u8]) -> Option<String> {
    let octets = octets(address)?;
    if octets == [0; 16] {
        return None;
    }
    let v6 = Ipv6Addr::from(octets);
    Some(match v6.to_ipv4_mapped() {
        Some(v4) => v4.to_string(),
        None => v6.to_string(),
    })
}

/// An entry without an address (Mumble 1.6 certificate ban) has an empty `ip`.
pub fn decode(entry: BanEntry) -> BanEntryInfo {
    let octets = octets(&entry.address).unwrap_or_default();
    let v6 = Ipv6Addr::from(octets);
    let (ip, mask) = if octets == [0; 16] {
        (String::new(), entry.mask)
    } else {
        match v6.to_ipv4_mapped().filter(|_| entry.mask >= 96) {
            Some(v4) => (v4.to_string(), entry.mask - 96),
            // A prefix wider than all of IPv4 stays in IPv6 notation.
            None => (v6.to_string(), entry.mask),
        }
    };
    BanEntryInfo {
        ip,
        mask,
        name: entry.name.unwrap_or_default(),
        hash: entry.hash.unwrap_or_default(),
        reason: entry.reason.unwrap_or_default(),
        start: entry.start.unwrap_or_default(),
        duration: entry.duration.unwrap_or(0),
    }
}

/// The wire form. Fails instead of ever sending an address the user did not
/// enter: a wrong one could ban everybody.
pub fn encode(ban: &BanEntryInfo) -> Result<BanEntry, MumbleError> {
    let ip = ban.ip.trim();
    let (address, mask) = if ip.is_empty() {
        if ban.hash.trim().is_empty() {
            return Err(MumbleError::InvalidBan);
        }
        (vec![0; 16], ban.mask)
    } else {
        match ip.parse::<IpAddr>() {
            Ok(IpAddr::V4(v4)) if ban.mask <= 32 => {
                (v4.to_ipv6_mapped().octets().to_vec(), 96 + ban.mask)
            }
            Ok(IpAddr::V6(v6)) if ban.mask <= 128 => (v6.octets().to_vec(), ban.mask),
            _ => return Err(MumbleError::InvalidBan),
        }
    };
    let text = |s: &String| (!s.is_empty()).then(|| s.clone());
    Ok(BanEntry {
        address,
        mask,
        name: text(&ban.name),
        hash: text(&ban.hash),
        reason: text(&ban.reason),
        start: text(&ban.start),
        duration: Some(ban.duration),
    })
}

/// Whether a new or changed entry is one the server accepts: an address with
/// a prefix of at least 8 bits, or (`certificate_only`, Mumble 1.6) just a
/// certificate hash.
#[uniffi::export]
pub fn is_valid_ban(ban: BanEntryInfo, certificate_only: bool) -> bool {
    let hash = ban.hash.trim();
    let valid_hash = hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    if !hash.is_empty() && !valid_hash {
        return false;
    }
    match ban.ip.trim() {
        "" => certificate_only && valid_hash,
        ip => match ip.parse::<IpAddr>() {
            Ok(IpAddr::V4(v4)) => (8..=32).contains(&ban.mask) && !v4.is_unspecified(),
            Ok(IpAddr::V6(v6)) => (8..=128).contains(&ban.mask) && !v6.is_unspecified(),
            Err(_) => false,
        },
    }
}

/// Whether two lists hold the same entries, in any order.
pub fn same_list(a: &[BanEntryInfo], b: &[BanEntryInfo]) -> bool {
    let sorted = |list: &[BanEntryInfo]| {
        let mut v: Vec<_> = list
            .iter()
            .map(|b| {
                (
                    b.ip.clone(),
                    b.mask,
                    b.hash.clone(),
                    b.name.clone(),
                    b.reason.clone(),
                    b.start.clone(),
                    b.duration,
                )
            })
            .collect();
        v.sort();
        v
    };
    a.len() == b.len() && sorted(a) == sorted(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ban(ip: &str, mask: u32, hash: &str) -> BanEntryInfo {
        BanEntryInfo {
            ip: ip.into(),
            mask,
            name: "n".into(),
            hash: hash.into(),
            reason: String::new(),
            start: "2026-01-01T00:00:00".into(),
            duration: 60,
        }
    }
    const HASH: &str = "00112233445566778899aabbccddeeff00112233";

    #[test]
    fn round_trips() {
        for b in [
            ban("192.0.2.7", 24, ""),
            ban("192.0.2.7", 32, HASH),
            ban("2001:db8::1", 64, ""),
            // Certificate only.
            ban("", 0, HASH),
            // Wider than IPv4: must not turn into something else.
            ban("::ffff:192.0.2.0", 90, ""),
        ] {
            assert_eq!(decode(encode(&b).unwrap()), b);
        }
        let wire = encode(&ban("192.0.2.7", 24, "")).unwrap();
        assert_eq!(wire.mask, 120);
        assert_eq!(&wire.address[10..], &[0xff, 0xff, 192, 0, 2, 7]);
    }

    #[test]
    fn a_bad_address_is_an_error_not_a_zero_address() {
        for b in [
            ban("192.0.2", 24, ""),
            ban("example.org", 32, ""),
            ban("192.0.2.1", 33, ""),
            ban("::1", 129, ""),
            ban("", 0, ""),
        ] {
            assert_eq!(encode(&b), Err(MumbleError::InvalidBan), "{b:?}");
            assert!(!is_valid_ban(b, true));
        }
    }

    #[test]
    fn new_entries_are_checked_strictly() {
        assert!(is_valid_ban(ban("192.0.2.1", 8, ""), false));
        assert!(!is_valid_ban(ban("192.0.2.1", 7, ""), false));
        assert!(!is_valid_ban(ban("0.0.0.0", 32, ""), false));
        assert!(!is_valid_ban(ban("", 0, HASH), false));
        assert!(is_valid_ban(ban("", 0, HASH), true));
        assert!(!is_valid_ban(ban("192.0.2.1", 32, "abc"), true));
    }

    #[test]
    fn lists_compare_without_order() {
        let (a, b) = (ban("192.0.2.1", 32, ""), ban("192.0.2.2", 32, ""));
        assert!(same_list(&[a.clone(), b.clone()], &[b.clone(), a.clone()]));
        assert!(!same_list(
            std::slice::from_ref(&a),
            &[a.clone(), a.clone()]
        ));
        assert!(!same_list(&[a], &[b]));
    }

    #[test]
    fn peer_addresses() {
        assert_eq!(address_text(&[127, 0, 0, 1]).as_deref(), Some("127.0.0.1"));
        assert_eq!(address_text(&[]), None);
        assert_eq!(address_text(&[0; 16]), None);
        assert_eq!(
            address_text(&Ipv6Addr::LOCALHOST.octets()).as_deref(),
            Some("::1")
        );
    }
}
