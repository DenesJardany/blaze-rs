mod qr;
mod ui;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use blaze_shared::{normalize_room_code, FileOffer, P2pControl, PeerInfo};
use js_sys::{Array, Date, Math, Object, Promise, Reflect, Uint8Array};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use ui::{
    generate_nickname, generate_room_code, render_app, transfer_meta_html, RenderModel, ShareTab,
    TextSnippet, Theme, TransferDir, TransferStatus, TransferView,
};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{future_to_promise, spawn_local, JsFuture};
use web_sys::{
    BinaryType, Blob, BlobPropertyBag, CloseEvent, Document, DragEvent, Element, Event, File,
    HtmlAnchorElement, HtmlDialogElement, HtmlElement, HtmlInputElement, HtmlTextAreaElement,
    MessageEvent, RtcConfiguration, RtcDataChannel, RtcDataChannelEvent, RtcDataChannelInit,
    RtcDataChannelState, RtcDataChannelType, RtcIceConnectionState, RtcIceGatheringState,
    RtcPeerConnection, RtcSdpType, RtcSessionDescriptionInit, Url, WebSocket, Window,
};

// Turbo multi-lane WebRTC constants (empirically tuned for max throughput)
const CHUNK_SIZE: u64 = 240 * 1024;
const READ_BLOCK_SIZE: u64 = CHUNK_SIZE * 64; // Exact multiple of CHUNK_SIZE (~15 MB slabs)
const HIGH_WATER_PER_LANE: u32 = 2 * 1024 * 1024;
const LOW_WATER_PER_LANE: u32 = 512 * 1024;
const EXTRA_LANES: u8 = 5; // 1 primary + 5 extra = 6 parallel DTLS+SCTP PeerConnections per peer

const FLAG_RAW: u8 = 0x00;
const FLAG_LZ4: u8 = 0x01;

const OFFER_BATCH_SIZE: usize = 4;
const REANNOUNCE_MS: i32 = 16_000;
const LS_NICK: &str = "blaze_rs_nick";
const LS_THEME: &str = "blaze_rs_theme";
const LS_RECENT: &str = "blaze_rs_recent_rooms";

const TRACKERS: [&str; 3] = [
    "wss://tracker.openwebtorrent.com",
    "wss://tracker.webtorrent.dev",
    "wss://tracker.novage.com.ua",
];

#[derive(Serialize, Deserialize, Clone)]
struct SdpPayload {
    #[serde(rename = "type")]
    sdp_type: String,
    sdp: String,
}

#[derive(Serialize)]
struct TrackerOfferEntry {
    offer_id: String,
    offer: SdpPayload,
}

#[derive(Serialize)]
struct TrackerAnnounce {
    action: &'static str,
    info_hash: String,
    peer_id: String,
    numwant: u32,
    uploaded: u32,
    downloaded: u32,
    left: u32,
    offers: Vec<TrackerOfferEntry>,
}

#[derive(Serialize)]
struct TrackerAnswer {
    action: &'static str,
    info_hash: String,
    peer_id: String,
    to_peer_id: String,
    offer_id: String,
    answer: SdpPayload,
}

#[derive(Deserialize)]
struct TrackerIncoming {
    #[serde(default)]
    peer_id: Option<String>,
    #[serde(default)]
    offer_id: Option<String>,
    #[serde(default)]
    offer: Option<SdpPayload>,
    #[serde(default)]
    answer: Option<SdpPayload>,
}

struct PendingOffer {
    pc: RtcPeerConnection,
    control_dc: RtcDataChannel,
    lane0_dc: RtcDataChannel,
}

struct PeerRtc {
    pc: RtcPeerConnection,
    control_dc: Option<RtcDataChannel>,
    extra_pcs: HashMap<u8, RtcPeerConnection>,
    data_lanes: HashMap<u8, RtcDataChannel>,
    lanes_initiated: bool,
}

struct IncomingBuffer {
    offer: FileOffer,
    chunks: Vec<Option<Uint8Array>>,
    received_chunks: u32,
    received_bytes: u64,
    sender_done: bool,
    started_ms: f64,
    last_ui_ms: f64,
}

struct AppState {
    theme: Theme,
    nickname: String,
    room_input: String,
    form_error: Option<String>,
    recent_rooms: Vec<String>,
    active_room: Option<String>,
    room_hash: Option<String>,
    my_peer_id: String,
    session_gen: u64,
    tracker_sockets: HashMap<String, WebSocket>,
    open_trackers: HashSet<String>,
    tracker_error: Option<String>,
    pending_offers: HashMap<String, PendingOffer>,
    rtc_peers: HashMap<String, PeerRtc>,
    peers: Vec<PeerInfo>,
    selected_target: Option<String>,
    share_tab: ShareTab,
    drag_active: bool,
    auto_download: bool,
    transfers: Vec<TransferView>,
    incoming: HashMap<String, IncomingBuffer>,
    cancelled_outgoing: HashSet<String>,
    snippets: Vec<TextSnippet>,
    next_seq: u64,
}

type SharedApp = Rc<RefCell<AppState>>;

fn window() -> Window {
    web_sys::window().expect("window exists")
}

fn document() -> Document {
    window().document().expect("document exists")
}

fn now_ms() -> f64 {
    Date::now()
}

fn random_seed() -> u64 {
    let a = (Math::random() * (u32::MAX as f64)) as u64;
    let b = (Date::now() as u64).wrapping_mul(2654435761);
    a ^ b
}

fn random_ascii_id(prefix: &str, total_len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::with_capacity(total_len);
    out.push_str(prefix);
    while out.len() < total_len {
        let idx = ((Math::random() * (CHARS.len() as f64)) as usize) % CHARS.len();
        out.push(CHARS[idx] as char);
    }
    out
}

fn room_info_hash(room: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(b"blaze-rs-room-v1:");
    hasher.update(room.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(20);
    for b in &digest[..10] {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

fn is_already_compressed(filename: &str) -> bool {
    let lower = filename.to_lowercase();
    const EXTS: [&str; 22] = [
        ".zip", ".gz", ".tgz", ".bz2", ".xz", ".7z", ".rar", ".zst", ".mp4", ".mkv", ".webm",
        ".mov", ".mp3", ".aac", ".ogg", ".flac", ".jpg", ".jpeg", ".png", ".webp", ".avif", ".pdf",
    ];
    EXTS.iter().any(|e| lower.ends_with(e))
}

fn detect_device() -> String {
    let ua = window()
        .navigator()
        .user_agent()
        .unwrap_or_default()
        .to_lowercase();
    let os = if ua.contains("iphone") || ua.contains("ipad") {
        "iOS"
    } else if ua.contains("android") {
        "Android"
    } else if ua.contains("windows") {
        "Windows"
    } else if ua.contains("mac os") || ua.contains("macintosh") {
        "macOS"
    } else if ua.contains("linux") {
        "Linux"
    } else {
        "Web"
    };
    let browser = if ua.contains("edg/") {
        "Edge"
    } else if ua.contains("firefox/") {
        "Firefox"
    } else if ua.contains("chrome/") || ua.contains("crios/") {
        "Chrome"
    } else if ua.contains("safari/") {
        "Safari"
    } else {
        "Browser"
    };
    format!("{os} / {browser}")
}

fn ls_get(key: &str) -> Option<String> {
    window()
        .local_storage()
        .ok()
        .flatten()
        .and_then(|s| s.get_item(key).ok().flatten())
}

fn ls_set(key: &str, value: &str) {
    if let Ok(Some(storage)) = window().local_storage() {
        let _ = storage.set_item(key, value);
    }
}

fn is_file_protocol() -> bool {
    window()
        .location()
        .protocol()
        .map(|p| p == "file:")
        .unwrap_or(false)
}

fn read_room_from_url() -> Option<String> {
    let loc = window().location();
    if let Ok(search) = loc.search() {
        for pair in search.trim_start_matches('?').split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "room" {
                    let code = normalize_room_code(v);
                    if !code.is_empty() {
                        return Some(code);
                    }
                }
            }
        }
    }
    if let Ok(hash) = loc.hash() {
        for pair in hash.trim_start_matches('#').split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "room" {
                    let code = normalize_room_code(v);
                    if !code.is_empty() {
                        return Some(code);
                    }
                }
            }
        }
    }
    None
}

fn update_url_room(room: Option<&str>) {
    let loc = window().location();
    if is_file_protocol() {
        let hash = match room {
            Some(code) => format!("#room={code}"),
            None => String::new(),
        };
        let _ = loc.set_hash(&hash);
        return;
    }
    if let Ok(history) = window().history() {
        let path = loc.pathname().unwrap_or_else(|_| String::from("/"));
        let url = match room {
            Some(code) => format!("{path}?room={code}"),
            None => path,
        };
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&url));
    }
}

fn build_share_url(room: &str) -> String {
    let loc = window().location();
    if is_file_protocol() {
        let href = loc.href().unwrap_or_default();
        let base = href.split('#').next().unwrap_or(&href);
        let base = base.split('?').next().unwrap_or(base);
        format!("{base}#room={room}")
    } else {
        let origin = loc.origin().unwrap_or_default();
        let path = loc.pathname().unwrap_or_else(|_| String::from("/"));
        format!("{origin}{path}?room={room}")
    }
}

