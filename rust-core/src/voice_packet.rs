use prost::Message;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum VoicePacketError {
    UnexpectedEof,
    InvalidVarInt,
    UnsupportedCodec(u8),
    InvalidPacketType,
}

impl std::fmt::Display for VoicePacketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}

impl std::error::Error for VoicePacketError {}

/// Mumble VarInt encoder
pub fn encode_varint(value: u64, buf: &mut Vec<u8>) {
    let mut i = value;
    if (i & 0x8000000000000000) != 0 && (!i < 0x100000000) {
        // Signed / negative number
        i = !i;
        if i <= 0x3 {
            buf.push(0xFC | (i as u8));
            return;
        } else {
            buf.push(0xF8);
        }
    }

    if i < 0x80 {
        buf.push(i as u8);
    } else if i < 0x4000 {
        buf.push(((i >> 8) as u8) | 0x80);
        buf.push((i & 0xFF) as u8);
    } else if i < 0x200000 {
        buf.push(((i >> 16) as u8) | 0xC0);
        buf.push(((i >> 8) & 0xFF) as u8);
        buf.push((i & 0xFF) as u8);
    } else if i < 0x10000000 {
        buf.push(((i >> 24) as u8) | 0xE0);
        buf.push(((i >> 16) & 0xFF) as u8);
        buf.push(((i >> 8) & 0xFF) as u8);
        buf.push((i & 0xFF) as u8);
    } else if i < 0x100000000 {
        buf.push(0xF0);
        buf.extend_from_slice(&(i as u32).to_be_bytes());
    } else {
        buf.push(0xF4);
        buf.extend_from_slice(&i.to_be_bytes());
    }
}

