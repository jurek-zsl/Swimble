//! Random and damaged input for everything that reads bytes from the network.
//! Seeded, so a failure repeats: the seed is in the message.
use crate::audio_mixer::AudioMixer;
use crate::crypt_ocb2::CryptStateOCB2;
use crate::state::ClientState;
use crate::voice_packet::{
    decode_server_voice, decode_udp_ping_reply, decode_varint, encode_varint, ServerVoicePacket,
};
use crate::{proto, udp_proto};
use prost::Message;
use rand::{rngs::StdRng, RngExt, SeedableRng};

/// Flips, inserts, removes and cuts bytes.
fn damage(rng: &mut StdRng, bytes: &mut Vec<u8>) {
    for _ in 0..rng.random_range(1..5) {
        if bytes.is_empty() {
            bytes.push(rng.random());
        }
        let at = rng.random_range(0..bytes.len());
        match rng.random_range(0..4) {
            0 => bytes[at] ^= 1 << rng.random_range(0..8),
            1 => bytes.insert(
                at,
                [0x00, 0x7F, 0x80, 0xF8, 0xFF, rng.random()][rng.random_range(0..6)],
            ),
            2 => drop(bytes.remove(at)),
            _ => bytes.truncate(at),
        }
    }
}

fn noise(rng: &mut StdRng, max: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; rng.random_range(0..max)];
    rng.fill(&mut bytes[..]);
    bytes
}

#[test]
fn varints_survive_noise_and_round_trip() {
    let mut rng = StdRng::seed_from_u64(1);
    for _ in 0..200_000 {
        let bytes = noise(&mut rng, 14);
        if let Ok((_, read)) = decode_varint(&bytes) {
            assert!(read >= 1 && read <= bytes.len(), "{bytes:?}");
        }
        let value = rng.random::<u64>() >> rng.random_range(0..64);
        let mut encoded = Vec::new();
        encode_varint(value, &mut encoded);
        assert_eq!(decode_varint(&encoded).unwrap(), (value, encoded.len()));
    }
    assert!(decode_varint(&[0xF8; 100_000]).is_err());
}

fn voice(rng: &mut StdRng) -> Vec<u8> {
    let opus = noise(rng, 60);
    if rng.random() {
        let mut bytes = vec![0];
        udp_proto::Audio {
            header: Some(udp_proto::audio::Header::Context(rng.random_range(0..4))),
            sender_session: rng.random_range(0..5),
            frame_number: rng.random::<u64>() >> rng.random_range(0..64),
            opus_data: opus,
            positional_data: (0..rng.random_range(0..5))
                .map(|_| f32::from_bits(rng.random()))
                .collect(),
            volume_adjustment: f32::from_bits(rng.random()),
            is_terminator: rng.random(),
        }
        .encode(&mut bytes)
        .unwrap();
        bytes
    } else {
        let mut bytes = vec![4 << 5 | rng.random_range(0..32)];
        encode_varint(rng.random_range(0..5), &mut bytes);
        encode_varint(rng.random::<u64>() >> rng.random_range(0..64), &mut bytes);
        encode_varint(
            opus.len() as u64 | if rng.random() { 0x2000 } else { 0 },
            &mut bytes,
        );
        bytes.extend(opus);
        bytes
    }
}

/// Whatever decodes must also be safe to play: finite samples, bounded state.
#[test]
fn damaged_voice_never_breaks_the_mixer() {
    let mut rng = StdRng::seed_from_u64(2);
    let mut mixer = AudioMixer::new().unwrap();
    let mut accepted = 0;
    for round in 0..30_000 {
        let mut bytes = voice(&mut rng);
        if rng.random() {
            damage(&mut rng, &mut bytes);
        }
        let _ = decode_udp_ping_reply(&bytes);
        if let Ok(packet) = decode_server_voice(&bytes) {
            accepted += 1;
            feed(&mut mixer, packet);
        }
        if round % 8 == 0 {
            render(&mut mixer, round);
        }
    }
    assert!(
        accepted > 5_000,
        "too few packets reached the mixer: {accepted}"
    );
}

fn feed(mixer: &mut AudioMixer, packet: ServerVoicePacket) {
    let _ = mixer.process_incoming_voice(packet, 1.0, false, false);
}

fn render(mixer: &mut AudioMixer, round: usize) {
    let mut out = [0.0f32; 960];
    let written = mixer.render(480, round.is_multiple_of(64), &mut out);
    assert!(
        out[..written].iter().all(|x| x.is_finite()),
        "round {round}"
    );
}

