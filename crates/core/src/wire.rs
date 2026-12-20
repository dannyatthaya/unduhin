//! Wire contract shared by the browser extension, the native messaging
//! host, and the in-app pipe server.
//!
//! Nothing in this module talks to stdin/stdout or
//! to a named pipe — it only defines the JSON shapes both sides
//! exchange. The actual IPC plumbing lives in the native host,
//! the pipe server, and the extension bridge.
//!
//! The types are deliberately small and serde-driven. The same definitions
//! are exported to TypeScript via `ts-rs` under the `ts-rs-export` feature
//! flag (see [`tests/export_wire_types.rs`](../../tests/export_wire_types.rs))
//! so the extension and the frontend cannot drift from the Rust source of
//! truth.

use serde::{Deserialize, Serialize};

#[cfg(feature = "ts-rs-export")]
use ts_rs::TS;

pub mod framing;
pub mod transport;

/// Single captured HTTP request header. Stored as a tuple-of-strings rather
/// than a [`reqwest::header::HeaderMap`] because the extension can only
/// produce string pairs and the wire format must be self-describing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub struct RequestHeader {
    pub name: String,
    pub value: String,
}

/// A direct-file download captured by the extension. Mirrors
/// `DownloadJob`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub struct DownloadJob {
    /// URL after the browser followed redirects.
    pub final_url: String,
    /// User-visible URL on the page that triggered the download.
    pub original_url: String,
    pub referrer: Option<String>,
    pub filename: Option<String>,
    pub mime: Option<String>,
    /// File size in bytes. JSON-serialised as a `number` (not `bigint`)
    /// — Chrome's native-messaging port serializes via JSON.stringify,
    /// which throws on BigInt. JS's safe integer range (~9 PB) covers
    /// every realistic file size.
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub size: Option<u64>,
    /// Cookie value as Chrome would send it on a fresh GET to `final_url`.
    pub cookie_header: Option<String>,
    pub user_agent: Option<String>,
    /// Headers observed by the extension's webRequest cache for this URL.
    /// Already filtered on the extension side; the native host still
    /// re-applies its own drop-list defensively.
    pub request_headers: Vec<RequestHeader>,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub tab_id: Option<i64>,
    pub page_url: Option<String>,
}

/// `true` when `name` is one of the headers `headers_from_job` /
/// `headers_from_media` prepend from a job's dedicated fields, and so must
/// not be appended a second time from the captured `request_headers` (else
/// reqwest sends two copies).
pub fn is_prepended_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("referer")
        || name.eq_ignore_ascii_case("user-agent")
}

/// Build the captured-headers vector from a [`DownloadJob`]. `Cookie`,
/// `Referer`, and `User-Agent` are taken from the job's dedicated fields and
/// prepended ahead of the extension's `webRequest` observations; duplicates
/// of those three in `request_headers` are dropped. The engine replays these
/// on every request (including segment ranges) and re-applies its own
/// drop-list defensively, so we don't deduplicate further here.
///
/// Shared by the pipe server's auto-capture path and the `ask-first` Tauri
/// command so both fold headers identically.
pub fn headers_from_job(job: &DownloadJob) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(c) = job.cookie_header.as_ref().filter(|s| !s.is_empty()) {
        out.push(("Cookie".to_string(), c.clone()));
    }
    if let Some(r) = job.referrer.as_ref().filter(|s| !s.is_empty()) {
        out.push(("Referer".to_string(), r.clone()));
    }
    if let Some(ua) = job.user_agent.as_ref().filter(|s| !s.is_empty()) {
        out.push(("User-Agent".to_string(), ua.clone()));
    }
    // `Referer` and `User-Agent` observed on the real request stand in when
    // the dedicated field is empty — `DownloadItem.referrer` is often blank
    // for a download the page started itself, and dropping the Referer the
    // browser actually sent is what makes a hotlink-protected host answer
    // 403. `Cookie` never falls back: it comes only from the dedicated field,
    // so turning cookie forwarding off stays a hard off.
    let has_referer = out.iter().any(|(n, _)| n.eq_ignore_ascii_case("referer"));
    let has_ua = out
        .iter()
        .any(|(n, _)| n.eq_ignore_ascii_case("user-agent"));
    for h in &job.request_headers {
        let dedicated_wins = h.name.eq_ignore_ascii_case("cookie")
            || (has_referer && h.name.eq_ignore_ascii_case("referer"))
            || (has_ua && h.name.eq_ignore_ascii_case("user-agent"));
        if dedicated_wins {
            continue;
        }
        out.push((h.name.clone(), h.value.clone()));
    }
    out
}

/// Container format of a sniffed streaming manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Hls,
    Dash,
}

/// A streaming media manifest sniffed by the extension. Routed to
/// `core::ytdlp` on the native side — yt-dlp handles segment assembly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub struct MediaStream {
    pub kind: MediaKind,
    pub manifest_url: String,
    pub page_url: Option<String>,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub tab_id: Option<i64>,
    pub suggested_filename: Option<String>,
    pub referrer: Option<String>,
    pub user_agent: Option<String>,
    pub cookie_header: Option<String>,
    pub request_headers: Vec<RequestHeader>,
}

