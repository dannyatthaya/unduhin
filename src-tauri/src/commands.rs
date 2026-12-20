//! Thin `#[tauri::command]` wrappers around [`unduhin_core::Core`].
//!
//! Each command translates serializable input into the typed `Core` API
//! and serializes the result back. No download or queue logic lives
//! here — that's all in `unduhin-core`.

use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use tauri::State;

use unduhin_core::{
    tooling::{Tool, ToolStatus},
    wire::{DownloadJob, ExtensionSettings, HandoffDecision, RuleMetric, SettingsPatch},
    ytdlp::{MediaInfo, ProbeResult},
    AddDownload, Category, CategoryId, CategorySelector, Core, DownloadFilter, DownloadId,
    DownloadKind, DownloadRecord, DownloadSource, NewCategory, NewSchedule, QuietHoursState,
    RefreshOutcome, Schedule, ScheduleId, SettingValue, Status, TorrentMeta,
};

use crate::error::{CommandError, CommandResult};
use crate::window::ConfirmOnQuitBridge;

#[derive(Debug, Deserialize)]
pub struct AddDownloadInput {
    pub url: String,
    pub filename: Option<String>,
    /// Exact output path, used verbatim (the file for HTTP / media, the
    /// content folder for a torrent).
    pub output_path: Option<String>,
    /// Folder picked in an add dialog. The file name is still derived and
    /// de-duplicated inside it, and a torrent gets its own subfolder there.
    #[serde(default)]
    pub output_dir: Option<String>,
    pub category_id: Option<i64>,
    pub category_name: Option<String>,
    pub priority: Option<i64>,
    pub segments: Option<u32>,
    /// Present when the frontend probed the URL with yt-dlp first and
    /// the user picked a format in the media dialog.
    pub media_info: Option<MediaInfo>,
    /// Captured browser request headers — populated by native
    /// host hand-offs. Frontend Add URL paths leave this `None`.
    pub headers: Option<Vec<(String, String)>>,
    /// Which backend should run the download. Omitted (or `Http`) for the
    /// direct-file / media paths; the torrent path (P4) sends `Torrent`
    /// together with `torrent`. Defaults to `Http`.
    #[serde(default)]
    pub kind: DownloadKind,
    /// Torrent state when `kind == Torrent` — the resolved `info_hash`,
    /// source, and the user's file selection from the add-time picker.
    #[serde(default)]
    pub torrent: Option<TorrentMeta>,
}

#[derive(Debug, Deserialize, Default)]
pub struct DownloadFilterInput {
    pub status: Option<String>,
    pub category_id: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AppInfo {
    pub version: &'static str,
    pub name: &'static str,
    pub git_sha: &'static str,
    pub build_timestamp: &'static str,
    /// `"stable"` or `"beta"` — read from the persisted setting at call time
    /// rather than baked in, so the About page reflects user choices live.
    pub channel: String,
    /// Result of OS detection — e.g. `"Windows 11 · x64 · 22631.3593"`.
    pub os: String,
}

#[tauri::command]
pub async fn app_info(core: State<'_, Core>) -> CommandResult<AppInfo> {
    let info = unduhin_core::build_info::build_info();
    let channel = core
        .get_setting(unduhin_core::settings_keys::UPDATE_CHANNEL)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| "stable".into());
    Ok(AppInfo {
        version: info.version,
        name: "Unduhin",
        git_sha: info.git_sha,
        build_timestamp: info.build_timestamp,
        channel,
        os: crate::os_summary(),
    })
}

#[derive(Debug, Serialize)]
pub struct UpdateCheckResult {
    pub status: &'static str, // "up_to_date" | "update_available" | "error"
    pub available_version: Option<String>,
    pub notes: Option<String>,
    pub checked_at: String,
}

/// Records the timestamp + outcome of an update check the frontend just
/// performed. The actual HTTP fetch happens on the JS side via the Tauri
/// updater plugin so we don't duplicate retry/signature logic — this
/// command just persists the result so the About page can show
/// "last checked N minutes ago" after a reload.
#[tauri::command]
pub async fn record_update_check(
    core: State<'_, Core>,
    status: String,
    available_version: Option<String>,
    notes: Option<String>,
) -> CommandResult<()> {
    use unduhin_core::{settings_keys, SettingValue};
    let normalized = match status.as_str() {
        "up_to_date" | "update_available" | "error" => status,
        other => {
            return Err(CommandError {
                message: format!("invalid update-check status: {other}"),
            })
        }
    };
    core.set_setting(
        settings_keys::LAST_UPDATE_CHECK_RESULT,
        SettingValue::from_string(normalized.clone()),
    )
    .await?;
    core.set_setting(
        settings_keys::LAST_UPDATE_CHECK_AT,
        SettingValue::from_string(chrono::Utc::now().to_rfc3339()),
    )
    .await?;
    let _ = (available_version, notes); // reserved for future schema extension
    Ok(())
}

/// Frontend → Rust answer for an active confirm-on-quit prompt. The
/// `request_id` identifies which pending close decision this answer
/// resolves; unknown ids are tolerated (a late click after the timeout
/// shouldn't error in the UI).
#[tauri::command]
pub fn confirm_quit_response(
    bridge: State<'_, ConfirmOnQuitBridge>,
    request_id: u32,
    allow: bool,
) -> CommandResult<()> {
    bridge.respond(request_id, allow);
    Ok(())
}

/// Trigger a graceful app exit. Used by the tray menu's *Quit* item and
/// any future "force quit" affordance. Bypasses the close-behavior
/// policy — when the user explicitly asks to quit, they mean it.
#[tauri::command]
pub fn quit_app(app: tauri::AppHandle) -> CommandResult<()> {
    app.exit(0);
    Ok(())
}