async fn sleep_ms(ms: i32) {
    let promise = Promise::new(&mut |resolve, _| {
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
    });
    let _ = JsFuture::from(promise).await;
}

fn show_toast(message: &str, is_danger: bool) {
    let doc = document();
    let Some(region) = doc.get_element_by_id("toast-region") else {
        return;
    };
    let Ok(el) = doc.create_element("div") else {
        return;
    };
    el.set_class_name(if is_danger {
        "toast toast--danger"
    } else {
        "toast"
    });
    el.set_text_content(Some(message));
    let _ = region.append_child(&el);

    spawn_local(async move {
        sleep_ms(3200).await;
        el.remove();
    });
}

fn apply_theme(theme: Theme) {
    if let Some(root) = document().document_element() {
        let val = match theme {
            Theme::Dark => "dark",
            Theme::Light => "light",
        };
        let _ = root.set_attribute("data-theme", val);
    }
}

fn copy_to_clipboard(text: String, toast_msg: &'static str) {
    let clipboard = window().navigator().clipboard();
    let promise = clipboard.write_text(&text);
    spawn_local(async move {
        match JsFuture::from(promise).await {
            Ok(_) => show_toast(toast_msg, false),
            Err(_) => show_toast("Clipboard copy blocked by browser.", true),
        }
    });
}

fn render(app: &SharedApp) {
    let html = {
        let s = app.borrow();
        let share_url = s
            .active_room
            .as_deref()
            .map(build_share_url)
            .unwrap_or_default();
        let model = RenderModel {
            theme: s.theme,
            nickname: &s.nickname,
            room_input: &s.room_input,
            form_error: s.form_error.as_deref(),
            recent_rooms: &s.recent_rooms,
            active_room: s.active_room.as_deref(),
            my_peer_id: &s.my_peer_id,
            trackers_connected: s.open_trackers.len(),
            trackers_total: TRACKERS.len(),
            tracker_error: s.tracker_error.as_deref(),
            peers: &s.peers,
            selected_target: s.selected_target.as_deref(),
            share_tab: s.share_tab,
            drag_active: s.drag_active,
            auto_download: s.auto_download,
            transfers: &s.transfers,
            snippets: &s.snippets,
            share_url: &share_url,
        };
        render_app(&model)
    };

    if let Some(root) = document().get_element_by_id("app") {
        root.set_inner_html(&html);
    }
}

fn update_transfer_dom(t: &TransferView) {
    let doc = document();
    let pct = if t.size == 0 {
        100.0
    } else {
        ((t.transferred as f64 / t.size as f64) * 100.0).clamp(0.0, 100.0)
    };
    if let Some(fill) = doc.get_element_by_id(&format!("tr-fill-{}", t.id)) {
        if let Ok(he) = fill.dyn_into::<HtmlElement>() {
            let _ = he.style().set_property("width", &format!("{pct:.1}%"));
        }
    }
    if let Some(meta) = doc.get_element_by_id(&format!("tr-meta-{}", t.id)) {
        meta.set_inner_html(&transfer_meta_html(t));
    }
}

fn record_recent_room(state: &mut AppState, code: &str) {
    state.recent_rooms.retain(|r| r != code);
    state.recent_rooms.insert(0, code.to_string());
    state.recent_rooms.truncate(5);
    if let Ok(json) = serde_json::to_string(&state.recent_rooms) {
        ls_set(LS_RECENT, &json);
    }
}

fn close_peer_rtc(peer: PeerRtc) {
    if let Some(dc) = peer.control_dc {
        dc.close();
    }
    for (_, dc) in peer.data_lanes {
        dc.close();
    }
    for (_, pc) in peer.extra_pcs {
        pc.close();
    }
    peer.pc.close();
}

fn teardown_room_connections(state: &mut AppState) {
    for (_, ws) in state.tracker_sockets.drain() {
        let _ = ws.close();
    }
    state.open_trackers.clear();
    for (_, pending) in state.pending_offers.drain() {
        pending.control_dc.close();
        pending.lane0_dc.close();
        pending.pc.close();
    }
    for (_, peer) in state.rtc_peers.drain() {
        close_peer_rtc(peer);
    }
}

fn leave_room(app: &SharedApp) {
    {
        let mut s = app.borrow_mut();
        s.session_gen += 1;
        teardown_room_connections(&mut s);
        for tr in &s.transfers {
            if let Some(url) = &tr.blob_url {
                let _ = Url::revoke_object_url(url);
            }
        }
        s.active_room = None;
        s.room_hash = None;
        s.tracker_error = None;
        s.peers.clear();
        s.selected_target = None;
        s.transfers.clear();
        s.incoming.clear();
        s.cancelled_outgoing.clear();
        s.snippets.clear();
        s.drag_active = false;
    }
    update_url_room(None);
    render(app);
}

fn create_rtc_config() -> RtcConfiguration {
    let cfg = RtcConfiguration::new();
    let ice_servers = Array::new();
    for url in [
        "stun:stun.l.google.com:19302",
        "stun:stun1.l.google.com:19302",
        "stun:stun.cloudflare.com:3478",
    ] {
        let obj = Object::new();
        let _ = Reflect::set(&obj, &"urls".into(), &url.into());
        ice_servers.push(&obj);
    }
    let _ = Reflect::set(&cfg, &"iceServers".into(), &ice_servers);
    cfg
}

fn create_unordered_lane(pc: &RtcPeerConnection, lane_id: u8) -> RtcDataChannel {
    let init = RtcDataChannelInit::new();
    init.set_ordered(false); // Reliable unordered SCTP: 100% delivery, zero HoL blocking
    let dc = pc.create_data_channel_with_data_channel_dict(&format!("blaze-lane-{lane_id}"), &init);
    dc.set_binary_type(RtcDataChannelType::Arraybuffer);
    dc.set_buffered_amount_low_threshold(LOW_WATER_PER_LANE);
    dc
}

async fn wait_ice_gathering_complete(pc: &RtcPeerConnection) {
    if pc.ice_gathering_state() == RtcIceGatheringState::Complete {
        return;
    }
    for _ in 0..30 {
        if pc.ice_gathering_state() == RtcIceGatheringState::Complete {
            return;
        }
        sleep_ms(50).await;
    }
}

async fn create_offer_batch(app: &SharedApp, count: usize) -> Vec<TrackerOfferEntry> {
    let mut created: Vec<(String, RtcPeerConnection, RtcDataChannel, RtcDataChannel)> =
        Vec::with_capacity(count);
    for _ in 0..count {
        let cfg = create_rtc_config();
        let Ok(pc) = RtcPeerConnection::new_with_configuration(&cfg) else {
            continue;
        };
        let control_dc = pc.create_data_channel("blaze-control");
        control_dc.set_binary_type(RtcDataChannelType::Arraybuffer);
        let lane0_dc = create_unordered_lane(&pc, 0);

        let Ok(offer_val) = JsFuture::from(pc.create_offer()).await else {
            pc.close();
            continue;
        };
        let sdp = Reflect::get(&offer_val, &"sdp".into())
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_default();
        if sdp.is_empty() {
            pc.close();
            continue;
        }
        let init = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
        init.set_sdp(&sdp);
        if JsFuture::from(pc.set_local_description(&init)).await.is_err() {
            pc.close();
            continue;
        }
        let offer_id = random_ascii_id("of", 20);
        created.push((offer_id, pc, control_dc, lane0_dc));
    }

    let mut entries = Vec::with_capacity(created.len());
    for (offer_id, pc, control_dc, lane0_dc) in created {
        wait_ice_gathering_complete(&pc).await;
        let full_sdp = pc.local_description().map(|d| d.sdp()).unwrap_or_default();
        if full_sdp.is_empty() {
            pc.close();
            continue;
        }
        entries.push(TrackerOfferEntry {
            offer_id: offer_id.clone(),
            offer: SdpPayload {
                sdp_type: String::from("offer"),
                sdp: full_sdp,
            },
        });
        app.borrow_mut().pending_offers.insert(
            offer_id,
            PendingOffer {
                pc,
                control_dc,
                lane0_dc,
            },
        );
    }
    entries
}

fn announce_on_socket(app: &SharedApp, ws: &WebSocket, offers: Vec<TrackerOfferEntry>) {
    if ws.ready_state() != WebSocket::OPEN {
        return;
    }
    let (info_hash, peer_id) = {
        let s = app.borrow();
        let Some(h) = s.room_hash.clone() else {
            return;
        };
        (h, s.my_peer_id.clone())
    };

    let payload = TrackerAnnounce {
        action: "announce",
        info_hash,
        peer_id,
        numwant: 10,
        uploaded: 0,
        downloaded: 0,
        left: 1,
        offers,
    };
    if let Ok(json) = serde_json::to_string(&payload) {
        let _ = ws.send_with_str(&json);
    }
}

