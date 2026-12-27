use serde::{Deserialize, Serialize};

/// Public metadata for a peer inside an ephemeral room.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerInfo {
    pub id: String,
    pub name: String,
    pub device: String,
    #[serde(default)]
    pub lanes: usize,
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

/// Control messages carried over the ordered control WebRTC DataChannel (JSON text frames).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum P2pControl {
    Hello {
        peer_id: String,
        name: String,
        device: String,
    },
    /// Negotiate an additional parallel RTCPeerConnection data lane directly over the control channel.
    LaneOffer {
        lane_id: u8,
        sdp: String,
    },
    LaneAnswer {
        lane_id: u8,
        sdp: String,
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

/// Normalize a user-entered room code to uppercase alphanumeric + hyphens (max 32 chars).
pub fn normalize_room_code(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect::<String>()
        .to_uppercase()
}