/// Path to the rotating log directory, or `null` when logging hasn't been
/// initialized (tests, headless smoke).
#[tauri::command]
pub fn get_logs_dir() -> Option<String> {
    unduhin_core::logging::logs_dir().map(|p| p.to_string_lossy().into_owned())
}

/// Bytes sitting in yt-dlp scratch directories that no download still
/// owns. Drives the "you'll free about this much" figure on the
/// Settings → General → *Clear temporary data* row.
#[tauri::command]
pub async fn get_temporary_data_size(core: State<'_, Core>) -> CommandResult<u64> {
    Ok(core.temporary_data_size().await?)
}

/// Delete orphaned yt-dlp scratch directories. Scratch belonging to a
/// download that still exists is kept — a paused row resumes from it.
#[tauri::command]
pub async fn clear_temporary_data(
    core: State<'_, Core>,
) -> CommandResult<unduhin_core::TemporaryDataCleanup> {
    Ok(core.clear_temporary_data().await?)
}

#[derive(Debug, Serialize)]
pub struct DiskInfo {
    pub drive: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

/// Split a path into components normalized for comparison.
///
/// Windows path comparison is case-insensitive, so `C:\` must match a
/// target of `c:\users\x`. Unix is case-sensitive, and APFS can be
/// formatted either way, so the exact form is the safe choice there.
fn normalized_components(path: &std::path::Path) -> Vec<String> {
    path.components()
        .map(|c| {
            let s = c.as_os_str().to_string_lossy().into_owned();
            if cfg!(windows) {
                s.to_ascii_lowercase()
            } else {
                s
            }
        })
        .collect()
}

/// Index of the mount point that hosts `target`: the one whose path is the
/// longest component-wise prefix of it.
///
/// Longest wins because mount points nest. On macOS an external disk at
/// `/Volumes/Media` and the root `/` are both prefixes of
/// `/Volumes/Media/movies`, and only the deeper one reports the free space
/// that actually constrains the download. Modern APFS makes this the
/// common case rather than an edge case: `$HOME` lives on a different
/// volume from the read-only system root.
///
/// Comparison is component-wise, never string-wise, so `/Volumes/Media`
/// does not match a target under `/Volumes/MediaBackup`.
///
/// Pure and free of `sysinfo` so it can be tested without real hardware —
/// which matters because nobody on this project can run the app on a Mac.
fn index_of_hosting_mount(
    target: &std::path::Path,
    mounts: &[std::path::PathBuf],
) -> Option<usize> {
    let target_parts = normalized_components(target);
    mounts
        .iter()
        .enumerate()
        .filter_map(|(i, mount)| {
            let mount_parts = normalized_components(mount);
            let fits = mount_parts.len() <= target_parts.len()
                && target_parts[..mount_parts.len()] == mount_parts[..];
            fits.then_some((i, mount_parts.len()))
        })
        .max_by_key(|&(_, depth)| depth)
        .map(|(i, _)| i)
}

/// Free / total bytes for the volume that hosts the configured
/// `default_output_path`, falling back to the user's home directory.
#[tauri::command]
pub async fn get_disk_info(core: State<'_, Core>) -> CommandResult<DiskInfo> {
    let configured = core
        .get_setting("default_output_path")
        .await
        .ok()
        .flatten()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .filter(|s| !s.is_empty());

    let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let root = if cfg!(windows) { "C:\\" } else { "/" };
    let target = configured
        .or_else(|| std::env::var(home_var).ok())
        .unwrap_or_else(|| root.to_string());
    let target_path = std::path::Path::new(&target);

    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mounts: Vec<std::path::PathBuf> = disks
        .iter()
        .map(|d| d.mount_point().to_path_buf())
        .collect();

    // No "first disk we can see" fallback. On a machine with several
    // volumes that reports a confidently wrong number, and a wrong free
    // -space figure is worse than an absent one.
    let idx = index_of_hosting_mount(target_path, &mounts).ok_or_else(|| CommandError {
        message: format!("could not resolve the volume hosting {target}"),
    })?;
    let disk = disks.get(idx).ok_or_else(|| CommandError {
        message: format!("could not resolve the volume hosting {target}"),
    })?;

    Ok(DiskInfo {
        // On Windows `mount_point()` is already `C:\`, so this reads the
        // same as the drive-letter form it replaces.
        drive: disk.mount_point().to_string_lossy().into_owned(),
        free_bytes: disk.available_space(),
        total_bytes: disk.total_space(),
    })
}

#[tauri::command]
pub async fn add_download(
    core: State<'_, Core>,
    input: AddDownloadInput,
) -> CommandResult<DownloadId> {
    // The `kind` column and the `torrent` blob must agree; trust either
    // signal so a caller that set only one still lands a torrent row.
    let is_torrent = input.kind == DownloadKind::Torrent || input.torrent.is_some();

    // For HTTP / media rows `url` must be a real URL. Torrent rows carry the
    // magnet URI (or a `file:`-wrapped `.torrent` path) in this field; magnets
    // parse fine, but a `.torrent` source may not, so for torrents we fall
    // back to synthesizing a magnet URL from the resolved info-hash. The
    // backend keys de-dup and the provisional name off `torrent.source`, not
    // this column, so the fallback is only a parseable placeholder.
    let url = match url::Url::parse(&input.url) {
        Ok(u) => u,
        Err(e) if is_torrent => {
            let hash = input
                .torrent
                .as_ref()
                .map(|t| t.info_hash.as_str())
                .filter(|h| !h.is_empty());
            match hash {
                Some(h) => url::Url::parse(&format!("magnet:?xt=urn:btih:{h}")).map_err(|e| {
                    CommandError {
                        message: format!("invalid torrent magnet placeholder: {e}"),
                    }
                })?,
                None => {
                    return Err(CommandError {
                        message: format!("invalid torrent input: {e}"),
                    })
                }
            }
        }
        Err(e) => {
            return Err(CommandError {
                message: format!("invalid URL: {e}"),
            })
        }
    };

    let category = match (input.category_id, input.category_name) {
        (Some(id), _) => Some(CategorySelector::Id(id)),
        (None, Some(name)) if !name.is_empty() => Some(CategorySelector::Name(name)),
        _ => None,
    };

    // `insert` re-normalizes the discriminator against the JSON blobs, but we
    // pass the explicit `kind` through so a torrent without a resolved blob
    // (shouldn't happen from the UI) still lands as `Torrent`.
    let kind = if is_torrent {
        DownloadKind::Torrent
    } else {
        input.kind
    };

    let id = core
        .add_download(AddDownload {
            url,
            filename: input.filename,
            output_path: input
                .output_path
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            output_dir: input
                .output_dir
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            category,
            priority: input.priority.unwrap_or(0),
            segments: input.segments,
            media_info: input.media_info,
            headers: input.headers,
            source: DownloadSource::Manual,
            kind,
            torrent: input.torrent,
        })
        .await?;
    Ok(id)
}

/// One file of a listed share. Same shape as [`TorrentMetadataFile`], so the
/// dialog's file picker serves both.
#[derive(Debug, Serialize)]
pub struct ShareFile {
    pub index: usize,
    pub path: String,
    pub length: u64,
}

/// What [`list_share`] found. A failure is an answer the dialog explains, not
/// an error to print.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ShareListResult {
    Listed {
        listing_id: String,
        files: Vec<ShareFile>,
    },
    Failed {
        reason: crate::pipe::share::ShareFailure,
    },
}

