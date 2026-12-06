// Download interceptor.
//
// We intercept at `chrome.downloads.onDeterminingFilename` and use it as a
// BARRIER. That event fires while Chrome is still deciding the target path —
// *before* the "Save As" prompt is shown and before any bytes are committed
// to the Downloads folder. Crucially, a listener that returns `true` tells
// Chrome "I'll suggest a filename asynchronously", so Chrome BLOCKS the
// download (and therefore the dialog) until we respond. For a captured
// download we never suggest a filename; we cancel the download out from
// under the determination instead. Because Chrome never reaches the prompt
// step, the dialog can NEVER appear for a captured download.
//
// This replaces the older `onCreated` + `cancel` approach. `onCreated` is a
// non-blocking notification: Chrome keeps advancing toward the dialog while
// the (possibly asleep) service worker wakes and runs `cancel`, so the
// cancel raced the dialog and frequently lost — the dialog flashed, and
// whether it did was timing-dependent ("sometimes blocks, sometimes
// doesn't"). The determining-filename barrier removes the race entirely:
// the dialog is held shut by the `return true`, and the cancel only has to
// clean up the held download, which it does off the dialog's critical path.
//
// Flow for a captured download: hold the dialog (`return true`) → cancel the
// browser's copy → hand the job to the native app. If the app is unreachable
// we never hold — the browser keeps the download as a fallback. For
// `ask-first` we still hold (so the browser dialog never appears) and hand the
// job to the app as an `askHandoff`; the app shows its own config dialog
// (category / location / segments) and starts the download itself. We never
// re-issue an `ask-first` download to the browser — cancelling the app dialog
// just aborts. The only mode that lets the browser keep a download is
// `passthrough` (extension off).
//
// The decision is split in two: `shouldIntercept` in `intercept-rules.ts`
// is pure and exhaustively tested; this module wires it to the chrome
// APIs and the bridge.
//
// Private (incognito) windows are captured like any other once the user
// allows the extension in them — that browser switch is the opt-in. Such a
// capture stays inside the private session: its cookies come from the
// private store, and a download handed back to the browser opens in a
// private window, never in the regular profile (see `private-captures.ts`).

import { log } from "../shared/log.js";
import type { DownloadJob, Outbound, RequestHeader } from "../shared/types.js";
import { buildCookieHeader } from "./cookie-forwarder.js";
import type { HeaderCache } from "./header-capture.js";
import type { NativeBridge } from "./native-bridge.js";
import type { ArmedRefresh, RefreshArmTable } from "./refresh-arm.js";
import {
  isReplayableMethod,
  looksLikeBrowserSaveAs,
  shouldIntercept,
  type ShouldInterceptDecision,
} from "./intercept-rules.js";
import { noteRowSession, pickPrivateWindow, wasPrivateCapture } from "./private-captures.js";
import { recordRuleHit } from "./rule-metrics.js";
import type { SettingsReader } from "../shared/settings.js";

export interface InterceptorDeps {
  readonly headerCache: HeaderCache;
  readonly bridge: NativeBridge;
  readonly settings: SettingsReader;
  /** Rows the app asked us to repair. Optional so existing tests that build
   *  deps by hand keep working — absent means "nothing armed", which is the
   *  behaviour the interceptor had before the refresh feature. */
  readonly refreshArms?: RefreshArmTable;
}

/**
 * One-shot session flag so we only notify "Unduhin not running" once per
 * service-worker session. `chrome.storage.session` survives transient SW
 * suspends but resets on browser restart — that's the granularity we
 * want.
 */
const NOT_RUNNING_FLAG = "unduhinNotRunningNotified";
const NOT_RUNNING_NOTIFICATION = "unduhin-not-running";
const REJECTED_NOTIFICATION = "unduhin-rejected";

/**
 * 1×1 transparent PNG. `chrome.notifications.create` requires a non-empty
 * `iconUrl`; the real icon set lands later. This keeps the notification
 * surface functional today without shipping placeholder PNG binaries.
 */
const NOTIFICATION_ICON =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNgAAIAAAUAAarVyFEAAAAASUVORK5CYII=";

