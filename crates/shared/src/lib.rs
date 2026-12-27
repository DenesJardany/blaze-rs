use serde::{Deserialize, Serialize};

/// Public metadata for a peer inside an ephemeral room.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerInfo {
    pub id: String,
    pub name: String,
    pub device: String,
    pub joined_at_ms: u64,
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

/// Messages sent from a browser WASM client to the Rust signaling server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Join {
        room: String,
        name: String,
        device: String,
    },
    Rename {
        name: String,
    },
    /// WebRTC SDP offer/answer forwarded directly to target peer.
    RtcSignal {
        to: String,
        sdp_type: String,
        sdp: String,
    },
    /// WebRTC ICE candidate forwarded directly to target peer.
    RtcIce {
        to: String,
        candidate: String,
        sdp_mid: Option<String>,
        sdp_m_line_index: Option<u16>,
    },
    /// Instant text/link share (broadcast when `to` is None, or direct to one peer).
    TextShare {
        to: Option<String>,
        id: String,
        text: String,
    },
    /// Fallback relay: announce a file transfer when P2P channel is unavailable.
    RelayOffer {
        to: Option<String>,
        offer: FileOffer,
    },
    /// Fallback relay: base64-encoded chunk relayed in memory only (never stored).
    RelayChunk {
        to: Option<String>,
        transfer_id: String,
        seq: u32,
        data_b64: String,
    },
    /// Fallback relay: mark file transfer complete or cancelled.
    RelayDone {
        to: Option<String>,
        transfer_id: String,
        cancelled: bool,
    },
    Ping {
        ts: u64,
    },
}

/// Messages sent from the Rust signaling server to a browser WASM client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        peer_id: String,
        room: String,
        peers: Vec<PeerInfo>,
    },
    PeerJoined {
        peer: PeerInfo,
    },
    PeerLeft {
        peer_id: String,
    },
    PeerRenamed {
        peer_id: String,
        name: String,
    },
    RtcSignal {
        from: String,
        sdp_type: String,
        sdp: String,
    },
    RtcIce {
        from: String,
        candidate: String,
        sdp_mid: Option<String>,
        sdp_m_line_index: Option<u16>,
    },
    TextShare {
        from: String,
        from_name: String,
        id: String,
        text: String,
    },
    RelayOffer {
        from: String,
        from_name: String,
        offer: FileOffer,
    },
    RelayChunk {
        from: String,
        transfer_id: String,
        seq: u32,
        data_b64: String,
    },
    RelayDone {
        from: String,
        transfer_id: String,
        cancelled: bool,
    },
    Pong {
        ts: u64,
    },
    Error {
        message: String,
    },
}

/// Control messages carried directly over a WebRTC DataChannel (JSON text frames).
/// Binary frames on the DataChannel carry raw `[16-byte transfer_id prefix?]` or
/// `[u16 id_len][id utf8 bytes][u32 seq][raw payload bytes]` for zero-overhead P2P streaming.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum P2pControl {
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