fn connect_tracker(app: &SharedApp, url: &str, gen: u64) {
    let Ok(ws) = WebSocket::new(url) else {
        return;
    };
    ws.set_binary_type(BinaryType::Arraybuffer);

    {
        let app_c = app.clone();
        let url_c = url.to_string();
        let ws_c = ws.clone();
        let onopen = Closure::<dyn FnMut()>::new(move || {
            {
                let mut s = app_c.borrow_mut();
                if s.session_gen != gen {
                    let _ = ws_c.close();
                    return;
                }
                s.open_trackers.insert(url_c.clone());
                s.tracker_error = None;
            }
            render(&app_c);

            let app_inner = app_c.clone();
            let ws_inner = ws_c.clone();
            spawn_local(async move {
                let offers = create_offer_batch(&app_inner, OFFER_BATCH_SIZE).await;
                if app_inner.borrow().session_gen != gen {
                    return;
                }
                announce_on_socket(&app_inner, &ws_inner, offers);
            });
        });
        ws.set_onopen(Some(onopen.as_ref().unchecked_ref()));
        onopen.forget();
    }

    {
        let app_c = app.clone();
        let ws_c = ws.clone();
        let onmsg = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            if app_c.borrow().session_gen != gen {
                return;
            }
            if let Some(txt) = e.data().as_string() {
                if let Ok(inc) = serde_json::from_str::<TrackerIncoming>(&txt) {
                    handle_tracker_message(&app_c, &ws_c, gen, inc);
                }
            }
        });
        ws.set_onmessage(Some(onmsg.as_ref().unchecked_ref()));
        onmsg.forget();
    }

    {
        let app_c = app.clone();
        let url_c = url.to_string();
        let onclose = Closure::<dyn FnMut(CloseEvent)>::new(move |_| {
            let should_render = {
                let mut s = app_c.borrow_mut();
                if s.session_gen != gen {
                    false
                } else {
                    s.open_trackers.remove(&url_c);
                    if s.open_trackers.is_empty() && s.peers.is_empty() {
                        s.tracker_error = Some(
                            "Public signaling trackers unavailable. Check network or click Reconnect."
                                .to_string(),
                        );
                    }
                    true
                }
            };
            if should_render {
                render(&app_c);
            }
        });
        ws.set_onclose(Some(onclose.as_ref().unchecked_ref()));
        onclose.forget();
    }

    app.borrow_mut().tracker_sockets.insert(url.to_string(), ws);
}

fn connect_room(app: &SharedApp, raw_room: &str, raw_nick: &str) {
    let room_code = normalize_room_code(raw_room);
    if room_code.is_empty() {
        app.borrow_mut().form_error =
            Some("Enter a room code or click Create Instant.".to_string());
        render(app);
        return;
    }

    let nick = {
        let trimmed = raw_nick.trim().chars().take(28).collect::<String>();
        if trimmed.is_empty() {
            generate_nickname(random_seed())
        } else {
            trimmed
        }
    };

    let gen = {
        let mut s = app.borrow_mut();
        s.session_gen += 1;
        teardown_room_connections(&mut s);
        s.nickname = nick.clone();
        s.room_input = room_code.clone();
        s.form_error = None;
        s.active_room = Some(room_code.clone());
        s.room_hash = Some(room_info_hash(&room_code));
        s.my_peer_id = random_ascii_id("-BR0100-", 20);
        s.tracker_error = None;
        s.peers.clear();
        s.selected_target = None;
        s.incoming.clear();
        record_recent_room(&mut s, &room_code);
        s.session_gen
    };

    ls_set(LS_NICK, &nick);
    update_url_room(Some(&room_code));
    render(app);

    for tracker in TRACKERS {
        connect_tracker(app, tracker, gen);
    }

    let app_loop = app.clone();
    spawn_local(async move {
        loop {
            sleep_ms(REANNOUNCE_MS).await;
            if app_loop.borrow().session_gen != gen {
                break;
            }
            {
                let mut s = app_loop.borrow_mut();
                if s.pending_offers.len() > 12 {
                    for (_, pending) in s.pending_offers.drain() {
                        pending.control_dc.close();
                        pending.lane0_dc.close();
                        pending.pc.close();
                    }
                }
            }
            let open_sockets: Vec<WebSocket> = {
                let s = app_loop.borrow();
                s.tracker_sockets
                    .values()
                    .filter(|ws| ws.ready_state() == WebSocket::OPEN)
                    .cloned()
                    .collect()
            };
            if !open_sockets.is_empty() {
                for ws in open_sockets {
                    let offers = create_offer_batch(&app_loop, 2).await;
                    if app_loop.borrow().session_gen != gen {
                        return;
                    }
                    announce_on_socket(&app_loop, &ws, offers);
                }
            }
        }
    });
}

fn handle_tracker_message(app: &SharedApp, ws: &WebSocket, gen: u64, inc: TrackerIncoming) {
    let Some(remote_id) = inc.peer_id else {
        return;
    };
    let my_id = app.borrow().my_peer_id.clone();
    if remote_id == my_id {
        return;
    }

    // Incoming primary Offer
    if let (Some(offer_id), Some(offer)) = (inc.offer_id.clone(), inc.offer) {
        if app.borrow().rtc_peers.contains_key(&remote_id) {
            return;
        }
        let cfg = create_rtc_config();
        let Ok(pc) = RtcPeerConnection::new_with_configuration(&cfg) else {
            return;
        };

        attach_peer_lifecycle(app, &pc, &remote_id, gen);

        {
            let app_c = app.clone();
            let rid = remote_id.clone();
            let ondc =
                Closure::<dyn FnMut(RtcDataChannelEvent)>::new(move |ev: RtcDataChannelEvent| {
                    let dc = ev.channel();
                    let label = dc.label();
                    if let Some(rest) = label.strip_prefix("blaze-lane-") {
                        let lane_id = rest.parse::<u8>().unwrap_or(0);
                        wire_data_lane(&app_c, &rid, lane_id, dc, gen);
                    } else {
                        wire_control_channel(&app_c, &rid, dc, gen);
                    }
                });
            pc.set_ondatachannel(Some(ondc.as_ref().unchecked_ref()));
            ondc.forget();
        }

        app.borrow_mut().rtc_peers.insert(
            remote_id.clone(),
            PeerRtc {
                pc: pc.clone(),
                control_dc: None,
                extra_pcs: HashMap::new(),
                data_lanes: HashMap::new(),
                lanes_initiated: false,
            },
        );

        let app_c = app.clone();
        let ws_c = ws.clone();
        spawn_local(async move {
            let remote_desc = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
            remote_desc.set_sdp(&offer.sdp);
            if JsFuture::from(pc.set_remote_description(&remote_desc))
                .await
                .is_err()
            {
                remove_peer(&app_c, &remote_id, gen);
                return;
            }
            let Ok(ans_val) = JsFuture::from(pc.create_answer()).await else {
                remove_peer(&app_c, &remote_id, gen);
                return;
            };
            let ans_sdp = Reflect::get(&ans_val, &"sdp".into())
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            if ans_sdp.is_empty() {
                remove_peer(&app_c, &remote_id, gen);
                return;
            }
            let local_desc = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
            local_desc.set_sdp(&ans_sdp);
            if JsFuture::from(pc.set_local_description(&local_desc))
                .await
                .is_err()
            {
                remove_peer(&app_c, &remote_id, gen);
                return;
            }
            wait_ice_gathering_complete(&pc).await;
            let full_ans = pc.local_description().map(|d| d.sdp()).unwrap_or(ans_sdp);

            let (info_hash, peer_id) = {
                let s = app_c.borrow();
                if s.session_gen != gen {
                    return;
                }
                let Some(h) = s.room_hash.clone() else {
                    return;
                };
                (h, s.my_peer_id.clone())
            };

            let reply = TrackerAnswer {
                action: "announce",
                info_hash,
                peer_id,
                to_peer_id: remote_id,
                offer_id,
                answer: SdpPayload {
                    sdp_type: String::from("answer"),
                    sdp: full_ans,
                },
            };
            if ws_c.ready_state() == WebSocket::OPEN {
                if let Ok(json) = serde_json::to_string(&reply) {
                    let _ = ws_c.send_with_str(&json);
                }
            }
        });
        return;
    }

    // Incoming primary Answer
    if let (Some(offer_id), Some(answer)) = (inc.offer_id, inc.answer) {
        let pending = app.borrow_mut().pending_offers.remove(&offer_id);
        let Some(PendingOffer {
            pc,
            control_dc,
            lane0_dc,
        }) = pending
        else {
            return;
        };
        if app.borrow().rtc_peers.contains_key(&remote_id) {
            control_dc.close();
            lane0_dc.close();
            pc.close();
            return;
        }

        attach_peer_lifecycle(app, &pc, &remote_id, gen);
        app.borrow_mut().rtc_peers.insert(
            remote_id.clone(),
            PeerRtc {
                pc: pc.clone(),
                control_dc: Some(control_dc.clone()),
                extra_pcs: HashMap::new(),
                data_lanes: HashMap::new(),
                lanes_initiated: false,
            },
        );
        wire_control_channel(app, &remote_id, control_dc, gen);
        wire_data_lane(app, &remote_id, 0, lane0_dc, gen);

        let app_c = app.clone();
        spawn_local(async move {
            let remote_desc = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
            remote_desc.set_sdp(&answer.sdp);
            if JsFuture::from(pc.set_remote_description(&remote_desc))
                .await
                .is_err()
            {
                remove_peer(&app_c, &remote_id, gen);
            }
        });
    }
}