/// One playable/downloadable format URL discovered for an
/// [`Inbound::ProbeMedia`] request — the extension's Cloudflare-bypass
/// discovery path (Phase 3). Deliberately a separate type from
/// [`crate::ytdlp::Format`] / [`crate::ytdlp::ProbeResult`], which stay
/// exactly as they were: this reply is internal-only, sent over the pipe
/// to the extension, and never touches a Tauri command or
/// `tauri-bindings.ts` — so the desktop UI's existing format picker keeps
/// its own unrelated shape and no CDN URL leaks into a frontend binding
/// that wasn't designed to carry one.
///
/// Named `MediaFormat`, NOT `MediaVariant`: `extension/src/shared/types.ts`
/// already hand-defines its own `MediaVariant` and re-exports every
/// `wire.d.ts` type wholesale, so a same-named export here would collide
/// as a duplicate TS identifier and break the extension's typecheck.
///
/// No `label` field on purpose — computing a display label (e.g. "1080p"
/// plus "4.2 Mbps") from `height`/`bandwidth` stays single-sourced in the
/// extension's TS, not duplicated here. The same applies to the size and
/// duration fields below: this type carries the numbers, the extension
/// formats them.
///
/// The size/duration/codec fields exist so a format discovered through
/// this probe carries the same facts as one the extension parsed out of
/// an HLS master playlist itself. Without them a stream that only the
/// probe can reach (hotlink-protected CDN) would render a row with no
/// size and no length, while the same stream on a permissive CDN renders
/// a full one — the same picker showing two different amounts of detail
/// for no reason the user can see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub struct MediaFormat {
    pub url: String,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub height: Option<u32>,
    pub resolution: Option<String>,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub bandwidth: Option<u64>,
    /// Transfer size in bytes. yt-dlp's exact `filesize` when it has one,
    /// otherwise its own `filesize_approx` estimate. `None` when yt-dlp
    /// reported neither — common for HLS, where no size is knowable
    /// without walking every segment.
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub filesize_bytes: Option<u64>,
    /// Length of the media in seconds, from yt-dlp's top-level
    /// `duration`. The same value on every format of one probe: the
    /// renditions of an adaptive stream are the same content at
    /// different bitrates.
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub duration_secs: Option<u32>,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub fps: Option<u32>,
    /// Raw codec identifiers, exactly as yt-dlp reports them (e.g.
    /// `avc1.640028`, `mp4a.40.2`). The extension maps these to short
    /// names such as "H.264" — a mapping that must stay in one place,
    /// and that place is the extension, because its own manifest parser
    /// produces the same identifiers from an HLS `CODECS` attribute.
    pub vcodec: Option<String>,
    pub acodec: Option<String>,
}

/// A BitTorrent download captured by the extension — a clicked
/// `magnet:` link or a downloaded `.torrent` file. Mirrors
/// [`DownloadJob`] but for the torrent path (design §3.E). Routed to
/// `core::torrent_handoff` on the native side, which validates the
/// untrusted bytes / URI and builds an `AddDownload { kind: Torrent }`.
///
/// Exactly one of `magnet` / `torrent_file_b64` is expected to be set;
/// the handler rejects a job with neither. The browser can't hand over a
/// filesystem path, so a captured `.torrent` arrives base64-encoded and
/// is written into the managed dir on the native side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub struct TorrentJob {
    /// A `magnet:?xt=urn:btih:…` URI. Set when the user clicked a magnet
    /// link.
    pub magnet: Option<String>,
    /// Base64-encoded raw `.torrent` bytes. Set when the user downloaded
    /// a `.torrent` file (the browser cannot pass a path). Size-limited
    /// and validated on the native side before it touches disk.
    pub torrent_file_b64: Option<String>,
    /// User-visible URL on the page that triggered the capture.
    pub page_url: Option<String>,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub tab_id: Option<i64>,
    /// Display-name hint (e.g. the `.torrent` link text). Only ever used
    /// as the provisional `AddDownload.filename`, which the core run
    /// through `sanitize_filename` — never as a path.
    pub suggested_filename: Option<String>,
}

/// One row in an [`Outbound::Status`] payload. Strictly a subset of
/// [`crate::DownloadRecord`] — the extension popup only needs enough to
/// render the "recent downloads" list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub struct StatusEntry {
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
    pub id: i64,
    pub url: String,
    pub filename: String,
    pub status: String,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub total_bytes: Option<u64>,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
    pub downloaded_bytes: u64,
}

/// One downloadable file in a TeraBox share, as listed by the extension.
/// Every field is untrusted; see [`crate::share`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub struct ShareEntry {
    /// The share's own id for the file. Stable across listings, unlike `url`.
    pub id: String,
    /// Path inside the share, `/`-separated, file name last.
    pub path: String,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub size: Option<u64>,
    /// Direct link. Signed, and expires after a few hours.
    pub url: String,
    /// Share page showing the file's folder. Sent as the `Referer`, and what
    /// the app lists again when `url` expires.
    pub page_url: String,
}

/// Why the extension could not list a share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub enum ShareError {
    /// TeraBox only gives file links to a logged-in session.
    LoginRequired,
    /// The user turned cookie forwarding off, and the files need cookies.
    CookiesOff,
    /// The share asks for an extraction code.
    PasswordRequired,
    /// The share was removed or never existed.
    NotFound,
    /// The share has more files than one listing may return.
    TooManyFiles,
    /// No usable answer from TeraBox.
    Failed,
}

/// Extension handoff mode. Selected by the user in Settings → Browser
/// (Tier-3 mockup) and consulted on every browser download decision.
/// 9d adds the type; 9e wires the extension consumer surfaces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "kebab-case")]
pub enum HandoffMode {
    /// Current behaviour — every captured download is captured.
    #[default]
    CatchAll,
    /// Surface a Tauri modal for every download (9e).
    AskFirst,
    /// Only capture when an `alwaysInterceptHosts` rule matches (9f).
    RulesOnly,
    /// Hand every download straight back to the browser shelf (9e).
    Passthrough,
}

/// A single host rule in either the `blockedHosts` or
/// `alwaysInterceptHosts` list. `addedAt` is the unix-epoch millisecond
/// stamp the user added the rule; `0` is a sentinel for "migrated from
/// the pre-9f flat `string[]` shape" — UIs render it as "added —".
///
/// Array order in the parent list **is** the priority order (front =
/// highest). Drag-reorder in the Tauri panel commits as a full
/// `SettingsPatch` with the new ordering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub struct HostRule {
    pub pattern: String,
    /// Milliseconds since the unix epoch. `0` marks rules migrated from
    /// the legacy flat `string[]` shape — the UI renders that as
    /// "added —" rather than guessing a date.
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
    pub added_at: i64,
}