/// Datagrams are lost, repeated, reordered and forged, and either side may be
/// told to start over. What decrypts is always something that was really sent.
#[test]
fn encryption_survives_a_hostile_network() {
    for seed in 0..40 {
        let mut rng = StdRng::seed_from_u64(seed);
        let key: [u8; 16] = rng.random();
        let (a, b): ([u8; 16], [u8; 16]) = (rng.random(), rng.random());
        let mut sender = CryptStateOCB2::new(&key, &a, &b);
        let mut receiver = CryptStateOCB2::new(&key, &b, &a);
        let mut wire: Vec<Vec<u8>> = Vec::new();
        for round in 0u32..3_000 {
            let mut plain = round.to_be_bytes().to_vec();
            plain.extend(noise(&mut rng, 80));
            plain.push(0xAA);
            let mut sealed = vec![0; plain.len() + 4];
            sender.encrypt(&plain, &mut sealed).unwrap();
            wire.push(sealed);
            if rng.random_range(0..10) == 0 {
                continue; // Held back: delivered later or never.
            }
            let at = if rng.random_range(0..5) == 0 {
                rng.random_range(0..wire.len())
            } else {
                wire.len() - 1
            };
            let mut datagram = wire[at].clone();
            if rng.random() {
                wire.remove(at);
            }
            let forged = rng.random_range(0..6) == 0;
            if forged {
                damage(&mut rng, &mut datagram);
            }
            let mut out = vec![0; datagram.len()];
            if let Ok(n) = receiver.decrypt(&datagram, &mut out) {
                if n == 0 {
                    continue; // A cut packet may leave nothing to check.
                }
                let number = u32::from_be_bytes(out[..4].try_into().unwrap());
                assert!(
                    number <= round && out[n - 1] == 0xAA,
                    "seed {seed} round {round}: forged data accepted"
                );
            }
            if wire.len() > 40 {
                wire.remove(0);
            }
            if rng.random_range(0..200) == 0 {
                // Nonces of the wrong length change nothing.
                assert!(!receiver.set_decrypt_nonce(&noise(&mut rng, 15)));
                assert!(receiver.set_decrypt_nonce(&sender.encrypt_nonce()));
                wire.clear();
            }
        }
        // After a resync the next packet always arrives.
        assert!(receiver.set_decrypt_nonce(&sender.encrypt_nonce()));
        let (mut sealed, mut out) = ([0; 9], [0; 9]);
        sender.encrypt(b"after", &mut sealed).unwrap();
        assert_eq!(
            receiver.decrypt(&sealed, &mut out).unwrap(),
            5,
            "seed {seed}"
        );
        assert_eq!(&out[..5], b"after");
    }
}

/// Servers may send channels, users and actions in any order and with any
/// numbers. Links and parents to channels that don't exist must do no harm.
#[test]
fn damaged_server_state_stays_consistent() {
    let mut rng = StdRng::seed_from_u64(3);
    let mut state = ClientState::new();
    for _ in 0..40_000 {
        let id = |rng: &mut StdRng| {
            rng.random_bool(0.9).then(|| {
                if rng.random_bool(0.9) {
                    rng.random_range(0..12)
                } else {
                    rng.random()
                }
            })
        };
        let ids = |rng: &mut StdRng| {
            (0..rng.random_range(0..4))
                .map(|_| rng.random_range(0..12))
                .collect::<Vec<u32>>()
        };
        match rng.random_range(0..5) {
            0 => {
                let mut bytes = proto::ChannelState {
                    channel_id: id(&mut rng),
                    parent: id(&mut rng),
                    name: rng
                        .random_bool(0.5)
                        .then(|| "x".repeat(rng.random_range(0..40))),
                    links: ids(&mut rng),
                    links_add: ids(&mut rng),
                    links_remove: ids(&mut rng),
                    position: rng.random_bool(0.3).then(|| rng.random()),
                    ..Default::default()
                }
                .encode_to_vec();
                if rng.random_bool(0.3) {
                    damage(&mut rng, &mut bytes);
                }
                if let Ok(message) = proto::ChannelState::decode(&bytes[..]) {
                    state.update_channel(message);
                }
            }
            1 => {
                let mut bytes = proto::UserState {
                    session: id(&mut rng),
                    channel_id: id(&mut rng),
                    name: rng.random_bool(0.5).then(|| "n".into()),
                    listening_channel_add: ids(&mut rng),
                    listening_channel_remove: ids(&mut rng),
                    texture_hash: rng.random_bool(0.2).then(|| noise(&mut rng, 24)),
                    comment: rng.random_bool(0.2).then(|| "c".into()),
                    ..Default::default()
                }
                .encode_to_vec();
                if rng.random_bool(0.3) {
                    damage(&mut rng, &mut bytes);
                }
                if let Ok(message) = proto::UserState::decode(&bytes[..]) {
                    state.update_user(message);
                }
            }
            2 => drop(state.remove_channel(rng.random_range(0..12))),
            3 => drop(state.remove_user(rng.random_range(0..12))),
            _ => {
                state.update_context_action(proto::ContextActionModify {
                    action: noise(&mut rng, 4)
                        .iter()
                        .map(|b| (b % 26 + b'a') as char)
                        .collect(),
                    text: Some("Do it".into()),
                    context: Some(rng.random()),
                    operation: Some(rng.random_range(0..3)),
                });
            }
        }
    }
    let (channels, users) = (state.channels_list(), state.users_list());
    let mut sessions: Vec<_> = users.iter().map(|u| u.session_id).collect();
    sessions.sort_unstable();
    sessions.dedup();
    assert_eq!(sessions.len(), users.len(), "a session appears once");
    assert!(
        channels.iter().all(|c| !c.links.contains(&c.id)),
        "no channel is linked to itself"
    );
}