fn attach_peer_lifecycle(app: &SharedApp, pc: &RtcPeerConnection, remote_id: &str, gen: u64) {
    let app_c = app.clone();
    let rid = remote_id.to_string();
    let pc_c = pc.clone();
    let onstate = Closure::<dyn FnMut()>::new(move || {
        let st = pc_c.ice_connection_state();
        if matches!(
            st,
            RtcIceConnectionState::Failed
                | RtcIceConnectionState::Disconnected
                | RtcIceConnectionState::Closed
        ) {
            remove_peer(&app_c, &rid, gen);
        }
    });
    pc.set_oniceconnectionstatechange(Some(onstate.as_ref().unchecked_ref()));
    onstate.forget();
}

fn remove_peer(app: &SharedApp, remote_id: &str, gen: u64) {
    let left_name = {
        let mut s = app.borrow_mut();
        if s.session_gen != gen {
            return;
        }
        let name = s
            .peers
            .iter()
            .find(|p| p.id == remote_id)
            .map(|p| p.name.clone());
        s.peers.retain(|p| p.id != remote_id);
        if s.selected_target.as_deref() == Some(remote_id) {
            s.selected_target = None;
        }
        if let Some(rtc) = s.rtc_peers.remove(remote_id) {
            close_peer_rtc(rtc);
        }
        name
    };
    if let Some(name) = left_name {
        show_toast(&format!("{name} left the room"), false);
        render(app);
    }
}

fn send_control(app: &SharedApp, remote_id: &str, msg: &P2pControl) -> bool {
    let dc = app.borrow().rtc_peers.get(remote_id).and_then(|p| {
        p.control_dc
            .as_ref()
            .filter(|dc| dc.ready_state() == RtcDataChannelState::Open)
            .cloned()
    });
    if let Some(dc) = dc {
        if let Ok(json) = serde_json::to_string(msg) {
            return dc.send_with_str(&json).is_ok();
        }
    }
    false
}

fn refresh_peer_lane_count(app: &SharedApp, remote_id: &str) {
    let changed = {
        let mut s = app.borrow_mut();
        let count = s
            .rtc_peers
            .get(remote_id)
            .map(|rtc| {
                rtc.data_lanes
                    .values()
                    .filter(|dc| dc.ready_state() == RtcDataChannelState::Open)
                    .count()
            })
            .unwrap_or(0);
        if let Some(peer) = s.peers.iter_mut().find(|p| p.id == remote_id) {
            if peer.lanes != count {
                peer.lanes = count;
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if changed {
        render(app);
    }
}

/// Spawn 5 extra parallel RTCPeerConnections (independent DTLS+SCTP engines) negotiated over control_dc.
fn initiate_extra_lanes(app: &SharedApp, remote_id: &str, gen: u64) {
    let should_start = {
        let mut s = app.borrow_mut();
        if s.session_gen != gen || s.my_peer_id >= remote_id.to_string() {
            false
        } else if let Some(rtc) = s.rtc_peers.get_mut(remote_id) {
            if rtc.lanes_initiated {
                false
            } else {
                rtc.lanes_initiated = true;
                true
            }
        } else {
            false
        }
    };
    if !should_start {
        return;
    }

    for lane_id in 1..=EXTRA_LANES {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        spawn_local(async move {
            let cfg = create_rtc_config();
            let Ok(pc) = RtcPeerConnection::new_with_configuration(&cfg) else {
                return;
            };
            let dc = create_unordered_lane(&pc, lane_id);

            {
                let mut s = app_c.borrow_mut();
                if s.session_gen != gen {
                    dc.close();
                    pc.close();
                    return;
                }
                let Some(rtc) = s.rtc_peers.get_mut(&rid) else {
                    dc.close();
                    pc.close();
                    return;
                };
                rtc.extra_pcs.insert(lane_id, pc.clone());
            }

            wire_data_lane(&app_c, &rid, lane_id, dc, gen);

            let Ok(offer_val) = JsFuture::from(pc.create_offer()).await else {
                return;
            };
            let sdp = Reflect::get(&offer_val, &"sdp".into())
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            if sdp.is_empty() {
                return;
            }
            let init = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
            init.set_sdp(&sdp);
            if JsFuture::from(pc.set_local_description(&init)).await.is_err() {
                return;
            }
            wait_ice_gathering_complete(&pc).await;
            let full_sdp = pc.local_description().map(|d| d.sdp()).unwrap_or(sdp);
            if app_c.borrow().session_gen != gen {
                return;
            }
            send_control(
                &app_c,
                &rid,
                &P2pControl::LaneOffer {
                    lane_id,
                    sdp: full_sdp,
                },
            );
        });
    }
}

fn handle_lane_offer(app: &SharedApp, remote_id: String, lane_id: u8, sdp: String, gen: u64) {
    let app_c = app.clone();
    spawn_local(async move {
        let cfg = create_rtc_config();
        let Ok(pc) = RtcPeerConnection::new_with_configuration(&cfg) else {
            return;
        };

        {
            let app_dc = app_c.clone();
            let rid_dc = remote_id.clone();
            let ondc =
                Closure::<dyn FnMut(RtcDataChannelEvent)>::new(move |ev: RtcDataChannelEvent| {
                    wire_data_lane(&app_dc, &rid_dc, lane_id, ev.channel(), gen);
                });
            pc.set_ondatachannel(Some(ondc.as_ref().unchecked_ref()));
            ondc.forget();
        }

        {
            let mut s = app_c.borrow_mut();
            if s.session_gen != gen {
                pc.close();
                return;
            }
            let Some(rtc) = s.rtc_peers.get_mut(&remote_id) else {
                pc.close();
                return;
            };
            rtc.extra_pcs.insert(lane_id, pc.clone());
        }

        let remote_desc = RtcSessionDescriptionInit::new(RtcSdpType::Offer);
        remote_desc.set_sdp(&sdp);
        if JsFuture::from(pc.set_remote_description(&remote_desc))
            .await
            .is_err()
        {
            return;
        }
        let Ok(ans_val) = JsFuture::from(pc.create_answer()).await else {
            return;
        };
        let ans_sdp = Reflect::get(&ans_val, &"sdp".into())
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_default();
        if ans_sdp.is_empty() {
            return;
        }
        let local_desc = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
        local_desc.set_sdp(&ans_sdp);
        if JsFuture::from(pc.set_local_description(&local_desc))
            .await
            .is_err()
        {
            return;
        }
        wait_ice_gathering_complete(&pc).await;
        let full_ans = pc.local_description().map(|d| d.sdp()).unwrap_or(ans_sdp);
        if app_c.borrow().session_gen != gen {
            return;
        }
        send_control(
            &app_c,
            &remote_id,
            &P2pControl::LaneAnswer {
                lane_id,
                sdp: full_ans,
            },
        );
    });
}

fn handle_lane_answer(app: &SharedApp, remote_id: String, lane_id: u8, sdp: String) {
    let pc_opt = app
        .borrow()
        .rtc_peers
        .get(&remote_id)
        .and_then(|rtc| rtc.extra_pcs.get(&lane_id).cloned());
    if let Some(pc) = pc_opt {
        spawn_local(async move {
            let remote_desc = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
            remote_desc.set_sdp(&sdp);
            let _ = JsFuture::from(pc.set_remote_description(&remote_desc)).await;
        });
    }
}

fn wire_control_channel(app: &SharedApp, remote_id: &str, dc: RtcDataChannel, gen: u64) {
    dc.set_binary_type(RtcDataChannelType::Arraybuffer);
    dc.set_buffered_amount_low_threshold(LOW_WATER_PER_LANE);

    if let Some(peer) = app.borrow_mut().rtc_peers.get_mut(remote_id) {
        peer.control_dc = Some(dc.clone());
    }

    // onopen -> send Hello
    {
        let app_c = app.clone();
        let dc_c = dc.clone();
        let onopen = Closure::<dyn FnMut()>::new(move || {
            let hello = {
                let s = app_c.borrow();
                if s.session_gen != gen {
                    return;
                }
                P2pControl::Hello {
                    peer_id: s.my_peer_id.clone(),
                    name: s.nickname.clone(),
                    device: detect_device(),
                }
            };
            if let Ok(json) = serde_json::to_string(&hello) {
                let _ = dc_c.send_with_str(&json);
            }
        });
        dc.set_onopen(Some(onopen.as_ref().unchecked_ref()));
        onopen.forget();
    }

    // onclose -> disconnect peer
    {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        let onclose = Closure::<dyn FnMut()>::new(move || {
            remove_peer(&app_c, &rid, gen);
        });
        dc.set_onclose(Some(onclose.as_ref().unchecked_ref()));
        onclose.forget();
    }

    // onmessage
    {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        let onmsg = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            if app_c.borrow().session_gen != gen {
                return;
            }
            let data = ev.data();
            if let Some(text) = data.as_string() {
                if let Ok(ctrl) = serde_json::from_str::<P2pControl>(&text) {
                    match ctrl {
                        P2pControl::Hello {
                            peer_id: _,
                            name,
                            device,
                        } => {
                            let is_new = {
                                let mut s = app_c.borrow_mut();
                                let lane_count = s
                                    .rtc_peers
                                    .get(&rid)
                                    .map(|r| {
                                        r.data_lanes
                                            .values()
                                            .filter(|d| d.ready_state() == RtcDataChannelState::Open)
                                            .count()
                                    })
                                    .unwrap_or(0);
                                if let Some(existing) = s.peers.iter_mut().find(|p| p.id == rid) {
                                    existing.name = name.clone();
                                    existing.device = device;
                                    existing.lanes = lane_count;
                                    false
                                } else {
                                    s.peers.push(PeerInfo {
                                        id: rid.clone(),
                                        name: name.clone(),
                                        device,
                                        lanes: lane_count,
                                    });
                                    true
                                }
                            };
                            if is_new {
                                show_toast(&format!("{name} connected via Direct P2P"), false);
                            }
                            render(&app_c);
                            initiate_extra_lanes(&app_c, &rid, gen);
                        }
                        P2pControl::LaneOffer { lane_id, sdp } => {
                            handle_lane_offer(&app_c, rid.clone(), lane_id, sdp, gen);
                        }
                        P2pControl::LaneAnswer { lane_id, sdp } => {
                            handle_lane_answer(&app_c, rid.clone(), lane_id, sdp);
                        }
                        P2pControl::Offer { offer } => {
                            let sender_name = peer_display_name(&app_c, &rid);
                            start_incoming_transfer(&app_c, sender_name, offer);
                        }
                        P2pControl::Complete { transfer_id } => {
                            mark_incoming_sender_done(&app_c, &transfer_id);
                        }
                        P2pControl::Cancel { transfer_id } => {
                            cancel_incoming_transfer(&app_c, &transfer_id);
                        }
                        P2pControl::Text { id, text } => {
                            let sender_name = peer_display_name(&app_c, &rid);
                            add_incoming_snippet(&app_c, id, sender_name, text);
                        }
                    }
                }
            } else if let Ok(ab) = data.dyn_into::<js_sys::ArrayBuffer>() {
                handle_binary_frame(&app_c, ab);
            }
        });
        dc.set_onmessage(Some(onmsg.as_ref().unchecked_ref()));
        onmsg.forget();
    }
}

fn wire_data_lane(app: &SharedApp, remote_id: &str, lane_id: u8, dc: RtcDataChannel, gen: u64) {
    dc.set_binary_type(RtcDataChannelType::Arraybuffer);
    dc.set_buffered_amount_low_threshold(LOW_WATER_PER_LANE);

    if let Some(peer) = app.borrow_mut().rtc_peers.get_mut(remote_id) {
        peer.data_lanes.insert(lane_id, dc.clone());
    }

    // onopen -> refresh peer badge (e.g. 6x P2P)
    {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        let onopen = Closure::<dyn FnMut()>::new(move || {
            if app_c.borrow().session_gen != gen {
                return;
            }
            refresh_peer_lane_count(&app_c, &rid);
        });
        dc.set_onopen(Some(onopen.as_ref().unchecked_ref()));
        onopen.forget();
    }

    // onclose -> remove only this lane
    {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        let onclose = Closure::<dyn FnMut()>::new(move || {
            if app_c.borrow().session_gen != gen {
                return;
            }
            if let Some(peer) = app_c.borrow_mut().rtc_peers.get_mut(&rid) {
                peer.data_lanes.remove(&lane_id);
            }
            refresh_peer_lane_count(&app_c, &rid);
        });
        dc.set_onclose(Some(onclose.as_ref().unchecked_ref()));
        onclose.forget();
    }

    // onmessage -> zero-copy binary chunk handler
    {
        let app_c = app.clone();
        let onmsg = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            if app_c.borrow().session_gen != gen {
                return;
            }
            if let Ok(ab) = ev.data().dyn_into::<js_sys::ArrayBuffer>() {
                handle_binary_frame(&app_c, ab);
            }
        });
        dc.set_onmessage(Some(onmsg.as_ref().unchecked_ref()));
        onmsg.forget();
    }

    if dc.ready_state() == RtcDataChannelState::Open {
        refresh_peer_lane_count(app, remote_id);
    }
}

