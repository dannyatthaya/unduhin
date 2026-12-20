// Recognises a TeraBox share link: a page that lists files, not a file. Pure,
// so it is unit-testable. The backend (`crates/core/src/share.rs`) holds the
// same rules and is the one that enforces them.

const SHARE_DOMAINS: readonly string[] = [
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

export function isShareLink(raw: string): boolean {
  let url: URL;
  try {
    url = new URL(raw.trim());
  } catch {
    return false;
  }
  if (url.protocol !== "https:" || url.port !== "") return false;
  const host = url.hostname.toLowerCase();
  if (!SHARE_DOMAINS.some((d) => host === d || host.endsWith(`.${d}`))) return false;
  return /^\/s\/1[^/]+/.test(url.pathname) || Boolean(url.searchParams.get("surl"));
}