/// Per-rule live metrics. Machine-local on the extension side
/// (`chrome.storage.local`) so the counter doesn't sync between
/// devices — totals are platform-specific and the user expects the
/// dashboard to reflect *this* machine. Pushed to Tauri every ~6 s by
/// the extension's `chrome.alarms` tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub struct RuleMetric {
    /// The rule pattern. Matches the corresponding `HostRule.pattern`
    /// in `blockedHosts` / `alwaysInterceptHosts`. The extension and
    /// the panel join on this on the frontend.
    pub pattern: String,
    /// Lifetime hit count for this pattern (since the user added it).
    /// Resets to zero when the rule is deleted and recreated.
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
    pub match_count: u64,
    /// Last hit timestamp, unix-epoch milliseconds. `None` if never
    /// matched.
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub last_match_at: Option<i64>,
}

/// Full extension settings snapshot. Mirrors `Settings` in
/// `extension/src/shared/types.ts`; the ts-rs export keeps the TS and
/// Rust shapes locked. Sent both directions over the pipe.
///
/// 9d ships the *flat* upgrades (`mode`, `installContextMenu`,
/// `hideShelf`, `forwardCookies`, `fileTypes`). 9f upgrades the host
/// rule lists from flat `Vec<String>` to structured `Vec<HostRule>` so
/// the mockup's per-rule "added Mar 12" line is real. The legacy
/// `string[]` shape is migrated on the extension side
/// (`mergeWithDefaults`) on first read after upgrade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase")]
pub struct ExtensionSettings {
    pub enabled: bool,
    pub native_host_name: String,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
    pub min_size_mb: u32,
    pub extension_allowlist: Vec<String>,
    pub extension_blocklist: Vec<String>,
    pub blocked_hosts: Vec<HostRule>,
    pub always_intercept_hosts: Vec<HostRule>,
    pub detect_hls: bool,
    pub detect_dash: bool,
    pub verbose_logging: bool,
    pub mode: HandoffMode,
    pub install_context_menu: bool,
    pub hide_shelf: bool,
    pub forward_cookies: bool,
    pub file_types: Vec<String>,
}

/// File extensions captured out of the box: the things a download manager
/// is for (archives, installers, disk images, video, audio, office files,
/// torrents). Everything else — a page's images, a receipt PDF, a JSON
/// export — stays with the browser until the user adds its extension.
///
/// Only a FRESH install starts with this list. An existing install keeps
/// whatever it stored, including the empty list that means "every type".
/// Mirrors `DEFAULT_FILE_TYPES` in `extension/src/shared/settings.ts`.
pub const DEFAULT_FILE_TYPES: &[&str] = &[
    "zip", "rar", "7z", "gz", "tgz", "bz2", "xz", "tar", "iso", "img", "exe", "msi", "msix", "dmg",
    "pkg", "deb", "rpm", "apk", "appimage", "bin", "mp4", "mkv", "webm", "mov", "avi", "wmv",
    "flv", "m4v", "mpg", "mpeg", "mp3", "flac", "wav", "m4a", "aac", "ogg", "opus", "epub", "doc",
    "docx", "xls", "xlsx", "ppt", "pptx", "csv", "torrent",
];

