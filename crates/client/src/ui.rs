use std::collections::HashMap;

use blaze_shared::PeerInfo;

use crate::qr::render_qr_svg;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ShareTab {
    Files,
    Text,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PeerLinkState {
    DirectP2p,
    Connecting,
    WsRelay,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TransferDir {
    Outgoing,
    Incoming,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TransferTransport {
    DirectP2p,
    WsRelay,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TransferStatus {
    Active,
    Completed,
    Cancelled,
}

#[derive(Clone)]
pub struct TransferView {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub transferred: u64,
    pub peer_name: String,
    pub dir: TransferDir,
    pub transport: TransferTransport,
    pub status: TransferStatus,
    pub speed_bps: f64,
    pub blob_url: Option<String>,
}

#[derive(Clone)]
pub struct TextSnippet {
    pub id: String,
    pub from_name: String,
    pub is_self: bool,
    pub text: String,
    pub via_p2p: bool,
}

pub struct RenderModel<'a> {
    pub theme: Theme,
    pub nickname: &'a str,
    pub room_input: &'a str,
    pub form_error: Option<&'a str>,
    pub recent_rooms: &'a [String],
    pub active_room: Option<&'a str>,
    pub my_peer_id: Option<&'a str>,
    pub ws_connected: bool,
    pub ws_error: Option<&'a str>,
    pub peers: &'a [PeerInfo],
    pub peer_states: &'a HashMap<String, PeerLinkState>,
    pub selected_target: Option<&'a str>,
    pub share_tab: ShareTab,
    pub drag_active: bool,
    pub auto_download: bool,
    pub transfers: &'a [TransferView],
    pub snippets: &'a [TextSnippet],
    pub share_url: &'a str,
    pub lan_url: Option<&'a str>,
}

pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut val = bytes as f64;
    let mut idx = 0usize;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if val >= 100.0 {
        format!("{val:.0} {}", UNITS[idx])
    } else if val >= 10.0 {
        format!("{val:.1} {}", UNITS[idx])
    } else {
        format!("{val:.2} {}", UNITS[idx])
    }
}

pub fn format_speed(bps: f64) -> String {
    if bps <= 1.0 {
        return String::from("0 KB/s");
    }
    let kb = bps / 1024.0;
    if kb < 1024.0 {
        format!("{kb:.0} KB/s")
    } else {
        format!("{:.1} MB/s", kb / 1024.0)
    }
}

pub fn transfer_meta_html(t: &TransferView) -> String {
    let pct = if t.size == 0 {
        100
    } else {
        ((t.transferred as f64 / t.size as f64) * 100.0).clamp(0.0, 100.0) as u32
    };
    let transport_label = match t.transport {
        TransferTransport::DirectP2p => "Direct P2P",
        TransferTransport::WsRelay => "WS Relay",
    };
    let dir_prefix = match t.dir {
        TransferDir::Outgoing => "To",
        TransferDir::Incoming => "From",
    };
    let state_part = match t.status {
        TransferStatus::Active => format!(
            "<span class=\"mono\">{pct}%</span><span>{}</span>",
            format_speed(t.speed_bps)
        ),
        TransferStatus::Completed => String::from("<span>Completed</span>"),
        TransferStatus::Cancelled => String::from("<span>Cancelled</span>"),
    };
    format!(
        "<span class=\"mono\">{}</span><span>{dir_prefix} {}</span><span>{transport_label}</span>{state_part}",
        format_bytes(t.size),
        escape_html(&t.peer_name),
    )
}

pub fn generate_nickname(seed: u64) -> String {
    const ADJ: [&str; 12] = [
        "Swift", "Copper", "Amber", "Solar", "Bright", "Iron",
        "Crisp", "Cedar", "Signal", "Cobalt", "Flint", "Nordic",
    ];
    const NOUN: [&str; 12] = [
        "Otter", "Falcon", "Lynx", "Fox", "Heron", "Badger",
        "Marten", "Kestrel", "Bison", "Finch", "Osprey", "Cinder",
    ];
    let a = ADJ[(seed as usize) % ADJ.len()];
    let n = NOUN[((seed >> 8) as usize) % NOUN.len()];
    format!("{a} {n}")
}

pub fn generate_room_code(seed: u64) -> String {
    const WORDS: [&str; 12] = [
        "EMBER", "SPARK", "FORGE", "PULSE", "FLARE", "RELAY",
        "CREST", "KILN", "TORCH", "ALLOY", "DRIFT", "BEAM",
    ];
    let word = WORDS[(seed as usize) % WORDS.len()];
    let num = 10 + ((seed >> 10) % 90);
    format!("{word}-{num}")
}

// Uniform Tabler-style icons (1.75px stroke, round caps/joins)
fn icon(paths: &str, size: u32) -> String {
    format!(
        "<svg width=\"{size}\" height=\"{size}\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.75\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">{paths}</svg>"
    )
}

fn ic_flame(size: u32) -> String {
    icon("<path d=\"M12 12c2 -2.96 0 -7 -1 -8c0 3.038 -1.773 4.741 -3 6c-1.226 1.26 -2 3.24 -2 5a6 6 0 1 0 12 0c0 -1.532 -1.056 -3.94 -2 -5c-1.786 3 -2.791 3 -4 2z\"/>", size)
}

fn ic_copy() -> String {
    icon("<rect x=\"8\" y=\"8\" width=\"12\" height=\"12\" rx=\"2\"/><path d=\"M16 8v-2a2 2 0 0 0 -2 -2h-8a2 2 0 0 0 -2 2v8a2 2 0 0 0 2 2h2\"/>", 16)
}

fn ic_qr() -> String {
    icon("<rect x=\"4\" y=\"4\" width=\"6\" height=\"6\" rx=\"1\"/><rect x=\"4\" y=\"14\" width=\"6\" height=\"6\" rx=\"1\"/><rect x=\"14\" y=\"4\" width=\"6\" height=\"6\" rx=\"1\"/><path d=\"M14 14h3v3h-3z\"/><path d=\"M20 14v.01\"/><path d=\"M14 20v.01\"/><path d=\"M17 20h3v-3\"/>", 16)
}

fn ic_sun() -> String {
    icon("<circle cx=\"12\" cy=\"12\" r=\"4\"/><path d=\"M3 12h1m8 -9v1m8 8h1m-9 8v1m-6.4 -15.4l.7 .7m12.1 -.7l-.7 .7m0 11.4l.7 .7m-12.1 -.7l-.7 .7\"/>", 17)
}

fn ic_moon() -> String {
    icon("<path d=\"M12 3c.132 0 .263 0 .393 0a7.5 7.5 0 0 0 7.92 12.446a9 9 0 1 1 -8.313 -12.454z\"/>", 17)
}

fn ic_logout() -> String {
    icon("<path d=\"M14 8v-2a2 2 0 0 0 -2 -2h-7a2 2 0 0 0 -2 2v12a2 2 0 0 0 2 2h7a2 2 0 0 0 2 -2v-2\"/><path d=\"M9 12h12l-3 -3\"/><path d=\"M18 15l3 -3\"/>", 16)
}

fn ic_upload() -> String {
    icon("<path d=\"M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2 -2v-2\"/><path d=\"M7 9l5 -5l5 5\"/><path d=\"M12 4l0 12\"/>", 22)
}

fn ic_arrow_up() -> String {
    icon("<path d=\"M12 5l0 14\"/><path d=\"M18 11l-6 -6\"/><path d=\"M6 11l6 -6\"/>", 16)
}

fn ic_arrow_down() -> String {
    icon("<path d=\"M12 5l0 14\"/><path d=\"M18 13l-6 6\"/><path d=\"M6 13l6 6\"/>", 16)
}

fn ic_download() -> String {
    icon("<path d=\"M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2 -2v-2\"/><path d=\"M7 11l5 5l5 -5\"/><path d=\"M12 4l0 12\"/>", 15)
}

fn ic_x() -> String {
    icon("<path d=\"M18 6l-12 12\"/><path d=\"M6 6l12 12\"/>", 15)
}

fn ic_send() -> String {
    icon("<path d=\"M10 14l11 -11\"/><path d=\"M21 3l-6.5 18a.55 .55 0 0 1 -1 0l-3.5 -7l-7 -3.5a.55 .55 0 0 1 0 -1l18 -6.5\"/>", 16)
}

fn ic_alert() -> String {
    icon("<circle cx=\"12\" cy=\"12\" r=\"9\"/><path d=\"M12 8v4\"/><path d=\"M12 16h.01\"/>", 16)
}

fn ic_external() -> String {
    icon("<path d=\"M12 6h-6a2 2 0 0 0 -2 2v10a2 2 0 0 0 2 2h10a2 2 0 0 0 2 -2v-6\"/><path d=\"M11 13l9 -9\"/><path d=\"M15 4h5v5\"/>", 15)
}

pub fn render_app(m: &RenderModel<'_>) -> String {
    let theme_icon = match m.theme {
        Theme::Dark => ic_sun(),
        Theme::Light => ic_moon(),
    };
    let theme_label = match m.theme {
        Theme::Dark => "Switch to light theme",
        Theme::Light => "Switch to dark theme",
    };

    let room_header_controls = if let Some(room) = m.active_room {
        let p2p_count = m
            .peer_states
            .values()
            .filter(|s| **s == PeerLinkState::DirectP2p)
            .count();
        let conn_pill = if !m.ws_connected {
            "<span class=\"status-pill status-pill--danger\"><span class=\"status-dot\"></span>Disconnected</span>".to_string()
        } else if p2p_count > 0 {
            format!(
                "<span class=\"status-pill status-pill--success\"><span class=\"status-dot\"></span>Direct P2P ({p2p_count})</span>"
            )
        } else {
            "<span class=\"status-pill status-pill--info\"><span class=\"status-dot\"></span>Room Live</span>".to_string()
        };

        format!(
            "<div class=\"room-chip\"><span class=\"room-chip-label\">Room</span><span class=\"room-chip-code\">{}</span></div>\
             {conn_pill}\
             <button type=\"button\" class=\"btn btn--secondary btn--sm\" data-action=\"copy-link\">{}<span>Copy Link</span></button>\
             <button type=\"button\" class=\"btn btn--secondary btn--sm\" data-action=\"open-qr\">{}<span>QR</span></button>\
             <button type=\"button\" class=\"btn btn--ghost btn--sm\" data-action=\"leave-room\">{}<span>Leave</span></button>",
            escape_html(room),
            ic_copy(),
            ic_qr(),
            ic_logout(),
        )
    } else {
        String::new()
    };

    let error_banner = if let Some(err) = m.ws_error {
        format!(
            "<div class=\"banner\" role=\"alert\">\
               <div class=\"banner-text\">{}<span>{}</span></div>\
               <button type=\"button\" class=\"btn btn--secondary btn--sm\" data-action=\"reconnect\">Reconnect</button>\
             </div>",
            ic_alert(),
            escape_html(err)
        )
    } else {
        String::new()
    };

    let body_content = if let Some(room) = m.active_room {
        render_workspace(m, room)
    } else {
        render_lobby(m)
    };

    let qr_dialog = if let Some(room) = m.active_room {
        let qr_svg = render_qr_svg(m.share_url);
        let lan_hint = if m.lan_url.is_some() {
            "<p class=\"panel-subtitle\">Scan with a phone or tablet on the same Wi-Fi to join directly.</p>"
        } else {
            "<p class=\"panel-subtitle\">Scan this code or copy the room link to connect another device.</p>"
        };
        format!(
            "<dialog id=\"qr-dialog\" class=\"qr-dialog\" aria-labelledby=\"qr-dialog-title\">\
               <div class=\"qr-dialog-inner\">\
                 <div class=\"panel-header\" style=\"margin-bottom:0\">\
                   <div>\
                     <h2 id=\"qr-dialog-title\" class=\"panel-title\">Invite to {}</h2>\
                     {lan_hint}\
                   </div>\
                   <button type=\"button\" class=\"btn btn--ghost btn--icon\" data-action=\"close-qr\" aria-label=\"Close dialog\">{}</button>\
                 </div>\
                 <div class=\"qr-frame\">{qr_svg}</div>\
                 <div class=\"qr-url-box\">{}</div>\
                 <div class=\"form-actions\">\
                   <button type=\"button\" class=\"btn btn--primary\" data-action=\"copy-link\">{}<span>Copy Link</span></button>\
                   <button type=\"button\" class=\"btn btn--secondary\" data-action=\"close-qr\">Close</button>\
                 </div>\
               </div>\
             </dialog>",
            escape_html(room),
            ic_x(),
            escape_html(m.share_url),
            ic_copy(),
        )
    } else {
        String::new()
    };

    format!(
        "<div class=\"app-shell\">\
           <header class=\"topbar\">\
             <div class=\"topbar-inner\">\
               <a class=\"brand\" href=\"/\" data-action=\"go-home\">\
                 <span class=\"brand-mark\">{}</span>\
                 <span>blaze-rs</span>\
                 <span class=\"brand-tag\">RUST + WASM</span>\
               </a>\
               <div class=\"topbar-actions\">\
                 {room_header_controls}\
                 <button type=\"button\" class=\"btn btn--ghost btn--icon\" data-action=\"toggle-theme\" aria-label=\"{theme_label}\" title=\"{theme_label}\">{theme_icon}</button>\
               </div>\
             </div>\
           </header>\
           <main class=\"main-wrap\">\
             {error_banner}\
             {body_content}\
           </main>\
           <footer class=\"app-footer\">\
             <div class=\"footer-inner\">\
               <span>blaze-rs: direct WebRTC P2P file transfer in 100% Rust. Zero cloud storage.</span>\
               <span>Licensed under <a href=\"https://github.com/DenesJardany/license/blob/v1.0.0/LICENSE\" target=\"_blank\" rel=\"noopener\">DJ-NCSA v1.0.0</a></span>\
             </div>\
           </footer>\
           {qr_dialog}\
         </div>",
        ic_flame(17),
    )
}

fn render_lobby(m: &RenderModel<'_>) -> String {
    let err_html = m
        .form_error
        .map(|e| format!("<p class=\"field-error\" role=\"alert\">{}</p>", escape_html(e)))
        .unwrap_or_default();

    let recent_html = if m.recent_rooms.is_empty() {
        String::new()
    } else {
        let chips: String = m
            .recent_rooms
            .iter()
            .map(|r| {
                let esc = escape_html(r);
                format!(
                    "<button type=\"button\" class=\"chip\" data-action=\"join-recent\" data-room=\"{esc}\">{esc}</button>"
                )
            })
            .collect();
        format!(
            "<div class=\"recent-rooms\">\
               <p class=\"recent-label\">Recent rooms</p>\
               <div class=\"chip-row\">{chips}</div>\
             </div>"
        )
    };

    format!(
        "<section class=\"lobby-grid\">\
           <div>\
             <div class=\"hero-eyebrow\">100% Rust WebAssembly + Axum</div>\
             <h1 class=\"hero-title\">Drop files between devices at <span class=\"hero-title-accent\">wire speed</span>.</h1>\
             <p class=\"hero-sub\">Join a shared room from any browser and stream files or links straight device to device over WebRTC DataChannels, with instant in-memory WebSocket relay fallback. No accounts, no uploads, no traces left behind.</p>\
             <div class=\"spec-list\">\
               <div class=\"spec-item\"><div class=\"spec-k\">Transport</div><div class=\"spec-v\">WebRTC P2P + WS Relay</div></div>\
               <div class=\"spec-item\"><div class=\"spec-k\">Storage</div><div class=\"spec-v\">Zero disk persistence</div></div>\
               <div class=\"spec-item\"><div class=\"spec-k\">Frontend</div><div class=\"spec-v\">Rust compiled to WASM</div></div>\
               <div class=\"spec-item\"><div class=\"spec-k\">Rooms</div><div class=\"spec-v\">Ephemeral, QR joinable</div></div>\
             </div>\
           </div>\
           <div class=\"panel\">\
             <div class=\"panel-header\">\
               <div>\
                 <h2 class=\"panel-title\">Enter a room</h2>\
                 <p class=\"panel-subtitle\">Share the same room code across your devices to connect.</p>\
               </div>\
             </div>\
             <form id=\"join-form\" class=\"form-stack\" novalidate>\
               <div class=\"field\">\
                 <label class=\"field-label\" for=\"input-nickname\">Display name</label>\
                 <input id=\"input-nickname\" class=\"input\" type=\"text\" maxlength=\"28\" autocomplete=\"nickname\" value=\"{}\" placeholder=\"Swift Otter\">\
               </div>\
               <div class=\"field\">\
                 <label class=\"field-label\" for=\"input-room\">Room code</label>\
                 <span class=\"field-hint\">Letters, numbers, and hyphens. Anyone with this code can join.</span>\
                 <div class=\"input-row\">\
                   <input id=\"input-room\" class=\"input input--code\" type=\"text\" maxlength=\"32\" autocomplete=\"off\" value=\"{}\" placeholder=\"EMBER-42\">\
                   <button type=\"button\" class=\"btn btn--secondary\" data-action=\"random-room\">Random</button>\
                 </div>\
                 {err_html}\
               </div>\
               <div class=\"form-actions\">\
                 <button type=\"submit\" class=\"btn btn--primary btn--lg\">Join Room</button>\
                 <button type=\"button\" class=\"btn btn--secondary btn--lg\" data-action=\"instant-room\">Create Instant</button>\
               </div>\
             </form>\
             {recent_html}\
           </div>\
         </section>",
        escape_html(m.nickname),
        escape_html(m.room_input),
    )
}

fn render_workspace(m: &RenderModel<'_>, room: &str) -> String {
    let peer_count = m.peers.len();
    let target_label = match m.selected_target {
        None => format!("All peers ({peer_count})"),
        Some(tid) => m
            .peers
            .iter()
            .find(|p| p.id == tid)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| String::from("All peers")),
    };

    let peers_list_html = if m.peers.is_empty() {
        format!(
            "<div class=\"empty-peers\">\
               <p class=\"empty-peers-title\">Waiting for another device</p>\
               <p class=\"empty-peers-desc\">Open this room on a second device, or launch a second tab to test P2P transfer locally.</p>\
               <div class=\"chip-row\">\
                 <button type=\"button\" class=\"btn btn--primary btn--sm\" data-action=\"copy-link\">{}<span>Copy Link</span></button>\
                 <button type=\"button\" class=\"btn btn--secondary btn--sm\" data-action=\"open-qr\">{}<span>Show QR</span></button>\
                 <a class=\"btn btn--ghost btn--sm\" href=\"/?room={}\" target=\"_blank\" rel=\"noopener\">{}<span>New Tab</span></a>\
               </div>\
             </div>",
            ic_copy(),
            ic_qr(),
            escape_html(room),
            ic_external(),
        )
    } else {
        let all_pressed = if m.selected_target.is_none() { "true" } else { "false" };
        let mut items = format!(
            "<button type=\"button\" class=\"peer-btn\" data-action=\"select-target\" data-peer=\"\" aria-pressed=\"{all_pressed}\">\
               <span class=\"peer-info\">\
                 <span class=\"peer-name\">All connected peers</span>\
                 <span class=\"peer-sub\">Broadcast to {peer_count} device{}</span>\
               </span>\
               <span class=\"status-pill status-pill--info\">Room</span>\
             </button>",
            if peer_count == 1 { "" } else { "s" }
        );

        for peer in m.peers {
            let selected = m.selected_target == Some(peer.id.as_str());
            let pressed = if selected { "true" } else { "false" };
            let link_state = m
                .peer_states
                .get(&peer.id)
                .copied()
                .unwrap_or(PeerLinkState::Connecting);
            let badge = match link_state {
                PeerLinkState::DirectP2p => {
                    "<span class=\"status-pill status-pill--success\"><span class=\"status-dot\"></span>P2P</span>"
                }
                PeerLinkState::Connecting => {
                    "<span class=\"status-pill status-pill--warning\"><span class=\"status-dot\"></span>Linking</span>"
                }
                PeerLinkState::WsRelay => {
                    "<span class=\"status-pill status-pill--info\"><span class=\"status-dot\"></span>Relay</span>"
                }
            };
            items.push_str(&format!(
                "<button type=\"button\" class=\"peer-btn\" data-action=\"select-target\" data-peer=\"{}\" aria-pressed=\"{pressed}\">\
                   <span class=\"peer-info\">\
                     <span class=\"peer-name\">{}</span>\
                     <span class=\"peer-sub\">{}</span>\
                   </span>\
                   {badge}\
                 </button>",
                escape_html(&peer.id),
                escape_html(&peer.name),
                escape_html(&peer.device),
            ));
        }

        format!("<div class=\"peer-list\">{items}</div>")
    };

    let files_sel = if m.share_tab == ShareTab::Files { "true" } else { "false" };
    let text_sel = if m.share_tab == ShareTab::Text { "true" } else { "false" };
    let drop_class = if m.drag_active {
        "dropzone dropzone--active"
    } else {
        "dropzone"
    };
    let send_disabled = if m.peers.is_empty() { "disabled" } else { "" };

    let composer_body = match m.share_tab {
        ShareTab::Files => format!(
            "<div id=\"dropzone\" class=\"{drop_class}\">\
               <div class=\"dropzone-icon\">{}</div>\
               <div class=\"dropzone-title\">Drop files to send</div>\
               <p class=\"dropzone-sub\">Target: <strong>{}</strong>. Files stream directly in 32 KB chunks without touching disk on the server.</p>\
               <div class=\"dropzone-actions\">\
                 <label for=\"file-picker\" class=\"btn btn--primary\">Choose Files</label>\
                 <input id=\"file-picker\" class=\"sr-only-input\" type=\"file\" multiple>\
               </div>\
             </div>",
            ic_upload(),
            escape_html(&target_label),
        ),
        ShareTab::Text => format!(
            "<form id=\"text-form\" class=\"text-composer\">\
               <div class=\"field\">\
                 <label class=\"field-label\" for=\"text-share-input\">Message or URL for {}</label>\
                 <textarea id=\"text-share-input\" class=\"textarea\" maxlength=\"8000\" placeholder=\"Paste a link, code snippet, or note...\"></textarea>\
               </div>\
               <div class=\"text-composer-bar\">\
                 <span class=\"field-hint\">Delivered over WebRTC P2P when connected, or WebSocket relay.</span>\
                 <button type=\"submit\" class=\"btn btn--primary\" {send_disabled}>{}<span>Send Text</span></button>\
               </div>\
             </form>",
            escape_html(&target_label),
            ic_send(),
        ),
    };

    let auto_checked = if m.auto_download { "true" } else { "false" };

    let transfers_html = if m.transfers.is_empty() {
        "<div class=\"empty-queue\">No file transfers yet. Drop files above or pick from your device to start streaming.</div>".to_string()
    } else {
        let rows: String = m
            .transfers
            .iter()
            .map(|t| {
                let pct = if t.size == 0 {
                    100.0
                } else {
                    ((t.transferred as f64 / t.size as f64) * 100.0).clamp(0.0, 100.0)
                };
                let (badge_cls, dir_ic) = match t.dir {
                    TransferDir::Outgoing => ("transfer-badge transfer-badge--out", ic_arrow_up()),
                    TransferDir::Incoming => ("transfer-badge transfer-badge--in", ic_arrow_down()),
                };
                let fill_cls = match t.status {
                    TransferStatus::Active => "progress-fill",
                    TransferStatus::Completed => "progress-fill progress-fill--done",
                    TransferStatus::Cancelled => "progress-fill progress-fill--cancelled",
                };
                let action_btn = match t.status {
                    TransferStatus::Active if t.dir == TransferDir::Outgoing => format!(
                        "<button type=\"button\" class=\"btn btn--danger btn--sm\" data-action=\"cancel-transfer\" data-tid=\"{}\">{}<span>Cancel</span></button>",
                        escape_html(&t.id),
                        ic_x()
                    ),
                    TransferStatus::Completed if t.dir == TransferDir::Incoming => {
                        if let Some(url) = &t.blob_url {
                            format!(
                                "<a class=\"btn btn--primary btn--sm\" href=\"{}\" download=\"{}\">{}<span>Save</span></a>",
                                escape_html(url),
                                escape_html(&t.name),
                                ic_download()
                            )
                        } else {
                            String::new()
                        }
                    }
                    _ => String::new(),
                };
                let tid = escape_html(&t.id);
                format!(
                    "<div class=\"transfer-row\" data-transfer-id=\"{tid}\">\
                       <div class=\"transfer-top\">\
                         <div class=\"transfer-file\">\
                           <div class=\"{badge_cls}\">{dir_ic}</div>\
                           <div class=\"transfer-name-wrap\">\
                             <div class=\"transfer-name\" title=\"{}\">{}</div>\
                             <div id=\"tr-meta-{tid}\" class=\"transfer-meta\">{}</div>\
                           </div>\
                         </div>\
                         <div class=\"transfer-actions\">{action_btn}</div>\
                       </div>\
                       <div class=\"progress-track\">\
                         <div id=\"tr-fill-{tid}\" class=\"{fill_cls}\" style=\"width:{pct:.1}%\"></div>\
                       </div>\
                     </div>",
                    escape_html(&t.name),
                    escape_html(&t.name),
                    transfer_meta_html(t),
                )
            })
            .collect();
        format!("<div class=\"transfer-list\">{rows}</div>")
    };

    let has_finished = m
        .transfers
        .iter()
        .any(|t| t.status != TransferStatus::Active);
    let clear_btn = if has_finished {
        "<button type=\"button\" class=\"btn btn--ghost btn--sm\" data-action=\"clear-finished\">Clear finished</button>"
    } else {
        ""
    };

    let snippets_panel = if m.snippets.is_empty() {
        String::new()
    } else {
        let items: String = m
            .snippets
            .iter()
            .map(|s| {
                let via = if s.via_p2p { "Direct P2P" } else { "WS Relay" };
                let who = if s.is_self {
                    format!("You ({via})")
                } else {
                    format!("{} ({via})", escape_html(&s.from_name))
                };
                format!(
                    "<div class=\"snippet-item\">\
                       <div class=\"snippet-body\">\
                         <div class=\"snippet-from\">{who}</div>\
                         <div class=\"snippet-text\">{}</div>\
                       </div>\
                       <button type=\"button\" class=\"btn btn--secondary btn--sm\" data-action=\"copy-snippet\" data-sid=\"{}\">{}<span>Copy</span></button>\
                     </div>",
                    escape_html(&s.text),
                    escape_html(&s.id),
                    ic_copy(),
                )
            })
            .collect();
        format!(
            "<section class=\"panel\">\
               <div class=\"panel-header\">\
                 <div>\
                   <h2 class=\"panel-title\">Shared text</h2>\
                   <p class=\"panel-subtitle\">Ephemeral notes and links sent in this room.</p>\
                 </div>\
               </div>\
               <div class=\"snippet-list\">{items}</div>\
             </section>"
        )
    };

    let my_id_short = m
        .my_peer_id
        .map(|s| &s[..s.len().min(6)])
        .unwrap_or("...");

    format!(
        "<section class=\"workspace-grid\">\
           <aside class=\"rail-stack\">\
             <div class=\"panel\">\
               <div class=\"panel-header\">\
                 <div>\
                   <h2 class=\"panel-title\">Peers ({})</h2>\
                   <p class=\"panel-subtitle\">Click a peer to send privately.</p>\
                 </div>\
               </div>\
               <div class=\"peer-you\">\
                 <div class=\"peer-info\">\
                   <span class=\"peer-name\">{} (You)</span>\
                   <span class=\"peer-sub mono\">id: {}</span>\
                 </div>\
                 <span class=\"status-pill status-pill--success\">Online</span>\
               </div>\
               {peers_list_html}\
               <div class=\"toggle-row\">\
                 <span>Auto-download incoming files</span>\
                 <button type=\"button\" class=\"toggle-btn\" role=\"switch\" aria-checked=\"{auto_checked}\" data-action=\"toggle-autodownload\" aria-label=\"Toggle automatic download\">\
                   <span class=\"toggle-knob\"></span>\
                 </button>\
               </div>\
             </div>\
           </aside>\
           <div class=\"stage-stack\">\
             <section class=\"panel\">\
               <div class=\"panel-header\">\
                 <div>\
                   <h2 class=\"panel-title\">Send to {}</h2>\
                   <p class=\"panel-subtitle\">Room <span class=\"mono\">{}</span></p>\
                 </div>\
                 <div class=\"mode-tabs\" role=\"tablist\" aria-label=\"Share mode\">\
                   <button type=\"button\" class=\"mode-tab\" role=\"tab\" aria-selected=\"{files_sel}\" data-action=\"set-tab\" data-tab=\"files\">Files</button>\
                   <button type=\"button\" class=\"mode-tab\" role=\"tab\" aria-selected=\"{text_sel}\" data-action=\"set-tab\" data-tab=\"text\">Text</button>\
                 </div>\
               </div>\
               {composer_body}\
             </section>\
             <section class=\"panel\">\
               <div class=\"panel-header\">\
                 <div>\
                   <h2 class=\"panel-title\">Transfers ({})</h2>\
                   <p class=\"panel-subtitle\">Live peer-to-peer stream queue.</p>\
                 </div>\
                 {clear_btn}\
               </div>\
               {transfers_html}\
             </section>\
             {snippets_panel}\
           </div>\
         </section>",
        peer_count + 1,
        escape_html(m.nickname),
        escape_html(my_id_short),
        escape_html(&target_label),
        escape_html(room),
        m.transfers.len(),
    )
}
