mod qr;
mod ui;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use blaze_shared::{
    decode_p2p_chunk, encode_p2p_chunk, normalize_room_code, ClientMsg, FileOffer, P2pControl,
    PeerInfo, ServerMsg,
};
use js_sys::{Array, Date, Math, Object, Promise, Reflect, Uint8Array};
use serde::Deserialize;
use ui::{
    generate_nickname, generate_room_code, render_app, transfer_meta_html, PeerLinkState,
    RenderModel, ShareTab, TextSnippet, Theme, TransferDir, TransferStatus, TransferTransport,
    TransferView,
};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    BinaryType, Blob, BlobPropertyBag, CloseEvent, Document, DragEvent, Element, Event, File,
    HtmlAnchorElement, HtmlDialogElement, HtmlElement, HtmlInputElement, HtmlTextAreaElement,
    MessageEvent, RtcConfiguration, RtcDataChannel, RtcDataChannelEvent, RtcDataChannelState,
    RtcDataChannelType, RtcIceCandidateInit, RtcIceConnectionState, RtcPeerConnection,
    RtcPeerConnectionIceEvent, RtcSdpType, RtcSessionDescriptionInit, Url, WebSocket, Window,
};

const CHUNK_SIZE: u64 = 32 * 1024;
const MAX_BUFFERED_AMOUNT: u32 = 512 * 1024;
const LS_NICK: &str = "blaze_rs_nick";
const LS_THEME: &str = "blaze_rs_theme";
const LS_RECENT: &str = "blaze_rs_recent_rooms";

#[derive(Deserialize)]
struct ServerInfoResp {
    lan_url: Option<String>,
}

struct PeerRtc {
    pc: RtcPeerConnection,
    dc: Option<RtcDataChannel>,
    pending_ice: Vec<RtcIceCandidateInit>,
    remote_desc_set: bool,
}

struct IncomingBuffer {
    offer: FileOffer,
    chunks: Vec<Option<Vec<u8>>>,
    received_bytes: u64,
    started_ms: f64,
}

struct AppState {
    theme: Theme,
    nickname: String,
    room_input: String,
    form_error: Option<String>,
    recent_rooms: Vec<String>,
    active_room: Option<String>,
    my_peer_id: Option<String>,
    ws: Option<WebSocket>,
    ws_connected: bool,
    ws_error: Option<String>,
    peers: Vec<PeerInfo>,
    peer_states: HashMap<String, PeerLinkState>,
    rtc_peers: HashMap<String, PeerRtc>,
    selected_target: Option<String>,
    share_tab: ShareTab,
    drag_active: bool,
    auto_download: bool,
    transfers: Vec<TransferView>,
    incoming: HashMap<String, IncomingBuffer>,
    cancelled_outgoing: HashSet<String>,
    snippets: Vec<TextSnippet>,
    lan_url: Option<String>,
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

fn read_room_query() -> Option<String> {
    let search = window().location().search().ok()?;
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
    None
}

fn update_url_room(room: Option<&str>) {
    if let Ok(history) = window().history() {
        let url = match room {
            Some(code) => format!("/?room={code}"),
            None => String::from("/"),
        };
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&url));
    }
}

fn build_share_url(room: &str, lan_url: Option<&str>) -> String {
    let loc = window().location();
    let host = loc.hostname().unwrap_or_default();
    let origin = loc.origin().unwrap_or_else(|_| String::from("http://127.0.0.1:8080"));
    if (host == "localhost" || host == "127.0.0.1") && lan_url.is_some() {
        format!("{}/?room={room}", lan_url.unwrap())
    } else {
        format!("{origin}/?room={room}")
    }
}