impl ExtensionSettings {
    /// The canonical default shape. Matches `DEFAULT_SETTINGS` in
    /// `extension/src/shared/settings.ts` byte-for-byte so a fresh
    /// extension install and a fresh Tauri cache agree without any
    /// round-trip.
    pub fn defaults() -> Self {
        Self {
            enabled: true,
            native_host_name: HOST_NAME.to_string(),
            min_size_mb: 1,
            extension_allowlist: Vec::new(),
            extension_blocklist: vec!["html".into(), "pdf".into(), "txt".into(), "json".into()],
            blocked_hosts: Vec::new(),
            always_intercept_hosts: Vec::new(),
            detect_hls: true,
            detect_dash: true,
            verbose_logging: false,
            mode: HandoffMode::CatchAll,
            install_context_menu: true,
            hide_shelf: true,
            forward_cookies: true,
            file_types: DEFAULT_FILE_TYPES.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// Apply an in-place patch. Fields left as `None` on the patch are
    /// preserved. Used by the pipe server when the extension calls
    /// `SetSettings { patch }` so a one-key edit doesn't require the
    /// whole shape on the wire.
    pub fn apply(&mut self, patch: SettingsPatch) {
        let SettingsPatch {
            enabled,
            native_host_name,
            min_size_mb,
            extension_allowlist,
            extension_blocklist,
            blocked_hosts,
            always_intercept_hosts,
            detect_hls,
            detect_dash,
            verbose_logging,
            mode,
            install_context_menu,
            hide_shelf,
            forward_cookies,
            file_types,
        } = patch;
        if let Some(v) = enabled {
            self.enabled = v;
        }
        if let Some(v) = native_host_name {
            self.native_host_name = v;
        }
        if let Some(v) = min_size_mb {
            self.min_size_mb = v;
        }
        if let Some(v) = extension_allowlist {
            self.extension_allowlist = v;
        }
        if let Some(v) = extension_blocklist {
            self.extension_blocklist = v;
        }
        if let Some(v) = blocked_hosts {
            self.blocked_hosts = v;
        }
        if let Some(v) = always_intercept_hosts {
            self.always_intercept_hosts = v;
        }
        if let Some(v) = detect_hls {
            self.detect_hls = v;
        }
        if let Some(v) = detect_dash {
            self.detect_dash = v;
        }
        if let Some(v) = verbose_logging {
            self.verbose_logging = v;
        }
        if let Some(v) = mode {
            self.mode = v;
        }
        if let Some(v) = install_context_menu {
            self.install_context_menu = v;
        }
        if let Some(v) = hide_shelf {
            self.hide_shelf = v;
        }
        if let Some(v) = forward_cookies {
            self.forward_cookies = v;
        }
        if let Some(v) = file_types {
            self.file_types = v;
        }
    }
}

/// Sparse extension settings update — every field optional so the
/// Tauri panel can patch a single key without round-tripping the whole
/// shape. Wire-symmetric with [`ExtensionSettings::apply`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsPatch {
    pub enabled: Option<bool>,
    pub native_host_name: Option<String>,
    #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
    pub min_size_mb: Option<u32>,
    pub extension_allowlist: Option<Vec<String>>,
    pub extension_blocklist: Option<Vec<String>>,
    pub blocked_hosts: Option<Vec<HostRule>>,
    pub always_intercept_hosts: Option<Vec<HostRule>>,
    pub detect_hls: Option<bool>,
    pub detect_dash: Option<bool>,
    pub verbose_logging: Option<bool>,
    pub mode: Option<HandoffMode>,
    pub install_context_menu: Option<bool>,
    pub hide_shelf: Option<bool>,
    pub forward_cookies: Option<bool>,
    pub file_types: Option<Vec<String>>,
}

/// User's answer to an [`Inbound::AskHandoff`] prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(rename_all = "kebab-case")]
pub enum HandoffDecision {
    /// Capture the download — same outcome as `catch-all` mode.
    Capture,
    /// Hand the download straight back to the browser shelf.
    Passthrough,
}

/// Browser → native host. Tagged on `type`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Inbound {
    Ping,
    Download {
        job: DownloadJob,
    },
    DownloadMedia {
        stream: MediaStream,
    },
    /// Extension asks the native side to probe a URL (typically an
    /// HLS/DASH manifest or a Cloudflare-fronted direct-media URL) via
    /// yt-dlp and return its playable format URLs — reusing the same
    /// `--impersonate` + `--referer` fix Phase 1 gave the desktop
    /// download path, so a stream that 403s the extension's own fetch
    /// can still be resolved. `url` and `referrer` are untrusted browser
    /// input; the pipe handler rejects anything that doesn't parse as an
    /// `http`/`https` URL before either reaches a yt-dlp argument.
    ProbeMedia {
        url: String,
        referrer: Option<String>,
    },
    /// Browser captured a `magnet:` link or a `.torrent` file. The native
    /// side validates the untrusted payload, writes any `.torrent` bytes
    /// into the managed dir, and builds an `AddDownload { kind: Torrent,
    /// source: ExtensionPipe }`. `Ack { id }` returns the assigned
    /// `DownloadId`, same as the HTTP / media paths.
    DownloadTorrent {
        job: TorrentJob,
    },
    Status,
    /// Tauri panel asks for the cached extension settings.
    GetSettings,
    /// Extension (or Tauri panel via the bridge) pushes a partial
    /// update of the extension settings.
    SetSettings {
        patch: SettingsPatch,
    },
    /// Extension prompts Tauri to ask the user whether to capture or
    /// pass through this job. Only sent when the extension is in
    /// `ask-first` mode. The reply travels later as an unsolicited
    /// [`Outbound::HandoffDecision`] with the same `id`.
    AskHandoff {
        /// Extension-generated correlation token. Echoed back on the
        /// matching `HandoffDecision`. UUID-ish in practice; opaque to
        /// the native side.
        id: String,
        job: DownloadJob,
    },
    /// Periodic snapshot of per-rule match counters pushed by the
    /// extension's `chrome.alarms` tick (~6 s). The pipe server caches
    /// the snapshot and re-broadcasts via `CoreEvent::RuleMetricsUpdated`
    /// for the Tauri panel.
    RuleMetrics {
        metrics: Vec<RuleMetric>,
    },
    /// The user re-clicked a download link for a row whose link had
    /// expired, and the extension matched the capture against an armed
    /// refresh (see [`Outbound::ArmRefresh`]).
    ///
    /// Unlike [`Inbound::Download`], this creates **no new row**. It
    /// re-points `download_id` at the freshly captured URL and headers via
    /// `Core::refresh_source`, so the partial file on disk survives.
    ///
    /// `job.final_url` is untrusted browser input; the pipe handler rejects
    /// anything that is not an `http`/`https` URL before it reaches a request.
    // `rename_all` on the enum renames VARIANTS, not fields. Every older
    // variant happens to use single-word fields, so this is the first place
    // it matters — without the per-variant attribute these would go out as
    // `download_id` while the rest of the protocol is camelCase.
    #[serde(rename_all = "camelCase")]
    RefreshDownload {
        #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
        download_id: i64,
        job: DownloadJob,
    },
    /// Reply to [`Outbound::RefreshCredentials`]: a fresh cookie header for a
    /// URL that is still valid but whose session died.
    ///
    /// This is the silent tier. Chrome's cookie jar is always live, so no page
    /// and no tab are needed — the extension just re-reads the cookies for the
    /// stored URL. It fixes a cookie-gated CDN; it cannot fix a signed URL
    /// whose token expired, which needs the full recapture above.
    ///
    /// `token` echoes the request so a late reply for a superseded attempt can
    /// be discarded.
    #[serde(rename_all = "camelCase")]
    CredentialsRefreshed {
        token: String,
        #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
        download_id: i64,
        cookie_header: Option<String>,
        user_agent: Option<String>,
        request_headers: Vec<RequestHeader>,
    },
    /// Reply to [`Outbound::ListShare`]. Either `error` is set or `entries`
    /// holds the files. `token` echoes the request.
    #[serde(rename_all = "camelCase")]
    ShareListed {
        token: String,
        entries: Vec<ShareEntry>,
        /// Session cookies for the files' host.
        cookie_header: Option<String>,
        user_agent: Option<String>,
        error: Option<ShareError>,
    },
    /// The user sent a share link or page from the browser menu. The app
    /// opens New download with it; nothing is added yet.
    OpenShare {
        url: String,
    },
}