/// Mumble VarInt decoder returning (value, bytes_consumed)
pub fn decode_varint(data: &[u8]) -> Result<(u64, usize), VoicePacketError> {
    if data.is_empty() {
        return Err(VoicePacketError::UnexpectedEof);
    }
    let v = data[0] as u64;
    if (v & 0x80) == 0 {
        Ok((v & 0x7F, 1))
    } else if (v & 0xC0) == 0x80 {
        if data.len() < 2 {
            return Err(VoicePacketError::UnexpectedEof);
        }
        let res = ((v & 0x3F) << 8) | (data[1] as u64);
        Ok((res, 2))
    } else if (v & 0xF0) == 0xF0 {
        match v & 0xFC {
            0xF0 => {
                if data.len() < 5 {
                    return Err(VoicePacketError::UnexpectedEof);
                }
                let res = u32::from_be_bytes(data[1..5].try_into().unwrap()) as u64;
                Ok((res, 5))
            }
            0xF4 => {
                if data.len() < 9 {
                    return Err(VoicePacketError::UnexpectedEof);
                }
                let res = u64::from_be_bytes(data[1..9].try_into().unwrap());
                Ok((res, 9))
            }
            // Negation applies to one plain number. Nesting it is never
            // produced by a sender and would let a packet recurse freely.
            0xF8 if data.get(1).is_some_and(|&b| b & 0xF8 == 0xF8) => {
                Err(VoicePacketError::InvalidVarInt)
            }
            0xF8 => {
                let (inner, read) = decode_varint(&data[1..])?;
                Ok((!inner, 1 + read))
            }
            0xFC => Ok((!(v & 0x03), 1)),
            _ => Err(VoicePacketError::InvalidVarInt),
        }
    } else if (v & 0xF0) == 0xE0 {
        if data.len() < 4 {
            return Err(VoicePacketError::UnexpectedEof);
        }
        let res = ((v & 0x0F) << 24)
            | ((data[1] as u64) << 16)
            | ((data[2] as u64) << 8)
            | (data[3] as u64);
        Ok((res, 4))
    } else if (v & 0xE0) == 0xC0 {
        if data.len() < 3 {
            return Err(VoicePacketError::UnexpectedEof);
        }
        let res = ((v & 0x1F) << 16) | ((data[1] as u64) << 8) | (data[2] as u64);
        Ok((res, 3))
    } else {
        Err(VoicePacketError::InvalidVarInt)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClientVoicePacket {
    pub positional_data: Option<[f32; 3]>,
    pub target: u8,
    pub sequence: u64,
    pub is_terminator: bool,
    pub opus_payload: Vec<u8>,
}

/// Mumble 1.5+ uses a one-byte message type followed by protobuf, including
/// voice tunneled over TCP. Older servers retain the legacy Opus framing.
pub fn encode_client_voice_versioned(packet: ClientVoicePacket, modern: bool) -> Vec<u8> {
    if !modern {
        return encode_client_voice(&packet);
    }
    let message = crate::udp_proto::Audio {
        header: Some(crate::udp_proto::audio::Header::Target(
            packet.target as u32,
        )),
        frame_number: packet.sequence,
        opus_data: packet.opus_payload,
        positional_data: packet
            .positional_data
            .filter(|p| p.iter().all(|x| x.is_finite()))
            .map(Vec::from)
            .unwrap_or_default(),
        is_terminator: packet.is_terminator,
        ..Default::default()
    };
    let mut encoded = Vec::with_capacity(message.encoded_len() + 1);
    encoded.push(0);
    message.encode(&mut encoded).expect("Vec write");
    encoded
}

pub fn encode_udp_ping_versioned(timestamp: u64, modern: bool) -> Vec<u8> {
    if !modern {
        return encode_udp_ping(timestamp);
    }
    let message = crate::udp_proto::Ping {
        timestamp,
        ..Default::default()
    };
    let mut encoded = Vec::with_capacity(message.encoded_len() + 1);
    encoded.push(1);
    message.encode(&mut encoded).expect("Vec write");
    encoded
}

pub fn encode_client_voice(packet: &ClientVoicePacket) -> Vec<u8> {
    let mut buf = Vec::with_capacity(packet.opus_payload.len() + 16);
    // Header byte: Opus is type 4 (4 << 5 = 0x80)
    let header = 0x80 | (packet.target & 0x1F);
    buf.push(header);

    // Sequence number
    encode_varint(packet.sequence, &mut buf);

    // Opus length and terminator flag (13-bit length + 14th terminator bit)
    let len_flag =
        (packet.opus_payload.len() as u64 & 0x1FFF) | if packet.is_terminator { 0x2000 } else { 0 };
    encode_varint(len_flag, &mut buf);

    // Opus payload
    buf.extend_from_slice(&packet.opus_payload);
    if let Some(position) = packet
        .positional_data
        .filter(|p| p.iter().all(|x| x.is_finite()))
    {
        for value in position {
            buf.extend_from_slice(&value.to_le_bytes());
        }
    }
    buf
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServerVoicePacket {
    pub volume_adjustment: f32,
    pub codec: u8,
    pub target: u8,
    pub session_id: u32,
    pub sequence: u64,
    pub is_terminator: bool,
    pub opus_payload: Vec<u8>,
    pub positional_data: Option<[f32; 3]>,
}

pub fn decode_server_voice(data: &[u8]) -> Result<ServerVoicePacket, VoicePacketError> {
    if data.is_empty() {
        return Err(VoicePacketError::UnexpectedEof);
    }
    if data[0] == 0 {
        let audio = crate::udp_proto::Audio::decode(&data[1..])
            .map_err(|_| VoicePacketError::InvalidPacketType)?;
        let context = match audio.header {
            Some(crate::udp_proto::audio::Header::Context(c)) if c <= 3 => c as u8,
            _ => return Err(VoicePacketError::InvalidPacketType),
        };
        let position: Option<[f32; 3]> = audio.positional_data.as_slice().try_into().ok();
        return Ok(ServerVoicePacket {
            codec: 4,
            target: context,
            session_id: audio.sender_session,
            sequence: audio.frame_number,
            is_terminator: audio.is_terminator,
            opus_payload: audio.opus_data,
            volume_adjustment: if audio.volume_adjustment.is_finite()
                && audio.volume_adjustment != 0.0
            {
                audio.volume_adjustment.clamp(0.0, 4.0)
            } else {
                1.0
            },
            positional_data: position.filter(|p| p.iter().all(|x| x.is_finite())),
        });
    }
    let header = data[0];
    let codec = (header >> 5) & 0x07;
    let target = header & 0x1F;

    let mut offset = 1;

    // Session ID
    let (session_id_u64, len) = decode_varint(&data[offset..])?;
    offset += len;
    let session_id = u32::try_from(session_id_u64).map_err(|_| VoicePacketError::InvalidVarInt)?;

    // Sequence number
    let (sequence, len) = decode_varint(&data[offset..])?;
    offset += len;

    // Opus is codec == 4
    if codec == 4 {
        let (len_flag, len) = decode_varint(&data[offset..])?;
        offset += len;

        let opus_len = (len_flag & 0x1FFF) as usize;
        let is_terminator = (len_flag & 0x2000) != 0;

        if data.len() - offset < opus_len {
            return Err(VoicePacketError::UnexpectedEof);
        }

        let opus_payload = data[offset..offset + opus_len].to_vec();
        offset += opus_len;

        let positional_data = if data.len() >= offset + 12 {
            let x = f32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
            let y = f32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap());
            let z = f32::from_le_bytes(data[offset + 8..offset + 12].try_into().unwrap());
            [x, y, z].iter().all(|x| x.is_finite()).then_some([x, y, z])
        } else {
            None
        };

        Ok(ServerVoicePacket {
            volume_adjustment: 1.0,
            codec,
            target,
            session_id,
            sequence,
            is_terminator,
            opus_payload,
            positional_data,
        })
    } else {
        Err(VoicePacketError::UnsupportedCodec(codec))
    }
}

pub fn encode_udp_ping(timestamp: u64) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16);
    // Ping packet header is 0x20 (type 1 << 5)
    buf.push(0x20);
    encode_varint(timestamp, &mut buf);
    buf
}