/// Binary frame v2: `[u8 flags][u16 id_len][id utf8][u32 seq][payload]`
fn handle_binary_frame(app: &SharedApp, ab: js_sys::ArrayBuffer) {
    let total_len = ab.byte_length();
    if total_len < 7 {
        return;
    }
    let hdr_len = total_len.min(64);
    let mut hdr = [0u8; 64];
    Uint8Array::new_with_byte_offset_and_length(&ab, 0, hdr_len)
        .copy_to(&mut hdr[..hdr_len as usize]);

    let flags = hdr[0];
    let id_len = u16::from_be_bytes([hdr[1], hdr[2]]) as usize;
    let payload_offset = 3 + id_len + 4;
    if payload_offset > hdr_len as usize || payload_offset > total_len as usize {
        return;
    }
    let Ok(tid) = std::str::from_utf8(&hdr[3..3 + id_len]) else {
        return;
    };
    let seq_start = 3 + id_len;
    let seq = u32::from_be_bytes([
        hdr[seq_start],
        hdr[seq_start + 1],
        hdr[seq_start + 2],
        hdr[seq_start + 3],
    ]);
    let payload_len = total_len - (payload_offset as u32);

    let view = if flags == FLAG_LZ4 {
        let comp = Uint8Array::new_with_byte_offset_and_length(&ab, payload_offset as u32, payload_len)
            .to_vec();
        match lz4_flex::decompress_size_prepended(&comp) {
            Ok(raw) => Uint8Array::from(raw.as_slice()),
            Err(_) => return,
        }
    } else {
        // Zero-copy JS Uint8Array subview straight into the ArrayBuffer!
        Uint8Array::new_with_byte_offset_and_length(&ab, payload_offset as u32, payload_len)
    };

    handle_incoming_chunk(app, tid, seq, view);
}

fn peer_display_name(app: &SharedApp, rid: &str) -> String {
    app.borrow()
        .peers
        .iter()
        .find(|p| p.id == rid)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| String::from("Peer"))
}

fn add_incoming_snippet(app: &SharedApp, id: String, from_name: String, text: String) {
    {
        let mut s = app.borrow_mut();
        if s.snippets.iter().any(|x| x.id == id) {
            return;
        }
        s.snippets.insert(
            0,
            TextSnippet {
                id,
                from_name: from_name.clone(),
                is_self: false,
                text,
            },
        );
        s.snippets.truncate(20);
    }
    show_toast(&format!("Text received from {from_name}"), false);
    render(app);
}

fn start_incoming_transfer(app: &SharedApp, from_name: String, offer: FileOffer) {
    let tid = offer.transfer_id.clone();
    let total = offer.total_chunks as usize;
    let started = now_ms();
    {
        let mut s = app.borrow_mut();
        if s.incoming.contains_key(&tid) {
            return;
        }
        s.incoming.insert(
            tid.clone(),
            IncomingBuffer {
                offer: offer.clone(),
                chunks: vec![None; total],
                received_chunks: 0,
                received_bytes: 0,
                sender_done: false,
                started_ms: started,
                last_ui_ms: started,
            },
        );
        s.transfers.insert(
            0,
            TransferView {
                id: tid,
                name: offer.name,
                size: offer.size,
                transferred: 0,
                peer_name: from_name,
                dir: TransferDir::Incoming,
                status: TransferStatus::Active,
                speed_bps: 0.0,
                blob_url: None,
            },
        );
    }
    render(app);
}

fn handle_incoming_chunk(app: &SharedApp, transfer_id: &str, seq: u32, payload: Uint8Array) {
    let (updated_view, ready_to_finish) = {
        let mut s = app.borrow_mut();
        let Some(buf) = s.incoming.get_mut(transfer_id) else {
            return;
        };
        let idx = seq as usize;
        let len = payload.byte_length() as u64;
        if idx < buf.chunks.len() {
            if buf.chunks[idx].is_none() {
                buf.received_chunks += 1;
                buf.received_bytes += len;
            }
            buf.chunks[idx] = Some(payload);
        } else {
            buf.chunks.push(Some(payload));
            buf.received_chunks += 1;
            buf.received_bytes += len;
        }

        let all_chunks = buf.received_chunks >= buf.offer.total_chunks;
        let now = now_ms();
        let received = buf.received_bytes;

        let view = if all_chunks || now - buf.last_ui_ms >= 75.0 {
            buf.last_ui_ms = now;
            let elapsed_s = ((now - buf.started_ms) / 1000.0).max(0.05);
            let speed = received as f64 / elapsed_s;
            if let Some(tr) = s.transfers.iter_mut().find(|t| t.id == transfer_id) {
                tr.transferred = received.min(tr.size);
                tr.speed_bps = speed;
                Some(tr.clone())
            } else {
                None
            }
        } else {
            None
        };

        (view, all_chunks)
    };

    if ready_to_finish {
        finish_incoming_transfer(app, transfer_id);
    } else if let Some(view) = updated_view {
        update_transfer_dom(&view);
    }
}