/// Native host → browser. `Ack` carries the `core::download::DownloadId`
/// the row was assigned so the extension can correlate the next `Status`
/// push.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs-export", derive(TS))]
#[cfg_attr(feature = "ts-rs-export", ts(export, export_to = "wire.d.ts"))]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Outbound {
    Pong,
    Ack {
        #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
        id: i64,
    },
    Status {
        downloads: Vec<StatusEntry>,
    },
    Error {
        message: String,
    },
    /// Direct reply to [`Inbound::GetSettings`].
    Settings {
        full: ExtensionSettings,
    },
    /// Unsolicited broadcast pushed to every connected pipe client
    /// whenever the cached extension settings change. The originating
    /// client receives its own push; clients dedupe via the `since`
    /// watermark in the extension bridge.
    SettingsChanged {
        full: ExtensionSettings,
    },
    /// Resolution of an `ask-first` prompt. Sent unsolicited after
    /// the user clicks Capture or Pass-through on the Tauri modal.
    /// `id` matches the [`Inbound::AskHandoff`] that opened the
    /// prompt.
    HandoffDecision {
        id: String,
        decision: HandoffDecision,
    },
    /// Announces the extension version staged in the app-managed canonical
    /// folder (`%LOCALAPPDATA%\unduhin\extension`). Sent unsolicited
    /// as a greeting on every new pipe connection and broadcast after a
    /// startup sync replaces the folder contents. The extension reloads
    /// itself via `chrome.runtime.reload()` only when its running version is
    /// strictly OLDER than `version`, so a dev running a newer local build
    /// never enters a reconnect→greet→reload loop.
    ExtensionUpdated {
        version: String,
    },
    /// Reply to [`Inbound::ProbeMedia`] — the playable format URLs yt-dlp
    /// found for the requested URL, ordered best-first (height descending,
    /// then bandwidth descending — see [`MediaFormat`]). `formats` is
    /// empty when yt-dlp *succeeded* but reported nothing eligible after
    /// filtering (e.g. audio-only, or every format missing a URL) — a
    /// genuine failure (unsupported URL, invalid `url`/`referrer`, yt-dlp
    /// not installed, timeout, …) still comes back as
    /// [`Outbound::Error`], not an empty list.
    MediaFormats {
        formats: Vec<MediaFormat>,
    },
    /// Arm the extension to adopt the next matching capture into an existing
    /// row instead of creating a new one. Pushed when the user clicks
    /// "Refresh link" on a download whose link expired.
    ///
    /// The extension nulls `tab_id` and `page_url` on intercepted downloads,
    /// so a capture carries no link back to the row it should replace. Arming
    /// supplies that link out of band: the extension holds the entry until
    /// `expires_at_ms`, then matches an incoming capture on `filename` and
    /// `size_bytes` and answers with [`Inbound::RefreshDownload`].
    ///
    /// Matching on name and size is what makes this work for rows that
    /// already exist — both are columns every row has, so no backfill of
    /// page context is needed.
    ///
    /// Name and size alone are not enough to trust a capture, though: while
    /// an arm is live, any page could trigger a download with the same name
    /// and have it folded into the row. So a capture must also come from the
    /// same *site* (registrable domain) as the dead URL or the page it was
    /// first captured from — its URL's site or its referring page's site.
    /// Sites rather than origins, because a CDN legitimately moves hosts.
    #[serde(rename_all = "camelCase")]
    ArmRefresh {
        #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
        download_id: i64,
        /// File name to match against `chrome.downloads.DownloadItem`.
        filename: Option<String>,
        /// Expected size in bytes. `None` when the row never learned one, in
        /// which case the extension matches on the file name alone.
        #[cfg_attr(feature = "ts-rs-export", ts(type = "number | null"))]
        size_bytes: Option<u64>,
        /// Origin of the dead URL. Its site is one the capture may come from.
        origin: Option<String>,
        /// Origin of the page the dead row was first captured from (its
        /// stored `Referer`), when known — the other acceptable site. A
        /// missing field (an older app) leaves only `origin`.
        #[serde(default)]
        referrer_origin: Option<String>,
        /// Unix epoch milliseconds after which the extension drops the entry.
        #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
        expires_at_ms: i64,
    },
    /// Ask the extension for a fresh cookie header for a URL that is still
    /// good but whose session expired. Answered by
    /// [`Inbound::CredentialsRefreshed`] carrying the same `token`.
    #[serde(rename_all = "camelCase")]
    RefreshCredentials {
        token: String,
        #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
        download_id: i64,
        url: String,
    },
    /// The app could not fetch a download the browser handed it (the host
    /// answered 401 / 403 / 410, or served a page in place of the file), and
    /// its own recoveries are spent. Ask the extension to start `url` in the
    /// browser instead, which has the session, the TLS fingerprint and the
    /// page context the app's client lacks.
    ///
    /// Fire-and-forget: there is no reply. The extension lets the resulting
    /// download through without capturing it again.
    #[serde(rename_all = "camelCase")]
    DownloadInBrowser {
        #[cfg_attr(feature = "ts-rs-export", ts(type = "number"))]
        download_id: i64,
        url: String,
    },
    /// Ask the extension to list a TeraBox share in the browser's session.
    /// Answered by [`Inbound::ShareListed`] carrying the same `token`.
    #[serde(rename_all = "camelCase")]
    ListShare {
        token: String,
        /// The share page. A `path` parameter names the folder to start in.
        url: String,
        /// Only this file is wanted, from that one folder (a link refresh).
        file_id: Option<String>,
    },
}

