// Lists the files of a TeraBox share inside the browser's own session.
//
// TeraBox only hands file links to a logged-in account, so the app asks the
// extension instead of fetching anything itself: the browser already has the
// session, and the requests match what the share page would send.
//
// The steps the share page takes:
//   1. Open the share page. It carries a `jsToken`, and redirects a logged-in
//      account to its regional host, which the API calls must then use.
//   2. `/share/list` with `root=1`, then once per folder with `dir=<path>`.
//      Each file has a signed `dlink` that expires after a few hours.
//
// `listShare` takes its browser access as `ShareDeps`, so it is testable
// without `chrome.*`.

import { log } from "../shared/log.js";
import type { ShareEntry, ShareError } from "../shared/types.js";

/** Same list as `crates/core/src/share.rs`, which re-checks every link. */
export const SHARE_DOMAINS: readonly string[] = [
  "terabox.com",
  "terabox.app",
  "1024terabox.com",
  "1024tera.com",
  "teraboxapp.com",
  "teraboxlink.com",
  "terasharelink.com",
  "terafileshare.com",
  "freeterabox.com",
  "4funbox.com",
  "mirrobox.com",
  "nephobox.com",
  "momerybox.com",
  "tibibox.com",
];

const MAX_FILES = 1000;
const MAX_FOLDERS = 200;
const PAGE_SIZE = 100;

/** The web client's fixed API identity. */
const API_PARAMS = { app_id: "250528", web: "1", channel: "dubox", clienttype: "0" } as const;

/** `errno` values with a meaning the user can act on. */
const ERRNO_PASSWORD = -9;
const ERRNO_GONE: ReadonlySet<number> = new Set([-7, -21, 105]);

export interface ShareDeps {
  /** GET with the browser's cookies. */
  readonly fetch: (url: string) => Promise<Response>;
  /** Whether the browser is logged in to TeraBox on `domain`. */
  readonly hasLogin: (domain: string) => Promise<boolean>;
}

export type ShareListing =
  | { readonly ok: true; readonly entries: ShareEntry[] }
  | { readonly ok: false; readonly error: ShareError };

class ShareFailure extends Error {
  constructor(readonly reason: ShareError) {
    super(reason);
  }
}

/** The TeraBox domain `raw` is on, or null for any other host. */
export function shareDomainOf(raw: string): string | null {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return null;
  }
  if (url.protocol !== "https:" || url.port !== "") return null;
  const host = url.hostname.toLowerCase();
  return SHARE_DOMAINS.find((d) => host === d || host.endsWith(`.${d}`)) ?? null;
}

/** The share's id: `?surl=<id>`, or `/s/1<id>` where the 1 is a prefix. */
export function shareIdOf(raw: string): string | null {
  if (shareDomainOf(raw) === null) return null;
  const url = new URL(raw);
  const surl = url.searchParams.get("surl");
  if (surl) return surl;
  return /^\/s\/1([\w-]+)/.exec(url.pathname)?.[1] ?? null;
}

/** The token the share page passes to its API, from the inline script
 *  `fn("<hex>")`, which the page carries URL-encoded. */
export function parseJsToken(html: string): string | null {
  return /fn%28%22([0-9A-Fa-f]+)%22%29/.exec(html)?.[1] ?? null;
}

interface RawItem {
  readonly fs_id?: number | string;
  readonly isdir?: number | string;
  readonly path?: string;
  readonly server_filename?: string;
  readonly size?: number | string;
  readonly dlink?: string;
}

interface Session {
  readonly origin: string;
  readonly surl: string;
  readonly jsToken: string;
}

/** Logins are per domain, so use one the browser is logged in to; the same
 *  share id works on all of them. */
async function pickDomain(linkDomain: string, deps: ShareDeps): Promise<string> {
  const candidates = [linkDomain, ...SHARE_DOMAINS.filter((d) => d !== linkDomain)];
  const loggedIn = await Promise.all(candidates.map((d) => deps.hasLogin(d)));
  return candidates[loggedIn.indexOf(true)] ?? linkDomain;
}

async function openShare(surl: string, domain: string, deps: ShareDeps): Promise<Session> {
  const page = await deps.fetch(
    `https://www.${domain}/sharing/link?surl=${encodeURIComponent(surl)}`,
  );
  if (!page.ok) throw new ShareFailure(page.status === 404 ? "notFound" : "failed");
  if (shareDomainOf(page.url) === null) throw new ShareFailure("failed");
  const jsToken = parseJsToken(await page.text());
  if (jsToken === null) throw new ShareFailure("failed");
  return { origin: new URL(page.url).origin, surl, jsToken };
}