fn mark_incoming_sender_done(app: &SharedApp, transfer_id: &str) {
    let should_finish = {
        let mut s = app.borrow_mut();
        if let Some(buf) = s.incoming.get_mut(transfer_id) {
            buf.sender_done = true;
            buf.offer.total_chunks == 0 || buf.received_chunks >= buf.offer.total_chunks
        } else {
            false
        }
    };
    if should_finish {
        finish_incoming_transfer(app, transfer_id);
    }
}

fn trigger_browser_download(url: &str, filename: &str) {
    let doc = document();
    if let Ok(el) = doc.create_element("a") {
        if let Ok(a) = el.dyn_into::<HtmlAnchorElement>() {
            a.set_href(url);
            a.set_download(filename);
            let _ = a.style().set_property("display", "none");
            if let Some(body) = doc.body() {
                let _ = body.append_child(&a);
                a.click();
                a.remove();
            }
        }
    }
}

fn finish_incoming_transfer(app: &SharedApp, transfer_id: &str) {
    let completed = {
        let mut s = app.borrow_mut();
        let Some(buf) = s.incoming.remove(transfer_id) else {
            return;
        };
        let parts = Array::new();
        for chunk in buf.chunks.into_iter().flatten() {
            parts.push(&chunk);
        }
        let bag = BlobPropertyBag::new();
        if !buf.offer.mime.is_empty() {
            bag.set_type(&buf.offer.mime);
        }
        let blob_url = Blob::new_with_buffer_source_sequence_and_options(&parts, &bag)
            .ok()
            .and_then(|blob| Url::create_object_url_with_blob(&blob).ok());

        if let Some(tr) = s.transfers.iter_mut().find(|t| t.id == transfer_id) {
            tr.transferred = tr.size;
            tr.status = TransferStatus::Completed;
            tr.blob_url = blob_url.clone();
        }
        (buf.offer.name, blob_url, s.auto_download)
    };

    let (name, blob_url, auto_dl) = completed;
    if auto_dl {
        if let Some(url) = &blob_url {
            trigger_browser_download(url, &name);
        }
    }
    show_toast(&format!("Received {name}"), false);
    render(app);
}

fn cancel_incoming_transfer(app: &SharedApp, transfer_id: &str) {
    {
        let mut s = app.borrow_mut();
        s.incoming.remove(transfer_id);
        if let Some(tr) = s.transfers.iter_mut().find(|t| t.id == transfer_id) {
            tr.status = TransferStatus::Cancelled;
        }
    }
    show_toast("Transfer cancelled by sender.", true);
    render(app);
}

fn collect_open_lanes(app: &SharedApp, peer_id: &str) -> Vec<RtcDataChannel> {
    let s = app.borrow();
    let Some(rtc) = s.rtc_peers.get(peer_id) else {
        return Vec::new();
    };
    let mut lanes: Vec<(u8, RtcDataChannel)> = rtc
        .data_lanes
        .iter()
        .filter(|(_, dc)| dc.ready_state() == RtcDataChannelState::Open)
        .map(|(id, dc)| (*id, dc.clone()))
        .collect();
    lanes.sort_by_key(|(id, _)| *id);
    if !lanes.is_empty() {
        return lanes.into_iter().map(|(_, dc)| dc).collect();
    }
    rtc.control_dc
        .as_ref()
        .filter(|dc| dc.ready_state() == RtcDataChannelState::Open)
        .cloned()
        .into_iter()
        .collect()
}

fn send_files(app: &SharedApp, files: Vec<File>) {
    if files.is_empty() {
        return;
    }

    let targets: Vec<PeerInfo> = {
        let s = app.borrow();
        if s.peers.is_empty() {
            show_toast("Wait for at least one peer to connect before sending.", true);
            return;
        }
        match &s.selected_target {
            Some(tid) => s
                .peers
                .iter()
                .filter(|p| &p.id == tid)
                .cloned()
                .collect(),
            None => s.peers.clone(),
        }
    };

    if targets.is_empty() {
        show_toast("No target peer available.", true);
        return;
    }

    for file in files {
        for peer in &targets {
            start_outgoing_file(app.clone(), file.clone(), peer.clone());
        }
    }
}

async fn wait_for_lane_drain(dc: &RtcDataChannel) {
    if dc.buffered_amount() <= HIGH_WATER_PER_LANE
        || dc.ready_state() != RtcDataChannelState::Open
    {
        return;
    }
    let dc_c = dc.clone();
    let promise = Promise::new(&mut |resolve, _| {
        let resolve_cb = resolve.clone();
        let dc_inner = dc_c.clone();
        let cb = Closure::once(move || {
            dc_inner.set_onbufferedamountlow(None);
            let _ = resolve_cb.call0(&JsValue::NULL);
        });
        dc_c.set_onbufferedamountlow(Some(cb.as_ref().unchecked_ref()));
        cb.forget();
        if dc_c.buffered_amount() <= LOW_WATER_PER_LANE {
            dc_c.set_onbufferedamountlow(None);
            let _ = resolve.call0(&JsValue::NULL);
            return;
        }
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 35);
    });
    let _ = JsFuture::from(promise).await;
    dc.set_onbufferedamountlow(None);
}

struct SlabShared {
    next_idx: usize,
    total_in_slab: usize,
    base_seq: u32,
    sent_bytes: u64,
    cancelled: bool,
    failed: bool,
    last_ui_ms: f64,
}