/**
 * Guards against handling the same `DownloadItem.id` twice (defensive —
 * `onDeterminingFilename` normally fires once per id, but a stray duplicate
 * would otherwise re-run the cancel/forward pipeline and the second
 * `cancel` would reject once Chrome has torn the record down). While an id
 * is in this set we keep holding the dialog (`return true`) without
 * re-handing-off. Short-lived: cleared after the handler finishes, so SW
 * eviction can't leak it.
 */
const handlingIds = new Set<number>();

/**
 * URLs we deliberately re-issued to the browser (a hand-off that failed
 * after the cancel, or a download the app handed back), each with the time
 * its pass lapses. The resulting `onDeterminingFilename` for that URL is
 * passed through once (not held, not re-intercepted) — without this guard
 * the re-issue would be captured again and loop.
 *
 * A pass lapses after {@link LET_THROUGH_TTL_MS}: a re-issue that never
 * becomes a download (a private-window tab whose server now answers with a
 * page) must not let a later, unrelated download of the URL slip past
 * uncaptured.
 */
const letThrough = new Map<string, number>();
const LET_THROUGH_TTL_MS = 60_000;

function allowThrough(url: string): void {
  letThrough.set(url, Date.now() + LET_THROUGH_TTL_MS);
}

/** Use up `url`'s pass. True when it had one that has not lapsed. */
function takeLetThrough(url: string): boolean {
  const until = letThrough.get(url);
  if (until === undefined) return false;
  letThrough.delete(url);
  return until >= Date.now();
}

export function installDownloadInterceptor(deps: InterceptorDeps): void {
  // The listener decides SYNCHRONOUSLY whether to hold the dialog
  // (`return true`) — every input it needs (`shouldIntercept`,
  // `bridge.isHealthy`, the `letThrough` map) is synchronous. The slow
  // work (cancel, cookie/header lookup, bridge round-trip, ask-first
  // prompt) runs afterwards in `handleCapture`, while the dialog stays
  // held. Returning `true` is the documented contract for "I will call
  // `suggest()` asynchronously"; for a captured download we deliberately
  // never call it and cancel instead.
  //
  // `onDeterminingFilename`'s callback is typed `=> void`, but the runtime
  // honours a `boolean` return (the async-suggest signal). TypeScript's
  // void-returning-callback rule lets us return `boolean | void` here.
  const onDetermining = (
    item: chrome.downloads.DownloadItem,
    _suggest: (suggestion?: chrome.downloads.DownloadFilenameSuggestion) => void,
  ): boolean | void => {
    // Determining-filename only fires for live downloads, never for
    // history rows restored on startup — but guard anyway.
    if (item.state !== "in_progress") return;

    const url = pickUrl(item);

    // A download we re-issued ourselves (post-failure fallback or an app
    // hand-back): let the browser keep it exactly once — including its
    // own "Save As" dialog if the user has that enabled. Do NOT hold.
    if (takeLetThrough(url)) {
      log.debug("passthrough: re-issued browser download", url);
      return;
    }

    // Already holding + handling this id (duplicate event): keep the
    // dialog held until the in-flight handler cancels the download.
    if (handlingIds.has(item.id)) {
      log.debug("dedup: still handling", item.id, "— keep holding");
      return true;
    }

    const settings = deps.settings.current();
    const filename = pickFilename(item);

    // An armed refresh outranks the normal rules. The user explicitly asked
    // to repair THIS download, so a passthrough rule that would otherwise let
    // it go to the browser must not strand them — they would click the link,
    // watch the browser save a duplicate, and the broken row would sit there
    // untouched. Checked before `shouldIntercept` for that reason.
    const armed = deps.refreshArms?.match(
      filename,
      item.totalBytes > 0 ? item.totalBytes : null,
      [url, item.referrer],
    );
    if (armed) {
      if (!deps.bridge.isHealthy()) {
        log.info("armed refresh but bridge unhealthy — leaving to the browser:", url);
        void notifyNotRunningOnce();
        return;
      }
      handlingIds.add(item.id);
      void handleRefreshCapture(item, armed, url, filename, deps)
        .catch((err) => log.warn("handleRefreshCapture failed", err))
        .finally(() => handlingIds.delete(item.id));
      return true; // BARRIER, same as a normal capture.
    }

    const decision = shouldIntercept({ url, filename, size: item.totalBytes, settings });
    // Record a hit for any rule that decided the outcome. Buffered;
    // the alarm tick pushes the snapshot to Tauri every 6 s.
    if (decision.kind !== "ask" && decision.matchedPattern) {
      recordRuleHit(decision.matchedPattern);
    }

    if (decision.kind === "passthrough") {
      log.debug("passthrough:", decision.reason, "→", url);
      return; // let Chrome name + save it normally (dialog included).
    }

    // The browser's own "Save image as…" / "Save video as…". The user picked
    // the browser's save on purpose (ours is right next to it in the same
    // menu), so honour that. An always-intercept host still wins — that rule
    // is an explicit "everything from here goes to Unduhin".
    const hostForced = decision.kind === "intercept" && decision.matchedPattern !== undefined;
    if (!hostForced && isBrowserSaveAs(item, url, deps.headerCache)) {
      log.debug("passthrough: browser save-as →", url);
      return;
    }

    // A download that answers a form POST. The app could only replay it as
    // a GET, which the server would refuse. Unlike the save-as check this is
    // not a preference but a capability limit, so no host rule overrides it.
    const method = deps.headerCache.getRequestMethodFor(url);
    if (!isReplayableMethod(method)) {
      log.debug(`passthrough: ${method} download cannot be replayed →`, url);
      return;
    }

    // Bridge unreachable: do NOT hold. The user's download proceeds in the
    // browser, and we toast once per session so they know why we let it go.
    if (!deps.bridge.isHealthy()) {
      log.info("bridge unhealthy — leaving download to the browser:", url);
      void notifyNotRunningOnce();
      return;
    }

    // CAPTURE or ASK. Hold the dialog (the `return true` below) and run the
    // cancel + hand-off off the dialog's critical path.
    handlingIds.add(item.id);
    void handleCapture(item, decision, url, filename, deps)
      .catch((err) => log.warn("handleCapture failed", err))
      .finally(() => handlingIds.delete(item.id));
    return true; // BARRIER — blocks the "Save As" dialog until we cancel.
  };

  // The callback is declared `=> void` upstream; the `boolean | void` return
  // is accepted by the void-returning-callback rule and honoured at runtime.
  chrome.downloads.onDeterminingFilename.addListener(onDetermining);
  log.info("download-interceptor installed (onDeterminingFilename barrier)");
}