async function listPage(
  session: Session,
  dir: string | null,
  page: number,
  deps: ShareDeps,
): Promise<RawItem[]> {
  const params = new URLSearchParams({
    ...API_PARAMS,
    jsToken: session.jsToken,
    shorturl: session.surl,
    page: String(page),
    num: String(PAGE_SIZE),
    by: "name",
    order: "asc",
    root: dir === null ? "1" : "0",
  });
  if (dir !== null) params.set("dir", dir);
  const res = await deps.fetch(`${session.origin}/share/list?${params}`);
  if (!res.ok) throw new ShareFailure("failed");
  const body = (await res.json()) as { errno?: number; list?: RawItem[] };
  if (body.errno === ERRNO_PASSWORD) throw new ShareFailure("passwordRequired");
  if (body.errno !== undefined && ERRNO_GONE.has(body.errno)) throw new ShareFailure("notFound");
  if (body.errno !== 0) {
    log.warn("share list answered errno", body.errno);
    throw new ShareFailure("failed");
  }
  return Array.isArray(body.list) ? body.list : [];
}

/** Every item directly in `dir` (null: the share's top level). */
async function listFolder(
  session: Session,
  dir: string | null,
  deps: ShareDeps,
): Promise<RawItem[]> {
  const items: RawItem[] = [];
  for (let page = 1; ; page += 1) {
    const batch = await listPage(session, dir, page, deps);
    items.push(...batch);
    if (batch.length < PAGE_SIZE) return items;
    if (items.length > MAX_FILES) throw new ShareFailure("tooManyFiles");
  }
}

function pageUrlFor(session: Session, dir: string | null): string {
  const params = new URLSearchParams({ surl: session.surl });
  if (dir !== null) params.set("path", dir);
  return `${session.origin}/sharing/link?${params}`;
}

function toEntry(item: RawItem, path: string, pageUrl: string): ShareEntry {
  const size = Number(item.size);
  return {
    id: String(item.fs_id ?? ""),
    path,
    size: Number.isSafeInteger(size) && size >= 0 ? size : null,
    url: item.dlink ?? "",
    pageUrl,
  };
}

async function collect(
  session: Session,
  startDir: string | null,
  fileId: string | null,
  deps: ShareDeps,
): Promise<ShareEntry[]> {
  const files: ShareEntry[] = [];
  const folders: { dir: string | null; prefix: string }[] = [{ dir: startDir, prefix: "" }];
  // `folders` grows while it is walked: breadth first, parents before children.
  for (let i = 0; i < folders.length; i += 1) {
    const { dir, prefix } = folders[i]!;
    const pageUrl = pageUrlFor(session, dir);
    for (const item of await listFolder(session, dir, deps)) {
      const path = prefix + (item.server_filename ?? "");
      if (Number(item.isdir) !== 1) files.push(toEntry(item, path, pageUrl));
      else if (item.path) folders.push({ dir: item.path, prefix: `${path}/` });
    }
    // A link refresh names one file in one known folder.
    if (fileId !== null) return files.filter((f) => f.id === fileId);
    if (files.length > MAX_FILES || folders.length > MAX_FOLDERS) {
      throw new ShareFailure("tooManyFiles");
    }
  }
  return files;
}

/**
 * List every file in the share at `url`, subfolders included. A `path`
 * parameter on `url` starts in that folder. With `fileId`, only that file is
 * returned, looked up in the starting folder alone.
 */
export async function listShare(
  url: string,
  fileId: string | null,
  deps: ShareDeps,
): Promise<ShareListing> {
  try {
    const domain = shareDomainOf(url);
    const surl = shareIdOf(url);
    if (domain === null || surl === null) return { ok: false, error: "notFound" };
    const session = await openShare(surl, await pickDomain(domain, deps), deps);
    const path = new URL(url).searchParams.get("path");
    const files = await collect(session, path && path !== "/" ? path : null, fileId, deps);
    if (files.length === 0) return { ok: false, error: "notFound" };
    const entries = files.filter((f) => f.url !== "");
    // Guests get the same listing without a single link in it.
    if (entries.length === 0) return { ok: false, error: "loginRequired" };
    if (entries.length < files.length) {
      log.warn(`share: ${files.length - entries.length} file(s) came without a link`);
    }
    return { ok: true, entries };
  } catch (err) {
    if (err instanceof ShareFailure) return { ok: false, error: err.reason };
    log.warn("share listing failed", err);
    return { ok: false, error: "failed" };
  }
}