/// Take the waiting "open New download" request, if there is one.
#[tauri::command]
pub fn take_add_request() -> Option<crate::tray::AddRequest> {
    crate::tray::take_add_request()
}

/// List the files of a TeraBox share through the browser extension.
#[tauri::command]
pub async fn list_share(url: String) -> CommandResult<ShareListResult> {
    Ok(match crate::pipe::share::list(&url).await {
        Ok((listing_id, listing)) => ShareListResult::Listed {
            listing_id,
            files: listing
                .entries
                .iter()
                .enumerate()
                .map(|(index, entry)| ShareFile {
                    index,
                    path: entry.path.clone(),
                    length: entry.size.unwrap_or(0),
                })
                .collect(),
        },
        Err(reason) => ShareListResult::Failed { reason },
    })
}

/// Add the picked files of a listing from [`list_share`].
#[tauri::command]
pub async fn add_share_downloads(
    core: State<'_, Core>,
    listing_id: String,
    indices: Vec<usize>,
    output_dir: Option<String>,
    category_id: Option<i64>,
    segments: Option<u32>,
) -> CommandResult<crate::pipe::share::Added> {
    let options = crate::pipe::share::AddOptions {
        output_dir: output_dir.filter(|s| !s.is_empty()).map(PathBuf::from),
        category: category_id.map(CategorySelector::Id),
        segments,
    };
    crate::pipe::share::add(&core, &listing_id, &indices, &options)
        .await
        .ok_or_else(|| CommandError {
            message: "this file list is no longer available, fetch it again".into(),
        })
}

/// Start a download the extension captured in `ask-first` mode, applying the
/// choices the user made in the in-app config dialog.
///
/// Unlike the auto-capture pipe path (`Inbound::Download` → `handle_download`),
/// the extension does NOT initiate the download for `ask-first` — it just
/// hands the [`DownloadJob`] to the app and blocks the browser's own dialog.
/// The app owns the download from here so it can attach the user's category,
/// segment count, and output folder, which the wire `DownloadJob` can't carry.
///
/// The captured HTTP context (cookies / referer / user-agent / observed
/// headers) is folded in via [`unduhin_core::wire::headers_from_job`] — the
/// exact mapping the pipe path uses — so authenticated downloads keep working,
/// and the row is tagged `ExtensionPipe` like every other browser hand-off.
#[tauri::command]
pub async fn start_handoff_download(
    core: State<'_, Core>,
    handoff_id: String,
    filename: Option<String>,
    output_dir: Option<String>,
    category_id: Option<i64>,
    segments: Option<u32>,
) -> CommandResult<DownloadId> {
    // The job (cookies included) never left the backend; the dialog only
    // saw a redacted copy and hands back its id.
    let job: DownloadJob = crate::pipe::take_handoff(&handoff_id)
        .await
        .ok_or_else(|| CommandError {
            message: "this download is no longer available — click the link in the browser again"
                .into(),
        })?;
    let url = url::Url::parse(&job.final_url).map_err(|e| CommandError {
        message: format!("invalid URL: {e}"),
    })?;
    let headers = unduhin_core::wire::headers_from_job(&job);
    let category = category_id.map(CategorySelector::Id);
    // Kept for `rescue::note_capture`: the job is consumed piecemeal below.
    let captured = job.clone();

    let id = core
        .add_download(AddDownload {
            url,
            // An explicit override wins; otherwise fall back to the job's
            // captured filename hint (the engine still derives a name if both
            // are absent).
            filename: filename.filter(|s| !s.is_empty()).or(job.filename),
            // The dialog picks a folder; the name comes from the capture.
            output_path: None,
            output_dir: output_dir.filter(|s| !s.is_empty()).map(PathBuf::from),
            category,
            priority: 0,
            segments,
            media_info: None,
            headers: if headers.is_empty() {
                None
            } else {
                Some(headers)
            },
            source: DownloadSource::ExtensionPipe,
            kind: DownloadKind::Http,
            torrent: None,
        })
        .await?;
    crate::pipe::rescue::note_capture(id, &captured).await;
    Ok(id)
}

