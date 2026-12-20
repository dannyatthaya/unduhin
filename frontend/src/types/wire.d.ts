// AUTO-GENERATED FROM crates/core/src/wire.rs — DO NOT EDIT BY HAND.
// Run `cargo test -p unduhin-core --features ts-rs-export export_wire_types`
// to regenerate. Shape changes that aren't matched by a Rust-side change
// will fail CI via `git diff --exit-code`.

export type RequestHeader = { name: string, value: string, };

export type MediaKind = "hls" | "dash";

export type MediaStream = { kind: MediaKind, manifestUrl: string, pageUrl: string | null, tabId: number | null, suggestedFilename: string | null, referrer: string | null, userAgent: string | null, cookieHeader: string | null, requestHeaders: Array<RequestHeader>, };

export type MediaFormat = { url: string, height: number | null, resolution: string | null, bandwidth: number | null, 
/**
 * Transfer size in bytes. yt-dlp's exact `filesize` when it has one,
 * otherwise its own `filesize_approx` estimate. `None` when yt-dlp
 * reported neither — common for HLS, where no size is knowable
 * without walking every segment.
 */
filesizeBytes: number | null, 
/**
 * Length of the media in seconds, from yt-dlp's top-level
 * `duration`. The same value on every format of one probe: the
 * renditions of an adaptive stream are the same content at
 * different bitrates.
 */
durationSecs: number | null, fps: number | null, 
/**
 * Raw codec identifiers, exactly as yt-dlp reports them (e.g.
 * `avc1.640028`, `mp4a.40.2`). The extension maps these to short
 * names such as "H.264" — a mapping that must stay in one place,
 * and that place is the extension, because its own manifest parser
 * produces the same identifiers from an HLS `CODECS` attribute.
 */
vcodec: string | null, acodec: string | null, };

export type DownloadJob = { 
/**
 * URL after the browser followed redirects.
 */
finalUrl: string, 
/**
 * User-visible URL on the page that triggered the download.
 */
originalUrl: string, referrer: string | null, filename: string | null, mime: string | null, 
/**
 * File size in bytes. JSON-serialised as a `number` (not `bigint`)
 * — Chrome's native-messaging port serializes via JSON.stringify,
 * which throws on BigInt. JS's safe integer range (~9 PB) covers
 * every realistic file size.
 */
size: number | null, 
/**
 * Cookie value as Chrome would send it on a fresh GET to `final_url`.
 */
cookieHeader: string | null, userAgent: string | null, 
/**
 * Headers observed by the extension's webRequest cache for this URL.
 * Already filtered on the extension side; the native host still
 * re-applies its own drop-list defensively.
 */
requestHeaders: Array<RequestHeader>, tabId: number | null, pageUrl: string | null, };

export type TorrentJob = { 
/**
 * A `magnet:?xt=urn:btih:…` URI. Set when the user clicked a magnet
 * link.
 */
magnet: string | null, 
/**
 * Base64-encoded raw `.torrent` bytes. Set when the user downloaded
 * a `.torrent` file (the browser cannot pass a path). Size-limited
 * and validated on the native side before it touches disk.
 */
torrentFileB64: string | null, 
/**
 * User-visible URL on the page that triggered the capture.
 */
pageUrl: string | null, tabId: number | null, 
/**
 * Display-name hint (e.g. the `.torrent` link text). Only ever used
 * as the provisional `AddDownload.filename`, which the core run
 * through `sanitize_filename` — never as a path.
 */
suggestedFilename: string | null, };

export type StatusEntry = { id: number, url: string, filename: string, status: string, totalBytes: number | null, downloadedBytes: number, };

export type ShareEntry = { 
/**
 * The share's own id for the file. Stable across listings, unlike `url`.
 */
id: string, 
/**
 * Path inside the share, `/`-separated, file name last.
 */
path: string, size: number | null, 
/**
 * Direct link. Signed, and expires after a few hours.
 */
url: string, 
/**
 * Share page showing the file's folder. Sent as the `Referer`, and what
 * the app lists again when `url` expires.
 */
pageUrl: string, };

export type ShareError = "loginRequired" | "cookiesOff" | "passwordRequired" | "notFound" | "tooManyFiles" | "failed";

export type HandoffMode = "catch-all" | "ask-first" | "rules-only" | "passthrough";

export type HandoffDecision = "capture" | "passthrough";

export type HostRule = { pattern: string, 
/**
 * Milliseconds since the unix epoch. `0` marks rules migrated from
 * the legacy flat `string[]` shape — the UI renders that as
 * "added —" rather than guessing a date.
 */
addedAt: number, };

