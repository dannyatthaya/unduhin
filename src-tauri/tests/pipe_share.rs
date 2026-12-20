//! A TeraBox share from link to rows, with this test playing the extension:
//! the app asks for a listing over the bridge, the answer is checked and
//! held, and the picked files become downloads that carry the session.
//!
//! One test, run in order: the list of connected clients is per process, so
//! parallel tests would answer each other's requests.

mod common;

use std::path::Path;
use std::time::Duration;

use tokio::time::timeout;

use unduhin_app_lib::pipe::{self, share};
use unduhin_core::wire::framing::{read_frame, write_frame};
use unduhin_core::wire::transport::ClientStream;
use unduhin_core::wire::{Inbound, Outbound, ShareEntry, ShareError};
use unduhin_core::{Core, CoreEvent, ErrorKind};

const LINK: &str = "https://www.terabox.app/sharing/link?surl=abc";

fn entry(id: &str, path: &str, url: &str) -> ShareEntry {
    ShareEntry {
        id: id.into(),
        path: path.into(),
        size: Some(10),
        url: url.into(),
        page_url: "https://dm.terabox.app/sharing/link?surl=abc&path=%2Falbum".into(),
    }
}

async fn send(client: &mut ClientStream, msg: &Inbound) {
    let frame = serde_json::to_vec(msg).unwrap();
    write_frame(client, &frame).await.expect("write frame");
}

async fn receive(client: &mut ClientStream) -> Outbound {
    let frame = timeout(Duration::from_secs(10), read_frame(client))
        .await
        .expect("frame timed out")
        .expect("read frame")
        .expect("connection open");
    serde_json::from_slice(&frame).expect("parse Outbound")
}

/// Answer the next `ListShare` the way the extension does.
async fn answer(client: &mut ClientStream, entries: Vec<ShareEntry>, error: Option<ShareError>) {
    let Outbound::ListShare { token, url, .. } = receive(client).await else {
        panic!("expected ListShare");
    };
    assert_eq!(url, LINK);
    let reply = Inbound::ShareListed {
        token,
        entries,
        cookie_header: Some("ndus=secret".into()),
        user_agent: Some("UA/1".into()),
        error,
    };
    send(client, &reply).await;
    assert_eq!(receive(client).await, Outbound::Ack { id: 0 });
}

#[tokio::test]
async fn a_share_is_listed_through_the_extension_and_added() {
    // Not started: the queue must not try to fetch these made-up links.
    let core = Core::open_in_memory().await.expect("open core");

    assert_eq!(
        share::list("https://example.com/s/1abc").await.err(),
        Some(share::ShareFailure::NotFound)
    );
    assert_eq!(
        share::list(LINK).await.err(),
        Some(share::ShareFailure::NoBrowser)
    );

    let name = common::unique_endpoint("pipe-share");
    let server = tokio::spawn(pipe::run_server(name.clone(), core.clone()));
    let mut client = common::connect_client(&name).await;
    // A round trip proves the server has registered this connection.
    send(&mut client, &Inbound::Ping).await;
    assert_eq!(receive(&mut client).await, Outbound::Pong);

    let (listed, ()) = tokio::join!(
        share::list(LINK),
        answer(&mut client, vec![], Some(ShareError::LoginRequired))
    );
    assert_eq!(listed.err(), Some(share::ShareFailure::LoginRequired));

    let entries = vec![
        entry(
            "49387",
            "album/a.rar",
            "https://dm-d.terabox.app/file/a?fid=1-2-49387",
        ),
        entry("2", "album/evil.rar", "https://evil.example/file/b"),
        entry(
            "3",
            "album/../../c.rar",
            "https://dm-d.terabox.app/file/c?fid=1-2-3",
        ),
    ];
    let (listed, ()) = tokio::join!(share::list(LINK), answer(&mut client, entries, None));
    let (listing_id, listing) = listed.ok().expect("listed");
    let ids: Vec<&str> = listing.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["49387", "3"], "a link off TeraBox must be dropped");

    let dir = tempfile::tempdir().expect("tempdir");
    let options = share::AddOptions {
        output_dir: Some(dir.path().to_path_buf()),
        ..Default::default()
    };
    let added = share::add(&core, &listing_id, &[0, 1, 0, 99], &options)
        .await
        .expect("listing held");
    assert!(added.failed.is_empty(), "{:?}", added.failed);
    assert_eq!(added.ids.len(), 2);

    let first = core.get_download_full(added.ids[0]).await.expect("row");
    assert_eq!(
        Path::new(&first.output_path),
        dir.path().join("album").join("a.rar")
    );
    let headers = first.headers.expect("headers stored");
    let has = |name: &str, value: &str| headers.iter().any(|(n, v)| n == name && v == value);
    assert!(has("Cookie", "ndus=secret"));
    assert!(has("Referer", &listing.entries[0].page_url));

    let second = core.get_download(added.ids[1]).await.expect("row");
    assert!(
        Path::new(&second.output_path).starts_with(dir.path()),
        "`..` in a share path must stay inside the picked folder"
    );

    // The link expires: the app asks for that one file, in its own folder.
    let expired = CoreEvent::Failed {
        id: added.ids[0],
        error: "403".into(),
        error_kind: ErrorKind::ExpiredAuth,
    };
    for attempt in 1..=2 {
        let (_, ()) = tokio::join!(pipe::rescue::on_core_event(&core, &expired), async {
            let Outbound::ListShare {
                token,
                url,
                file_id,
            } = receive(&mut client).await
            else {
                panic!("expected ListShare on attempt {attempt}");
            };
            assert_eq!(url, listing.entries[0].page_url);
            assert_eq!(file_id.as_deref(), Some("49387"));
            let gone = Inbound::ShareListed {
                token,
                entries: vec![],
                cookie_header: None,
                user_agent: None,
                error: Some(ShareError::NotFound),
            };
            send(&mut client, &gone).await;
            assert_eq!(receive(&mut client).await, Outbound::Ack { id: 0 });
        });
        // Failing again right away asks nothing, so it cannot loop: a frame
        // sent here would arrive before the pong.
        pipe::rescue::on_core_event(&core, &expired).await;
        send(&mut client, &Inbound::Ping).await;
        assert_eq!(receive(&mut client).await, Outbound::Pong);
        // A retry by hand allows one more.
        pipe::forget_credential_refresh(added.ids[0]).await;
    }

    assert!(share::add(&core, "share-unknown", &[0], &options)
        .await
        .is_none());
    server.abort();
}
