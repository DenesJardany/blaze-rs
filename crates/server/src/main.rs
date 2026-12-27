use std::{
    collections::HashMap,
    net::{SocketAddr, UdpSocket},
    path::PathBuf,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{header, StatusCode},
    response::{Html, IntoResponse, Json, Response},
    routing::get,
    Router,
};
use blaze_shared::{normalize_room_code, ClientMsg, PeerInfo, ServerMsg};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use tokio::sync::{mpsc, RwLock};
use tower_http::services::ServeDir;
use uuid::Uuid;

type Tx = mpsc::UnboundedSender<Message>;

struct PeerEntry {
    info: PeerInfo,
    tx: Tx,
}

#[derive(Default)]
struct Room {
    peers: HashMap<String, PeerEntry>,
}

struct AppState {
    rooms: RwLock<HashMap<String, Room>>,
    lan_ip: Option<String>,
    port: u16,
    dist_dir: PathBuf,
}

#[derive(Serialize)]
struct ServerInfo {
    version: &'static str,
    lan_url: Option<String>,
    active_rooms: usize,
    active_peers: usize,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Detect the machine's LAN IPv4 address using a non-sending UDP socket connect.
fn detect_lan_ip() -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    let addr = sock.local_addr().ok()?;
    if addr.ip().is_loopback() {
        None
    } else {
        Some(addr.ip().to_string())
    }
}

fn resolve_dist_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("BLAZE_DIST_DIR") {
        return PathBuf::from(dir);
    }
    let cwd_dist = PathBuf::from("dist");
    if cwd_dist.join("index.html").exists() {
        return cwd_dist;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let sibling = parent.join("dist");
            if sibling.join("index.html").exists() {
                return sibling;
            }
        }
    }
    cwd_dist
}