fn start_outgoing_file(app: SharedApp, file: File, peer: PeerInfo) {
    if collect_open_lanes(&app, &peer.id).is_empty() {
        show_toast(
            &format!("Direct P2P link to {} is not open yet.", peer.name),
            true,
        );
        return;
    }

    let size = file.size().max(0.0) as u64;
    let total_chunks = if size == 0 {
        0
    } else {
        ((size + CHUNK_SIZE - 1) / CHUNK_SIZE) as u32
    };
    let name = file.name();
    let mime = file.type_();

    let transfer_id = {
        let mut s = app.borrow_mut();
        s.next_seq += 1;
        let tid = format!("t{}-{}", s.next_seq, (random_seed() % 100000));
        s.transfers.insert(
            0,
            TransferView {
                id: tid.clone(),
                name: name.clone(),
                size,
                transferred: 0,
                peer_name: peer.name.clone(),
                dir: TransferDir::Outgoing,
                status: TransferStatus::Active,
                speed_bps: 0.0,
                blob_url: None,
            },
        );
        tid
    };

    render(&app);

    let offer = FileOffer {
        transfer_id: transfer_id.clone(),
        name: name.clone(),
        size,
        mime,
        total_chunks,
    };

    spawn_local(async move {
        let started_ms = now_ms();
        if !send_control(&app, &peer.id, &P2pControl::Offer { offer }) {
            show_toast("Failed to send file offer over WebRTC.", true);
            return;
        }

        let id_bytes = transfer_id.as_bytes().to_vec();
        let id_len = id_bytes.len().min(u16::MAX as usize);
        let header_len = 3 + id_len + 4;

        // Adaptive LZ4 decision: skip for already-compressed formats, probe first chunk otherwise
        let mut use_lz4: Option<bool> = if is_already_compressed(&name) {
            Some(false)
        } else {
            None
        };

        let mut offset: u64 = 0;
        let mut base_seq: u32 = 0;
        let mut total_sent: u64 = 0;
        let mut last_ui_ms = started_ms;

        // Kick off first 8 MB slab read immediately
        let mut next_slab_promise = if offset < size {
            let end = (offset + READ_BLOCK_SIZE).min(size);
            file.slice_with_f64_and_f64(offset as f64, end as f64)
                .ok()
                .map(|b| (end, b.array_buffer()))
        } else {
            None
        };

        while let Some((slab_end, ab_promise)) = next_slab_promise.take() {
            let Ok(ab) = JsFuture::from(ab_promise).await else {
                break;
            };
            let slab_u8 = Uint8Array::new(&ab);
            let slab_len = slab_u8.byte_length() as usize;

            // Double-buffer: immediately start prefetching the NEXT 8 MB slab while pumping this one!
            if slab_end < size {
                let next_end = (slab_end + READ_BLOCK_SIZE).min(size);
                next_slab_promise = file
                    .slice_with_f64_and_f64(slab_end as f64, next_end as f64)
                    .ok()
                    .map(|b| (next_end, b.array_buffer()));
            }

            // Probe chunk 0 for compressibility once
            if use_lz4.is_none() && slab_len > 0 {
                let probe_len = slab_len.min(CHUNK_SIZE as usize);
                let sample = slab_u8.subarray(0, probe_len as u32).to_vec();
                let comp = lz4_flex::compress_prepend_size(&sample);
                use_lz4 = Some(comp.len() * 100 < sample.len() * 90);
            }
            let lz4_enabled = use_lz4.unwrap_or(false);

            let lanes = collect_open_lanes(&app, &peer.id);
            if lanes.is_empty() {
                show_toast("All WebRTC lanes closed during transfer.", true);
                return;
            }

            let chunks_in_slab = (slab_len + CHUNK_SIZE as usize - 1) / CHUNK_SIZE as usize;
            let shared = Rc::new(RefCell::new(SlabShared {
                next_idx: 0,
                total_in_slab: chunks_in_slab,
                base_seq,
                sent_bytes: total_sent,
                cancelled: false,
                failed: false,
                last_ui_ms,
            }));

            // Spawn one concurrent worker per open WebRTC PeerConnection lane!
            let promises = Array::new();
            for dc in lanes {
                dc.set_buffered_amount_low_threshold(LOW_WATER_PER_LANE);
                let app_w = app.clone();
                let tid_w = transfer_id.clone();
                let id_bytes_w = id_bytes.clone();
                let slab_w = slab_u8.clone();
                let shared_w = shared.clone();

                let p = future_to_promise(async move {
                    // Reusable JS-side zero-copy frame buffer for this lane
                    let js_frame = Uint8Array::new_with_length((header_len + CHUNK_SIZE as usize) as u32);
                    let mut hdr = vec![0u8; header_len];
                    hdr[1..3].copy_from_slice(&(id_len as u16).to_be_bytes());
                    hdr[3..3 + id_len].copy_from_slice(&id_bytes_w[..id_len]);

                    loop {
                        if app_w.borrow().cancelled_outgoing.contains(&tid_w) {
                            shared_w.borrow_mut().cancelled = true;
                            break;
                        }
                        let (idx, seq) = {
                            let mut st = shared_w.borrow_mut();
                            if st.cancelled || st.failed || st.next_idx >= st.total_in_slab {
                                break;
                            }
                            let i = st.next_idx;
                            st.next_idx += 1;
                            (i, st.base_seq + i as u32)
                        };

                        if dc.buffered_amount() > HIGH_WATER_PER_LANE {
                            wait_for_lane_drain(&dc).await;
                            if dc.ready_state() != RtcDataChannelState::Open {
                                shared_w.borrow_mut().failed = true;
                                break;
                            }
                        }

                        let start = idx * CHUNK_SIZE as usize;
                        let end = (start + CHUNK_SIZE as usize).min(slab_len);
                        let chunk_len = end - start;
                        let sub = slab_w.subarray(start as u32, end as u32);

                        hdr[3 + id_len..header_len].copy_from_slice(&seq.to_be_bytes());

                        let send_res = if lz4_enabled {
                            let raw = sub.to_vec();
                            let comp = lz4_flex::compress_prepend_size(&raw);
                            if comp.len() < raw.len() {
                                hdr[0] = FLAG_LZ4;
                                let mut out = Vec::with_capacity(header_len + comp.len());
                                out.extend_from_slice(&hdr);
                                out.extend_from_slice(&comp);
                                dc.send_with_u8_array(&out)
                            } else {
                                hdr[0] = FLAG_RAW;
                                js_frame.set(&Uint8Array::from(hdr.as_slice()), 0);
                                js_frame.set(&sub, header_len as u32);
                                let frame_view =
                                    js_frame.subarray(0, (header_len + chunk_len) as u32);
                                dc.send_with_array_buffer_view(&frame_view)
                            }
                        } else {
                            // Pure zero-copy JS-side framing: zero bytes of payload enter WASM memory!
                            hdr[0] = FLAG_RAW;
                            js_frame.set(&Uint8Array::from(hdr.as_slice()), 0);
                            js_frame.set(&sub, header_len as u32);
                            let frame_view = js_frame.subarray(0, (header_len + chunk_len) as u32);
                            dc.send_with_array_buffer_view(&frame_view)
                        };

                        if send_res.is_err() {
                            shared_w.borrow_mut().failed = true;
                            break;
                        }

                        let ui_update = {
                            let mut st = shared_w.borrow_mut();
                            st.sent_bytes += chunk_len as u64;
                            let now = now_ms();
                            if now - st.last_ui_ms >= 75.0 || st.sent_bytes >= size {
                                st.last_ui_ms = now;
                                Some((st.sent_bytes, now))
                            } else {
                                None
                            }
                        };

                        if let Some((sent_now, now)) = ui_update {
                            let elapsed_s = ((now - started_ms) / 1000.0).max(0.05);
                            let speed = sent_now as f64 / elapsed_s;
                            let view_opt = {
                                let mut s = app_w.borrow_mut();
                                if let Some(tr) = s.transfers.iter_mut().find(|t| t.id == tid_w) {
                                    tr.transferred = sent_now.min(tr.size);
                                    tr.speed_bps = speed;
                                    Some(tr.clone())
                                } else {
                                    None
                                }
                            };
                            if let Some(v) = view_opt {
                                update_transfer_dom(&v);
                            }
                        }
                    }
                    Ok(JsValue::UNDEFINED)
                });
                promises.push(&p);
            }

            let _ = JsFuture::from(Promise::all(&promises)).await;

            let (cancelled, failed, new_sent, new_ui_ms) = {
                let st = shared.borrow();
                (st.cancelled, st.failed, st.sent_bytes, st.last_ui_ms)
            };
            total_sent = new_sent;
            last_ui_ms = new_ui_ms;

            if cancelled {
                send_control(
                    &app,
                    &peer.id,
                    &P2pControl::Cancel {
                        transfer_id: transfer_id.clone(),
                    },
                );
                {
                    let mut s = app.borrow_mut();
                    s.cancelled_outgoing.remove(&transfer_id);
                    if let Some(tr) = s.transfers.iter_mut().find(|t| t.id == transfer_id) {
                        tr.status = TransferStatus::Cancelled;
                    }
                }
                render(&app);
                return;
            }
            if failed {
                show_toast("Direct P2P lane closed during transfer.", true);
                return;
            }

            offset = slab_end;
            base_seq += chunks_in_slab as u32;
        }

        let _ = offset;
        send_control(
            &app,
            &peer.id,
            &P2pControl::Complete {
                transfer_id: transfer_id.clone(),
            },
        );

        {
            let mut s = app.borrow_mut();
            if let Some(tr) = s.transfers.iter_mut().find(|t| t.id == transfer_id) {
                tr.transferred = tr.size;
                tr.status = TransferStatus::Completed;
            }
        }
        render(&app);
        show_toast(&format!("Sent {name} to {}", peer.name), false);
    });
}

fn send_text_share(app: &SharedApp, text: String) {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return;
    }

    let (id, targets) = {
        let mut s = app.borrow_mut();
        if s.peers.is_empty() {
            show_toast("Wait for another peer to connect before sending.", true);
            return;
        }
        s.next_seq += 1;
        let id = format!("msg-{}", s.next_seq);
        let targets: Vec<String> = match &s.selected_target {
            Some(tid) => vec![tid.clone()],
            None => s.peers.iter().map(|p| p.id.clone()).collect(),
        };
        (id, targets)
    };

    let mut sent = 0usize;
    for pid in &targets {
        if send_control(
            app,
            pid,
            &P2pControl::Text {
                id: id.clone(),
                text: trimmed.clone(),
            },
        ) {
            sent += 1;
        }
    }

    if sent == 0 {
        show_toast("No open WebRTC channel available.", true);
        return;
    }

    {
        let mut s = app.borrow_mut();
        let nick = s.nickname.clone();
        s.snippets.insert(
            0,
            TextSnippet {
                id,
                from_name: nick,
                is_self: true,
                text: trimmed,
            },
        );
        s.snippets.truncate(20);
    }
    show_toast("Text sent via Direct P2P.", false);
    render(app);
}

fn find_action_el(target: Option<web_sys::EventTarget>) -> Option<Element> {
    let el = target?.dyn_into::<Element>().ok()?;
    el.closest("[data-action]").ok().flatten()
}