fn ws_url() -> String {
    let loc = window().location();
    let proto = loc.protocol().unwrap_or_else(|_| String::from("http:"));
    let ws_proto = if proto == "https:" { "wss:" } else { "ws:" };
    let host = loc.host().unwrap_or_else(|_| String::from("127.0.0.1:8080"));
    format!("{ws_proto}//{host}/ws")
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
    el.set_class_name(if is_danger { "toast toast--danger" } else { "toast" });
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
            .map(|r| build_share_url(r, s.lan_url.as_deref()))
            .unwrap_or_default();
        let model = RenderModel {
            theme: s.theme,
            nickname: &s.nickname,
            room_input: &s.room_input,
            form_error: s.form_error.as_deref(),
            recent_rooms: &s.recent_rooms,
            active_room: s.active_room.as_deref(),
            my_peer_id: s.my_peer_id.as_deref(),
            ws_connected: s.ws_connected,
            ws_error: s.ws_error.as_deref(),
            peers: &s.peers,
            peer_states: &s.peer_states,
            selected_target: s.selected_target.as_deref(),
            share_tab: s.share_tab,
            drag_active: s.drag_active,
            auto_download: s.auto_download,
            transfers: &s.transfers,
            snippets: &s.snippets,
            share_url: &share_url,
            lan_url: s.lan_url.as_deref(),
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

fn send_ws(app: &SharedApp, msg: &ClientMsg) {
    let ws = app.borrow().ws.clone();
    if let Some(ws) = ws {
        if ws.ready_state() == WebSocket::OPEN {
            if let Ok(json) = serde_json::to_string(msg) {
                let _ = ws.send_with_str(&json);
            }
        }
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

fn close_all_rtc(state: &mut AppState) {
    for (_, peer) in state.rtc_peers.drain() {
        if let Some(dc) = peer.dc {
            dc.close();
        }
        peer.pc.close();
    }
    state.peer_states.clear();
}

fn leave_room(app: &SharedApp) {
    {
        let mut s = app.borrow_mut();
        if let Some(ws) = s.ws.take() {
            let _ = ws.close();
        }
        close_all_rtc(&mut s);
        for tr in &s.transfers {
            if let Some(url) = &tr.blob_url {
                let _ = Url::revoke_object_url(url);
            }
        }
        s.active_room = None;
        s.my_peer_id = None;
        s.ws_connected = false;
        s.ws_error = None;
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

fn connect_room(app: &SharedApp, raw_room: &str, raw_nick: &str) {
    let room_code = normalize_room_code(raw_room);
    if room_code.is_empty() {
        app.borrow_mut().form_error = Some("Enter a room code or click Create Instant.".to_string());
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

    {
        let mut s = app.borrow_mut();
        if let Some(old_ws) = s.ws.take() {
            let _ = old_ws.close();
        }
        close_all_rtc(&mut s);
        s.nickname = nick.clone();
        s.room_input = room_code.clone();
        s.form_error = None;
        s.active_room = Some(room_code.clone());
        s.ws_connected = false;
        s.ws_error = None;
        s.peers.clear();
        s.selected_target = None;
        s.incoming.clear();
        record_recent_room(&mut s, &room_code);
    }

    ls_set(LS_NICK, &nick);
    update_url_room(Some(&room_code));
    render(app);

    let url = ws_url();
    let ws = match WebSocket::new(&url) {
        Ok(ws) => ws,
        Err(_) => {
            app.borrow_mut().ws_error = Some("Could not open WebSocket connection to server.".to_string());
            render(app);
            return;
        }
    };
    ws.set_binary_type(BinaryType::Arraybuffer);

    // onopen
    {
        let app_c = app.clone();
        let room_c = room_code.clone();
        let nick_c = nick.clone();
        let onopen = Closure::<dyn FnMut()>::new(move || {
            {
                let mut s = app_c.borrow_mut();
                s.ws_connected = true;
                s.ws_error = None;
            }
            send_ws(
                &app_c,
                &ClientMsg::Join {
                    room: room_c.clone(),
                    name: nick_c.clone(),
                    device: detect_device(),
                },
            );
            render(&app_c);
        });
        ws.set_onopen(Some(onopen.as_ref().unchecked_ref()));
        onopen.forget();
    }

    // onmessage
    {
        let app_c = app.clone();
        let onmsg = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            if let Some(txt) = e.data().as_string() {
                if let Ok(server_msg) = serde_json::from_str::<ServerMsg>(&txt) {
                    handle_server_msg(&app_c, server_msg);
                }
            }
        });
        ws.set_onmessage(Some(onmsg.as_ref().unchecked_ref()));
        onmsg.forget();
    }

    // onerror
    {
        let app_c = app.clone();
        let onerr = Closure::<dyn FnMut(Event)>::new(move |_| {
            let mut s = app_c.borrow_mut();
            if s.active_room.is_some() {
                s.ws_connected = false;
                s.ws_error = Some("Connection to signaling server interrupted.".to_string());
            }
            drop(s);
            render(&app_c);
        });
        ws.set_onerror(Some(onerr.as_ref().unchecked_ref()));
        onerr.forget();
    }

    // onclose
    {
        let app_c = app.clone();
        let ws_ref = ws.clone();
        let onclose = Closure::<dyn FnMut(CloseEvent)>::new(move |_| {
            let should_show = {
                let mut s = app_c.borrow_mut();
                let is_current = s.ws.as_ref().map(|cur| cur == &ws_ref).unwrap_or(false);
                if is_current && s.active_room.is_some() {
                    s.ws_connected = false;
                    s.ws_error = Some("Disconnected from room server. Click Reconnect to resume.".to_string());
                    true
                } else {
                    false
                }
            };
            if should_show {
                render(&app_c);
            }
        });
        ws.set_onclose(Some(onclose.as_ref().unchecked_ref()));
        onclose.forget();
    }

    app.borrow_mut().ws = Some(ws);
}

fn handle_server_msg(app: &SharedApp, msg: ServerMsg) {
    match msg {
        ServerMsg::Welcome {
            peer_id,
            room,
            peers,
        } => {
            let peer_ids: Vec<String> = peers.iter().map(|p| p.id.clone()).collect();
            {
                let mut s = app.borrow_mut();
                s.my_peer_id = Some(peer_id.clone());
                s.active_room = Some(room);
                s.peers = peers;
                for id in &peer_ids {
                    s.peer_states.insert(id.clone(), PeerLinkState::Connecting);
                }
            }
            render(app);
            for remote_id in peer_ids {
                let initiator = peer_id < remote_id;
                ensure_rtc_peer(app, &remote_id, initiator);
            }
        }
        ServerMsg::PeerJoined { peer } => {
            let remote_id = peer.id.clone();
            let peer_name = peer.name.clone();
            let my_id = {
                let mut s = app.borrow_mut();
                if !s.peers.iter().any(|p| p.id == remote_id) {
                    s.peers.push(peer);
                }
                s.peer_states
                    .insert(remote_id.clone(), PeerLinkState::Connecting);
                s.my_peer_id.clone().unwrap_or_default()
            };
            show_toast(&format!("{peer_name} joined the room"), false);
            render(app);
            let initiator = my_id < remote_id;
            ensure_rtc_peer(app, &remote_id, initiator);
        }
        ServerMsg::PeerLeft { peer_id } => {
            let left_name = {
                let mut s = app.borrow_mut();
                let name = s
                    .peers
                    .iter()
                    .find(|p| p.id == peer_id)
                    .map(|p| p.name.clone());
                s.peers.retain(|p| p.id != peer_id);
                s.peer_states.remove(&peer_id);
                if s.selected_target.as_deref() == Some(peer_id.as_str()) {
                    s.selected_target = None;
                }
                if let Some(rtc) = s.rtc_peers.remove(&peer_id) {
                    if let Some(dc) = rtc.dc {
                        dc.close();
                    }
                    rtc.pc.close();
                }
                name
            };
            if let Some(name) = left_name {
                show_toast(&format!("{name} left the room"), false);
            }
            render(app);
        }
        ServerMsg::PeerRenamed { peer_id, name } => {
            {
                let mut s = app.borrow_mut();
                if let Some(p) = s.peers.iter_mut().find(|p| p.id == peer_id) {
                    p.name = name;
                }
            }
            render(app);
        }
        ServerMsg::RtcSignal {
            from,
            sdp_type,
            sdp,
        } => {
            handle_rtc_signal(app, from, sdp_type, sdp);
        }
        ServerMsg::RtcIce {
            from,
            candidate,
            sdp_mid,
            sdp_m_line_index,
        } => {
            handle_rtc_ice(app, from, candidate, sdp_mid, sdp_m_line_index);
        }
        ServerMsg::TextShare {
            from: _,
            from_name,
            id,
            text,
        } => {
            add_incoming_snippet(app, id, from_name, text, false);
        }
        ServerMsg::RelayOffer {
            from: _,
            from_name,
            offer,
        } => {
            start_incoming_transfer(app, from_name, offer, TransferTransport::WsRelay);
        }
        ServerMsg::RelayChunk {
            from: _,
            transfer_id,
            seq,
            data_b64,
        } => {
            if let Ok(bytes) = B64.decode(data_b64.as_bytes()) {
                handle_incoming_chunk(app, &transfer_id, seq, bytes);
            }
        }
        ServerMsg::RelayDone {
            from: _,
            transfer_id,
            cancelled,
        } => {
            if cancelled {
                cancel_incoming_transfer(app, &transfer_id);
            } else {
                finish_incoming_transfer(app, &transfer_id);
            }
        }
        ServerMsg::Pong { .. } => {}
        ServerMsg::Error { message } => {
            show_toast(&message, true);
        }
    }
}

fn create_rtc_config() -> RtcConfiguration {
    let cfg = RtcConfiguration::new();
    let ice_servers = Array::new();
    for url in [
        "stun:stun.l.google.com:19302",
        "stun:stun1.l.google.com:19302",
    ] {
        let obj = Object::new();
        let _ = Reflect::set(&obj, &"urls".into(), &url.into());
        ice_servers.push(&obj);
    }
    let _ = Reflect::set(&cfg, &"iceServers".into(), &ice_servers);
    cfg
}

fn ensure_rtc_peer(app: &SharedApp, remote_id: &str, initiator: bool) {
    if app.borrow().rtc_peers.contains_key(remote_id) {
        return;
    }

    let cfg = create_rtc_config();
    let Ok(pc) = RtcPeerConnection::new_with_configuration(&cfg) else {
        app.borrow_mut()
            .peer_states
            .insert(remote_id.to_string(), PeerLinkState::WsRelay);
        render(app);
        return;
    };

    // ICE candidate forwarding
    {
        let app_c = app.clone();
        let to_id = remote_id.to_string();
        let onice = Closure::<dyn FnMut(RtcPeerConnectionIceEvent)>::new(
            move |ev: RtcPeerConnectionIceEvent| {
                if let Some(cand) = ev.candidate() {
                    let c_str = cand.candidate();
                    if !c_str.is_empty() {
                        send_ws(
                            &app_c,
                            &ClientMsg::RtcIce {
                                to: to_id.clone(),
                                candidate: c_str,
                                sdp_mid: cand.sdp_mid(),
                                sdp_m_line_index: cand.sdp_m_line_index(),
                            },
                        );
                    }
                }
            },
        );
        pc.set_onicecandidate(Some(onice.as_ref().unchecked_ref()));
        onice.forget();
    }

    // ICE connection state monitoring -> fallback to WS Relay if ICE fails
    {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        let pc_c = pc.clone();
        let onstate = Closure::<dyn FnMut()>::new(move || {
            let st = pc_c.ice_connection_state();
            if matches!(
                st,
                RtcIceConnectionState::Failed | RtcIceConnectionState::Disconnected
            ) {
                let mut s = app_c.borrow_mut();
                if s.peer_states.contains_key(&rid) {
                    s.peer_states.insert(rid.clone(), PeerLinkState::WsRelay);
                }
                drop(s);
                render(&app_c);
            }
        });
        pc.set_oniceconnectionstatechange(Some(onstate.as_ref().unchecked_ref()));
        onstate.forget();
    }

    // Responder receives data channel here
    {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        let ondc = Closure::<dyn FnMut(RtcDataChannelEvent)>::new(move |ev: RtcDataChannelEvent| {
            let dc = ev.channel();
            wire_data_channel(&app_c, &rid, dc);
        });
        pc.set_ondatachannel(Some(ondc.as_ref().unchecked_ref()));
        ondc.forget();
    }

    app.borrow_mut().rtc_peers.insert(
        remote_id.to_string(),
        PeerRtc {
            pc: pc.clone(),
            dc: None,
            pending_ice: Vec::new(),
            remote_desc_set: false,
        },
    );

    if initiator {
        let dc = pc.create_data_channel("blaze-transfer");
        wire_data_channel(app, remote_id, dc);

        let app_c = app.clone();
        let rid = remote_id.to_string();
        spawn_local(async move {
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
            if JsFuture::from(pc.set_local_description(&init)).await.is_ok() {
                send_ws(
                    &app_c,
                    &ClientMsg::RtcSignal {
                        to: rid,
                        sdp_type: String::from("offer"),
                        sdp,
                    },
                );
            }
        });
    }
}

fn wire_data_channel(app: &SharedApp, remote_id: &str, dc: RtcDataChannel) {
    dc.set_binary_type(RtcDataChannelType::Arraybuffer);

    if let Some(peer) = app.borrow_mut().rtc_peers.get_mut(remote_id) {
        peer.dc = Some(dc.clone());
    }

    // onopen
    {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        let onopen = Closure::<dyn FnMut()>::new(move || {
            {
                let mut s = app_c.borrow_mut();
                if s.peer_states.contains_key(&rid) {
                    s.peer_states.insert(rid.clone(), PeerLinkState::DirectP2p);
                }
            }
            render(&app_c);
        });
        dc.set_onopen(Some(onopen.as_ref().unchecked_ref()));
        onopen.forget();
    }

    // onclose
    {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        let onclose = Closure::<dyn FnMut()>::new(move || {
            {
                let mut s = app_c.borrow_mut();
                if s.peer_states.contains_key(&rid) {
                    s.peer_states.insert(rid.clone(), PeerLinkState::WsRelay);
                }
            }
            render(&app_c);
        });
        dc.set_onclose(Some(onclose.as_ref().unchecked_ref()));
        onclose.forget();
    }

    // onmessage (JSON control frames + binary file chunks)
    {
        let app_c = app.clone();
        let rid = remote_id.to_string();
        let onmsg = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            let data = ev.data();
            if let Some(text) = data.as_string() {
                if let Ok(ctrl) = serde_json::from_str::<P2pControl>(&text) {
                    let sender_name = app_c
                        .borrow()
                        .peers
                        .iter()
                        .find(|p| p.id == rid)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| String::from("Peer"));
                    match ctrl {
                        P2pControl::Offer { offer } => {
                            start_incoming_transfer(
                                &app_c,
                                sender_name,
                                offer,
                                TransferTransport::DirectP2p,
                            );
                        }
                        P2pControl::Complete { transfer_id } => {
                            finish_incoming_transfer(&app_c, &transfer_id);
                        }
                        P2pControl::Cancel { transfer_id } => {
                            cancel_incoming_transfer(&app_c, &transfer_id);
                        }
                        P2pControl::Text { id, text } => {
                            add_incoming_snippet(&app_c, id, sender_name, text, true);
                        }
                    }
                }
            } else if data.is_instance_of::<js_sys::ArrayBuffer>() {
                let bytes = Uint8Array::new(&data).to_vec();
                if let Some((tid, seq, payload)) = decode_p2p_chunk(&bytes) {
                    handle_incoming_chunk(&app_c, tid, seq, payload.to_vec());
                }
            }
        });
        dc.set_onmessage(Some(onmsg.as_ref().unchecked_ref()));
        onmsg.forget();
    }
}

fn handle_rtc_signal(app: &SharedApp, from: String, sdp_type: String, sdp: String) {
    ensure_rtc_peer(app, &from, false);
    let pc = match app.borrow().rtc_peers.get(&from) {
        Some(p) => p.pc.clone(),
        None => return,
    };

    let app_c = app.clone();
    spawn_local(async move {
        let kind = if sdp_type == "offer" {
            RtcSdpType::Offer
        } else {
            RtcSdpType::Answer
        };
        let remote = RtcSessionDescriptionInit::new(kind);
        remote.set_sdp(&sdp);

        if JsFuture::from(pc.set_remote_description(&remote))
            .await
            .is_err()
        {
            return;
        }

        // Flush queued ICE candidates that arrived before remote description was set.
        let queued: Vec<RtcIceCandidateInit> = {
            let mut s = app_c.borrow_mut();
            if let Some(peer) = s.rtc_peers.get_mut(&from) {
                peer.remote_desc_set = true;
                std::mem::take(&mut peer.pending_ice)
            } else {
                Vec::new()
            }
        };
        for cand in queued {
            let _ = JsFuture::from(pc.add_ice_candidate_with_opt_rtc_ice_candidate_init(Some(&cand)))
                .await;
        }

        if sdp_type == "offer" {
            if let Ok(ans_val) = JsFuture::from(pc.create_answer()).await {
                let ans_sdp = Reflect::get(&ans_val, &"sdp".into())
                    .ok()
                    .and_then(|v| v.as_string())
                    .unwrap_or_default();
                if !ans_sdp.is_empty() {
                    let local = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
                    local.set_sdp(&ans_sdp);
                    if JsFuture::from(pc.set_local_description(&local))
                        .await
                        .is_ok()
                    {
                        send_ws(
                            &app_c,
                            &ClientMsg::RtcSignal {
                                to: from,
                                sdp_type: String::from("answer"),
                                sdp: ans_sdp,
                            },
                        );
                    }
                }
            }
        }
    });
}

fn handle_rtc_ice(
    app: &SharedApp,
    from: String,
    candidate: String,
    sdp_mid: Option<String>,
    sdp_m_line_index: Option<u16>,
) {
    let init = RtcIceCandidateInit::new(&candidate);
    init.set_sdp_mid(sdp_mid.as_deref());
    init.set_sdp_m_line_index(sdp_m_line_index);

    let ready = {
        let mut s = app.borrow_mut();
        if let Some(peer) = s.rtc_peers.get_mut(&from) {
            if peer.remote_desc_set {
                Some((peer.pc.clone(), init))
            } else {
                peer.pending_ice.push(init);
                None
            }
        } else {
            None
        }
    };

    if let Some((pc, init)) = ready {
        spawn_local(async move {
            let _ = JsFuture::from(
                pc.add_ice_candidate_with_opt_rtc_ice_candidate_init(Some(&init)),
            )
            .await;
        });
    }
}

fn add_incoming_snippet(
    app: &SharedApp,
    id: String,
    from_name: String,
    text: String,
    via_p2p: bool,
) {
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
                via_p2p,
            },
        );
        s.snippets.truncate(20);
    }
    show_toast(&format!("Text received from {from_name}"), false);
    render(app);
}