impl Outbound {
    /// True for a frame the app pushes on its own, false for the one reply
    /// every forwarded [`Inbound`] frame gets.
    ///
    /// The extension matches replies to requests purely by order, so both
    /// ends must agree on this split. The native host uses it to count the
    /// replies the app still owes; the extension's `UNSOLICITED_TYPES`
    /// (`extension/src/background/native-bridge.ts`) must list exactly these
    /// variants. `Settings` is deliberately absent: it is the reply to
    /// `SetSettings` / `GetSettings`.
    pub fn is_unsolicited(&self) -> bool {
        matches!(
            self,
            Outbound::SettingsChanged { .. }
                | Outbound::HandoffDecision { .. }
                | Outbound::ExtensionUpdated { .. }
                | Outbound::ArmRefresh { .. }
                | Outbound::RefreshCredentials { .. }
                | Outbound::DownloadInBrowser { .. }
                | Outbound::ListShare { .. }
        )
    }
}

/// The well-known Native Messaging host name registered under
/// `HKCU\Software\<browser>\NativeMessagingHosts\com.unduhin.host`.
/// The installer registers these registry hooks; the NSIS hook wires them.
pub const HOST_NAME: &str = "com.unduhin.host";

/// Dev-time extension ID baked into the manifest's `key` field. Production
/// releases stamp the Web Store ID into `com.unduhin.host.json`'s
/// `allowed_origins` at build time (see `extension/native-host/README.md`).
/// Source of truth so the extension's `key` and the host manifest cannot
/// drift.
pub const ALLOWED_DEV_EXTENSION_ID: &str = "blbgjagjodpiiclpecohlfhebgddkejn";

#[cfg(test)]
mod tests {
    use super::*;