fn bind_root_events(app: SharedApp) {
    let Some(root) = document().get_element_by_id("app") else {
        return;
    };

    {
        let app_c = app.clone();
        let onclick = Closure::<dyn FnMut(Event)>::new(move |ev: Event| {
            let Some(el) = find_action_el(ev.target()) else {
                return;
            };
            let Some(action) = el.get_attribute("data-action") else {
                return;
            };

            match action.as_str() {
                "go-home" => {
                    ev.prevent_default();
                    if app_c.borrow().active_room.is_some() {
                        leave_room(&app_c);
                    }
                }
                "toggle-theme" => {
                    let next = {
                        let mut s = app_c.borrow_mut();
                        s.theme = match s.theme {
                            Theme::Dark => Theme::Light,
                            Theme::Light => Theme::Dark,
                        };
                        s.theme
                    };
                    ls_set(
                        LS_THEME,
                        if next == Theme::Dark { "dark" } else { "light" },
                    );
                    apply_theme(next);
                    render(&app_c);
                }
                "random-room" => {
                    let code = generate_room_code(random_seed());
                    {
                        let mut s = app_c.borrow_mut();
                        s.room_input = code.clone();
                        s.form_error = None;
                    }
                    if let Some(inp) = document()
                        .get_element_by_id("input-room")
                        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                    {
                        inp.set_value(&code);
                    }
                }
                "instant-room" => {
                    let nick = document()
                        .get_element_by_id("input-nickname")
                        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                        .map(|i| i.value())
                        .unwrap_or_else(|| app_c.borrow().nickname.clone());
                    let code = generate_room_code(random_seed());
                    connect_room(&app_c, &code, &nick);
                }
                "join-recent" => {
                    if let Some(code) = el.get_attribute("data-room") {
                        let nick = document()
                            .get_element_by_id("input-nickname")
                            .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                            .map(|i| i.value())
                            .unwrap_or_else(|| app_c.borrow().nickname.clone());
                        connect_room(&app_c, &code, &nick);
                    }
                }
                "leave-room" => {
                    leave_room(&app_c);
                }
                "reconnect" => {
                    let (room, nick) = {
                        let s = app_c.borrow();
                        (s.active_room.clone(), s.nickname.clone())
                    };
                    if let Some(r) = room {
                        connect_room(&app_c, &r, &nick);
                    }
                }
                "copy-link" => {
                    let share_url = app_c.borrow().active_room.as_deref().map(build_share_url);
                    if let Some(url) = share_url {
                        copy_to_clipboard(url, "Room link copied to clipboard.");
                    }
                }
                "open-qr" => {
                    if let Some(dlg) = document()
                        .get_element_by_id("qr-dialog")
                        .and_then(|e| e.dyn_into::<HtmlDialogElement>().ok())
                    {
                        let _ = dlg.show_modal();
                    }
                }
                "close-qr" => {
                    if let Some(dlg) = document()
                        .get_element_by_id("qr-dialog")
                        .and_then(|e| e.dyn_into::<HtmlDialogElement>().ok())
                    {
                        dlg.close();
                    }
                }
                "select-target" => {
                    let target = el.get_attribute("data-peer").filter(|s| !s.is_empty());
                    app_c.borrow_mut().selected_target = target;
                    render(&app_c);
                }
                "set-tab" => {
                    let tab = match el.get_attribute("data-tab").as_deref() {
                        Some("text") => ShareTab::Text,
                        _ => ShareTab::Files,
                    };
                    app_c.borrow_mut().share_tab = tab;
                    render(&app_c);
                }
                "toggle-autodownload" => {
                    {
                        let mut s = app_c.borrow_mut();
                        s.auto_download = !s.auto_download;
                    }
                    render(&app_c);
                }
                "cancel-transfer" => {
                    if let Some(tid) = el.get_attribute("data-tid") {
                        app_c.borrow_mut().cancelled_outgoing.insert(tid);
                    }
                }
                "clear-finished" => {
                    {
                        let mut s = app_c.borrow_mut();
                        for tr in &s.transfers {
                            if tr.status != TransferStatus::Active {
                                if let Some(url) = &tr.blob_url {
                                    let _ = Url::revoke_object_url(url);
                                }
                            }
                        }
                        s.transfers.retain(|t| t.status == TransferStatus::Active);
                    }
                    render(&app_c);
                }
                "copy-snippet" => {
                    if let Some(sid) = el.get_attribute("data-sid") {
                        let txt = app_c
                            .borrow()
                            .snippets
                            .iter()
                            .find(|x| x.id == sid)
                            .map(|x| x.text.clone());
                        if let Some(t) = txt {
                            copy_to_clipboard(t, "Copied text to clipboard.");
                        }
                    }
                }
                _ => {}
            }
        });
        let _ = root.add_event_listener_with_callback("click", onclick.as_ref().unchecked_ref());
        onclick.forget();
    }

    {
        let app_c = app.clone();
        let onsubmit = Closure::<dyn FnMut(Event)>::new(move |ev: Event| {
            let Some(form) = ev.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
                return;
            };
            match form.id().as_str() {
                "join-form" => {
                    ev.prevent_default();
                    let nick = document()
                        .get_element_by_id("input-nickname")
                        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                        .map(|i| i.value())
                        .unwrap_or_default();
                    let room = document()
                        .get_element_by_id("input-room")
                        .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                        .map(|i| i.value())
                        .unwrap_or_default();
                    connect_room(&app_c, &room, &nick);
                }
                "text-form" => {
                    ev.prevent_default();
                    let text = document()
                        .get_element_by_id("text-share-input")
                        .and_then(|e| e.dyn_into::<HtmlTextAreaElement>().ok())
                        .map(|t| t.value())
                        .unwrap_or_default();
                    send_text_share(&app_c, text);
                }
                _ => {}
            }
        });
        let _ = root.add_event_listener_with_callback("submit", onsubmit.as_ref().unchecked_ref());
        onsubmit.forget();
    }

    {
        let app_c = app.clone();
        let oninput = Closure::<dyn FnMut(Event)>::new(move |ev: Event| {
            let Some(inp) = ev
                .target()
                .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
            else {
                return;
            };
            match inp.id().as_str() {
                "input-nickname" => {
                    app_c.borrow_mut().nickname = inp.value();
                }
                "input-room" => {
                    let mut s = app_c.borrow_mut();
                    s.room_input = inp.value();
                    s.form_error = None;
                }
                _ => {}
            }
        });
        let _ = root.add_event_listener_with_callback("input", oninput.as_ref().unchecked_ref());
        oninput.forget();
    }

    {
        let app_c = app.clone();
        let onchange = Closure::<dyn FnMut(Event)>::new(move |ev: Event| {
            let Some(inp) = ev
                .target()
                .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
            else {
                return;
            };
            if inp.id() != "file-picker" {
                return;
            }
            if let Some(list) = inp.files() {
                let mut files = Vec::with_capacity(list.length() as usize);
                for i in 0..list.length() {
                    if let Some(f) = list.get(i) {
                        files.push(f);
                    }
                }
                inp.set_value("");
                send_files(&app_c, files);
            }
        });
        let _ = root.add_event_listener_with_callback("change", onchange.as_ref().unchecked_ref());
        onchange.forget();
    }

    {
        let app_c = app.clone();
        let ondragover = Closure::<dyn FnMut(DragEvent)>::new(move |ev: DragEvent| {
            if app_c.borrow().active_room.is_some() {
                ev.prevent_default();
                let changed = {
                    let mut s = app_c.borrow_mut();
                    if !s.drag_active {
                        s.drag_active = true;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    if let Some(dz) = document().get_element_by_id("dropzone") {
                        let _ = dz.class_list().add_1("dropzone--active");
                    }
                }
            }
        });
        let _ =
            root.add_event_listener_with_callback("dragover", ondragover.as_ref().unchecked_ref());
        ondragover.forget();
    }

    {
        let app_c = app.clone();
        let ondragleave = Closure::<dyn FnMut(DragEvent)>::new(move |ev: DragEvent| {
            if ev.related_target().is_none() {
                app_c.borrow_mut().drag_active = false;
                if let Some(dz) = document().get_element_by_id("dropzone") {
                    let _ = dz.class_list().remove_1("dropzone--active");
                }
            }
        });
        let _ = root
            .add_event_listener_with_callback("dragleave", ondragleave.as_ref().unchecked_ref());
        ondragleave.forget();
    }

    {
        let app_c = app.clone();
        let ondrop = Closure::<dyn FnMut(DragEvent)>::new(move |ev: DragEvent| {
            if app_c.borrow().active_room.is_none() {
                return;
            }
            ev.prevent_default();
            app_c.borrow_mut().drag_active = false;
            if let Some(dz) = document().get_element_by_id("dropzone") {
                let _ = dz.class_list().remove_1("dropzone--active");
            }
            if let Some(dt) = ev.data_transfer() {
                if let Some(list) = dt.files() {
                    let mut files = Vec::with_capacity(list.length() as usize);
                    for i in 0..list.length() {
                        if let Some(f) = list.get(i) {
                            files.push(f);
                        }
                    }
                    send_files(&app_c, files);
                }
            }
        });
        let _ = root.add_event_listener_with_callback("drop", ondrop.as_ref().unchecked_ref());
        ondrop.forget();
    }
}

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();

    let saved_theme = match ls_get(LS_THEME).as_deref() {
        Some("light") => Theme::Light,
        _ => Theme::Dark,
    };
    apply_theme(saved_theme);

    let saved_nick = ls_get(LS_NICK)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| generate_nickname(random_seed()));

    let recent_rooms: Vec<String> = ls_get(LS_RECENT)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let url_room = read_room_from_url();

    let app = Rc::new(RefCell::new(AppState {
        theme: saved_theme,
        nickname: saved_nick.clone(),
        room_input: url_room.clone().unwrap_or_default(),
        form_error: None,
        recent_rooms,
        active_room: None,
        room_hash: None,
        my_peer_id: random_ascii_id("-BR0100-", 20),
        session_gen: 0,
        tracker_sockets: HashMap::new(),
        open_trackers: HashSet::new(),
        tracker_error: None,
        pending_offers: HashMap::new(),
        rtc_peers: HashMap::new(),
        peers: Vec::new(),
        selected_target: None,
        share_tab: ShareTab::Files,
        drag_active: false,
        auto_download: false,
        transfers: Vec::new(),
        incoming: HashMap::new(),
        cancelled_outgoing: HashSet::new(),
        snippets: Vec::new(),
        next_seq: 0,
    }));

    bind_root_events(app.clone());

    if let Some(room) = url_room {
        connect_room(&app, &room, &saved_nick);
    } else {
        render(&app);
    }
}
