//! TeraBox shares: ask the extension for the file list, hold it while the
//! user picks, add the picked files, and replace links that expire.
//!
//! The extension does the lookups in the browser's logged-in session (see
//! `extension/src/background/share-resolver.ts`). The links and cookies it
//! returns stay in this module; the webview only gets names and sizes.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::{oneshot, Mutex as AsyncMutex};
use tokio::task::JoinSet;
use unduhin_core::share;
use unduhin_core::wire::{DownloadJob, Outbound, ShareEntry, ShareError};
use unduhin_core::{AddDownload, CategorySelector, Core, DownloadId, DownloadKind, DownloadSource};

/// How long the extension may take. A large share is many small requests.
const REPLY_TIMEOUT: Duration = Duration::from_secs(90);

/// How long a listing waits for the user's pick. Its links last longer.
const LISTING_TTL: Duration = Duration::from_secs(2 * 60 * 60);

/// Most listings held at once; the oldest goes first past this.
const MAX_LISTINGS: usize = 8;

/// Most files taken from one listing. The extension stops there too.
const MAX_ENTRIES: usize = 1000;

/// Least time between two automatic link refreshes of one download. Links
/// last hours, so a second failure this soon is not an expiry.
const REFRESH_COOLDOWN: Duration = Duration::from_secs(10 * 60);

/// Why a share could not be listed, as the dialog sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareFailure {
    /// No browser with the extension is connected.
    NoBrowser,
    /// The extension did not answer in time (or is too old to know how).
    NoAnswer,
    LoginRequired,
    CookiesOff,
    PasswordRequired,
    NotFound,
    TooManyFiles,
    Failed,
}

impl From<ShareError> for ShareFailure {
    fn from(error: ShareError) -> Self {
        match error {
            ShareError::LoginRequired => Self::LoginRequired,
            ShareError::CookiesOff => Self::CookiesOff,
            ShareError::PasswordRequired => Self::PasswordRequired,
            ShareError::NotFound => Self::NotFound,
            ShareError::TooManyFiles => Self::TooManyFiles,
            ShareError::Failed => Self::Failed,
        }
    }
}

/// A listed share: its files, and the session that may fetch them.
///
/// No `Debug`: it would print the session cookies.
pub struct Listing {
    pub entries: Vec<ShareEntry>,
    cookie_header: Option<String>,
    user_agent: Option<String>,
}

impl Listing {
    /// Keep only entries whose links really are TeraBox's: the session
    /// cookies are about to be sent to them.
    pub fn new(
        entries: Vec<ShareEntry>,
        cookie_header: Option<String>,
        user_agent: Option<String>,
    ) -> Self {
        let entries = entries
            .into_iter()
            .filter(|e| {
                share::parse_file_link(&e.url).is_some()
                    && share::parse_share_url(&e.page_url).is_some()
            })
            .take(MAX_ENTRIES)
            .collect();
        Self {
            entries,
            cookie_header,
            user_agent,
        }
    }

    /// Request headers for one entry, folded like any other capture's.
    fn headers(&self, entry: &ShareEntry) -> Vec<(String, String)> {
        unduhin_core::wire::headers_from_job(&DownloadJob {
            final_url: entry.url.clone(),
            original_url: entry.url.clone(),
            referrer: Some(entry.page_url.clone()),
            filename: None,
            mime: None,
            size: entry.size,
            cookie_header: self.cookie_header.clone(),
            user_agent: self.user_agent.clone(),
            request_headers: Vec::new(),
            tab_id: None,
            page_url: None,
        })
    }
}

type Reply = Result<Listing, ShareFailure>;
type Waiters = HashMap<String, oneshot::Sender<Reply>>;
type HeldListings = HashMap<String, (Instant, Arc<Listing>)>;

fn pending() -> &'static AsyncMutex<Waiters> {
    static PENDING: OnceLock<AsyncMutex<Waiters>> = OnceLock::new();
    PENDING.get_or_init(|| AsyncMutex::new(HashMap::new()))
}