/**
 * Wire `looksLikeBrowserSaveAs` to what the header capture saw. The URL the
 * page displayed is the pre-redirect one, so that is checked first; the
 * post-redirect URL is the fallback.
 */
function isBrowserSaveAs(
  item: chrome.downloads.DownloadItem,
  finalUrl: string,
  headerCache: HeaderCache,
): boolean {
  const lastRequestType =
    headerCache.getResourceTypeFor(item.url ?? "") ?? headerCache.getResourceTypeFor(finalUrl);
  return looksLikeBrowserSaveAs({ mime: item.mime ?? "", lastRequestType });
}

/** Cancel the browser's copy of `id`, then erase it from the shelf when
 * `hideShelf` is set. Both swallow errors (and clear `lastError`): a
 * cancel that loses a race is benign, and erase is cosmetic. */
async function cancelBrowserDownload(id: number, hideShelf: boolean): Promise<void> {
  try {
    await chrome.downloads.cancel(id);
  } catch (err) {
    void chrome.runtime.lastError;
    log.warn("downloads.cancel failed", err);
  }
  if (hideShelf) {
    try {
      await chrome.downloads.erase({ id });
    } catch {
      void chrome.runtime.lastError;
    }
  }
}

/** Re-issue a browser download we previously cancelled (a hand-off that
 * failed after we already cancelled, or one the app handed back). Marked in
 * `letThrough` so the resulting `onDeterminingFilename` isn't re-intercepted.
 *
 * A private download goes back to a private window instead: this service
 * worker's `chrome.downloads.download` always starts in the regular profile. */
async function redownloadInBrowser(url: string, incognito: boolean): Promise<void> {
  if (url.length === 0) return;
  if (incognito) {
    await reopenInPrivateWindow(url);
    return;
  }
  allowThrough(url);
  try {
    await chrome.downloads.download({ url });
  } catch (err) {
    letThrough.delete(url);
    void chrome.runtime.lastError;
    log.warn("re-download fallback failed", err);
  }
}

