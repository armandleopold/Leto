//! The clipboard of a device and the one of a stand-in PC, shared during a
//! stream on Apollo's `/actions/clipboard`: by Leto's own host with every
//! device, by Apollo as far as its owner allows each one, by Sunshine not
//! at all.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use leto_client::{
    Client, Counter, Error, HostSummary, Permission, StreamSettings,
    engine::{Codec, Codecs, SoundLayout},
};
use leto_testhost::{Clipboard, FakeHost, KeptText, Options, permission};

const SMALL: StreamSettings = StreamSettings {
    width: 320,
    height: 180,
    fps: 30,
    bitrate_kbps: 2000,
    virtual_display: false,
    optimize_games: true,
    sound_on_pc: false,
    sound: SoundLayout::Stereo,
    codecs: Codecs::of(Codec::H264),
    full_colour: false,
    hdr: Codecs::NONE,
};

/// A fresh settings folder per test.
struct Settings(PathBuf);

impl Settings {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "leto-clipboard-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }

    fn open(&self) -> Client {
        Client::open(&self.0).unwrap()
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pair(client: &Client, host: &FakeHost) -> HostSummary {
    let added = client.add(&host.address()).unwrap();
    let pin = client.new_pin().unwrap();
    host.type_pin(pin);
    client.pair(&added.id, pin).unwrap()
}

/// Waits until `done` says so, and fails after ten seconds.
fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// A stand-in PC with a clipboard of its own.
fn with_clipboard(permissions: Option<u32>) -> (FakeHost, Arc<KeptText>) {
    let clipboard = Arc::new(KeptText::default());
    let host = FakeHost::start_with(Options {
        clipboard: Some(clipboard.clone()),
        permissions,
        ..Options::default()
    });
    (host, clipboard)
}

#[test]
fn what_is_copied_on_either_side_can_be_pasted_on_the_other_during_a_stream() {
    let settings = Settings::new();
    let (host, clipboard) = with_clipboard(None);
    let client = settings.open();
    let paired = pair(&client, &host);

    // Only the device that streams shares it.
    assert!(client.send_clipboard(&paired.id, "too early").is_err());
    assert_eq!(clipboard.text(), None);

    let counter = Counter::default();
    let session =
        client.play(&paired.id, 1, SMALL, counter.video(), counter.audio(), |_| {}).unwrap();
    wait_for("a picture", || counter.tally().frames > 0);

    let copied = "Bonjour, l'été !\r\n\u{1F600} — deux lignes";
    client.send_clipboard(&paired.id, copied).unwrap();
    assert_eq!(clipboard.text().as_deref(), Some(copied));

    clipboard.set_text("copied on the PC");
    assert_eq!(client.pc_clipboard(&paired.id).unwrap(), "copied on the PC");

    session.stop();
    wait_for("the stream to end", || client.pc_clipboard(&paired.id).is_err());
}

#[test]
fn apollo_shares_it_only_as_far_as_its_owner_allows() {
    let settings = Settings::new();
    let (host, clipboard) = with_clipboard(Some(permission::DEFAULT | permission::LAUNCH_APPS));
    let client = settings.open();
    let paired = pair(&client, &host);
    let counter = Counter::default();
    let session =
        client.play(&paired.id, 1, SMALL, counter.video(), counter.audio(), |_| {}).unwrap();
    wait_for("a picture", || counter.tally().frames > 0);

    assert!(matches!(
        client.send_clipboard(&paired.id, "no"),
        Err(Error::NotAllowed(Permission::SetClipboard))
    ));
    assert!(matches!(
        client.pc_clipboard(&paired.id),
        Err(Error::NotAllowed(Permission::ReadClipboard))
    ));
    assert_eq!(clipboard.text(), None);

    // The owner ticks "Clipboard Set" only: the device may paste on the PC,
    // and not read what was copied there.
    host.set_permissions(Some(
        permission::DEFAULT | permission::LAUNCH_APPS | permission::CLIPBOARD_SET,
    ));
    client.send_clipboard(&paired.id, "yes").unwrap();
    assert_eq!(clipboard.text().as_deref(), Some("yes"));
    assert!(matches!(
        client.pc_clipboard(&paired.id),
        Err(Error::NotAllowed(Permission::ReadClipboard))
    ));

    // Taken back during the stream: the PC refuses, and the device says why.
    host.set_permissions(Some(permission::DEFAULT | permission::LAUNCH_APPS));
    assert!(matches!(
        client.send_clipboard(&paired.id, "again"),
        Err(Error::NotAllowed(Permission::SetClipboard))
    ));
    assert_eq!(clipboard.text().as_deref(), Some("yes"));
    session.stop();
}

#[test]
fn a_pc_without_a_clipboard_to_share_is_not_asked() {
    // A Sunshine.
    let settings = Settings::new();
    let host = FakeHost::start();
    let client = settings.open();
    let paired = pair(&client, &host);
    let counter = Counter::default();
    let session =
        client.play(&paired.id, 1, SMALL, counter.video(), counter.audio(), |_| {}).unwrap();
    wait_for("a picture", || counter.tally().frames > 0);
    assert!(matches!(client.send_clipboard(&paired.id, "text"), Err(Error::NoClipboard)));
    assert!(matches!(client.pc_clipboard(&paired.id), Err(Error::NoClipboard)));
    session.stop();
}