export type RuleMetric = { 
/**
 * The rule pattern. Matches the corresponding `HostRule.pattern`
 * in `blockedHosts` / `alwaysInterceptHosts`. The extension and
 * the panel join on this on the frontend.
 */
pattern: string, 
/**
 * Lifetime hit count for this pattern (since the user added it).
 * Resets to zero when the rule is deleted and recreated.
 */
matchCount: number, 
/**
 * Last hit timestamp, unix-epoch milliseconds. `None` if never
 * matched.
 */
lastMatchAt: number | null, };

export type ExtensionSettings = { enabled: boolean, nativeHostName: string, minSizeMb: number, extensionAllowlist: Array<string>, extensionBlocklist: Array<string>, blockedHosts: Array<HostRule>, alwaysInterceptHosts: Array<HostRule>, detectHls: boolean, detectDash: boolean, verboseLogging: boolean, mode: HandoffMode, installContextMenu: boolean, hideShelf: boolean, forwardCookies: boolean, fileTypes: Array<string>, };

export type SettingsPatch = { enabled: boolean | null, nativeHostName: string | null, minSizeMb: number | null, extensionAllowlist: Array<string> | null, extensionBlocklist: Array<string> | null, blockedHosts: Array<HostRule> | null, alwaysInterceptHosts: Array<HostRule> | null, detectHls: boolean | null, detectDash: boolean | null, verboseLogging: boolean | null, mode: HandoffMode | null, installContextMenu: boolean | null, hideShelf: boolean | null, forwardCookies: boolean | null, fileTypes: Array<string> | null, };

export type Inbound = { "type": "ping" } | { "type": "download", job: DownloadJob, } | { "type": "downloadMedia", stream: MediaStream, } | { "type": "probeMedia", url: string, referrer: string | null, } | { "type": "downloadTorrent", job: TorrentJob, } | { "type": "status" } | { "type": "getSettings" } | { "type": "setSettings", patch: SettingsPatch, } | { "type": "askHandoff", 
/**
 * Extension-generated correlation token. Echoed back on the
 * matching `HandoffDecision`. UUID-ish in practice; opaque to
 * the native side.
 */
id: string, job: DownloadJob, } | { "type": "ruleMetrics", metrics: Array<RuleMetric>, } | { "type": "refreshDownload", downloadId: number, job: DownloadJob, } | { "type": "credentialsRefreshed", token: string, downloadId: number, cookieHeader: string | null, userAgent: string | null, requestHeaders: Array<RequestHeader>, } | { "type": "shareListed", token: string, entries: Array<ShareEntry>, 
/**
 * Session cookies for the files' host.
 */
cookieHeader: string | null, userAgent: string | null, error: ShareError | null, } | { "type": "openShare", url: string, };

export type Outbound = { "type": "pong" } | { "type": "ack", id: number, } | { "type": "status", downloads: Array<StatusEntry>, } | { "type": "error", message: string, } | { "type": "settings", full: ExtensionSettings, } | { "type": "settingsChanged", full: ExtensionSettings, } | { "type": "handoffDecision", id: string, decision: HandoffDecision, } | { "type": "extensionUpdated", version: string, } | { "type": "mediaFormats", formats: Array<MediaFormat>, } | { "type": "armRefresh", downloadId: number, 
/**
 * File name to match against `chrome.downloads.DownloadItem`.
 */
filename: string | null, 
/**
 * Expected size in bytes. `None` when the row never learned one, in
 * which case the extension matches on the file name alone.
 */
sizeBytes: number | null, 
/**
 * Origin of the dead URL. Its site is one the capture may come from.
 */
origin: string | null, 
/**
 * Origin of the page the dead row was first captured from (its
 * stored `Referer`), when known — the other acceptable site. A
 * missing field (an older app) leaves only `origin`.
 */
referrerOrigin: string | null, 
/**
 * Unix epoch milliseconds after which the extension drops the entry.
 */
expiresAtMs: number, } | { "type": "refreshCredentials", token: string, downloadId: number, url: string, } | { "type": "downloadInBrowser", downloadId: number, url: string, } | { "type": "listShare", token: string, 
/**
 * The share page. A `path` parameter names the folder to start in.
 */
url: string, 
/**
 * Only this file is wanted, from that one folder (a link refresh).
 */
fileId: string | null, };

export const HOST_NAME = "com.unduhin.host" as const;
export const ALLOWED_DEV_EXTENSION_ID = "blbgjagjodpiiclpecohlfhebgddkejn" as const;
