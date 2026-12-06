// Cookie forwarder.
//
// Builds the `Cookie:` header string the browser *would* send on a fresh
// GET to the given URL. The native app replays this verbatim so range
// requests on auth-gated CDNs (Drive, Mega, S3 signed URLs) keep working.
//
// We rely on `chrome.cookies.getAll({ url })` — Chrome already applies
// the relevant filters (SameSite, Secure, HttpOnly is allowed via the
// API, expiry). RFC 6265 §5.4 says cookies should be sent ordered by:
//   1. Longest path first.
//   2. Earliest creation time first (Chrome surfaces this via
//      `creationTime` but ts type doesn't always — we fall back to a
//      stable insertion order if it's missing).
//
// CHIPS / partitioned cookies (Chrome 113+): `getAll` returns the
// unpartitioned set by default. Cross-site embeds that depend on
// partitioned cookies may not have their auth forwarded correctly — a
// known limitation documented for users in the extension README.
//
// Cookie stores: `getAll` without a `storeId` reads the regular profile's
// store. A private (incognito) window has its own store, so every lookup
// says which session it is for (`CookieSource`): a tab's own store when the
// tab is known, the private session's store for a private-window download
// (a `chrome.downloads` item names no tab, only that it is incognito). When
// a private download's store cannot be found, no cookies are sent: the
// regular session's cookies never stand in for a private session's.

import { log } from "../shared/log.js";

interface SortableCookie extends chrome.cookies.Cookie {
  // Some Chromium builds surface a `creationTime` epoch ms; the type
  // hasn't been pulled into `@types/chrome` yet. We read it via a
  // string-indexed access so the TS strict-mode flags don't complain.
  readonly [extra: string]: unknown;
}

type StoreListing = readonly Pick<chrome.cookies.CookieStore, "id" | "tabIds">[];

/** Which browser session a cookie lookup is for. */
export interface CookieSource {
  /** The tab the request came from. Its own store is read. */
  readonly tabId?: number | null | undefined;
  /** The request belongs to a private (incognito) window. */
  readonly incognito?: boolean | undefined;
}

/** Where to read cookies from: a named store, the default (regular) store,
 *  or nowhere. */
export type StoreChoice =
  | { readonly kind: "store"; readonly storeId: string }
  | { readonly kind: "default" }
  | { readonly kind: "none" };

/** The id of the cookie store `tabId` belongs to, from a
 *  `chrome.cookies.getAllCookieStores()` listing. `undefined` when no store
 *  lists the tab. */
export function storeIdForTab(stores: StoreListing, tabId: number): string | undefined {
  return stores.find((s) => s.tabIds.includes(tabId))?.id;
}

/**
 * Pick the cookie store for `source`. Pure: the caller passes the store
 * listing and the ids of the open private tabs, which is how the private
 * store is recognised — not by its id.
 *
 *   1. A tab a store lists → that tab's store.
 *   2. Otherwise a private request → the store that lists a private tab, or
 *      `none` when there is none (every private window is closed).
 *   3. Otherwise → the default store.
 */
export function chooseCookieStore(
  stores: StoreListing,
  privateTabIds: ReadonlySet<number>,
  source: CookieSource,
): StoreChoice {
  const { tabId } = source;
  if (typeof tabId === "number" && tabId >= 0) {
    const storeId = storeIdForTab(stores, tabId);
    if (storeId !== undefined) return { kind: "store", storeId };
  }
  if (source.incognito !== true) return { kind: "default" };
  const storeId = stores.find((s) => s.tabIds.some((id) => privateTabIds.has(id)))?.id;
  return storeId !== undefined ? { kind: "store", storeId } : { kind: "none" };
}

/** Resolve `source` against the live browser. The common case — no tab, not
 *  private — reads the default store without asking the browser anything. */
async function resolveCookieStore(source: CookieSource): Promise<StoreChoice> {
  const hasTab = typeof source.tabId === "number" && source.tabId >= 0;
  if (!hasTab && source.incognito !== true) return { kind: "default" };
  const stores = await chrome.cookies.getAllCookieStores();
  const privateTabIds = new Set<number>();
  if (source.incognito === true) {
    for (const tab of await chrome.tabs.query({})) {
      if (tab.incognito && typeof tab.id === "number") privateTabIds.add(tab.id);
    }
  }
  return chooseCookieStore(stores, privateTabIds, source);
}

/** Build the `Cookie` header for `url`, read from the store of the session
 *  `source` names (see the note on cookie stores above). */
export async function buildCookieHeader(url: string, source: CookieSource = {}): Promise<string> {
  let cookies: chrome.cookies.Cookie[];
  try {
    const choice = await resolveCookieStore(source);
    if (choice.kind === "none") {
      log.warn("no private cookie store is open; sending no cookies for", url);
      return "";
    }
    cookies = await chrome.cookies.getAll(
      choice.kind === "store" ? { url, storeId: choice.storeId } : { url },
    );
  } catch (err) {
    log.warn("cookies.getAll failed", url, err);
    return "";
  }
  if (cookies.length === 0) return "";

  const sorted = [...cookies] as SortableCookie[];
  sorted.sort((a, b) => {
    const pathDiff = (b.path ?? "/").length - (a.path ?? "/").length;
    if (pathDiff !== 0) return pathDiff;
    const aTime = typeof a["creationTime"] === "number" ? a["creationTime"] : 0;
    const bTime = typeof b["creationTime"] === "number" ? b["creationTime"] : 0;
    return aTime - bTime;
  });

  // `name=value` joined by `; `. Empty cookie names are illegal per RFC
  // 6265; skip them defensively rather than emit `=value`.
  const parts: string[] = [];
  for (const c of sorted) {
    if (!c.name) continue;
    parts.push(`${c.name}=${c.value}`);
  }
  return parts.join("; ");
}