fn start_incoming_transfer(
    app: &SharedApp,
    from_name: String,
    offer: FileOffer,
    transport: TransferTransport,
) {
    let tid = offer.transfer_id.clone();
    let total = offer.total_chunks as usize;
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
                received_bytes: 0,
                started_ms: now_ms(),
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
                transport,
                status: TransferStatus::Active,
                speed_bps: 0.0,
                blob_url: None,
            },
        );
    }
    render(app);
}

fn handle_incoming_chunk(app: &SharedApp, transfer_id: &str, seq: u32, payload: Vec<u8>) {
    let updated_view = {
        let mut s = app.borrow_mut();
        let Some(buf) = s.incoming.get_mut(transfer_id) else {
            return;
        };
        let idx = seq as usize;
        let len = payload.len() as u64;
        if idx < buf.chunks.len() {
            if buf.chunks[idx].is_none() {
                buf.received_bytes += len;
            }
            buf.chunks[idx] = Some(payload);
        } else {
            buf.chunks.push(Some(payload));
            buf.received_bytes += len;
        }
        let elapsed_s = ((now_ms() - buf.started_ms) / 1000.0).max(0.05);
        let speed = buf.received_bytes as f64 / elapsed_s;
        let received = buf.received_bytes;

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
            let arr = Uint8Array::from(chunk.as_slice());
            parts.push(&arr.buffer());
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

fn send_files(app: &SharedApp, files: Vec<File>) {
    if files.is_empty() {
        return;
    }

    let targets: Vec<PeerInfo> = {
        let s = app.borrow();
        if s.peers.is_empty() {
            show_toast("Wait for at least one peer to join before sending.", true);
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

fn open_dc_for_peer(app: &SharedApp, peer_id: &str) -> Option<RtcDataChannel> {
    let s = app.borrow();
    s.rtc_peers.get(peer_id).and_then(|p| {
        p.dc.as_ref()
            .filter(|dc| dc.ready_state() == RtcDataChannelState::Open)
            .cloned()
    })
}

fn start_outgoing_file(app: SharedApp, file: File, peer: PeerInfo) {
    let size = file.size().max(0.0) as u64;
    let total_chunks = if size == 0 {
        0
    } else {
        ((size + CHUNK_SIZE - 1) / CHUNK_SIZE) as u32
    };
    let name = file.name();
    let mime = file.type_();

    let (transfer_id, dc_opt) = {
        let mut s = app.borrow_mut();
        s.next_seq += 1;
        let tid = format!("t{}-{}", s.next_seq, (random_seed() % 100000));
        let dc = s.rtc_peers.get(&peer.id).and_then(|p| {
            p.dc.as_ref()
                .filter(|dc| dc.ready_state() == RtcDataChannelState::Open)
                .cloned()
        });
        let transport = if dc.is_some() {
            TransferTransport::DirectP2p
        } else {
            TransferTransport::WsRelay
        };
        s.transfers.insert(
            0,
            TransferView {
                id: tid.clone(),
                name: name.clone(),
                size,
                transferred: 0,
                peer_name: peer.name.clone(),
                dir: TransferDir::Outgoing,
                transport,
                status: TransferStatus::Active,
                speed_bps: 0.0,
                blob_url: None,
            },
        );
        (tid, dc)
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
        let mut use_dc = dc_opt;

        // Announce offer
        if let Some(dc) = &use_dc {
            if let Ok(json) = serde_json::to_string(&P2pControl::Offer {
                offer: offer.clone(),
            }) {
                if dc.send_with_str(&json).is_err() {
                    use_dc = None;
                }
            }
        }
        if use_dc.is_none() {
            send_ws(
                &app,
                &ClientMsg::RelayOffer {
                    to: Some(peer.id.clone()),
                    offer: offer.clone(),
                },
            );
        }

        let mut offset: u64 = 0;
        let mut seq: u32 = 0;
        let mut last_ui_ms = started_ms;

        while offset < size {
            if app.borrow().cancelled_outgoing.contains(&transfer_id) {
                if let Some(dc) = &use_dc {
                    if let Ok(json) = serde_json::to_string(&P2pControl::Cancel {
                        transfer_id: transfer_id.clone(),
                    }) {
                        let _ = dc.send_with_str(&json);
                    }
                } else {
                    send_ws(
                        &app,
                        &ClientMsg::RelayDone {
                            to: Some(peer.id.clone()),
                            transfer_id: transfer_id.clone(),
                            cancelled: true,
                        },
                    );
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

            let end = (offset + CHUNK_SIZE).min(size);
            let Ok(slice) = file.slice_with_f64_and_f64(offset as f64, end as f64) else {
                break;
            };
            let Ok(ab) = JsFuture::from(slice.array_buffer()).await else {
                break;
            };
            let chunk = Uint8Array::new(&ab).to_vec();

            if let Some(dc) = &use_dc {
                while dc.buffered_amount() > MAX_BUFFERED_AMOUNT
                    && dc.ready_state() == RtcDataChannelState::Open
                {
                    sleep_ms(12).await;
                }
                let frame = encode_p2p_chunk(&transfer_id, seq, &chunk);
                if dc.send_with_u8_array(&frame).is_err() {
                    show_toast("Direct P2P channel closed during transfer.", true);
                    break;
                }
            } else {
                send_ws(
                    &app,
                    &ClientMsg::RelayChunk {
                        to: Some(peer.id.clone()),
                        transfer_id: transfer_id.clone(),
                        seq,
                        data_b64: B64.encode(&chunk),
                    },
                );
                if seq % 8 == 0 {
                    sleep_ms(2).await;
                }
            }

            offset = end;
            seq += 1;

            let now = now_ms();
            if now - last_ui_ms >= 60.0 || offset >= size {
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

        // Complete
        if let Some(dc) = &use_dc {
            if let Ok(json) = serde_json::to_string(&P2pControl::Complete {
                transfer_id: transfer_id.clone(),
            }) {
                let _ = dc.send_with_str(&json);
            }
        } else {
            send_ws(
                &app,
                &ClientMsg::RelayDone {
                    to: Some(peer.id.clone()),
                    transfer_id: transfer_id.clone(),
                    cancelled: false,
                },
            );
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

    let (id, targets, target_opt) = {
        let mut s = app.borrow_mut();
        if s.peers.is_empty() {
            show_toast("Wait for another peer to join before sending.", true);
            return;
        }
        s.next_seq += 1;
        let id = format!("msg-{}", s.next_seq);
        let target_opt = s.selected_target.clone();
        let targets: Vec<String> = match &target_opt {
            Some(tid) => vec![tid.clone()],
            None => s.peers.iter().map(|p| p.id.clone()).collect(),
        };
        (id, targets, target_opt)
    };

    let mut all_p2p = !targets.is_empty();
    let mut fallback_peers = Vec::new();
    for pid in &targets {
        if let Some(dc) = open_dc_for_peer(app, pid) {
            if let Ok(json) = serde_json::to_string(&P2pControl::Text {
                id: id.clone(),
                text: trimmed.clone(),
            }) {
                if dc.send_with_str(&json).is_err() {
                    all_p2p = false;
                    fallback_peers.push(pid.clone());
                }
            }
        } else {
            all_p2p = false;
            fallback_peers.push(pid.clone());
        }
    }

    if !fallback_peers.is_empty() {
        if target_opt.is_none() && fallback_peers.len() == targets.len() {
            send_ws(
                app,
                &ClientMsg::TextShare {
                    to: None,
                    id: id.clone(),
                    text: trimmed.clone(),
                },
            );
        } else {
            for pid in fallback_peers {
                send_ws(
                    app,
                    &ClientMsg::TextShare {
                        to: Some(pid),
                        id: id.clone(),
                        text: trimmed.clone(),
                    },
                );
            }
        }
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
                via_p2p: all_p2p,
            },
        );
        s.snippets.truncate(20);
    }
    show_toast("Text sent.", false);
    render(app);
}

fn fetch_server_info(app: SharedApp) {
    spawn_local(async move {
        let Ok(resp_val) = JsFuture::from(window().fetch_with_str("/api/info")).await else {
            return;
        };
        let Ok(resp) = resp_val.dyn_into::<web_sys::Response>() else {
            return;
        };
        if !resp.ok() {
            return;
        }
        let Ok(txt_promise) = resp.text() else {
            return;
        };
        let Ok(txt_val) = JsFuture::from(txt_promise).await else {
            return;
        };
        if let Some(txt) = txt_val.as_string() {
            if let Ok(info) = serde_json::from_str::<ServerInfoResp>(&txt) {
                app.borrow_mut().lan_url = info.lan_url;
                render(&app);
            }
        }
    });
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
                    let share_url = {
                        let s = app_c.borrow();
                        s.active_room
                            .as_deref()
                            .map(|r| build_share_url(r, s.lan_url.as_deref()))
                    };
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
                    let target = el
                        .get_attribute("data-peer")
                        .filter(|s| !s.is_empty());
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

    // Submit delegation (join room + text share)
    {
        let app_c = app.clone();
        let onsubmit = Closure::<dyn FnMut(Event)>::new(move |ev: Event| {
            let Some(form) = ev
                .target()
                .and_then(|t| t.dyn_into::<Element>().ok())
            else {
                return;
            };
            let id = form.id();
            if id == "join-form" {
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
            } else if id == "text-form" {
                ev.prevent_default();
                let text = document()
                    .get_element_by_id("text-share-input")
                    .and_then(|e| e.dyn_into::<HtmlTextAreaElement>().ok())
                    .map(|t| t.value())
                    .unwrap_or_default();
                send_text_share(&app_c, text);
            }
        });
        let _ = root.add_event_listener_with_callback("submit", onsubmit.as_ref().unchecked_ref());
        onsubmit.forget();
    }

    // Input sync for lobby fields (keeps state fresh without re-rendering on keystroke)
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

    // Drag & drop on window/root for instant dropzone feedback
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

    let query_room = read_room_query();

    let app = Rc::new(RefCell::new(AppState {
        theme: saved_theme,
        nickname: saved_nick.clone(),
        room_input: query_room.clone().unwrap_or_default(),
        form_error: None,
        recent_rooms,
        active_room: None,
        my_peer_id: None,
        ws: None,
        ws_connected: false,
        ws_error: None,
        peers: Vec::new(),
        peer_states: HashMap::new(),
        rtc_peers: HashMap::new(),
        selected_target: None,
        share_tab: ShareTab::Files,
        drag_active: false,
        auto_download: true,
        transfers: Vec::new(),
        incoming: HashMap::new(),
        cancelled_outgoing: HashSet::new(),
        snippets: Vec::new(),
        lan_url: None,
        next_seq: 0,
    }));

    bind_root_events(app.clone());
    fetch_server_info(app.clone());

    if let Some(room) = query_room {
        connect_room(&app, &room, &saved_nick);
    } else {
        render(&app);
    }
}