/**
 * Start `url` again inside the private session by opening it in a
 * background tab of a private window. The server answered it as a download
 * before, so the navigation becomes a download in that profile, with that
 * session's cookies. With no private window open there is no private
 * session left to download into, and the regular profile must not stand
 * in for it — so the user is told instead.
 */
async function reopenInPrivateWindow(url: string): Promise<void> {
  let windowId: number | null = null;
  try {
    windowId = pickPrivateWindow(await chrome.windows.getAll({ windowTypes: ["normal"] }));
  } catch (err) {
    log.warn("windows.getAll failed", err);
  }
  if (windowId === null) {
    log.warn("no private window is open; not handing a private download to the regular profile");
    notifyRejected(
      "Private download not handed back",
      "Unduhin couldn't fetch this file, and no private window is open to download it in.",
    );
    return;
  }
  allowThrough(url);
  try {
    await chrome.tabs.create({ windowId, url, active: false });
  } catch (err) {
    letThrough.delete(url);
    log.warn("re-download in a private window failed", err);
  }
}

/**
 * Runs while the dialog is held by the barrier (`return true`). Cancels the
 * browser's copy, then hands the job to the app. The dialog is already held
 * shut, so the `cancel` here only has to tear down the held download — it is
 * no longer racing the prompt.
 *
 * `intercept` (catch-all / rules-only): send the job straight to the app,
 * which auto-starts it.
 *
 * `ask`: send the job as an `askHandoff`. The app shows its full config
 * dialog (category / location / segments / …) and starts the download itself
 * (`start_handoff_download`) with the user's choices — so we send NO
 * `download` frame here. We never re-issue the download to the browser on a
 * decline: cancelling the app dialog simply aborts. The only mode that hands
 * a download to the browser is `passthrough` (extension off).
 *
 * The lone exception is a genuine send failure after we've already cancelled
 * (the app died mid-handoff). That's equivalent to "extension off", so we
 * re-download in the browser rather than silently drop the file. It's rare —
 * the bridge proved healthy moments earlier in the listener.
 */
async function handleCapture(
  item: chrome.downloads.DownloadItem,
  decision: ShouldInterceptDecision,
  url: string,
  filename: string,
  deps: InterceptorDeps,
): Promise<void> {
  const settings = deps.settings.current();
  const referrer = item.referrer && item.referrer.length > 0 ? item.referrer : null;

  // Tear down the held download. The dialog is already blocked by the
  // barrier, so this cancel only removes the item from the downloads tray —
  // it's off the dialog's critical path. We never call `suggest()`; the
  // cancel is how we resolve the held determination.
  await cancelBrowserDownload(item.id, settings.hideShelf);

  const job = await buildJob({
    item,
    url,
    filename,
    referrer,
    cached: deps.headerCache.getHeadersFor(url) ?? [],
    forwardCookies: settings.forwardCookies,
  });

  const message =
    decision.kind === "ask"
      ? ({ type: "askHandoff", id: newAskId(), job } as const)
      : ({ type: "download", job } as const);

  // Noted BEFORE the send: the app can ask about the row (a credential
  // refresh, a hand-back) as soon as it has it, before its ack is read here.
  // Not awaited — the memory queues every lookup behind this write.
  const urls = [job.finalUrl, job.originalUrl];
  void noteRowSession({ incognito: item.incognito, id: null, urls });

  let reply: Outbound;
  try {
    reply = await deps.bridge.send(message);
  } catch (err) {
    log.warn("bridge.send failed after cancel; re-downloading", err);
    await notifyNotRunningOnce();
    await redownloadInBrowser(url, item.incognito);
    return;
  }
  // The app answered but refused the job (bad URL, unwritable folder, DB
  // error, …). The browser's copy is already cancelled, so handing it back
  // is the only way the user still gets the file.
  if (reply.type === "error") {
    log.warn("app rejected the download; re-downloading in the browser", reply.message);
    notifyRejected(
      "Download handed back to the browser",
      `Unduhin couldn't take this download: ${reply.message}`,
    );
    await redownloadInBrowser(url, item.incognito);
    return;
  }
  if (reply.type === "ack") {
    void noteRowSession({ incognito: item.incognito, id: reply.id, urls });
  }
}

