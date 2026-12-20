//! Local two-node loopback integration tests over real iroh QUIC.
//!
//! Covers: pairing authentication (trusted vs stranger), clipboard anti-echo,
//! notification dedup, path-traversal blocking, thumbnail generation, and a
//! CHUNK_SIZE (512 KiB) chunked transfer that resumes from a pre-existing
//! partial file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use airloom_core::files::{align_offset, OutputDir};
use airloom_core::node::{
    AirLoomCore, CoreCallbacks, CoreConfig, PeerSnapshot, RelaySetting, TransferState,
    TransferUpdate,
};
use airloom_core::protocol::{ImageTarget, NotificationImage, NotificationMsg, CHUNK_SIZE};
use airloom_core::transport::ChannelKind;

#[derive(Default)]
struct Recorder {
    texts: Mutex<Vec<String>>,
    notes: Mutex<Vec<(String, String, String)>>,
    note_images: Mutex<Vec<usize>>,
    transfers: Mutex<Vec<TransferUpdate>>,
}

impl CoreCallbacks for Recorder {
    fn on_peer_state(&self, _peer: Option<PeerSnapshot>) {}

    fn on_clipboard_text(&self, text: String) {
        self.texts.lock().unwrap().push(text);
    }

    fn on_notification(&self, notification: NotificationMsg) {
        self.note_images
            .lock()
            .unwrap()
            .push(notification.images.len());
        self.notes.lock().unwrap().push((
            notification.package,
            notification.title,
            notification.body,
        ));
    }

    fn on_image(
        &self,
        _target: ImageTarget,
        _format: String,
        _bytes: Vec<u8>,
        _saved_path: Option<String>,
    ) {
    }

    fn on_transfer(&self, update: TransferUpdate) {
        self.transfers.lock().unwrap().push(update);
    }
}

impl Recorder {
    fn text_count(&self) -> usize {
        self.texts.lock().unwrap().len()
    }

    fn note_count(&self) -> usize {
        self.notes.lock().unwrap().len()
    }
}

async fn start_node(
    name: &str,
    data_dir: &Path,
    roots: Vec<(&str, PathBuf)>,
    output_dir: &Path,
) -> Arc<AirLoomCore> {
    let mut config = CoreConfig::new(data_dir, name)
        .with_bind_addr("127.0.0.1:0".parse().expect("loopback addr"))
        .with_lan_bind_addr("127.0.0.1:0".parse().expect("loopback lan addr"))
        .with_relay(RelaySetting::Disabled)
        .with_output_dir(output_dir);
    if !roots.is_empty() {
        config = config.with_roots(
            roots
                .into_iter()
                .map(|(id, path)| (id.to_string(), path))
                .collect(),
        );
    }
    AirLoomCore::start(config).await.expect("core starts")
}

async fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_peer_online(node: &Arc<AirLoomCore>) {
    assert!(
        wait_until(|| node
            .status()
            .peer
            .as_ref()
            .map(|peer| peer.online)
            .unwrap_or(false))
        .await,
        "peer never came online"
    );
}