#[tauri::command]
pub async fn list_downloads(
    core: State<'_, Core>,
    filter: Option<DownloadFilterInput>,
) -> CommandResult<Vec<DownloadRecord>> {
    let filter = filter.unwrap_or_default();
    let status = filter
        .status
        .as_deref()
        .map(Status::from_str)
        .transpose()
        .map_err(CommandError::from)?;
    let rows = core
        .list_downloads(DownloadFilter {
            status,
            category_id: filter.category_id,
        })
        .await?;
    Ok(rows)
}

#[tauri::command]
pub async fn get_download(core: State<'_, Core>, id: DownloadId) -> CommandResult<DownloadRecord> {
    Ok(core.get_download(id).await?)
}

#[tauri::command]
pub async fn pause_download(core: State<'_, Core>, id: DownloadId) -> CommandResult<()> {
    Ok(core.pause(id).await?)
}

#[tauri::command]
pub async fn resume_download(core: State<'_, Core>, id: DownloadId) -> CommandResult<()> {
    Ok(core.resume(id).await?)
}

#[tauri::command]
pub async fn retry_download(core: State<'_, Core>, id: DownloadId) -> CommandResult<()> {
    // A manual retry is a new situation: let the next expired-link failure
    // have its one silent credential refresh again.
    crate::pipe::forget_credential_refresh(id).await;
    Ok(core.retry(id).await?)
}

/// Point a failed or paused download at a new URL and continue it.
///
/// The recovery path for an expired link, where [`retry_download`] cannot
/// help: retry re-queues the same dead URL with the same stale cookies and
/// fails identically.
///
/// `headers` carries the freshly captured browser context (Cookie, Referer,
/// User-Agent, and anything else observed). Pass `None` to keep the row
/// running on no headers at all — appropriate for a plain pasted URL that
/// needs no session.
///
/// Returns [`RefreshOutcome::SourceChanged`] **without changing anything**
/// when the replacement serves a different body than the partial file on
/// disk. The UI asks the user, then calls again with `force_restart: true`
/// to discard the partial and start over.
#[tauri::command]
pub async fn refresh_download_source(
    core: State<'_, Core>,
    id: DownloadId,
    url: String,
    headers: Option<Vec<(String, String)>>,
    force_restart: Option<bool>,
) -> CommandResult<RefreshOutcome> {
    crate::pipe::forget_credential_refresh(id).await;
    Ok(core
        .refresh_source(id, &url, headers, force_restart.unwrap_or(false))
        .await?)
}

/// How long the extension holds an armed refresh. Long enough for the user to
/// switch to the browser, find the page, log in again if needed, and click the
/// link. Short enough that a forgotten arm cannot silently swallow an
/// unrelated download later in the session.
const ARM_REFRESH_TTL_MS: i64 = 5 * 60 * 1000;

/// Tell the extension to fold the next matching capture into `id` instead of
/// creating a new row.
///
/// Called when the user opens the "Refresh link" dialog. The extension matches
/// on the row's file name and byte size, because an intercepted download
/// carries no tab or page URL to correlate on. Both are columns every row
/// already has, so this works on downloads that failed before the feature
/// shipped.
///
/// Best-effort: with no extension connected the push goes nowhere and the
/// dialog's paste field is the remaining path. That is why this returns the
/// deadline rather than an error — the dialog uses it to stop waiting.
#[tauri::command]
pub async fn arm_link_refresh(core: State<'_, Core>, id: DownloadId) -> CommandResult<i64> {
    // Full: the arm carries the page the row came from (its Referer).
    let record = core.get_download_full(id).await?;
    if record.kind != DownloadKind::Http {
        return Err(CommandError::from(format!(
            "only direct HTTP downloads can have their link refreshed (this row is {})",
            record.kind
        )));
    }
    let origin_of = |raw: &str| {
        raw.parse::<url::Url>()
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .map(|u| u.origin().ascii_serialization())
    };
    let origin = origin_of(&record.url);
    // The page the row was first captured from. With the dead URL's own
    // origin, these are the sites the extension accepts a refresh from.
    let referrer_origin = record.headers.as_ref().and_then(|hs| {
        hs.iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("referer"))
            .and_then(|(_, value)| origin_of(value))
    });
    let expires_at_ms = chrono::Utc::now().timestamp_millis() + ARM_REFRESH_TTL_MS;

    crate::pipe::broadcast_arm_refresh(
        id,
        Some(record.filename),
        record.total_bytes,
        origin,
        referrer_origin,
        expires_at_ms,
    )
    .await;
    Ok(expires_at_ms)
}

#[tauri::command]
pub async fn remove_download(
    core: State<'_, Core>,
    id: DownloadId,
    delete_data: Option<bool>,
) -> CommandResult<()> {
    Ok(core.remove(id, delete_data.unwrap_or(false)).await?)
}

#[tauri::command]
pub async fn set_priority(
    core: State<'_, Core>,
    id: DownloadId,
    priority: i64,
) -> CommandResult<()> {
    Ok(core.set_priority(id, priority).await?)
}

#[tauri::command]
pub async fn set_segments(core: State<'_, Core>, id: DownloadId, n: u32) -> CommandResult<()> {
    Ok(core.set_segments(id, n as usize).await?)
}

#[tauri::command]
pub async fn set_category(
    core: State<'_, Core>,
    id: DownloadId,
    category_id: Option<CategoryId>,
) -> CommandResult<()> {
    Ok(core.set_category(id, category_id).await?)
}