/**
 * Hand a re-captured download to the app as a REPLACEMENT for an existing row.
 *
 * Same cancel-and-forward shape as `handleCapture`, with one difference that
 * matters: it sends `refreshDownload`, which re-points the existing row and
 * keeps its partial file, instead of `download`, which would create a second
 * row and start from zero.
 *
 * The arm is only released after a successful send. A failed send leaves it
 * armed so the user can simply click the link again.
 */
async function handleRefreshCapture(
  item: chrome.downloads.DownloadItem,
  armed: ArmedRefresh,
  url: string,
  filename: string,
  deps: InterceptorDeps,
): Promise<void> {
  const settings = deps.settings.current();
  const referrer = item.referrer && item.referrer.length > 0 ? item.referrer : null;

  await cancelBrowserDownload(item.id, settings.hideShelf);

  const job = await buildJob({
    item,
    url,
    filename,
    referrer,
    cached: deps.headerCache.getHeadersFor(url) ?? [],
    // A refresh exists because the session died, so cookies are the whole
    // point. Honour the user's setting anyway — someone who turned cookie
    // forwarding off did so deliberately.
    forwardCookies: settings.forwardCookies,
  });

  // The row now holds this window's session cookies, private or not; keep
  // its later credential refreshes and hand-backs in that session.
  void noteRowSession({
    incognito: item.incognito,
    id: armed.downloadId,
    urls: [job.finalUrl, job.originalUrl],
  });

  // Unlike `handleCapture`, never re-download in the browser here. The user
  // asked to repair a specific row; handing them a loose duplicate file would
  // leave the broken row exactly as it was.
  let reply: Outbound;
  try {
    reply = await deps.bridge.send({ type: "refreshDownload", downloadId: armed.downloadId, job });
  } catch (err) {
    log.warn("refreshDownload send failed; arm kept for another try", err);
    await notifyNotRunningOnce();
    return;
  }
  if (reply.type === "error") {
    // The app refused the refresh (the row is running again, the new link is
    // dead too, …) and shows the reason in its refresh dialog. Say so here
    // too — the click otherwise looks like it did nothing — and keep the arm
    // so the user can click again once the cause is fixed.
    log.warn(`refresh of download ${armed.downloadId} rejected; arm kept`, reply.message);
    notifyRejected("Link refresh failed", `Unduhin couldn't refresh the download: ${reply.message}`);
    return;
  }
  deps.refreshArms?.remove(armed.downloadId);
  log.info(`refreshed download ${armed.downloadId} with a fresh capture`);
}

interface BuildJobInput {
  readonly item: chrome.downloads.DownloadItem;
  readonly url: string;
  readonly filename: string;
  readonly referrer: string | null;
  readonly cached: readonly chrome.webRequest.HttpHeader[];
  readonly forwardCookies: boolean;
}

async function buildJob(input: BuildJobInput): Promise<DownloadJob> {
  let cookieHeader = "";
  if (input.forwardCookies) {
    try {
      // The item names no tab, only its session: a private-window download
      // reads the private store.
      cookieHeader = await buildCookieHeader(input.url, { incognito: input.item.incognito });
    } catch (err) {
      log.warn("buildCookieHeader failed", err);
    }
  }
  const requestHeaders: RequestHeader[] = input.cached
    .filter((h) => typeof h.name === "string" && h.name.length > 0)
    .map((h) => ({ name: h.name, value: typeof h.value === "string" ? h.value : "" }));
  return {
    finalUrl: input.url,
    originalUrl: stripFragment(input.item.url) || input.url,
    referrer: input.referrer,
    filename: input.filename.length > 0 ? input.filename : null,
    mime: input.item.mime && input.item.mime.length > 0 ? input.item.mime : null,
    size: input.item.totalBytes > 0 ? input.item.totalBytes : null,
    cookieHeader: cookieHeader.length > 0 ? cookieHeader : null,
    userAgent: readUserAgent(),
    requestHeaders,
    tabId: null,
    pageUrl: null,
  };
}

