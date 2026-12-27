use serde::{Deserialize, Serialize};

/// Public metadata for a peer inside an ephemeral room.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerInfo {
    pub id: String,
    pub name: String,
    pub device: String,
}

/// Metadata describing an outgoing or incoming file transfer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileOffer {
    pub transfer_id: String,
    pub name: String,
    pub size: u64,
    pub mime: String,
    pub total_chunks: u32,
}

/// Control messages carried directly over a WebRTC DataChannel (JSON text frames).
/// Binary frames on the DataChannel carry raw chunk payloads for zero-overhead P2P streaming.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum P2pControl {
    Hello {
        peer_id: String,
        name: String,
        device: String,
    },
    Offer {
        offer: FileOffer,
    },
    Complete {
        transfer_id: String,
    },
    Cancel {
        transfer_id: String,
    },
    Text {
        id: String,
        text: String,
    },
}

/// Encode a binary P2P chunk frame:
/// `[u16 big-endian id_len][transfer_id UTF-8 bytes][u32 big-endian seq][chunk bytes]`
pub fn encode_p2p_chunk(transfer_id: &str, seq: u32, payload: &[u8]) -> Vec<u8> {
    let id_bytes = transfer_id.as_bytes();
    let id_len = id_bytes.len().min(u16::MAX as usize) as u16;
    let mut buf = Vec::with_capacity(2 + id_len as usize + 4 + payload.len());
    buf.extend_from_slice(&id_len.to_be_bytes());
    buf.extend_from_slice(&id_bytes[..id_len as usize]);
    buf.extend_from_slice(&seq.to_be_bytes());
    buf.extend_from_slice(payload);
    buf
}

/// Decode a binary P2P chunk frame into `(transfer_id, seq, payload_slice)`.
pub fn decode_p2p_chunk(frame: &[u8]) -> Option<(&str, u32, &[u8])> {
    if frame.len() < 6 {
        return None;
    }
    let id_len = u16::from_be_bytes([frame[0], frame[1]]) as usize;
    if frame.len() < 2 + id_len + 4 {
        return None;
    }
    let transfer_id = std::str::from_utf8(&frame[2..2 + id_len]).ok()?;
    let seq_start = 2 + id_len;
    let seq = u32::from_be_bytes([
        frame[seq_start],
        frame[seq_start + 1],
        frame[seq_start + 2],
        frame[seq_start + 3],
    ]);
    let payload = &frame[seq_start + 4..];
    Some((transfer_id, seq, payload))
}

/// Normalize a user-entered room code to uppercase alphanumeric + hyphens (max 32 chars).
pub fn normalize_room_code(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect::<String>()
        .to_uppercase()
}