#[tokio::main]
async fn main() {
    let host = std::env::var("BLAZE_HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
    let port: u16 = std::env::var("BLAZE_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8080);

    let dist_dir = resolve_dist_dir();
    let lan_ip = detect_lan_ip();

    let state = Arc::new(AppState {
        rooms: RwLock::new(HashMap::new()),
        lan_ip: lan_ip.clone(),
        port,
        dist_dir: dist_dir.clone(),
    });

    let pkg_service = ServeDir::new(dist_dir.join("pkg"));

    let app = Router::new()
        .route("/", get(serve_index))
        .route("/styles.css", get(serve_styles))
        .route("/api/info", get(api_info))
        .route("/ws", get(ws_handler))
        .nest_service("/pkg", pkg_service)
        .fallback(get(serve_index))
        .with_state(state);

    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .expect("valid BLAZE_HOST:BLAZE_PORT");

    println!();
    println!("  blaze-rs (100% Rust P2P file transfer)");
    println!("  Local : http://127.0.0.1:{port}");
    if let Some(ip) = &lan_ip {
        println!("  LAN   : http://{ip}:{port}");
    }
    println!("  Assets: {}", dist_dir.display());
    println!();

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("failed to bind TCP listener");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server error");
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

async fn serve_index(State(state): State<Arc<AppState>>) -> Response {
    let path = state.dist_dir.join("index.html");
    match tokio::fs::read_to_string(&path).await {
        Ok(html) => Html(html).into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Frontend bundle not found. Run build.ps1 or build.sh first.",
        )
            .into_response(),
    }
}

async fn serve_styles(State(state): State<Arc<AppState>>) -> Response {
    let path = state.dist_dir.join("styles.css");
    match tokio::fs::read_to_string(&path).await {
        Ok(css) => ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], css).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn api_info(State(state): State<Arc<AppState>>) -> Json<ServerInfo> {
    let rooms = state.rooms.read().await;
    let active_rooms = rooms.len();
    let active_peers = rooms.values().map(|r| r.peers.len()).sum();
    let lan_url = state
        .lan_ip
        .as_ref()
        .map(|ip| format!("http://{}:{}", ip, state.port));

    Json(ServerInfo {
        version: env!("CARGO_PKG_VERSION"),
        lan_url,
        active_rooms,
        active_peers,
    })
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> impl IntoResponse {
    ws.max_message_size(16 * 1024 * 1024)
        .on_upgrade(move |socket| handle_socket(socket, state))
}

fn send_json(tx: &Tx, msg: &ServerMsg) {
    if let Ok(text) = serde_json::to_string(msg) {
        let _ = tx.send(Message::Text(text.into()));
    }
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();

    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let peer_id = Uuid::new_v4().simple().to_string()[..12].to_string();
    let mut current_room: Option<String> = None;
    let mut current_name = String::from("Guest");

    while let Some(Ok(frame)) = ws_rx.next().await {
        match frame {
            Message::Text(text) => {
                let parsed: Result<ClientMsg, _> = serde_json::from_str(&text);
                match parsed {
                    Ok(msg) => {
                        handle_client_msg(
                            msg,
                            &peer_id,
                            &tx,
                            &state,
                            &mut current_room,
                            &mut current_name,
                        )
                        .await;
                    }
                    Err(e) => {
                        send_json(
                            &tx,
                            &ServerMsg::Error {
                                message: format!("Invalid message: {e}"),
                            },
                        );
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    // Clean up peer from room on disconnect; destroy room if empty.
    if let Some(room_code) = current_room {
        let mut rooms = state.rooms.write().await;
        if let Some(room) = rooms.get_mut(&room_code) {
            room.peers.remove(&peer_id);
            let leave_msg = ServerMsg::PeerLeft {
                peer_id: peer_id.clone(),
            };
            for peer in room.peers.values() {
                send_json(&peer.tx, &leave_msg);
            }
            if room.peers.is_empty() {
                rooms.remove(&room_code);
            }
        }
    }

    writer.abort();
}

async fn handle_client_msg(
    msg: ClientMsg,
    peer_id: &str,
    tx: &Tx,
    state: &Arc<AppState>,
    current_room: &mut Option<String>,
    current_name: &mut String,
) {
    match msg {
        ClientMsg::Ping { ts } => {
            send_json(tx, &ServerMsg::Pong { ts });
        }
        ClientMsg::Join { room, name, device } => {
            let room_code = normalize_room_code(&room);
            if room_code.is_empty() {
                send_json(
                    tx,
                    &ServerMsg::Error {
                        message: "Room code cannot be empty.".to_string(),
                    },
                );
                return;
            }

            let clean_name = name.trim().chars().take(28).collect::<String>();
            let display_name = if clean_name.is_empty() {
                format!("Peer-{}", &peer_id[..4])
            } else {
                clean_name
            };
            let clean_device = device.trim().chars().take(24).collect::<String>();
            *current_name = display_name.clone();

            let mut rooms = state.rooms.write().await;

            // If previously in another room, leave it cleanly.
            if let Some(old_code) = current_room.take() {
                if let Some(old_room) = rooms.get_mut(&old_code) {
                    old_room.peers.remove(peer_id);
                    let leave_msg = ServerMsg::PeerLeft {
                        peer_id: peer_id.to_string(),
                    };
                    for p in old_room.peers.values() {
                        send_json(&p.tx, &leave_msg);
                    }
                    if old_room.peers.is_empty() {
                        rooms.remove(&old_code);
                    }
                }
            }

            let info = PeerInfo {
                id: peer_id.to_string(),
                name: display_name,
                device: if clean_device.is_empty() {
                    "Browser".to_string()
                } else {
                    clean_device
                },
                joined_at_ms: now_ms(),
            };

            let room_entry = rooms.entry(room_code.clone()).or_default();
            let existing_peers: Vec<PeerInfo> =
                room_entry.peers.values().map(|p| p.info.clone()).collect();

            let join_notice = ServerMsg::PeerJoined { peer: info.clone() };
            for peer in room_entry.peers.values() {
                send_json(&peer.tx, &join_notice);
            }

            room_entry.peers.insert(
                peer_id.to_string(),
                PeerEntry {
                    info,
                    tx: tx.clone(),
                },
            );
            *current_room = Some(room_code.clone());

            send_json(
                tx,
                &ServerMsg::Welcome {
                    peer_id: peer_id.to_string(),
                    room: room_code,
                    peers: existing_peers,
                },
            );
        }
        ClientMsg::Rename { name } => {
            let Some(room_code) = current_room.as_ref() else {
                return;
            };
            let clean = name.trim().chars().take(28).collect::<String>();
            if clean.is_empty() {
                return;
            }
            *current_name = clean.clone();
            let mut rooms = state.rooms.write().await;
            if let Some(room) = rooms.get_mut(room_code) {
                if let Some(entry) = room.peers.get_mut(peer_id) {
                    entry.info.name = clean.clone();
                }
                let notice = ServerMsg::PeerRenamed {
                    peer_id: peer_id.to_string(),
                    name: clean,
                };
                for (id, p) in &room.peers {
                    if id != peer_id {
                        send_json(&p.tx, &notice);
                    }
                }
            }
        }
        ClientMsg::RtcSignal { to, sdp_type, sdp } => {
            let Some(room_code) = current_room.as_ref() else {
                return;
            };
            let rooms = state.rooms.read().await;
            if let Some(room) = rooms.get(room_code) {
                if let Some(target) = room.peers.get(&to) {
                    send_json(
                        &target.tx,
                        &ServerMsg::RtcSignal {
                            from: peer_id.to_string(),
                            sdp_type,
                            sdp,
                        },
                    );
                }
            }
        }
        ClientMsg::RtcIce {
            to,
            candidate,
            sdp_mid,
            sdp_m_line_index,
        } => {
            let Some(room_code) = current_room.as_ref() else {
                return;
            };
            let rooms = state.rooms.read().await;
            if let Some(room) = rooms.get(room_code) {
                if let Some(target) = room.peers.get(&to) {
                    send_json(
                        &target.tx,
                        &ServerMsg::RtcIce {
                            from: peer_id.to_string(),
                            candidate,
                            sdp_mid,
                            sdp_m_line_index,
                        },
                    );
                }
            }
        }
        ClientMsg::TextShare { to, id, text } => {
            let Some(room_code) = current_room.as_ref() else {
                return;
            };
            let trimmed: String = text.chars().take(8000).collect();
            if trimmed.is_empty() {
                return;
            }
            let rooms = state.rooms.read().await;
            if let Some(room) = rooms.get(room_code) {
                let notice = ServerMsg::TextShare {
                    from: peer_id.to_string(),
                    from_name: current_name.clone(),
                    id,
                    text: trimmed,
                };
                forward_to_target(room, peer_id, to.as_deref(), &notice);
            }
        }
        ClientMsg::RelayOffer { to, offer } => {
            let Some(room_code) = current_room.as_ref() else {
                return;
            };
            let rooms = state.rooms.read().await;
            if let Some(room) = rooms.get(room_code) {
                let notice = ServerMsg::RelayOffer {
                    from: peer_id.to_string(),
                    from_name: current_name.clone(),
                    offer,
                };
                forward_to_target(room, peer_id, to.as_deref(), &notice);
            }
        }
        ClientMsg::RelayChunk {
            to,
            transfer_id,
            seq,
            data_b64,
        } => {
            let Some(room_code) = current_room.as_ref() else {
                return;
            };
            let rooms = state.rooms.read().await;
            if let Some(room) = rooms.get(room_code) {
                let notice = ServerMsg::RelayChunk {
                    from: peer_id.to_string(),
                    transfer_id,
                    seq,
                    data_b64,
                };
                forward_to_target(room, peer_id, to.as_deref(), &notice);
            }
        }
        ClientMsg::RelayDone {
            to,
            transfer_id,
            cancelled,
        } => {
            let Some(room_code) = current_room.as_ref() else {
                return;
            };
            let rooms = state.rooms.read().await;
            if let Some(room) = rooms.get(room_code) {
                let notice = ServerMsg::RelayDone {
                    from: peer_id.to_string(),
                    transfer_id,
                    cancelled,
                };
                forward_to_target(room, peer_id, to.as_deref(), &notice);
            }
        }
    }
}

fn forward_to_target(room: &Room, sender_id: &str, to: Option<&str>, msg: &ServerMsg) {
    match to {
        Some(target_id) => {
            if let Some(target) = room.peers.get(target_id) {
                send_json(&target.tx, msg);
            }
        }
        None => {
            for (id, peer) in &room.peers {
                if id != sender_id {
                    send_json(&peer.tx, msg);
                }
            }
        }
    }
}