/// HEAD-probe `url` and return the engine's best-effort derived filename.
/// Returns `Ok(None)` when nothing usable could be derived. Used by the
/// Add download dialog to prefill the override field.
#[tauri::command]
pub async fn preview_filename(core: State<'_, Core>, url: String) -> CommandResult<Option<String>> {
    Ok(core.preview_filename(&url).await?)
}

// Pause / resume all

#[tauri::command]
pub async fn pause_all(core: State<'_, Core>) -> CommandResult<u32> {
    let rows = core.list_downloads(DownloadFilter::default()).await?;
    let mut n = 0u32;
    for r in rows {
        // Mirrors `Core::pause`'s allowed source states — `Muxing`
        // included, so "Pause all" genuinely pauses everything running.
        if matches!(r.status, Status::Queued | Status::Active | Status::Muxing)
            && core.pause(r.id).await.is_ok()
        {
            n += 1;
        }
    }
    Ok(n)
}

#[tauri::command]
pub async fn resume_all(core: State<'_, Core>) -> CommandResult<u32> {
    let rows = core
        .list_downloads(DownloadFilter {
            status: Some(Status::Paused),
            category_id: None,
        })
        .await?;
    let mut n = 0u32;
    for r in rows {
        if core.resume(r.id).await.is_ok() {
            n += 1;
        }
    }
    Ok(n)
}

// Categories

#[tauri::command]
pub async fn list_categories(core: State<'_, Core>) -> CommandResult<Vec<Category>> {
    Ok(core.list_categories().await?)
}

#[derive(Debug, Deserialize)]
pub struct NewCategoryInput {
    pub name: String,
    pub icon: Option<String>,
    pub default_output_path: Option<String>,
    pub extension_rules: Option<Vec<String>>,
    /// One of `unduhin_core::category::CATEGORY_COLORS`, or absent.
    #[serde(default)]
    pub color: Option<String>,
}

#[tauri::command]
pub async fn add_category(
    core: State<'_, Core>,
    input: NewCategoryInput,
) -> CommandResult<CategoryId> {
    Ok(core
        .add_category(NewCategory {
            name: input.name,
            icon: input.icon,
            default_output_path: input.default_output_path.map(PathBuf::from),
            extension_rules: input.extension_rules.unwrap_or_default(),
            color: input.color,
        })
        .await?)
}

#[tauri::command]
pub async fn update_category(
    core: State<'_, Core>,
    id: CategoryId,
    input: NewCategoryInput,
) -> CommandResult<()> {
    Ok(core
        .update_category(
            id,
            NewCategory {
                name: input.name,
                icon: input.icon,
                default_output_path: input.default_output_path.map(PathBuf::from),
                extension_rules: input.extension_rules.unwrap_or_default(),
                color: input.color,
            },
        )
        .await?)
}

#[tauri::command]
pub async fn remove_category(core: State<'_, Core>, id: CategoryId) -> CommandResult<()> {
    Ok(core.remove_category(id).await?)
}

#[tauri::command]
pub async fn set_category_order(core: State<'_, Core>, ids: Vec<CategoryId>) -> CommandResult<()> {
    Ok(core.set_category_order(ids).await?)
}

// Settings

#[tauri::command]
pub async fn get_settings(
    core: State<'_, Core>,
) -> CommandResult<std::collections::HashMap<String, SettingValue>> {
    Ok(core.all_settings().await?)
}

#[tauri::command]
pub async fn get_setting(
    core: State<'_, Core>,
    key: String,
) -> CommandResult<Option<SettingValue>> {
    Ok(core.get_setting(&key).await?)
}

#[derive(Debug, Deserialize)]
pub struct SetSettingInput {
    pub key: String,
    pub value: serde_json::Value,
}

#[tauri::command]
pub async fn set_setting(core: State<'_, Core>, input: SetSettingInput) -> CommandResult<()> {
    core.set_setting(&input.key, SettingValue(input.value))
        .await?;
    Ok(())
}

// Media (yt-dlp / ffmpeg)

/// Probe a URL with the installed yt-dlp. Returns `Ok(Some(_))` when yt-dlp
/// recognizes the URL as media, and `Ok(None)` when it can't be handled as
/// media — in which case the AddUrlDialog falls through to the direct-file
/// engine path. `Ok(None)` covers: unsupported URLs, probe timeouts, and an
/// opaque non-zero yt-dlp exit (`Process`) such as a Google Drive
/// quota/permission page — those are ordinary files that should just
/// download. Genuinely actionable problems (`NotInstalled`, `FfmpegMissing`,
/// `Drm`, `BotChallenge`, sign-in `AuthRequired`, parse/IO) still propagate
/// so the frontend can show a guided banner — and so a recognized-media URL
/// is never silently downloaded as its HTML page.
#[tauri::command]
pub async fn probe_media_url(
    core: State<'_, Core>,
    url: String,
) -> CommandResult<Option<ProbeResult>> {
    use unduhin_core::ytdlp::YtdlpError;
    // Command signature stays exactly as-is (no `referrer` param) so the
    // Tauri binding / `tauri-bindings.ts` doesn't regenerate — `Core`
    // gained the parameter for the pipe-side `ProbeMedia` path (Phase 3),
    // but this desktop paste-a-URL dialog has no browser referrer to
    // source one from.
    match core.probe_media_url(&url, None).await {
        Ok(result) => Ok(Some(result)),
        Err(
            e @ (YtdlpError::Unsupported | YtdlpError::Timeout(_) | YtdlpError::Process { .. }),
        ) => {
            tracing::debug!(%url, error = %e, "probe_media_url: not media, falling back to HTTP engine");
            Ok(None)
        }
        Err(e) => Err(CommandError {
            message: e.to_string(),
        }),
    }
}