fn listings() -> &'static AsyncMutex<HeldListings> {
    static LISTINGS: OnceLock<AsyncMutex<HeldListings>> = OnceLock::new();
    LISTINGS.get_or_init(|| AsyncMutex::new(HashMap::new()))
}

fn refreshed_at() -> &'static AsyncMutex<HashMap<DownloadId, Instant>> {
    static REFRESHED: OnceLock<AsyncMutex<HashMap<DownloadId, Instant>>> = OnceLock::new();
    REFRESHED.get_or_init(|| AsyncMutex::new(HashMap::new()))
}

/// A correlation tag, not a secret: only unique within this run.
fn next_token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("share-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Deliver the extension's answer. One nobody waits for any more is dropped.
pub(super) async fn on_listed(token: &str, reply: Reply) {
    match pending().lock().await.remove(token) {
        // The receiver may have given up in between; nothing is lost.
        Some(waiter) => drop(waiter.send(reply)),
        None => tracing::debug!(token, "ignoring a late share listing"),
    }
}

async fn ask_client(
    client: Arc<super::ClientWriter>,
    url: String,
    file_id: Option<String>,
) -> Reply {
    let token = next_token();
    let (tx, rx) = oneshot::channel();
    {
        let mut waiters = pending().lock().await;
        // Another browser answered first and its sibling asks were dropped.
        waiters.retain(|_, waiter| !waiter.is_closed());
        waiters.insert(token.clone(), tx);
    }
    let frame = Outbound::ListShare {
        token: token.clone(),
        url,
        file_id,
    };
    let reply = tokio::time::timeout(REPLY_TIMEOUT, async {
        if !super::send_to(&client, frame, "ListShare").await {
            return Err(ShareFailure::NoBrowser);
        }
        rx.await.unwrap_or(Err(ShareFailure::NoAnswer))
    })
    .await;
    pending().lock().await.remove(&token);
    reply.unwrap_or(Err(ShareFailure::NoAnswer))
}

/// Ask every connected browser at once and take the first listing: only one
/// of them may be logged in. With none, report the most telling failure.
async fn request(url: &str, file_id: Option<String>) -> Reply {
    let clients = super::connected_clients().lock().await.clone();
    let mut asks = JoinSet::new();
    for client in clients {
        asks.spawn(ask_client(client, url.to_string(), file_id.clone()));
    }
    let mut failure = ShareFailure::NoBrowser;
    while let Some(done) = asks.join_next().await {
        match done {
            Ok(Ok(listing)) if !listing.entries.is_empty() => return Ok(listing),
            Ok(Ok(_)) => failure = ShareFailure::Failed,
            Ok(Err(e)) => {
                if matches!(failure, ShareFailure::NoBrowser | ShareFailure::NoAnswer) {
                    failure = e;
                }
            }
            Err(e) => tracing::warn!(error = %e, "share listing task failed"),
        }
    }
    Err(failure)
}

/// List the share at `url` and hold the result for [`add`].
pub async fn list(url: &str) -> Result<(String, Arc<Listing>), ShareFailure> {
    let page = share::parse_share_url(url).ok_or(ShareFailure::NotFound)?;
    let listing = Arc::new(request(page.as_str(), None).await?);
    let id = next_token();
    hold(id.clone(), listing.clone()).await;
    Ok((id, listing))
}

async fn hold(id: String, listing: Arc<Listing>) {
    let mut held = listings().lock().await;
    held.retain(|_, (at, _)| at.elapsed() < LISTING_TTL);
    while held.len() >= MAX_LISTINGS {
        let Some(oldest) = held
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(id, _)| id.clone())
        else {
            break;
        };
        held.remove(&oldest);
    }
    held.insert(id, (Instant::now(), listing));
}

/// What the user chose in the dialog, applied to every picked file.
#[derive(Debug, Clone, Default)]
pub struct AddOptions {
    /// Folder the user picked. The share's subfolders are recreated in it.
    /// Without one, each file goes to its category's folder.
    pub output_dir: Option<PathBuf>,
    pub category: Option<CategorySelector>,
    pub segments: Option<u32>,
}