    /// Round-trip a value through serde_json and back; assert equality and
    /// return the pretty-printed JSON so the calling test can also assert
    /// against an expected wire shape.
    fn roundtrip<T>(value: &T) -> String
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string_pretty(value).expect("serialize");
        let back: T = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(value, &back, "round-trip mismatch");
        json
    }

    fn sample_job() -> DownloadJob {
        DownloadJob {
            final_url: "https://cdn.example.com/file.zip".into(),
            original_url: "https://example.com/download".into(),
            referrer: Some("https://example.com/page".into()),
            filename: Some("file.zip".into()),
            mime: Some("application/zip".into()),
            size: Some(123_456),
            cookie_header: Some("session=abc; csrf=xyz".into()),
            user_agent: Some("Mozilla/5.0 (X11)".into()),
            request_headers: vec![RequestHeader {
                name: "Accept".into(),
                value: "*/*".into(),
            }],
            tab_id: Some(7),
            page_url: Some("https://example.com/page".into()),
        }
    }

    #[test]
    fn ping_pong_roundtrip() {
        let s = roundtrip(&Inbound::Ping);
        assert!(s.contains("\"type\": \"ping\""));
        let s = roundtrip(&Outbound::Pong);
        assert!(s.contains("\"type\": \"pong\""));
    }

    #[test]
    fn download_roundtrip() {
        let msg = Inbound::Download { job: sample_job() };
        let s = roundtrip(&msg);
        // camelCase confirms `serde(rename_all = "camelCase")` is in effect.
        assert!(s.contains("\"finalUrl\""));
        assert!(s.contains("\"cookieHeader\""));
        assert!(s.contains("\"requestHeaders\""));
    }

    #[test]
    fn download_media_roundtrip() {
        let msg = Inbound::DownloadMedia {
            stream: MediaStream {
                kind: MediaKind::Hls,
                manifest_url: "https://example.com/master.m3u8".into(),
                page_url: Some("https://example.com/watch".into()),
                tab_id: Some(11),
                suggested_filename: Some("episode-1".into()),
                referrer: None,
                user_agent: None,
                cookie_header: None,
                request_headers: vec![],
            },
        };
        let s = roundtrip(&msg);
        assert!(s.contains("\"type\": \"downloadMedia\""));
        assert!(s.contains("\"kind\": \"hls\""));
        assert!(s.contains("\"manifestUrl\""));
    }

    #[test]
    fn download_torrent_roundtrip() {
        let msg = Inbound::DownloadTorrent {
            job: TorrentJob {
                magnet: Some("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".into()),
                torrent_file_b64: None,
                page_url: Some("https://tracker.example/details".into()),
                tab_id: Some(9),
                suggested_filename: Some("ubuntu.iso".into()),
            },
        };
        let s = roundtrip(&msg);
        // Tagged `type` + camelCase confirm the serde attrs are in effect.
        assert!(s.contains("\"type\": \"downloadTorrent\""));
        assert!(s.contains("\"torrentFileB64\""));
        assert!(s.contains("\"pageUrl\""));
        assert!(s.contains("\"suggestedFilename\""));
    }

    #[test]
    fn download_torrent_file_roundtrip() {
        // The `.torrent`-bytes variant: magnet is None, b64 carries the
        // metainfo. The handler decides which arm based on which field is
        // populated.
        let msg = Inbound::DownloadTorrent {
            job: TorrentJob {
                magnet: None,
                torrent_file_b64: Some("ZDg6YW5ub3VuY2U=".into()),
                page_url: None,
                tab_id: None,
                suggested_filename: Some("thing".into()),
            },
        };
        let s = roundtrip(&msg);
        assert!(s.contains("\"type\": \"downloadTorrent\""));
        assert!(s.contains("\"magnet\": null"));
        assert!(s.contains("\"torrentFileB64\": \"ZDg6YW5ub3VuY2U=\""));
    }

    #[test]
    fn status_request_roundtrip() {
        let s = roundtrip(&Inbound::Status);
        assert!(s.contains("\"type\": \"status\""));
    }

    #[test]
    fn probe_media_roundtrip() {
        let msg = Inbound::ProbeMedia {
            url: "https://cdn.example.com/master.m3u8".into(),
            referrer: Some("https://example.com/watch".into()),
        };
        let s = roundtrip(&msg);
        assert!(s.contains("\"type\": \"probeMedia\""));
        assert!(s.contains("\"url\": \"https://cdn.example.com/master.m3u8\""));
        assert!(s.contains("\"referrer\": \"https://example.com/watch\""));
    }

    #[test]
    fn media_formats_roundtrip() {
        let msg = Outbound::MediaFormats {
            formats: vec![MediaFormat {
                url: "https://cdn.example.com/1080.m3u8".into(),
                height: Some(1080),
                resolution: Some("1920x1080".into()),
                bandwidth: Some(6_000_000),
                filesize_bytes: Some(4_500_000_000),
                duration_secs: Some(6_000),
                fps: Some(30),
                vcodec: Some("avc1.640028".into()),
                acodec: Some("mp4a.40.2".into()),
            }],
        };
        let s = roundtrip(&msg);
        assert!(s.contains("\"type\": \"mediaFormats\""));
        assert!(s.contains("\"height\": 1080"));
        assert!(s.contains("\"bandwidth\": 6000000"));
        assert!(s.contains("\"filesizeBytes\": 4500000000"));
        assert!(s.contains("\"durationSecs\": 6000"));
        assert!(s.contains("\"fps\": 30"));
        assert!(s.contains("\"vcodec\": \"avc1.640028\""));
        // No `label` field — that stays computed on the TS side.
        assert!(!s.contains("\"label\""));
    }

    #[test]
    fn ack_roundtrip() {
        let s = roundtrip(&Outbound::Ack { id: 42 });
        assert!(s.contains("\"type\": \"ack\""));
        assert!(s.contains("\"id\": 42"));
    }

    #[test]
    fn extension_updated_roundtrip() {
        let s = roundtrip(&Outbound::ExtensionUpdated {
            version: "1.2.3".into(),
        });
        assert!(s.contains("\"type\": \"extensionUpdated\""));
        assert!(s.contains("\"version\": \"1.2.3\""));
    }

    #[test]
    fn status_response_roundtrip() {
        let msg = Outbound::Status {
            downloads: vec![StatusEntry {
                id: 1,
                url: "https://example.com/a.zip".into(),
                filename: "a.zip".into(),
                status: "active".into(),
                total_bytes: Some(1024),
                downloaded_bytes: 256,
            }],
        };
        let s = roundtrip(&msg);
        assert!(s.contains("\"type\": \"status\""));
        assert!(s.contains("\"totalBytes\""));
        assert!(s.contains("\"downloadedBytes\""));
    }

    #[test]
    fn error_roundtrip() {
        let s = roundtrip(&Outbound::Error {
            message: "Unduhin not running".into(),
        });
        assert!(s.contains("\"type\": \"error\""));
        assert!(s.contains("\"message\""));
    }

    #[test]
    fn get_settings_roundtrip() {
        let s = roundtrip(&Inbound::GetSettings);
        assert!(s.contains("\"type\": \"getSettings\""));
    }

    #[test]
    fn set_settings_roundtrip_with_sparse_patch() {
        let patch = SettingsPatch {
            mode: Some(HandoffMode::AskFirst),
            install_context_menu: Some(false),
            ..Default::default()
        };
        let msg = Inbound::SetSettings { patch };
        let s = roundtrip(&msg);
        assert!(s.contains("\"type\": \"setSettings\""));
        // The bare flat fields land at the JSON top level under "patch".
        assert!(s.contains("\"mode\": \"ask-first\""));
        assert!(s.contains("\"installContextMenu\": false"));
        // Untouched optional fields serialize as `null` (serde default
        // for Option). The extension's `applyServerSettings` ignores
        // null branches via `Option<T>::is_some`-style guards.
        assert!(s.contains("\"enabled\": null"));
    }

    #[test]
    fn settings_outbound_roundtrip() {
        let full = ExtensionSettings::defaults();
        let s = roundtrip(&Outbound::Settings { full: full.clone() });
        assert!(s.contains("\"type\": \"settings\""));
        assert!(s.contains("\"mode\": \"catch-all\""));
        assert!(s.contains("\"hideShelf\": true"));
        assert!(s.contains("\"forwardCookies\": true"));
        let s = roundtrip(&Outbound::SettingsChanged { full });
        assert!(s.contains("\"type\": \"settingsChanged\""));
    }

    #[test]
    fn ask_handoff_roundtrip() {
        let msg = Inbound::AskHandoff {
            id: "01HXYZ".into(),
            job: sample_job(),
        };
        let s = roundtrip(&msg);
        assert!(s.contains("\"type\": \"askHandoff\""));
        assert!(s.contains("\"id\": \"01HXYZ\""));
        assert!(s.contains("\"finalUrl\""));
    }

    #[test]
    fn handoff_decision_roundtrip() {
        let s = roundtrip(&Outbound::HandoffDecision {
            id: "01HXYZ".into(),
            decision: HandoffDecision::Capture,
        });
        assert!(s.contains("\"type\": \"handoffDecision\""));
        assert!(s.contains("\"decision\": \"capture\""));
        let s = roundtrip(&Outbound::HandoffDecision {
            id: "01HXYZ".into(),
            decision: HandoffDecision::Passthrough,
        });
        assert!(s.contains("\"decision\": \"passthrough\""));
    }

    #[test]
    fn rule_metrics_roundtrip() {
        let msg = Inbound::RuleMetrics {
            metrics: vec![
                RuleMetric {
                    pattern: "*.example.com".into(),
                    match_count: 7,
                    last_match_at: Some(1_700_000_000_000),
                },
                RuleMetric {
                    pattern: "files.example.com".into(),
                    match_count: 0,
                    last_match_at: None,
                },
            ],
        };
        let s = roundtrip(&msg);
        assert!(s.contains("\"type\": \"ruleMetrics\""));
        assert!(s.contains("\"matchCount\": 7"));
        assert!(s.contains("\"lastMatchAt\": null"));
    }

    #[test]
    fn host_rule_roundtrip() {
        let value = HostRule {
            pattern: "*.example.com".into(),
            added_at: 1_700_000_000_000,
        };
        let s = roundtrip(&value);
        assert!(s.contains("\"pattern\""));
        assert!(s.contains("\"addedAt\""));
    }

    #[test]
    fn extension_settings_apply_patches_in_place() {
        let mut settings = ExtensionSettings::defaults();
        settings.apply(SettingsPatch {
            mode: Some(HandoffMode::Passthrough),
            min_size_mb: Some(50),
            file_types: Some(vec!["zip".into(), "mkv".into()]),
            ..Default::default()
        });
        assert_eq!(settings.mode, HandoffMode::Passthrough);
        assert_eq!(settings.min_size_mb, 50);
        assert_eq!(settings.file_types, vec!["zip", "mkv"]);
        // Unset patch field stays at default.
        assert!(settings.enabled);
        assert!(settings.install_context_menu);
    }

    #[test]
    fn parses_fixture_download() {
        // Mirrors what the extension sends on `chrome.downloads.onDeterminingFilename`.
        let raw = r#"{
            "type": "download",
            "job": {
                "finalUrl": "https://cdn.example.com/x.zip",
                "originalUrl": "https://example.com/x.zip",
                "referrer": null,
                "filename": "x.zip",
                "mime": "application/zip",
                "size": 100,
                "cookieHeader": "a=b",
                "userAgent": "ua",
                "requestHeaders": [{"name": "Accept", "value": "*/*"}],
                "tabId": 1,
                "pageUrl": "https://example.com/"
            }
        }"#;
        let parsed: Inbound = serde_json::from_str(raw).expect("parse");
        match parsed {
            Inbound::Download { job } => {
                assert_eq!(job.final_url, "https://cdn.example.com/x.zip");
                assert_eq!(job.cookie_header.as_deref(), Some("a=b"));
                assert_eq!(job.request_headers.len(), 1);
            }
            other => panic!("expected Download, got {other:?}"),
        }
    }

    /// One instance of every `Outbound` variant, for the reply/push split
    /// test. The match forces this list to grow with the enum.
    fn every_outbound() -> Vec<Outbound> {
        let all = vec![
            Outbound::Pong,
            Outbound::Ack { id: 1 },
            Outbound::Status { downloads: vec![] },
            Outbound::Error {
                message: "x".into(),
            },
            Outbound::Settings {
                full: ExtensionSettings::defaults(),
            },
            Outbound::SettingsChanged {
                full: ExtensionSettings::defaults(),
            },
            Outbound::HandoffDecision {
                id: "a".into(),
                decision: HandoffDecision::Capture,
            },
            Outbound::ExtensionUpdated {
                version: "1.0.0".into(),
            },
            Outbound::MediaFormats { formats: vec![] },
            Outbound::ArmRefresh {
                download_id: 1,
                filename: None,
                size_bytes: None,
                origin: None,
                referrer_origin: None,
                expires_at_ms: 0,
            },
            Outbound::RefreshCredentials {
                token: "t".into(),
                download_id: 1,
                url: "https://example.com/".into(),
            },
            Outbound::DownloadInBrowser {
                download_id: 1,
                url: "https://example.com/".into(),
            },
            Outbound::ListShare {
                token: "t".into(),
                url: "https://example.com/".into(),
                file_id: None,
            },
        ];
        for msg in &all {
            match msg {
                Outbound::Pong
                | Outbound::Ack { .. }
                | Outbound::Status { .. }
                | Outbound::Error { .. }
                | Outbound::Settings { .. }
                | Outbound::SettingsChanged { .. }
                | Outbound::HandoffDecision { .. }
                | Outbound::ExtensionUpdated { .. }
                | Outbound::MediaFormats { .. }
                | Outbound::ArmRefresh { .. }
                | Outbound::RefreshCredentials { .. }
                | Outbound::DownloadInBrowser { .. }
                | Outbound::ListShare { .. } => {}
            }
        }
        all
    }

    fn wire_type(msg: &Outbound) -> String {
        serde_json::to_value(msg).unwrap()["type"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// `Settings` answers `SetSettings`, so it must count as a reply. The
    /// extension once filed it as a push, which left the `setSettings` waiter
    /// at the head of its reply queue forever and shifted every later reply
    /// onto the wrong request.
    #[test]
    fn settings_is_a_reply_not_a_push() {
        assert!(!Outbound::Settings {
            full: ExtensionSettings::defaults()
        }
        .is_unsolicited());
    }

    /// The extension's `UNSOLICITED_TYPES` and `Outbound::is_unsolicited`
    /// must name the same frames, or the host and the extension disagree
    /// about which frames answer a request.
    #[test]
    fn extension_unsolicited_types_match_is_unsolicited() {
        let src = include_str!("../../../extension/src/background/native-bridge.ts");
        let start = src
            .find("UNSOLICITED_TYPES")
            .expect("UNSOLICITED_TYPES in native-bridge.ts");
        let body = &src[start..];
        let body = &body[body.find("([").expect("set literal") + 2..];
        let body = &body[..body.find("])").expect("end of set literal")];
        let mut from_ts: Vec<String> = body
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with('"'))
            .map(|l| l.trim_end_matches(',').trim_matches('"').to_string())
            .collect();
        from_ts.sort();

        let mut from_rust: Vec<String> = every_outbound()
            .iter()
            .filter(|m| m.is_unsolicited())
            .map(wire_type)
            .collect();
        from_rust.sort();

        assert_eq!(from_ts, from_rust);
    }
}