// Torrents (add-time metadata probe)

/// Input to [`fetch_torrent_metadata`] — mirrors the frontend `TorrentSource`
/// discriminant (`crates/core/src/download.rs::TorrentSource`, serde-tagged
/// `kind` snake_case). The dialog builds this from the user's magnet paste or
/// `.torrent` drop and asks for the file list before adding anything.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum TorrentMetadataInput {
    Magnet { uri: String },
    File { path: String },
    InfoHash { hash: String },
}

impl TorrentMetadataInput {
    fn into_torrent_input(self) -> torrent::TorrentInput {
        match self {
            TorrentMetadataInput::Magnet { uri } => torrent::TorrentInput::Magnet(uri),
            TorrentMetadataInput::File { path } => {
                torrent::TorrentInput::TorrentFile(PathBuf::from(path))
            }
            TorrentMetadataInput::InfoHash { hash } => torrent::TorrentInput::InfoHash(hash),
        }
    }
}

/// One file in a probed torrent. `index` is its position in the torrent's
/// file list — the value the add-time picker feeds back as a
/// `TorrentMeta.selected_files` entry.
#[derive(Debug, Serialize)]
pub struct TorrentMetadataFile {
    pub index: usize,
    pub path: String,
    pub length: u64,
}

/// Result of [`fetch_torrent_metadata`] — the resolved `info_hash`, display
/// name, and every file in torrent order. Mirrors the frontend's
/// `TorrentMetadataResult`.
#[derive(Debug, Serialize)]
pub struct TorrentMetadataResult {
    pub info_hash: String,
    pub name: String,
    pub files: Vec<TorrentMetadataFile>,
}

/// Probe a magnet / `.torrent` / infohash for its file list WITHOUT
/// downloading (librqbit `list_only`) — backs the add-time file picker.
///
/// This spins up a SHORT-LIVED librqbit session distinct from the queue's
/// process-wide download session (which lives in `unduhin-core` and is not
/// exposed here): a `list_only` probe binds an OS-assigned ephemeral port,
/// fetches metadata, and is dropped when the command returns. DHT is read
/// from the `torrent_enable_dht` setting (default on) so trackerless magnets
/// can resolve; UPnP is left off for the probe since no inbound peers are
/// needed. The facade bounds the probe with its own timeout
/// ([`torrent::DEFAULT_METADATA_TIMEOUT`]); on elapse this returns an error
/// the dialog surfaces as "couldn't fetch torrent metadata".
#[tauri::command]
pub async fn fetch_torrent_metadata(
    core: State<'_, Core>,
    input: TorrentMetadataInput,
) -> CommandResult<TorrentMetadataResult> {
    // Probe through the queue's SHARED process-wide session (in unduhin-core),
    // NOT a second librqbit session here: a second session starts a second
    // PersistentDht on the same persisted UDP port, which fails to bind
    // ("error initializing persistent DHT") and would starve the real download
    // of peers. `list_only` only probes — it doesn't disturb active downloads.
    let ti = input.into_torrent_input();
    let cancel = tokio_util::sync::CancellationToken::new();
    let meta = core
        .fetch_torrent_metadata(ti, cancel)
        .await
        .map_err(|e| CommandError {
            message: e.to_string(),
        })?;

    Ok(TorrentMetadataResult {
        info_hash: meta.info_hash,
        name: meta.name,
        files: meta
            .files
            .into_iter()
            .enumerate()
            .map(|(index, f)| TorrentMetadataFile {
                index,
                path: f.path,
                length: f.length,
            })
            .collect(),
    })
}

#[tauri::command]
pub async fn tool_status(core: State<'_, Core>, tool: Tool) -> CommandResult<ToolStatus> {
    Ok(core.tool_status(tool).await)
}

/// Kick off an install or update of the given tool. Progress and the
/// final outcome arrive on the `unduhin:event` channel as
/// `tool_install_progress` / `tool_install_completed` /
/// `tool_install_failed`. The command's return value is the post-install
/// status (also emitted as `tool_install_completed`).
#[tauri::command]
pub async fn install_tool(core: State<'_, Core>, tool: Tool) -> CommandResult<ToolStatus> {
    core.install_tool(tool).await.map_err(|e| CommandError {
        message: e.to_string(),
    })
}

// Schedules

#[tauri::command]
pub async fn list_schedules(core: State<'_, Core>) -> CommandResult<Vec<Schedule>> {
    Ok(core.list_schedules().await?)
}

#[tauri::command]
pub async fn add_schedule(core: State<'_, Core>, input: NewSchedule) -> CommandResult<ScheduleId> {
    Ok(core.add_schedule(input).await?)
}

#[tauri::command]
pub async fn update_schedule(
    core: State<'_, Core>,
    id: ScheduleId,
    input: NewSchedule,
) -> CommandResult<()> {
    Ok(core.update_schedule(id, input).await?)
}

#[tauri::command]
pub async fn remove_schedule(core: State<'_, Core>, id: ScheduleId) -> CommandResult<()> {
    Ok(core.remove_schedule(id).await?)
}

/// Snapshot of the global quiet-hours window. Returns `{ active: false,
/// until: null }` when no `quiet_hours` schedule currently covers the
/// caller's local clock. The frontend `useNotifications` composable uses
/// this as the suppression gate.
#[tauri::command]
pub async fn get_quiet_hours_state(core: State<'_, Core>) -> CommandResult<QuietHoursState> {
    Ok(core.quiet_hours_state().await)
}

// Extension settings round-trip

