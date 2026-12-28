use super::*;
use axum::body::Bytes;
use axum::routing::get;
use axum::Router;

async fn server(bytes: &'static [u8]) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/file",
        get(move || async move { Bytes::from_static(bytes) }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}/file"), task)
}

#[tokio::test]
async fn downloads_nested_labels_and_reuses_redelivery_directory() {
    let root = tempfile::tempdir().unwrap();
    let (url, task) = server(b"diagram").await;
    let attachments = vec![ChatAttachment {
        url,
        label: "images/diagram.png".into(),
        sha256: crate::asset_hash::Sha256Hash::of(b"diagram").to_hex(),
    }];

    let origin = url::Url::parse(&attachments[0].url).unwrap();
    let first = download(root.path(), "abcdef111111", &attachments, Some(&origin))
        .await
        .unwrap()
        .unwrap();
    let second = download(root.path(), "abcdef111111", &attachments, Some(&origin))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(first, root.path().join("abcdef"));
    assert_eq!(second, first);
    assert_eq!(
        std::fs::read(first.join("images/diagram.png")).unwrap(),
        b"diagram"
    );
    task.abort();
}

#[test]
fn download_client_reuses_one_shared_instance() {
    let first = download_client().unwrap() as *const reqwest::Client;
    let second = download_client().unwrap() as *const reqwest::Client;
    assert_eq!(first, second);
}

#[tokio::test]
async fn failed_download_leaves_zero_directories_and_is_marked_permanent() {
    let root = tempfile::tempdir().unwrap();
    let (url, task) = server(b"wrong-content").await;
    let attachments = vec![ChatAttachment {
        url,
        label: "verification.md".into(),
        sha256: crate::asset_hash::Sha256Hash::of(b"expected-content").to_hex(),
    }];
    let origin = url::Url::parse(&attachments[0].url).unwrap();
    let error = download(root.path(), "abcdef111111", &attachments, Some(&origin))
        .await
        .unwrap_err();
    assert!(is_permanent_failure(&error));
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    task.abort();
}

#[test]
fn concurrent_staging_does_not_splinter_event_directory() {
    let root = tempfile::tempdir().unwrap();
    let event_id = "000000111122223333444455556666777788889999aaaabbbbccccddddeeee00";
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let root = root.path().to_path_buf();
            std::thread::spawn(move || {
                commit_staged_directory(&root, event_id, &[("a.txt", b"hello".to_vec())]).unwrap()
            })
        })
        .collect();
    let results: std::collections::HashSet<_> =
        handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(results.len(), 1);
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn extends_short_id_on_collision_and_never_overwrites() {
    let root = tempfile::tempdir().unwrap();
    let first = event_directory(root.path(), "abcdef111111").unwrap();
    let second = event_directory(root.path(), "abcdef222222").unwrap();
    assert_eq!(first.file_name().unwrap(), "abcdef");
    assert_eq!(second.file_name().unwrap(), "abcdef2");

    let destination = first.join("report.md");
    write_new(&destination, b"first").unwrap();
    write_new(&destination, b"second").unwrap();
    assert_eq!(std::fs::read(destination).unwrap(), b"first");
}

#[tokio::test]
async fn reserved_marker_labels_are_rejected_before_receive_storage() {
    let root = tempfile::tempdir().unwrap().path().join("attachments");
    for label in [".event-id", ".EVENT-ID/file.png"] {
        let error = download(
            &root,
            "abcdef111111",
            &[ChatAttachment {
                url: "https://example.invalid/file".into(),
                label: label.into(),
                sha256: crate::asset_hash::Sha256Hash::of(b"whatever").to_hex(),
            }],
            None,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("reserved path component"));
    }
    assert!(!root.exists());
}

#[test]
fn reserved_marker_labels_are_rejected_before_local_copy() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source");
    std::fs::write(&source, b"file").unwrap();
    let root = directory.path().join("attachments");
    let error = copy_local(
        &root,
        "abcdef111111",
        &[crate::attachment::Attachment {
            label: ".event-id/nested".into(),
            path: source,
        }],
    )
    .unwrap_err();
    assert!(error.to_string().contains("reserved path component"));
    assert!(!root.exists());
}

/// mosaico#742. The receiver used to write whatever came back to disk, under a
/// label the remote side supplied, with no check at all. It now refuses bytes
/// that are not the ones the sender uploaded — and refuses them BEFORE the
/// write, so nothing lands.
#[tokio::test]
async fn bytes_that_do_not_match_the_declared_hash_never_reach_the_disk() {
    let root = tempfile::tempdir().unwrap();
    let (url, task) = server(b"substituted bytes").await;
    let origin = url::Url::parse(&url).unwrap();
    let error = download(
        root.path(),
        "abcdef111111",
        &[ChatAttachment {
            url,
            label: "images/diagram.png".into(),
            sha256: crate::asset_hash::Sha256Hash::of(b"what the sender actually sent").to_hex(),
        }],
        Some(&origin),
    )
    .await
    .unwrap_err()
    .to_string();

    assert!(
        error.contains("does not match its declared sha256"),
        "{error}"
    );
    assert!(
        !root.path().join("abcdef/images/diagram.png").exists(),
        "a blob that failed verification must not be on disk"
    );
    task.abort();
}

/// An attachment whose declared digest is not a usable sha256 is refused
/// outright rather than downloaded and hoped over.
#[tokio::test]
async fn an_unusable_declared_digest_is_refused_without_fetching() {
    let root = tempfile::tempdir().unwrap();
    let error = download(
        root.path(),
        "abcdef111111",
        &[ChatAttachment {
            url: "https://example.invalid/file".into(),
            label: "diagram.png".into(),
            sha256: "not-a-hash".into(),
        }],
        None,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("unusable sha256"), "{error}");
}

#[tokio::test]
async fn loopback_download_is_rejected_without_matching_allowed_origin() {
    let root = tempfile::tempdir().unwrap();
    let (url, task) = server(b"secret").await;
    let error = download(
        root.path(),
        "abcdef111111",
        &[ChatAttachment {
            url,
            label: "secret.txt".into(),
            sha256: crate::asset_hash::Sha256Hash::of(b"secret").to_hex(),
        }],
        None,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("non-public address"), "{error}");
    task.abort();
}

#[tokio::test]
async fn streaming_download_aborts_when_response_exceeds_limit() {
    let root = tempfile::tempdir().unwrap();
    let (url, task) = server(b"0123456789abcdef").await;
    let origin = url::Url::parse(&url).unwrap();
    let error = download_with_limit(
        root.path(),
        "abcdef111111",
        &[ChatAttachment {
            url,
            label: "big.bin".into(),
            sha256: crate::asset_hash::Sha256Hash::of(b"0123456789abcdef").to_hex(),
        }],
        Some(&origin),
        8,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("byte ceiling"), "{error}");
    task.abort();
}