function newAskId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `ask-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

function pickUrl(item: chrome.downloads.DownloadItem): string {
  const raw = item.finalUrl && item.finalUrl.length > 0 ? item.finalUrl : (item.url ?? "");
  return stripFragment(raw);
}

/**
 * Drop the `#fragment`. Fragments are never sent over the wire, so a URL
 * like `https://host/id#filename.rar` is stored in the header cache (keyed
 * by the wire URL `https://host/id`) and requested by the engine without
 * it. Stripping here keeps the cache/cookie lookups and the URL we hand to
 * the engine aligned with that wire URL — otherwise the captured
 * `Sec-Fetch-*` / client-hint headers miss the cache and never reach the
 * engine. One-click hosts that pass the filename as a fragment relied on
 * this mismatch failing silently.
 */
function stripFragment(url: string): string {
  const hash = url.indexOf("#");
  return hash >= 0 ? url.slice(0, hash) : url;
}

function pickFilename(item: chrome.downloads.DownloadItem): string {
  if (item.filename && item.filename.length > 0) {
    return item.filename.split(/[\\/]/).pop() ?? item.filename;
  }
  try {
    const tail = new URL(pickUrl(item)).pathname.split("/").filter(Boolean).pop();
    return tail ? decodeURIComponent(tail) : "";
  } catch {
    return "";
  }
}

function readUserAgent(): string | null {
  // `navigator` is available in service workers; guard defensively for
  // a test/headless harness.
  if (typeof navigator !== "undefined" && typeof navigator.userAgent === "string") {
    return navigator.userAgent;
  }
  return null;
}

async function notifyNotRunningOnce(): Promise<void> {
  // `chrome.storage.session` lifetime is "the current browser process",
  // which matches what we want: re-notify on browser restart but stay
  // quiet across SW sleeps.
  const seen = await new Promise<boolean>((resolve) => {
    chrome.storage.session.get({ [NOT_RUNNING_FLAG]: false }, (items) => {
      resolve(items[NOT_RUNNING_FLAG] === true);
    });
  });
  if (seen) return;
  await new Promise<void>((resolve) => {
    chrome.storage.session.set({ [NOT_RUNNING_FLAG]: true }, () => resolve());
  });

  try {
    chrome.notifications.create(NOT_RUNNING_NOTIFICATION, {
      type: "basic",
      title: "Unduhin is not running",
      message: "Start the Unduhin app to capture browser downloads.",
      iconUrl: NOTIFICATION_ICON,
      priority: 1,
    });
  } catch (err) {
    log.warn("notifications.create failed", err);
  }
}

/** Tell the user the app refused a capture. Unlike the not-running notice
 * this is per-event: each one is a click that did not do what the user
 * expected. */
function notifyRejected(title: string, message: string): void {
  try {
    chrome.notifications.create(REJECTED_NOTIFICATION, {
      type: "basic",
      title,
      message,
      iconUrl: NOTIFICATION_ICON,
      priority: 1,
    });
  } catch (err) {
    log.warn("notifications.create failed", err);
  }
}

/** Rows the app already handed back in this service-worker session. */
const handedBack = new Set<number>();

/**
 * The app could not fetch a download we handed it and asked for it back
 * (`Outbound::DownloadInBrowser`). Start it in the browser and let it
 * through — the browser has the session and the page context the app's own
 * client lacks.
 *
 * `url` comes off the pipe, so it is checked like any other untrusted input:
 * only an http(s) URL is ever handed to `chrome.downloads.download`.
 */
export async function downloadInBrowserInstead(downloadId: number, url: string): Promise<void> {
  // One hand-back per row, whatever the app or the transport repeats.
  if (handedBack.has(downloadId)) {
    log.debug("downloadInBrowser: already handled for", downloadId);
    return;
  }
  handedBack.add(downloadId);
  const target = stripFragment(url);
  if (!/^https?:\/\//i.test(target)) {
    log.warn("downloadInBrowser: ignoring a non-http URL");
    return;
  }
  log.info("app handed the download back; starting it in the browser:", target);
  notifyRejected(
    "Download handed back to the browser",
    "Unduhin couldn't fetch this file, so the browser is downloading it instead.",
  );
  await redownloadInBrowser(target, await wasPrivateCapture(downloadId, target));
}

export { shouldIntercept } from "./intercept-rules.js";