/// Outcome of [`add`]: one bad file does not stop the others.
#[derive(Debug, Default, Serialize)]
pub struct Added {
    pub ids: Vec<DownloadId>,
    /// Names of the files that could not be added.
    pub failed: Vec<String>,
}

/// Add the files at `indices` of the held listing `id`. `None` when the
/// listing is gone.
pub async fn add(core: &Core, id: &str, indices: &[usize], options: &AddOptions) -> Option<Added> {
    let listing = {
        let held = listings().lock().await;
        let (at, listing) = held.get(id)?;
        (at.elapsed() < LISTING_TTL).then(|| listing.clone())?
    };
    let mut added = Added::default();
    // A set, so an index sent twice adds its file once.
    let picked: BTreeSet<usize> = indices.iter().copied().collect();
    for entry in picked.iter().filter_map(|i| listing.entries.get(*i)) {
        match add_entry(core, &listing, entry, options).await {
            Ok(id) => added.ids.push(id),
            Err(e) => {
                tracing::warn!(error = %e, "could not add a file from a share");
                added.failed.push(entry.path.clone());
            }
        }
    }
    Some(added)
}

async fn add_entry(
    core: &Core,
    listing: &Listing,
    entry: &ShareEntry,
    options: &AddOptions,
) -> Result<DownloadId, String> {
    let url = share::parse_file_link(&entry.url).ok_or("not a TeraBox file link")?;
    core.add_download(AddDownload {
        url,
        // `add_download` sanitizes it.
        filename: entry.path.rsplit('/').next().map(str::to_string),
        output_path: None,
        output_dir: options
            .output_dir
            .as_ref()
            .map(|dir| dir.join(share::relative_folder(&entry.path))),
        category: options.category.clone(),
        priority: 0,
        segments: options.segments,
        media_info: None,
        headers: Some(listing.headers(entry)),
        source: DownloadSource::Manual,
        kind: DownloadKind::Http,
        torrent: None,
    })
    .await
    .map_err(|e| e.to_string())
}

/// Allow `id` another automatic refresh right away.
pub(super) async fn forget(id: DownloadId) {
    refreshed_at().lock().await.remove(&id);
}

/// Claim one automatic refresh of `id`. `false` within the cooldown.
async fn claim_refresh(id: DownloadId) -> bool {
    let mut guard = refreshed_at().lock().await;
    guard.retain(|_, at| at.elapsed() < REFRESH_COOLDOWN);
    if guard.contains_key(&id) {
        return false;
    }
    guard.insert(id, Instant::now());
    true
}

/// A share file's link expired: list its folder again and resume from the
/// new link. `false` when the row did not come from a share.
///
/// The row itself says where to look: its URL names the file, and its
/// `Referer` is the share page of the file's folder.
pub(super) async fn refresh(core: &Core, id: DownloadId) -> bool {
    let Ok(record) = core.get_download_full(id).await else {
        return false;
    };
    let file_id = share::parse_file_link(&record.url).and_then(|link| share::file_id(&link));
    let page = record
        .headers
        .iter()
        .flatten()
        .find(|(name, _)| name.eq_ignore_ascii_case("referer"))
        .and_then(|(_, value)| share::parse_share_url(value));
    let (Some(file_id), Some(page)) = (file_id, page) else {
        return false;
    };
    if !claim_refresh(id).await {
        return true;
    }
    let listing = match request(page.as_str(), Some(file_id.clone())).await {
        Ok(listing) => listing,
        Err(reason) => {
            tracing::info!(id, ?reason, "could not get a new share link");
            return true;
        }
    };
    let Some(entry) = listing.entries.iter().find(|e| e.id == file_id) else {
        tracing::info!(id, "the share no longer has this file");
        return true;
    };
    let headers = Some(listing.headers(entry));
    match core.refresh_source(id, &entry.url, headers, false).await {
        Ok(outcome) => tracing::info!(id, ?outcome, "replaced an expired share link"),
        Err(e) => tracing::info!(id, error = %e, "the new share link did not work"),
    }
    true
}
