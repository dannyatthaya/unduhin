//! Rules for TeraBox share links.
//!
//! The browser extension does the actual lookups, inside the user's own
//! logged-in session. What it sends back is untrusted, so the checks on it
//! live here: which hosts count as TeraBox, what a share link looks like, and
//! how a folder path inside a share maps onto a folder on disk.

use std::path::PathBuf;

use url::Url;

use crate::download::sanitize_filename;

/// Registrable domains TeraBox serves shares and files from. The extension
/// (`share-resolver.ts`) and the dialog (`shareLink.ts`) hold the same list.
const SHARE_DOMAINS: &[&str] = &[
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

/// Deepest folder nesting recreated on disk.
const MAX_FOLDER_DEPTH: usize = 16;

/// An `https` URL on a TeraBox host and the default port. Session cookies only ever go to these.
fn is_share_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    url.scheme() == "https"
        && url.port().is_none()
        && SHARE_DOMAINS.iter().any(|domain| {
            host.strip_suffix(domain)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        })
}

/// Parse `raw` as a TeraBox share page: `/s/1<id>` or `…?surl=<id>`.
pub fn parse_share_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw.trim()).ok()?;
    if !is_share_host(&url) {
        return None;
    }
    let short_path = url
        .path()
        .strip_prefix("/s/1")
        .is_some_and(|id| !id.trim_matches('/').is_empty());
    let has_surl = url
        .query_pairs()
        .any(|(name, value)| name == "surl" && !value.is_empty());
    (short_path || has_surl).then_some(url)
}

/// Parse `raw` as a direct file link on a TeraBox host.
pub fn parse_file_link(raw: &str) -> Option<Url> {
    Url::parse(raw).ok().filter(is_share_host)
}

/// The share's id for the file behind a direct link, from its
/// `fid=<owner>-<app>-<file>` parameter. This is what lets an expired link be
/// matched to the same file in a fresh listing.
pub fn file_id(link: &Url) -> Option<String> {
    let (_, fid) = link.query_pairs().find(|(name, _)| name == "fid")?;
    let id = fid.rsplit('-').next()?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_string())
}

/// The folder part of a file's path inside a share, safe to join onto a
/// download folder: each segment is sanitized, and `.` / `..` are dropped.
pub fn relative_folder(path: &str) -> PathBuf {
    let segments: Vec<&str> = path
        .split(['/', '\\'])
        .filter(|s| !matches!(s.trim(), "" | "." | ".."))
        .collect();
    let Some((_file, folders)) = segments.split_last() else {
        return PathBuf::new();
    };
    folders
        .iter()
        .take(MAX_FOLDER_DEPTH)
        .map(|s| sanitize_filename(s))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_both_share_link_shapes_on_every_domain() {
        for raw in [
            "https://www.terabox.app/sharing/link?surl=SBZHily7fx",
            "https://1024terabox.com/s/1SBZHily7fx",
            "https://dm.terabox.app/sharing/link?surl=SBZHily7fx&clearCache=1",
        ] {
            assert!(parse_share_url(raw).is_some(), "{raw}");
        }
    }

    #[test]
    fn rejects_other_hosts_and_pages() {
        for raw in [
            "https://evil-terabox.com/s/1abc",
            "https://terabox.com.evil.example/s/1abc",
            "http://terabox.com/s/1abc",
            "https://terabox.com:8443/s/1abc",
            "https://terabox.com@evil.example/s/1abc",
            "https://www.terabox.com/main?category=all",
            "https://www.terabox.com/s/",
            "https://www.terabox.com/s/abc",
            "https://www.terabox.com/sharing/link?surl=",
            "file:///s/1abc",
        ] {
            assert!(parse_share_url(raw).is_none(), "{raw}");
        }
    }

    #[test]
    fn reads_the_file_id_from_a_direct_link() {
        let link = parse_file_link("https://dm-d.terabox.app/file/ab?fid=439-250528-49387&rt=sh");
        assert_eq!(file_id(&link.unwrap()).as_deref(), Some("49387"));
        let odd = Url::parse("https://dm-d.terabox.app/file/ab?fid=1-2-x").unwrap();
        assert_eq!(file_id(&odd), None);
        assert!(parse_file_link("https://cdn.example/file?fid=1-2-3").is_none());
    }

    #[test]
    fn relative_folder_cannot_leave_the_download_folder() {
        assert_eq!(relative_folder("a.rar"), PathBuf::new());
        assert_eq!(
            relative_folder("album/disc 1/a.mp3"),
            PathBuf::from("album").join("disc 1")
        );
        for raw in ["../../x/a.exe", "/x/a.exe", "..\\x\\a.exe", "C:\\x\\a.exe"] {
            let folder = relative_folder(raw);
            assert!(
                folder
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
                "{raw} -> {folder:?}"
            );
        }
    }
}