fn wrong_code(real: &str) -> String {
    if real == "000000" {
        "111111".to_string()
    } else {
        "000000".to_string()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pairing_authenticates_and_rejects_strangers() {
    let base = tempfile::tempdir().unwrap();
    let shared = base.path().join("shared");
    std::fs::create_dir_all(&shared).unwrap();

    let a = start_node(
        "Alpha",
        &base.path().join("a"),
        vec![("shared", shared.clone())],
        &base.path().join("a-out"),
    )
    .await;
    let b = start_node(
        "Bravo",
        &base.path().join("b"),
        vec![],
        &base.path().join("b-out"),
    )
    .await;
    let c = start_node(
        "Charlie",
        &base.path().join("c"),
        vec![],
        &base.path().join("c-out"),
    )
    .await;
    let d = start_node(
        "Delta",
        &base.path().join("d"),
        vec![],
        &base.path().join("d-out"),
    )
    .await;

    let payload = a.pairing_payload().expect("payload");

    // A stranger with a forged code is rejected and learns no trust.
    let mut forged = payload.clone();
    forged.pair_code = wrong_code(&payload.pair_code);
    assert!(
        c.pair_device(&forged).await.is_err(),
        "forged pairing code must be rejected"
    );
    assert!(c.trusted_peers().is_empty());

    // The real QR payload pairs and both sides persist trust.
    b.set_callbacks(Arc::new(Recorder::default()));
    b.pair_device(&payload).await.expect("pairing succeeds");
    wait_peer_online(&a).await;
    wait_peer_online(&b).await;

    let b_id = b.local_id().to_string();
    assert_eq!(
        b.status().peer.as_ref().unwrap().node_id,
        a.local_id().to_string()
    );
    assert_eq!(b.status().channel, ChannelKind::Lan);
    assert_eq!(b.status().channel_label, "局域网");
    assert!(a.trusted_peers().iter().any(|peer| peer.node_id == b_id));

    // The one-time code is consumed: a later stranger cannot reuse it.
    let mut replay = payload.clone();
    replay.pair_code = payload.pair_code.clone();
    assert!(
        d.pair_device(&replay).await.is_err(),
        "consumed pairing code must not pair again"
    );
    assert!(d.trusted_peers().is_empty());
    assert_eq!(a.trusted_peers().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clipboard_and_notification_dedup_across_nodes() {
    let base = tempfile::tempdir().unwrap();
    let a = start_node(
        "Alpha",
        &base.path().join("a"),
        vec![],
        &base.path().join("a-out"),
    )
    .await;
    let b = start_node(
        "Bravo",
        &base.path().join("b"),
        vec![],
        &base.path().join("b-out"),
    )
    .await;

    let recorder_a = Arc::new(Recorder::default());
    let recorder_b = Arc::new(Recorder::default());
    a.set_callbacks(recorder_a.clone());
    b.set_callbacks(recorder_b.clone());

    let payload = a.pairing_payload().unwrap();
    b.pair_device(&payload).await.unwrap();
    wait_peer_online(&a).await;

    assert!(a.send_clipboard_text("hello-peer").await.unwrap());
    assert!(
        wait_until(|| recorder_b.text_count() == 1).await,
        "peer never received clipboard text"
    );
    assert_eq!(recorder_b.texts.lock().unwrap()[0], "hello-peer");

    // The receiver's clipboard watcher echoes the same text back: suppressed.
    assert!(
        !b.send_clipboard_text("hello-peer").await.unwrap(),
        "echo must be suppressed by the 3s TTL deduper"
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        recorder_a.text_count(),
        0,
        "the echo must never reach the sender"
    );

    // A genuinely new value still flows.
    assert!(b.send_clipboard_text("fresh-value").await.unwrap());
    assert!(wait_until(|| recorder_a.text_count() == 1).await);

    // Notification dedup keyed on package + title + body, 2s window.
    let notification = NotificationMsg {
        package: "com.example.chat".to_string(),
        title: "Tom".to_string(),
        body: "see you at 8".to_string(),
        posted_ms: 0,
        images: vec![NotificationImage {
            mime: "image/png".to_string(),
            width: 2,
            height: 2,
            data_base64: "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFElEQVR4nGP8z8Dwn4GBgYGJAQoAHgQCAf2X2S0AAAAASUVORK5CYII=".to_string(),
        }],
        ..Default::default()
    };
    assert!(b.send_notification(&notification).await.unwrap());
    assert!(
        !b.send_notification(&notification).await.unwrap(),
        "duplicate notification must be suppressed"
    );
    assert!(wait_until(|| recorder_a.note_count() == 1).await);
    assert_eq!(
        recorder_a.notes.lock().unwrap()[0].0,
        "com.example.chat".to_string()
    );
    assert_eq!(recorder_a.note_images.lock().unwrap()[0], 1);
    assert!(!a.send_notification(&notification).await.unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clipboard_same_text_with_new_msg_id_is_not_dropped() {
    let base = tempfile::tempdir().unwrap();
    let a = start_node(
        "Alpha",
        &base.path().join("a"),
        vec![],
        &base.path().join("a-out"),
    )
    .await;
    let b = start_node(
        "Bravo",
        &base.path().join("b"),
        vec![],
        &base.path().join("b-out"),
    )
    .await;
    let recorder_b = Arc::new(Recorder::default());
    b.set_callbacks(recorder_b.clone());
    let payload = a.pairing_payload().unwrap();
    b.pair_device(&payload).await.unwrap();
    wait_peer_online(&a).await;

    assert!(a.send_clipboard_text("repeat-me").await.unwrap());
    assert!(wait_until(|| recorder_b.text_count() == 1).await);

    // 同一文本使用新的 msg_id 再次复制：属于真实新消息，不能因内容哈希被丢弃。
    let fresh_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    assert!(a
        .send_clipboard_text_with_id(fresh_id, "repeat-me")
        .await
        .unwrap());
    assert!(
        wait_until(|| recorder_b.text_count() == 2).await,
        "same text with a fresh msg_id must be delivered"
    );

    // 完全相同的 msg_id 重试仍应被按 id 去重。
    assert!(a
        .send_clipboard_text_with_id(fresh_id, "repeat-me")
        .await
        .unwrap());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        recorder_b.text_count(),
        2,
        "duplicate msg_id must still be deduplicated"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_file_access_blocks_traversal() {
    let base = tempfile::tempdir().unwrap();
    let shared = base.path().join("shared");
    std::fs::create_dir_all(shared.join("sub")).unwrap();
    std::fs::write(shared.join("ok.txt"), b"inside").unwrap();
    std::fs::write(base.path().join("secret.txt"), b"outside").unwrap();

    let a = start_node(
        "Alpha",
        &base.path().join("a"),
        vec![("shared", shared.clone())],
        &base.path().join("a-out"),
    )
    .await;
    let b = start_node(
        "Bravo",
        &base.path().join("b"),
        vec![],
        &base.path().join("b-out"),
    )
    .await;
    let payload = a.pairing_payload().unwrap();
    b.pair_device(&payload).await.unwrap();
    wait_peer_online(&a).await;

    for evil in [
        "..",
        "../",
        "../secret.txt",
        "sub/../../secret.txt",
        "/etc/passwd",
        "C:\\Windows\\win.ini",
        "sub/..\\..\\secret.txt",
    ] {
        let err = b
            .list_remote_dir("shared", evil)
            .await
            .expect_err(&format!("traversal {evil:?} must fail"));
        let message = err.to_string().to_lowercase();
        assert!(
            message.contains("path") || message.contains("invalid"),
            "unexpected error for {evil:?}: {message}"
        );
    }

    let err = b
        .fetch_file("shared", "../secret.txt", "stolen.txt")
        .await
        .expect_err("fetch outside root must fail");
    assert!(
        err.to_string().to_lowercase().contains("path"),
        "message was {err:?}"
    );
    assert!(!base.path().join("b-out").join("stolen.txt").exists());

    let err = b
        .request_thumbnail("shared", "../secret.txt")
        .await
        .expect_err("thumbnail outside root must fail");
    assert!(err.to_string().to_lowercase().contains("path"));

    // Unknown root id is also rejected.
    assert!(b.list_remote_dir("nope", "").await.is_err());

    // The legitimate listing still works.
    let entries = b.list_remote_dir("shared", "").await.unwrap();
    assert!(entries.iter().any(|entry| entry.name == "ok.txt"));
    assert!(entries
        .iter()
        .any(|entry| entry.name == "sub" && entry.is_dir));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_rename_and_delete_entry_share_the_listing_route() {
    let base = tempfile::tempdir().unwrap();
    let shared = base.path().join("shared");
    std::fs::create_dir_all(shared.join("folder")).unwrap();
    std::fs::write(shared.join("ok.txt"), b"hello").unwrap();
    std::fs::write(shared.join("dup.txt"), b"dup").unwrap();
    std::fs::write(shared.join("folder/child.txt"), b"child").unwrap();

    let a = start_node(
        "Alpha",
        &base.path().join("a"),
        vec![("shared", shared.clone())],
        &base.path().join("a-out"),
    )
    .await;
    let b = start_node(
        "Bravo",
        &base.path().join("b"),
        vec![],
        &base.path().join("b-out"),
    )
    .await;
    b.pair_device(&a.pairing_payload().unwrap()).await.unwrap();
    wait_peer_online(&a).await;

    let bad = b
        .rename_entry("shared", "ok.txt", "bad/name.txt")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        bad.contains("名称不能包含") || bad.contains("invalid"),
        "{bad}"
    );
    let traversal = b
        .rename_entry("shared", "../secret.txt", "x.txt")
        .await
        .unwrap_err()
        .to_string();
    assert!(traversal.to_lowercase().contains("path"), "{traversal}");

    let renamed = b.rename_entry("shared", "ok.txt", "renamed.txt").await.unwrap();
    assert_eq!(renamed.name, "renamed.txt");
    assert!(!renamed.is_dir);
    assert!(shared.join("renamed.txt").exists());
    assert!(!shared.join("ok.txt").exists());

    let conflict = b
        .rename_entry("shared", "dup.txt", "renamed.txt")
        .await
        .unwrap_err()
        .to_string();
    assert!(conflict.contains("同名"), "{conflict}");

    let unchanged = b
        .rename_entry("shared", "renamed.txt", "renamed.txt")
        .await
        .unwrap_err()
        .to_string();
    assert!(unchanged.contains("未修改"), "{unchanged}");

    b.delete_entry("shared", "dup.txt").await.unwrap();
    assert!(!shared.join("dup.txt").exists());
    b.delete_entry("shared", "folder").await.unwrap();
    assert!(!shared.join("folder").exists());

    let root_err = b.delete_entry("shared", "").await.unwrap_err().to_string();
    assert!(root_err.contains("根目录"), "{root_err}");
    let traversal_delete = b
        .delete_entry("shared", "../outside.txt")
        .await
        .unwrap_err()
        .to_string();
    assert!(traversal_delete.to_lowercase().contains("path"), "{traversal_delete}");

    let entries = b.list_remote_dir("shared", "").await.unwrap();
    assert!(entries.iter().any(|entry| entry.name == "renamed.txt"));
    assert!(!entries.iter().any(|entry| entry.name == "dup.txt"));
    assert!(!entries.iter().any(|entry| entry.name == "folder"));

    a.shutdown().await;
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thumbnail_is_generated_at_200px() {
    let base = tempfile::tempdir().unwrap();
    let shared = base.path().join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    let img = image::RgbImage::from_fn(800, 600, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
    });
    image::DynamicImage::ImageRgb8(img)
        .save(shared.join("wide.png"))
        .unwrap();

    let a = start_node(
        "Alpha",
        &base.path().join("a"),
        vec![("shared", shared.clone())],
        &base.path().join("a-out"),
    )
    .await;
    let b = start_node(
        "Bravo",
        &base.path().join("b"),
        vec![],
        &base.path().join("b-out"),
    )
    .await;
    b.pair_device(&a.pairing_payload().unwrap()).await.unwrap();
    wait_peer_online(&a).await;

    let entries = b.list_remote_dir("shared", "").await.unwrap();
    let entry = entries
        .iter()
        .find(|entry| entry.name == "wide.png")
        .expect("image listed");
    assert!(entry.is_image);
    assert!(!entry.is_dir);

    let jpeg = b.request_thumbnail("shared", "wide.png").await.unwrap();
    assert!(jpeg.starts_with(&[0xff, 0xd8]), "must be a JPEG");
    let decoded = image::load_from_memory(&jpeg).unwrap();
    assert!(decoded.width() <= 200 && decoded.height() <= 200);
    assert_eq!(decoded.width(), 200);
    assert_eq!(decoded.height(), 150);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chunked_transfer_resumes_and_verifies_content() {
    let base = tempfile::tempdir().unwrap();
    let shared = base.path().join("shared");
    std::fs::create_dir_all(&shared).unwrap();

    // 3.5 MiB deterministic payload: exercises multiple CHUNK_SIZE chunks.
    let source: Vec<u8> = (0..3_670_016u32)
        .map(|i| (i.wrapping_mul(31).wrapping_add(7) & 0xff) as u8)
        .collect();
    std::fs::write(shared.join("big.bin"), &source).unwrap();
    std::fs::write(shared.join("note.txt"), b"hello from alpha").unwrap();

    let a = start_node(
        "Alpha",
        &base.path().join("a"),
        vec![("shared", shared.clone())],
        &base.path().join("a-out"),
    )
    .await;
    let b_out = base.path().join("b-out");
    let b = start_node("Bravo", &base.path().join("b"), vec![], &b_out).await;
    b.pair_device(&a.pairing_payload().unwrap()).await.unwrap();
    wait_peer_online(&a).await;
    wait_peer_online(&b).await;

    // Seed a partial file with about 1.5 MiB so the transfer must resume at a
    // CHUNK_SIZE boundary instead of starting from zero.
    let final_path = b_out.join("big.bin");
    let part_path = OutputDir::part_path(&final_path);
    std::fs::write(&part_path, &source[..1_600_000]).unwrap();
    assert_eq!(
        align_offset(source[..1_600_000].len() as u64, CHUNK_SIZE as u64),
        3 * CHUNK_SIZE as u64
    );

    let transfer_id = b
        .fetch_file("shared", "big.bin", "big.bin")
        .await
        .expect("resumed fetch succeeds");
    let received = std::fs::read(&final_path).unwrap();
    assert_eq!(received.len(), source.len());
    assert_eq!(
        received, source,
        "resumed file must match the source byte-for-byte"
    );
    assert!(!part_path.exists(), "part file must be renamed away");

    let update = b
        .transfers()
        .into_iter()
        .find(|update| update.transfer_id == transfer_id)
        .expect("transfer recorded");
    assert_eq!(update.state, TransferState::Completed);
    assert_eq!(update.total, source.len() as u64);
    assert_eq!(update.transferred, source.len() as u64);

    // Push direction: one small file from A to B.
    let push_id = a.push_file("shared", "note.txt").await.unwrap();
    let pushed = b_out.join("note.txt");
    assert!(wait_until(|| pushed.exists()).await, "pushed file missing");
    assert_eq!(std::fs::read(&pushed).unwrap(), b"hello from alpha");
    let push_update = a
        .transfers()
        .into_iter()
        .find(|update| update.transfer_id == push_id)
        .expect("push recorded");
    assert_eq!(push_update.state, TransferState::Completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_cleanup_removes_only_old_regular_parts_and_skips_outside_links() {
    use std::time::SystemTime;

    let base = tempfile::tempdir().unwrap();
    let out = base.path().join("out");
    let outside = base.path().join("outside");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let old_time = SystemTime::now() - Duration::from_secs(3600);
    let write_old = |path: &Path| {
        std::fs::write(path, b"orphan").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
    };

    // Regular files inside the output root: only old .airloom-part is removed.
    let stale_part = out.join(".old.bin.airloom-part");
    let fresh_part = out.join(".fresh.bin.airloom-part");
    let completed = out.join("completed.bin");
    write_old(&stale_part);
    write_old(&completed);
    std::fs::write(&fresh_part, b"in progress").unwrap();

    // A link inside the root points at an outside directory containing a file
    // that otherwise matches the cleanup rule. Startup must not traverse it.
    let victim = outside.join(".victim.bin.airloom-part");
    write_old(&victim);
    let link = out.join("linked-outside");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&link)
            .arg(&outside)
            .status()
            .unwrap();
        assert!(status.success(), "could not create test directory junction");
    }
    #[cfg(not(any(unix, windows)))]
    return;

    let _node = start_node("Alpha", &base.path().join("data"), vec![], &out).await;

    assert!(
        !stale_part.exists(),
        "old orphan part should be cleaned at startup"
    );
    assert_eq!(
        std::fs::read(&completed).unwrap(),
        b"orphan",
        "completed files are never cleaned"
    );
    assert_eq!(
        std::fs::read(&fresh_part).unwrap(),
        b"in progress",
        "recent partial files stay inside the grace period"
    );
    assert!(
        victim.exists(),
        "startup cleanup followed a linked directory outside the output root"
    );

    #[cfg(windows)]
    let _ = std::fs::remove_dir(&link);
    #[cfg(unix)]
    let _ = std::fs::remove_file(&link);
}