#[derive(Clone, Debug, PartialEq)]
pub struct UdpPingReply {
    pub timestamp: u64,
    pub good: u32,
    pub late: u32,
    pub lost: u32,
    pub resync: u32,
}

pub fn decode_udp_ping_reply(data: &[u8]) -> Result<UdpPingReply, VoicePacketError> {
    if data.first() == Some(&1) {
        let ping = crate::udp_proto::Ping::decode(&data[1..])
            .map_err(|_| VoicePacketError::InvalidPacketType)?;
        return Ok(UdpPingReply {
            timestamp: ping.timestamp,
            good: 0,
            late: 0,
            lost: 0,
            resync: 0,
        });
    }
    if data.is_empty() || (data[0] >> 5) != 1 {
        return Err(VoicePacketError::InvalidPacketType);
    }
    let mut offset = 1;
    let (timestamp, len) = decode_varint(&data[offset..])?;
    offset += len;

    let (good, len) = decode_varint(&data[offset..]).unwrap_or((0, 0));
    offset += len;
    let (late, len) = decode_varint(&data[offset..]).unwrap_or((0, 0));
    offset += len;
    let (lost, len) = decode_varint(&data[offset..]).unwrap_or((0, 0));
    offset += len;
    let (resync, _) = decode_varint(&data[offset..]).unwrap_or((0, 0));

    Ok(UdpPingReply {
        timestamp,
        good: good as u32,
        late: late as u32,
        lost: lost as u32,
        resync: resync as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modern_audio_and_position_round_trip() {
        let packet = ClientVoicePacket {
            target: 2,
            sequence: 42,
            is_terminator: true,
            opus_payload: vec![1, 2, 3],
            positional_data: Some([1.0, 2.0, 3.0]),
        };
        let encoded = encode_client_voice_versioned(packet, true);
        assert_eq!(encoded[0], 0);
        let mut audio = crate::udp_proto::Audio::decode(&encoded[1..]).unwrap();
        assert_eq!(
            audio.header,
            Some(crate::udp_proto::audio::Header::Target(2))
        );
        assert_eq!(audio.positional_data, vec![1.0, 2.0, 3.0]);
        audio.header = Some(crate::udp_proto::audio::Header::Context(2));
        audio.sender_session = 123;
        audio.volume_adjustment = 0.5;
        let mut server = vec![0];
        audio.encode(&mut server).unwrap();
        let decoded = decode_server_voice(&server).unwrap();
        assert_eq!(decoded.session_id, 123);
        assert_eq!(decoded.sequence, 42);
        assert_eq!(decoded.volume_adjustment, 0.5);
        assert!(decoded.is_terminator);
        assert_eq!(decoded.positional_data, Some([1.0, 2.0, 3.0]));
        audio.positional_data[0] = f32::NAN;
        let mut invalid = vec![0];
        audio.encode(&mut invalid).unwrap();
        assert_eq!(decode_server_voice(&invalid).unwrap().positional_data, None);
    }

    #[test]
    fn modern_ping_round_trip() {
        let encoded = encode_udp_ping_versioned(1234567, true);
        assert_eq!(encoded[0], 1);
        assert_eq!(decode_udp_ping_reply(&encoded).unwrap().timestamp, 1234567);
    }

    #[test]
    fn nested_negation_is_rejected_without_recursion() {
        // A UDP datagram full of negation prefixes must not walk the stack.
        assert_eq!(
            decode_varint(&vec![0xF8; 1 << 20]),
            Err(VoicePacketError::InvalidVarInt)
        );
        assert_eq!(
            decode_varint(&[0xF8, 0xFC]),
            Err(VoicePacketError::InvalidVarInt)
        );
        assert_eq!(decode_varint(&[0xF8, 0x05]), Ok((!5, 2)));
        assert_eq!(decode_varint(&[0xF8]), Err(VoicePacketError::UnexpectedEof));
    }

    #[test]
    fn oversized_session_ids_are_rejected_not_truncated() {
        // Session 0x1_0000_0001 must not be attributed to session 1.
        let mut packet = vec![0x80];
        encode_varint(0x1_0000_0001, &mut packet);
        encode_varint(0, &mut packet);
        encode_varint(1, &mut packet);
        packet.push(0);
        assert_eq!(
            decode_server_voice(&packet),
            Err(VoicePacketError::InvalidVarInt)
        );
    }

    #[test]
    fn malformed_packets_never_panic() {
        use rand::{RngExt, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);
        for _ in 0..50_000 {
            let mut data = vec![0u8; rng.random_range(0..64)];
            rng.fill(&mut data[..]);
            if let Some(first) = data.first_mut() {
                // Spend the time on the parsed kinds: modern, Opus, ping.
                *first = [0, 1, 0x20, 0x80, 0x9F, *first][rng.random_range(0..6)];
            }
            let _ = decode_server_voice(&data);
            let _ = decode_udp_ping_reply(&data);
        }
    }

    #[test]
    fn test_varint_roundtrip() {
        let test_values = [
            0,
            1,
            127,
            128,
            16383,
            16384,
            2097151,
            2097152,
            268435455,
            268435456,
            4294967295,
            4294967296,
            1234567890123456,
        ];

        for &val in &test_values {
            let mut buf = Vec::new();
            encode_varint(val, &mut buf);
            let (decoded, consumed) = decode_varint(&buf).unwrap();
            assert_eq!(decoded, val);
            assert_eq!(consumed, buf.len());
        }
    }

    #[test]
    fn test_client_voice_packet_roundtrip() {
        let client_packet = ClientVoicePacket {
            positional_data: None,
            target: 0,
            sequence: 42,
            is_terminator: true,
            opus_payload: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };

        let encoded = encode_client_voice(&client_packet);
        assert_eq!(encoded[0], 0x80); // Opus normal target

        // Simulate server prepending session_id
        let mut server_bytes = Vec::new();
        server_bytes.push(encoded[0]);
        encode_varint(1337, &mut server_bytes); // session ID
        server_bytes.extend_from_slice(&encoded[1..]);

        let decoded = decode_server_voice(&server_bytes).unwrap();
        assert_eq!(decoded.codec, 4);
        assert_eq!(decoded.target, 0);
        assert_eq!(decoded.session_id, 1337);
        assert_eq!(decoded.sequence, 42);
        assert!(decoded.is_terminator);
        assert_eq!(decoded.opus_payload, vec![1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn test_udp_ping_roundtrip() {
        let ts = 9876543210;
        let ping_bytes = encode_udp_ping(ts);
        assert_eq!(ping_bytes[0], 0x20);

        let reply = decode_udp_ping_reply(&ping_bytes).unwrap();
        assert_eq!(reply.timestamp, ts);
    }
}
