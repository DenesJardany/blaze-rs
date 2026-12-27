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
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    BinaryType, Blob, BlobPropertyBag, CloseEvent, Document, DragEvent, Element, Event, File,
    HtmlAnchorElement, HtmlDialogElement, HtmlElement, HtmlInputElement, HtmlTextAreaElement,
    MessageEvent, RtcConfiguration, RtcDataChannel, RtcDataChannelEvent, RtcDataChannelState,
    RtcDataChannelType, RtcIceConnectionState, RtcIceGatheringState, RtcPeerConnection,
    RtcSdpType, RtcSessionDescriptionInit, Url, WebSocket, Window,
};

const CHUNK_SIZE: u64 = 60 * 1024;
const READ_BLOCK_SIZE: u64 = 4 * 1024 * 1024;
const MAX_BUFFERED_AMOUNT: u32 = 8 * 1024 * 1024;
const LOW_BUFFERED_AMOUNT: u32 = 2 * 1024 * 1024;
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
    dc: RtcDataChannel,
}

struct PeerRtc {
    pc: RtcPeerConnection,
    dc: Option<RtcDataChannel>,
}

struct IncomingBuffer {
    offer: FileOffer,
    chunks: Vec<Option<Uint8Array>>,
    received_bytes: u64,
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

/// Deterministic 20-byte ASCII info_hash derived from room code via SHA-1.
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

/// Fast targeted DOM update for active transfer progress (avoids full re-render on every 32KB chunk).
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

fn teardown_room_connections(state: &mut AppState) {
    for (_, ws) in state.tracker_sockets.drain() {
        let _ = ws.close();
    }
    state.open_trackers.clear();
    for (_, pending) in state.pending_offers.drain() {
        pending.dc.close();
        pending.pc.close();
    }
    for (_, peer) in state.rtc_peers.drain() {
        if let Some(dc) = peer.dc {
            dc.close();
        }
        peer.pc.close();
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

async fn wait_ice_gathering_complete(pc: &RtcPeerConnection) {
    if pc.ice_gathering_state() == RtcIceGatheringState::Complete {
        return;
    }
    for _ in 0..30 {
        if pc.ice_gathering_state() == RtcIceGatheringState::Complete {
            return;
        }
        sleep_ms(60).await;
    }
}

/// Generate a batch of Vanilla-ICE WebRTC offers in parallel so joining peers connect in one round-trip.
async fn create_offer_batch(app: &SharedApp, count: usize) -> Vec<TrackerOfferEntry> {
    let mut created: Vec<(String, RtcPeerConnection, RtcDataChannel)> = Vec::with_capacity(count);
    for _ in 0..count {
        let cfg = create_rtc_config();
        let Ok(pc) = RtcPeerConnection::new_with_configuration(&cfg) else {
            continue;
        };
        let dc = pc.create_data_channel("blaze-transfer");
        dc.set_binary_type(RtcDataChannelType::Arraybuffer);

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
        created.push((offer_id, pc, dc));
    }

    // All peer connections gather ICE concurrently while we wait for each one.
    let mut entries = Vec::with_capacity(created.len());
    for (offer_id, pc, dc) in created {
        wait_ice_gathering_complete(&pc).await;
        let full_sdp = pc
            .local_description()
            .map(|d| d.sdp())
            .unwrap_or_default();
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
        app.borrow_mut()
            .pending_offers
            .insert(offer_id, PendingOffer { pc, dc });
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

    // onopen -> generate fresh offers and announce immediately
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

    // onmessage -> handle incoming WebRTC offers or answers from remote peers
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

    // onclose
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

    // Periodic re-announce loop so peers joining later connect seamlessly.
    let app_loop = app.clone();
    spawn_local(async move {
        loop {
            sleep_ms(REANNOUNCE_MS).await;
            if app_loop.borrow().session_gen != gen {
                break;
            }
            // Keep pending offer map bounded so unused offers don't accumulate
            {
                let mut s = app_loop.borrow_mut();
                if s.pending_offers.len() > 12 {
                    for (_, pending) in s.pending_offers.drain() {
                        pending.dc.close();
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

fn handle_tracker_message(
    app: &SharedApp,
    ws: &WebSocket,
    gen: u64,
    inc: TrackerIncoming,
) {
    let Some(remote_id) = inc.peer_id else {
        return;
    };
    let my_id = app.borrow().my_peer_id.clone();
    if remote_id == my_id {
        return;
    }

    // Case 1: Remote peer sent us an SDP Offer -> answer it!
    if let (Some(offer_id), Some(offer)) = (inc.offer_id.clone(), inc.offer) {
        if app.borrow().rtc_peers.contains_key(&remote_id) {
            return;
        }
        let cfg = create_rtc_config();
        let Ok(pc) = RtcPeerConnection::new_with_configuration(&cfg) else {
            return;
        };

        attach_peer_lifecycle(app, &pc, &remote_id, gen);

        // Responder receives DataChannel here
        {
            let app_c = app.clone();
            let rid = remote_id.clone();
            let ondc =
                Closure::<dyn FnMut(RtcDataChannelEvent)>::new(move |ev: RtcDataChannelEvent| {
                    wire_data_channel(&app_c, &rid, ev.channel(), gen);
                });
            pc.set_ondatachannel(Some(ondc.as_ref().unchecked_ref()));
            ondc.forget();
        }

        app.borrow_mut().rtc_peers.insert(
            remote_id.clone(),
            PeerRtc {
                pc: pc.clone(),
                dc: None,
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
            let full_ans = pc
                .local_description()
                .map(|d| d.sdp())
                .unwrap_or(ans_sdp);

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

    // Case 2: Remote peer sent us an SDP Answer for one of our pending offers!
    if let (Some(offer_id), Some(answer)) = (inc.offer_id, inc.answer) {
        let pending = app.borrow_mut().pending_offers.remove(&offer_id);
        let Some(PendingOffer { pc, dc }) = pending else {
            return;
        };
        if app.borrow().rtc_peers.contains_key(&remote_id) {
            dc.close();
            pc.close();
            return;
        }

        attach_peer_lifecycle(app, &pc, &remote_id, gen);
        app.borrow_mut().rtc_peers.insert(
            remote_id.clone(),
            PeerRtc {
                pc: pc.clone(),
                dc: Some(dc.clone()),
            },
        );
        wire_data_channel(app, &remote_id, dc, gen);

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
            if let Some(dc) = rtc.dc {
                dc.close();
            }
            rtc.pc.close();
        }
        name
    };
    if let Some(name) = left_name {
        show_toast(&format!("{name} left the room"), false);
        render(app);
    }
}

fn wire_data_channel(app: &SharedApp, remote_id: &str, dc: RtcDataChannel, gen: u64) {
    dc.set_binary_type(RtcDataChannelType::Arraybuffer);
    dc.set_buffered_amount_low_threshold(LOW_BUFFERED_AMOUNT);

    if let Some(peer) = app.borrow_mut().rtc_peers.get_mut(remote_id) {
        peer.dc = Some(dc.clone());
    }

    // onopen -> announce our Hello profile immediately over the P2P DataChannel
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

    // onclose
    {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        let onclose = Closure::<dyn FnMut()>::new(move || {
            remove_peer(&app_c, &rid, gen);
        });
        dc.set_onclose(Some(onclose.as_ref().unchecked_ref()));
        onclose.forget();
    }

    // onmessage (JSON control frames + binary file chunks)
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
                                if let Some(existing) = s.peers.iter_mut().find(|p| p.id == rid) {
                                    existing.name = name.clone();
                                    existing.device = device;
                                    false
                                } else {
                                    s.peers.push(PeerInfo {
                                        id: rid.clone(),
                                        name: name.clone(),
                                        device,
                                    });
                                    true
                                }
                            };
                            if is_new {
                                show_toast(&format!("{name} connected via Direct P2P"), false);
                            }
                            render(&app_c);
                        }
                        P2pControl::Offer { offer } => {
                            let sender_name = peer_display_name(&app_c, &rid);
                            start_incoming_transfer(&app_c, sender_name, offer);
                        }
                        P2pControl::Complete { transfer_id } => {
                            finish_incoming_transfer(&app_c, &transfer_id);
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
                let total_len = ab.byte_length();
                if total_len >= 6 {
                    let hdr_len = total_len.min(64);
                    let mut hdr = [0u8; 64];
                    Uint8Array::new_with_byte_offset_and_length(&ab, 0, hdr_len)
                        .copy_to(&mut hdr[..hdr_len as usize]);
                    let id_len = u16::from_be_bytes([hdr[0], hdr[1]]) as usize;
                    let payload_offset = 2 + id_len + 4;
                    if payload_offset <= hdr_len as usize && payload_offset <= total_len as usize {
                        if let Ok(tid) = std::str::from_utf8(&hdr[2..2 + id_len]) {
                            let seq_start = 2 + id_len;
                            let seq = u32::from_be_bytes([
                                hdr[seq_start],
                                hdr[seq_start + 1],
                                hdr[seq_start + 2],
                                hdr[seq_start + 3],
                            ]);
                            let payload_len = total_len - (payload_offset as u32);
                            let view = Uint8Array::new_with_byte_offset_and_length(
                                &ab,
                                payload_offset as u32,
                                payload_len,
                            );
                            handle_incoming_chunk(&app_c, tid, seq, view);
                        }
                    }
                }
            }
        });
        dc.set_onmessage(Some(onmsg.as_ref().unchecked_ref()));
        onmsg.forget();
    }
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
    {
        let mut s = app.borrow_mut();
        if s.incoming.contains_key(&tid) {
            return;
        }
        let started = now_ms();
        s.incoming.insert(
            tid.clone(),
            IncomingBuffer {
                offer: offer.clone(),
                chunks: vec![None; total],
                received_bytes: 0,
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
    let updated_view = {
        let mut s = app.borrow_mut();
        let Some(buf) = s.incoming.get_mut(transfer_id) else {
            return;
        };
        let idx = seq as usize;
        let len = payload.byte_length() as u64;
        if idx < buf.chunks.len() {
            if buf.chunks[idx].is_none() {
                buf.received_bytes += len;
            }
            buf.chunks[idx] = Some(payload);
        } else {
            buf.chunks.push(Some(payload));
            buf.received_bytes += len;
        }
        let now = now_ms();
        let received = buf.received_bytes;
        let done = received >= buf.offer.size;
        if now - buf.last_ui_ms < 75.0 && !done {
            return;
        }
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
    };

    if let Some(view) = updated_view {
        update_transfer_dom(&view);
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

fn open_dc_for_peer(app: &SharedApp, peer_id: &str) -> Option<RtcDataChannel> {
    let s = app.borrow();
    s.rtc_peers.get(peer_id).and_then(|p| {
        p.dc.as_ref()
            .filter(|dc| dc.ready_state() == RtcDataChannelState::Open)
            .cloned()
    })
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

/// Event-driven WebRTC DataChannel backpressure wait using `onbufferedamountlow`.
async fn wait_for_buffer_drain(dc: &RtcDataChannel) {
    if dc.buffered_amount() <= MAX_BUFFERED_AMOUNT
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
        // Safety timeout in case threshold was crossed before listener attached
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 40);
    });
    let _ = JsFuture::from(promise).await;
    dc.set_onbufferedamountlow(None);
}

fn start_outgoing_file(app: SharedApp, file: File, peer: PeerInfo) {
    let Some(dc) = open_dc_for_peer(&app, &peer.id) else {
        show_toast(
            &format!("Direct P2P link to {} is not open yet.", peer.name),
            true,
        );
        return;
    };

    dc.set_buffered_amount_low_threshold(LOW_BUFFERED_AMOUNT);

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

        if let Ok(json) = serde_json::to_string(&P2pControl::Offer { offer }) {
            if dc.send_with_str(&json).is_err() {
                show_toast("Failed to send file offer over WebRTC.", true);
                return;
            }
        }

        // Reuse one frame buffer across the whole file: [u16 id_len][id][u32 seq][payload]
        let id_bytes = transfer_id.as_bytes();
        let id_len = id_bytes.len().min(u16::MAX as usize);
        let header_len = 2 + id_len + 4;
        let mut frame = vec![0u8; header_len + CHUNK_SIZE as usize];
        frame[0..2].copy_from_slice(&(id_len as u16).to_be_bytes());
        frame[2..2 + id_len].copy_from_slice(&id_bytes[..id_len]);

        let mut offset: u64 = 0;
        let mut seq: u32 = 0;
        let mut last_ui_ms = started_ms;

        while offset < size {
            let block_end = (offset + READ_BLOCK_SIZE).min(size);
            let Ok(slice) = file.slice_with_f64_and_f64(offset as f64, block_end as f64) else {
                break;
            };
            let Ok(ab) = JsFuture::from(slice.array_buffer()).await else {
                break;
            };
            let block_u8 = Uint8Array::new(&ab);
            let block_len = block_u8.byte_length() as usize;
            let mut block_pos: usize = 0;

            while block_pos < block_len {
                if app.borrow().cancelled_outgoing.contains(&transfer_id) {
                    if let Ok(json) = serde_json::to_string(&P2pControl::Cancel {
                        transfer_id: transfer_id.clone(),
                    }) {
                        let _ = dc.send_with_str(&json);
                    }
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

                if dc.buffered_amount() > MAX_BUFFERED_AMOUNT {
                    wait_for_buffer_drain(&dc).await;
                    if dc.ready_state() != RtcDataChannelState::Open {
                        show_toast("Direct P2P channel closed during transfer.", true);
                        return;
                    }
                }

                let chunk_len = (block_len - block_pos).min(CHUNK_SIZE as usize);
                frame[2 + id_len..header_len].copy_from_slice(&seq.to_be_bytes());
                block_u8
                    .subarray(block_pos as u32, (block_pos + chunk_len) as u32)
                    .copy_to(&mut frame[header_len..header_len + chunk_len]);

                if dc.send_with_u8_array(&frame[..header_len + chunk_len]).is_err() {
                    show_toast("Direct P2P channel closed during transfer.", true);
                    return;
                }

                block_pos += chunk_len;
                offset += chunk_len as u64;
                seq += 1;

                let now = now_ms();
                if now - last_ui_ms >= 75.0 || offset >= size {
                    last_ui_ms = now;
                    let elapsed_s = ((now - started_ms) / 1000.0).max(0.05);
                    let speed = offset as f64 / elapsed_s;
                    let view_opt = {
                        let mut s = app.borrow_mut();
                        if let Some(tr) = s.transfers.iter_mut().find(|t| t.id == transfer_id) {
                            tr.transferred = offset;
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
        }

        if let Ok(json) = serde_json::to_string(&P2pControl::Complete {
            transfer_id: transfer_id.clone(),
        }) {
            let _ = dc.send_with_str(&json);
        }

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
        if let Some(dc) = open_dc_for_peer(app, pid) {
            if let Ok(json) = serde_json::to_string(&P2pControl::Text {
                id: id.clone(),
                text: trimmed.clone(),
            }) {
                if dc.send_with_str(&json).is_ok() {
                    sent += 1;
                }
            }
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

    // Click delegation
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

    // Submit delegation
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

    // Input sync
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

    // File picker change delegation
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

    // Drag & drop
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