/// Return the cached extension settings the pipe server holds. Returns
/// the canonical defaults when no extension has pushed yet — matches
/// the extension's own `DEFAULT_SETTINGS` byte-for-byte, so the Browser
/// panel can render without waiting for the first push.
#[tauri::command]
pub async fn get_extension_settings(_core: State<'_, Core>) -> CommandResult<ExtensionSettings> {
    Ok(crate::pipe::cached_extension_settings()
        .await
        .unwrap_or_else(ExtensionSettings::defaults))
}

/// Apply a sparse patch to the cached extension settings and broadcast
/// the resulting full snapshot to every connected pipe client. The
/// extension's `applyServerSettings` writes through to
/// `chrome.storage.sync`, which fires `chrome.storage.onChanged` —
/// hot-applying the change across every consumer.
#[tauri::command]
pub async fn apply_extension_settings_patch(
    _core: State<'_, Core>,
    patch: SettingsPatch,
) -> CommandResult<ExtensionSettings> {
    let current = crate::pipe::cached_extension_settings()
        .await
        .unwrap_or_else(ExtensionSettings::defaults);
    let mut next = current;
    next.apply(patch);
    crate::pipe::store_extension_settings(next.clone()).await;
    crate::pipe::broadcast_settings_changed(next.clone()).await;
    Ok(next)
}

/// Latest per-rule metrics snapshot the pipe server cached from the
/// extension's `chrome.alarms` push. Returns an empty list until the
/// first push lands. The panel re-queries on every
/// `CoreEvent::RuleMetricsUpdated`.
#[tauri::command]
pub async fn get_rule_metrics(_core: State<'_, Core>) -> CommandResult<Vec<RuleMetric>> {
    Ok(crate::pipe::cached_rule_metrics().await)
}

/// Absolute path of the app-managed canonical unpacked-extension folder,
/// created on demand so the Settings → Browser "Open folder" affordance
/// never points at a missing directory. Users Load-unpacked this folder
/// once; `extension_sync` keeps its contents current on every launch.
#[tauri::command]
pub async fn extension_folder_path() -> CommandResult<String> {
    crate::extension_sync::canonical_dir()
        .map(|p| p.display().to_string())
        .map_err(|e| CommandError {
            message: format!("{e:#}"),
        })
}

/// Resolve a pending `ask-first` prompt — broadcast the user's choice
/// to every connected pipe client. The extension matches by `id` and
/// resumes the corresponding handoff decision. Unknown `id`s are
/// tolerated (a stale click after a port rebind shouldn't error).
#[tauri::command]
pub async fn respond_handoff(
    _core: State<'_, Core>,
    id: String,
    decision: HandoffDecision,
) -> CommandResult<()> {
    crate::pipe::broadcast_handoff_decision(id, decision).await;
    Ok(())
}

/// The user dismissed an `ask-first` prompt: drop the job held for it, and
/// with it the capture's cookies.
#[tauri::command]
pub async fn discard_handoff(handoff_id: String) -> CommandResult<()> {
    let _ = crate::pipe::take_handoff(&handoff_id).await;
    Ok(())
}

// Browser integration

#[derive(Debug, Serialize)]
pub struct BrowserIntegrationStatus {
    pub pipe: crate::browser_integration::PipeStatus,
    pub browsers: Vec<crate::browser_integration::BrowserStatus>,
    /// Last successful extension handoff timestamp, ISO-8601 UTC. `null`
    /// when no extension-sourced download has landed.
    pub last_handoff_at: Option<String>,
    /// Extension-sourced downloads added in the rolling last 7 days.
    pub handoffs_this_week: u64,
    /// Lifetime count of extension-sourced downloads.
    pub handoffs_total: u64,
}

/// Snapshot the Settings → Browser surface needs to render the top two
/// cards (Status + Browser extensions). Cheap — all of it is in-process
/// state or a handful of `RegOpenKeyExW` calls plus two `COUNT(*)`s on
/// the `downloads` table — so the composable can re-fetch on every
/// `pipe_listening` / `download_added` event without rate-limiting.
#[tauri::command]
pub async fn get_browser_integration_status(
    core: State<'_, Core>,
) -> CommandResult<BrowserIntegrationStatus> {
    let pool = core.pool();
    let week_cutoff = chrono::Utc::now() - chrono::Duration::days(7);
    let handoffs_total =
        unduhin_core::count_by_source(pool, DownloadSource::ExtensionPipe, None).await?;
    let handoffs_this_week =
        unduhin_core::count_by_source(pool, DownloadSource::ExtensionPipe, Some(week_cutoff))
            .await?;
    let last_handoff_at = unduhin_core::last_by_source(pool, DownloadSource::ExtensionPipe)
        .await?
        .map(|dt| dt.to_rfc3339());
    Ok(BrowserIntegrationStatus {
        pipe: crate::browser_integration::pipe_status(),
        browsers: crate::browser_integration::detect_installed_browsers(),
        last_handoff_at,
        handoffs_this_week,
        handoffs_total,
    })
}

#[derive(Debug, Serialize)]
pub struct PipeHandoffTest {
    /// Round-trip duration of the Ping → Pong exchange, in microseconds.
    pub round_trip_us: u128,
    /// The pipe path used for the test. Mirrors what
    /// `get_browser_integration_status().pipe.name` reports — surfaced
    /// here so the toast can echo the path without a second invoke.
    pub pipe: String,
}

