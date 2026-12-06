// Private-window captures.
//
// A download captured from a private (incognito) window belongs to that
// session. The app later asks two things about a row, and for a private row
// both answers must come from the private session:
//
//   - `refreshCredentials`: fresh cookies, read from the private store.
//   - `downloadInBrowser`: the hand-back, opened in a private window.
//     `chrome.downloads.download` called from this service worker always
//     starts in the regular profile, which would put the private download
//     in the regular history and fetch it with the regular cookies.
//
// The app does not know which rows are private, so the extension remembers
// them. A capture is noted twice: by URL when it is sent (the app can ask
// about the row before its ack is read), then by the row id from the ack,
// which replaces the URLs. An ask-first capture is acked with id 0 — the
// app's dialog creates the row later — so it stays known by URL. A capture
// from a regular window clears its URLs and id from the memory: the newer
// capture of a URL wins, and a row id the app reused is not mistaken.
//
// Kept in `chrome.storage.session`: in memory only, never written to disk,
// kept while the service worker sleeps. Every read and write runs through
// one queue, so a lookup made right after a capture sees it.
//
// Limit: the memory ends with the browser session, but the app's rows do
// not. A private row the app asks about after a browser restart (or after
// `PRIVATE_CAPTURES_CAP` newer private captures) is treated as regular. Its
// private session is gone by then; what remains is that a hand-back would
// land in the regular profile. Closing that gap needs the app to keep a
// private flag on the row.

import { log } from "../shared/log.js";

export interface PrivateCaptures {
  /** App row ids, newest first. */
  readonly ids: readonly number[];
  /** Fragment-less URLs of captures the app has not named a row for yet,
   *  newest first. */
  readonly urls: readonly string[];
}

/** One capture: which session it came from, the app's row id when known,
 *  and the URLs the app may name it by. */
export interface RowSession {
  readonly incognito: boolean;
  readonly id: number | null;
  readonly urls: readonly string[];
}

export const PRIVATE_CAPTURES_KEY = "privateCaptures";

/** Entries kept per list. A hand-back or a credential refresh happens within
 *  minutes of the capture, so the newest hundred are plenty. */
export const PRIVATE_CAPTURES_CAP = 100;

export const NO_PRIVATE_CAPTURES: PrivateCaptures = { ids: [], urls: [] };

/** Fragments never reach the wire, so the app's URLs carry none. */
function urlKey(url: string): string {
  const hash = url.indexOf("#");
  return hash >= 0 ? url.slice(0, hash) : url;
}

function isRowId(id: unknown): id is number {
  return typeof id === "number" && Number.isSafeInteger(id) && id > 0;
}

/**
 * `state` after noting that the row `note` describes belongs to its
 * session. Pure.
 *
 *   private, row id known   → remember the id; its URLs are no longer needed
 *   private, no row id yet  → remember the URLs
 *   regular                 → forget the id and the URLs
 */
export function withRowSession(
  state: PrivateCaptures,
  note: RowSession,
  cap: number = PRIVATE_CAPTURES_CAP,
): PrivateCaptures {
  const id = isRowId(note.id) ? note.id : null;
  const urls = [...new Set(note.urls.map(urlKey).filter((u) => u.length > 0))];
  const ids = state.ids.filter((x) => x !== id);
  const otherUrls = state.urls.filter((u) => !urls.includes(u));
  if (!note.incognito) return { ids, urls: otherUrls };
  if (id !== null) return { ids: [id, ...ids].slice(0, cap), urls: otherUrls };
  return { ids: state.ids, urls: [...urls, ...otherUrls].slice(0, cap) };
}

/** Did the app row `id`, or a row for `url`, come from a private window? Pure. */
export function isPrivateCapture(
  state: PrivateCaptures,
  id: number | null,
  url: string | null,
): boolean {
  if (isRowId(id) && state.ids.includes(id)) return true;
  return url !== null && url.length > 0 && state.urls.includes(urlKey(url));
}

/** Read a stored value back, dropping anything malformed. */
export function parsePrivateCaptures(raw: unknown): PrivateCaptures {
  if (!raw || typeof raw !== "object") return NO_PRIVATE_CAPTURES;
  const { ids, urls } = raw as { ids?: unknown; urls?: unknown };
  return {
    ids: Array.isArray(ids) ? ids.filter(isRowId) : [],
    urls: Array.isArray(urls)
      ? urls.filter((u): u is string => typeof u === "string" && u.length > 0)
      : [],
  };
}

type WindowLike = Pick<chrome.windows.Window, "incognito" | "focused"> & {
  readonly id?: number | undefined;
};

/** The private window a hand-back opens in: the focused one, else the last
 *  one listed. `null` when no private window is open. Pure. */
export function pickPrivateWindow(windows: readonly WindowLike[]): number | null {
  const open = windows.filter(
    (w): w is WindowLike & { readonly id: number } => w.incognito && typeof w.id === "number",
  );
  const chosen = open.find((w) => w.focused) ?? open[open.length - 1];
  return chosen?.id ?? null;
}

// --- storage ------------------------------------------------------------------

let queue: Promise<unknown> = Promise.resolve();

/** Run `task` after every earlier read and write. A failure is logged and
 *  answered with `fallback`, so one bad call cannot stall the queue. */
function enqueue<T>(task: () => Promise<T>, fallback: T): Promise<T> {
  const run = queue.then(task).catch((err: unknown) => {
    log.warn("private-captures: storage failed", err);
    return fallback;
  });
  queue = run;
  return run;
}

async function load(): Promise<PrivateCaptures> {
  const items = await chrome.storage.session.get({ [PRIVATE_CAPTURES_KEY]: null });
  return parsePrivateCaptures(items[PRIVATE_CAPTURES_KEY]);
}

/** Note which session a captured row belongs to (see `withRowSession`).
 *  Callers need not await it: later lookups queue behind it. */
export function noteRowSession(note: RowSession): Promise<void> {
  return enqueue(async () => {
    const next = withRowSession(await load(), note);
    await chrome.storage.session.set({ [PRIVATE_CAPTURES_KEY]: next });
  }, undefined);
}

/** Did the app row `id`, or a row for `url`, come from a private window?
 *  Unknown (forgotten, or storage failed) answers `false`. */
export function wasPrivateCapture(id: number | null, url: string | null): Promise<boolean> {
  return enqueue(async () => isPrivateCapture(await load(), id, url), false);
}
