use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const TYPE_VERSION: u16 = 0;
pub const TYPE_UDP_TUNNEL: u16 = 1;
pub const TYPE_AUTHENTICATE: u16 = 2;
pub const TYPE_PING: u16 = 3;
pub const TYPE_REJECT: u16 = 4;
pub const TYPE_SERVER_SYNC: u16 = 5;
pub const TYPE_CHANNEL_REMOVE: u16 = 6;
pub const TYPE_CHANNEL_STATE: u16 = 7;
pub const TYPE_USER_REMOVE: u16 = 8;
pub const TYPE_USER_STATE: u16 = 9;
pub const TYPE_BAN_LIST: u16 = 10;
pub const TYPE_TEXT_MESSAGE: u16 = 11;
pub const TYPE_PERMISSION_DENIED: u16 = 12;
pub const TYPE_ACL: u16 = 13;
pub const TYPE_QUERY_USERS: u16 = 14;
pub const TYPE_CRYPT_SETUP: u16 = 15;
pub const TYPE_CONTEXT_ACTION_MODIFY: u16 = 16;
pub const TYPE_CONTEXT_ACTION: u16 = 17;
pub const TYPE_USER_LIST: u16 = 18;
pub const TYPE_VOICE_TARGET: u16 = 19;
pub const TYPE_PERMISSION_QUERY: u16 = 20;
pub const TYPE_CODEC_VERSION: u16 = 21;
pub const TYPE_USER_STATS: u16 = 22;
pub const TYPE_REQUEST_BLOB: u16 = 23;
pub const TYPE_SERVER_CONFIG: u16 = 24;
pub const TYPE_SUGGEST_CONFIG: u16 = 25;
/// `PluginDataTransmission` (Mumble 1.4+).
pub const TYPE_PLUGIN_DATA: u16 = 26;

/// The name of a message type in Mumble's protocol.
pub fn message_name(kind: u16) -> &'static str {
    match kind {
        TYPE_VERSION => "Version",
        TYPE_UDP_TUNNEL => "UDPTunnel",
        TYPE_AUTHENTICATE => "Authenticate",
        TYPE_PING => "Ping",
        TYPE_REJECT => "Reject",
        TYPE_SERVER_SYNC => "ServerSync",
        TYPE_CHANNEL_REMOVE => "ChannelRemove",
        TYPE_CHANNEL_STATE => "ChannelState",
        TYPE_USER_REMOVE => "UserRemove",
        TYPE_USER_STATE => "UserState",
        TYPE_BAN_LIST => "BanList",
        TYPE_TEXT_MESSAGE => "TextMessage",
        TYPE_PERMISSION_DENIED => "PermissionDenied",
        TYPE_ACL => "ACL",
        TYPE_QUERY_USERS => "QueryUsers",
        TYPE_CRYPT_SETUP => "CryptSetup",
        TYPE_CONTEXT_ACTION_MODIFY => "ContextActionModify",
        TYPE_CONTEXT_ACTION => "ContextAction",
        TYPE_USER_LIST => "UserList",
        TYPE_VOICE_TARGET => "VoiceTarget",
        TYPE_PERMISSION_QUERY => "PermissionQuery",
        TYPE_CODEC_VERSION => "CodecVersion",
        TYPE_USER_STATS => "UserStats",
        TYPE_REQUEST_BLOB => "RequestBlob",
        TYPE_SERVER_CONFIG => "ServerConfig",
        TYPE_SUGGEST_CONFIG => "SuggestConfig",
        TYPE_PLUGIN_DATA => "PluginData",
        _ => "unknown message",
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RawPacket {
    pub type_id: u16,
    pub payload: Vec<u8>,
}

pub async fn read_packet<R: AsyncReadExt + Unpin>(reader: &mut R) -> std::io::Result<RawPacket> {
    let mut header = [0u8; 6];
    tokio::time::timeout(
        std::time::Duration::from_secs(60),
        reader.read_exact(&mut header),
    )
    .await
    .map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "Mumble server stopped responding",
        )
    })??;
    let type_id = u16::from_be_bytes([header[0], header[1]]);
    let length = u32::from_be_bytes([header[2], header[3], header[4], header[5]]) as usize;
    if length > 8 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Mumble frame exceeds 8 MiB",
        ));
    }
    let mut payload = vec![0u8; length];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        reader.read_exact(&mut payload),
    )
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "Mumble frame timed out"))??;
    Ok(RawPacket { type_id, payload })
}

pub async fn write_raw_packet<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    type_id: u16,
    payload: &[u8],
) -> std::io::Result<()> {
    // One write per frame: over TLS each write becomes its own record, so a
    // separate header write would double the records and syscalls.
    let mut frame = Vec::with_capacity(6 + payload.len());
    frame.extend_from_slice(&type_id.to_be_bytes());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(payload);
    writer.write_all(&frame).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn write_proto_packet<W: AsyncWriteExt + Unpin, M: prost::Message>(
    writer: &mut W,
    type_id: u16,
    msg: &M,
) -> std::io::Result<()> {
    let payload = msg.encode_to_vec();
    write_raw_packet(writer, type_id, &payload).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn message_type_ids_match_mumble() {
        // Mumble.proto message order (MessageHandler.h).
        assert_eq!(TYPE_QUERY_USERS, 14);
        assert_eq!(TYPE_CRYPT_SETUP, 15);
        assert_eq!(TYPE_SERVER_CONFIG, 24);
        assert_eq!(TYPE_PLUGIN_DATA, 26);
    }
    #[tokio::test]
    async fn plugin_data_frame_roundtrips() {
        use prost::Message;
        let msg = crate::proto::PluginDataTransmission {
            sender_session: Some(3),
            receiver_sessions: vec![4, 5],
            data: Some(b"hello".to_vec()),
            data_id: Some("swimble.test".into()),
        };
        let mut buf = Vec::new();
        write_proto_packet(&mut buf, TYPE_PLUGIN_DATA, &msg)
            .await
            .unwrap();
        let p = read_packet(&mut &buf[..]).await.unwrap();
        assert_eq!(p.type_id, TYPE_PLUGIN_DATA);
        assert_eq!(
            crate::proto::PluginDataTransmission::decode(&p.payload[..]).unwrap(),
            msg
        );
    }
    #[tokio::test]
    async fn oversized_frame_is_rejected_before_reading_payload() {
        let bytes = [0u8, 0, 255, 255, 255, 255];
        assert_eq!(
            read_packet(&mut &bytes[..]).await.unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }
    #[tokio::test]
    async fn fragmented_frame_roundtrips() {
        let (mut tx, mut rx) = tokio::io::duplex(8);
        let task = tokio::spawn(async move {
            write_raw_packet(&mut tx, 11, b"fragmented payload")
                .await
                .unwrap()
        });
        let p = read_packet(&mut rx).await.unwrap();
        assert_eq!(p.type_id, 11);
        assert_eq!(p.payload, b"fragmented payload");
        task.await.unwrap();
    }
}