/// Open a self-loopback to the in-app pipe server, send a framed
/// `Inbound::Ping`, and time how long it takes for the corresponding
/// `Outbound::Pong` to come back. Surfaced by the Settings → Browser
/// status card's "Test handoff" button — round-trip µs is rendered as
/// a toast so the user can sanity-check the bridge without leaving the
/// page.
#[tauri::command]
pub async fn test_pipe_handoff(_core: State<'_, Core>) -> CommandResult<PipeHandoffTest> {
    {
        use std::time::{Duration, Instant};
        use unduhin_core::wire::framing::{read_frame, write_frame};
        use unduhin_core::wire::{Inbound, Outbound};

        let name = crate::pipe::pipe_name();
        let (_, listening) = crate::pipe::listening_snapshot();
        if !listening {
            return Err(CommandError {
                message: "bridge server is not listening yet".into(),
            });
        }

        // A named pipe accepts one connection at a time per instance — the
        // server immediately creates a fresh server handle after each
        // accept, but on a hot start the client connect can race that
        // boundary. Retry briefly before giving up. A Unix socket has a
        // backlog and never hits this race, but one code path is simpler
        // than two and the retry costs nothing when the first try works.
        let mut client = None;
        let connect_deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < connect_deadline {
            match unduhin_core::wire::transport::connect(&name).await {
                Ok(c) => {
                    client = Some(c);
                    break;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
        let mut client = client.ok_or_else(|| CommandError {
            message: format!("could not connect to {name}"),
        })?;

        let start = Instant::now();
        let ping = serde_json::to_vec(&Inbound::Ping).map_err(|e| CommandError {
            message: format!("serialize ping: {e}"),
        })?;
        write_frame(&mut client, &ping)
            .await
            .map_err(|e| CommandError {
                message: format!("write ping: {e}"),
            })?;

        let frame =
            match tokio::time::timeout(Duration::from_secs(2), read_frame(&mut client)).await {
                Ok(Ok(Some(buf))) => buf,
                Ok(Ok(None)) => {
                    return Err(CommandError {
                        message: "pipe closed before pong arrived".into(),
                    })
                }
                Ok(Err(e)) => {
                    return Err(CommandError {
                        message: format!("read pong: {e}"),
                    })
                }
                Err(_) => {
                    return Err(CommandError {
                        message: "pong timed out after 2s".into(),
                    })
                }
            };
        let outbound: Outbound = serde_json::from_slice(&frame).map_err(|e| CommandError {
            message: format!("parse pong: {e}"),
        })?;
        if !matches!(outbound, Outbound::Pong) {
            return Err(CommandError {
                message: format!("expected pong, got {outbound:?}"),
            });
        }

        Ok(PipeHandoffTest {
            round_trip_us: start.elapsed().as_micros(),
            pipe: name,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::index_of_hosting_mount;
    use std::path::{Path, PathBuf};

    fn mounts(paths: &[&str]) -> Vec<PathBuf> {
        paths.iter().map(PathBuf::from).collect()
    }

    #[cfg(unix)]
    #[test]
    fn picks_the_deepest_matching_mount() {
        // The case that matters on macOS: an external volume nested under
        // the root. The naive "first disk" answer reports the boot volume's
        // free space for a download headed to the external drive.
        let m = mounts(&["/", "/Volumes/Media"]);
        assert_eq!(
            index_of_hosting_mount(Path::new("/Volumes/Media/movies"), &m),
            Some(1)
        );
        assert_eq!(
            index_of_hosting_mount(Path::new("/Users/danny/Downloads"), &m),
            Some(0)
        );
    }

    #[cfg(unix)]
    #[test]
    fn handles_the_apfs_firmlink_layout() {
        // Modern macOS splits the boot disk into a read-only system volume
        // and a data volume, so $HOME is genuinely not on `/`.
        let m = mounts(&["/", "/System/Volumes/Data"]);
        assert_eq!(
            index_of_hosting_mount(Path::new("/System/Volumes/Data/Users/danny"), &m),
            Some(1)
        );
        assert_eq!(index_of_hosting_mount(Path::new("/bin"), &m), Some(0));
    }

    #[cfg(unix)]
    #[test]
    fn matches_whole_components_not_string_prefixes() {
        // `/Volumes/Media` must not claim a path under
        // `/Volumes/MediaBackup`, which a `starts_with` on strings would.
        let m = mounts(&["/", "/Volumes/Media", "/Volumes/MediaBackup"]);
        assert_eq!(
            index_of_hosting_mount(Path::new("/Volumes/MediaBackup/x"), &m),
            Some(2)
        );
        assert_eq!(
            index_of_hosting_mount(Path::new("/Volumes/Media/x"), &m),
            Some(1)
        );
    }

    #[cfg(windows)]
    #[test]
    fn picks_the_right_drive_letter_ignoring_case() {
        let m = mounts(&["C:\\", "D:\\"]);
        assert_eq!(
            index_of_hosting_mount(Path::new("D:\\Downloads"), &m),
            Some(1)
        );
        assert_eq!(
            index_of_hosting_mount(Path::new("C:\\Users\\danny"), &m),
            Some(0)
        );
        // Windows paths compare case-insensitively.
        assert_eq!(
            index_of_hosting_mount(Path::new("d:\\downloads"), &m),
            Some(1)
        );
    }

    #[test]
    fn reports_nothing_when_no_mount_hosts_the_target() {
        // A UNC share or an unmounted volume has no local disk to report.
        // Returning None makes the caller surface an error rather than a
        // confidently wrong free-space figure.
        let m = mounts(&[if cfg!(windows) { "C:\\" } else { "/" }]);
        let orphan = if cfg!(windows) {
            r"\\server\share\file"
        } else {
            "relative/path"
        };
        assert_eq!(index_of_hosting_mount(Path::new(orphan), &m), None);
        assert_eq!(index_of_hosting_mount(Path::new("/x"), &[]), None);
    }
}
