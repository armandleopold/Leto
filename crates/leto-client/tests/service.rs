//! The engine driven by requests, as the desktop app and the bridge drive
//! it, against a stand-in host: asked for something, it answers with news.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use leto_client::{
    AudioSink, CameraSettings, Client, Counter, Service, Shell, VideoSink, VoiceCoding,
    engine::{
        CameraOffer, Choices, ClipboardText, Event, Link, LinkKind, Rate, Request, ScreenMode,
        StreamEnd,
    },
    input::{Input, InputAllowed, Key, Modifiers},
};
use leto_testhost::{
    CLIENT_MISSED_WITHIN, Clipboard, FakeHost, KeptText, Options, ScreenAsked, permission,
    quiet_voice,
};

/// How long any step may take before the test gives up.
const PATIENCE: Duration = Duration::from_secs(20);

/// What a small camera would send.
const CAMERA: CameraSettings =
    CameraSettings { width: 320, height: 240, fps: 30, bitrate_kbps: 500 };

/// A fresh settings folder per test.
struct Settings(PathBuf);

impl Settings {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "leto-service-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        );
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A shell that keeps the news in a queue and counts what a stream carries.
struct Listener {
    news: Mutex<mpsc::Sender<Event>>,
    counter: Counter,
    /// What `sinks` answers when set: this shell cannot show a stream.
    cannot_show: Option<&'static str>,
    /// This shell has a camera to send.
    camera: bool,
}

/// The counter's sinks have types without a name: boxed, they have one.
struct Pictures(Box<dyn VideoSink>);
struct Sound(Box<dyn AudioSink>);

impl Shell for Listener {
    type Video = Pictures;
    type Audio = Sound;

    fn tell(&self, event: Event) {
        let _ = self.news.lock().unwrap().send(event);
    }

    fn sinks(&self) -> Result<(Self::Video, Self::Audio), String> {
        match self.cannot_show {
            Some(why) => Err(why.to_owned()),
            None => Ok((
                Pictures(Box::new(self.counter.video())),
                Sound(Box::new(self.counter.audio())),
            )),
        }
    }

    fn sends_camera(&self) -> bool {
        self.camera
    }
}

struct Desk {
    service: Service<Listener>,
    news: mpsc::Receiver<Event>,
    _settings: Settings,
}

impl Desk {
    fn new() -> Self {
        Self::with(None)
    }

    fn with(cannot_show: Option<&'static str>) -> Self {
        Self::of(cannot_show, false)
    }

    /// A desk with a camera to send.
    fn with_camera() -> Self {
        Self::of(None, true)
    }

    fn of(cannot_show: Option<&'static str>, camera: bool) -> Self {
        let settings = Settings::new();
        let client = Arc::new(Client::open(&settings.0).unwrap());
        let (sender, news) = mpsc::channel();
        let listener =
            Listener { news: Mutex::new(sender), counter: Counter::default(), cannot_show, camera };
        Self { service: Service::new(client, listener), news, _settings: settings }
    }

    /// The next piece of news `wanted` picks, skipping the rest.
    fn wait<T>(&self, mut wanted: impl FnMut(Event) -> Option<T>) -> T {
        let start = Instant::now();
        // Which step a stream that never starts hangs at, for one.
        let mut heard = Vec::new();
        loop {
            let left = PATIENCE.saturating_sub(start.elapsed());
            let Ok(event) = self.news.recv_timeout(left) else {
                panic!("the news never came, only this: {heard:#?}");
            };
            heard.push((start.elapsed(), format!("{event:?}")));
            if let Some(found) = wanted(event) {
                return found;
            }
        }
    }

    /// Adds the stand-in host and pairs with it, as a person would.
    fn pair(&self, host: &FakeHost) -> leto_client::HostId {
        self.service.ask(Request::Add(host.address()));
        let added = self.wait(|event| match event {
            Event::Added(result) => Some(result.unwrap()),
            _ => None,
        });
        self.service.ask(Request::Pair { host: added.id.clone(), attempt: 1 });
        let pin = self.wait(|event| match event {
            Event::PinChosen { attempt: 1, pin } => Some(pin),
            _ => None,
        });
        host.type_pin(pin);
        let paired = self.wait(|event| match event {
            Event::PairingEnded { attempt: 1, result } => Some(result.unwrap()),
            _ => None,
        });
        assert!(paired.paired);
        added.id
    }
}

impl VideoSink for Pictures {
    fn setup(&mut self, setup: leto_client::VideoSetup) {
        self.0.setup(setup);
    }
    fn frame(&mut self, frame: leto_client::VideoFrame<'_>) -> leto_client::Decoded {
        self.0.frame(frame)
    }
    fn stop(&mut self) {
        self.0.stop();
    }
}

impl AudioSink for Sound {
    fn setup(&mut self, setup: leto_client::AudioSetup) {
        self.0.setup(setup);
    }
    fn packet(&mut self, opus: &[u8]) {
        self.0.packet(opus);
    }
    fn stop(&mut self) {
        self.0.stop();
    }
}

#[test]
fn a_pc_is_added_paired_and_its_apps_listed_with_their_covers() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);

    desk.service.ask(Request::Apps(id.clone()));
    let apps = desk.wait(|event| match event {
        Event::Apps { host, result } if host == id => Some(result.unwrap()),
        _ => None,
    });
    assert!(!apps.is_empty());
    // One piece of news per app, cover or not, in the order of the list.
    for app in &apps {
        let about = desk.wait(|event| match event {
            Event::Cover { host, app, .. } if host == id => Some(app),
            _ => None,
        });
        assert_eq!(about, app.id);
    }
}

#[test]
fn an_address_that_answers_nothing_is_told_in_a_sentence() {
    let desk = Desk::new();
    desk.service.ask(Request::Add("not an address".into()));
    let message = desk.wait(|event| match event {
        Event::Added(result) => Some(result.unwrap_err()),
        _ => None,
    });
    assert!(message.ends_with('.'), "{message}");
}

#[test]
fn a_stream_for_a_screen_asks_the_pc_for_a_screen_just_like_it() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);

    // Without a screen, a stream is what Moonlight asks for by default, on
    // a screen the PC already has.
    desk.service.ask(Request::Play {
        host: id.clone(),
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| match event {
        Event::Playing { attempt: 1, .. } => Some(()),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    let asked = ScreenAsked {
        mode: Some("1920x1080x60".into()),
        virtual_display: false,
        scale_percent: None,
    };
    assert_eq!(host.screen_asked(), Some(asked));

    let screen = ScreenMode { width: 1280, height: 720, refresh_hz: 30 };
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 2,
        screen: Some(screen),
        choices: Choices::default(),
    });
    desk.wait(|event| match event {
        Event::Playing { attempt: 2, .. } => Some(()),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    let asked = ScreenAsked {
        mode: Some("1280x720x30".into()),
        virtual_display: true,
        // Apollo would make a screen that much larger than this one.
        scale_percent: None,
    };
    assert_eq!(host.screen_asked(), Some(asked));
}

#[test]
fn a_stream_starts_takes_input_and_is_left() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    assert_eq!(desk.service.streaming(), None);

    desk.service.ask(Request::Play {
        host: id.clone(),
        app: 1,
        attempt: 7,
        screen: None,
        choices: Choices::default(),
    });
    let (allowed, microphone) = desk.wait(|event| match event {
        Event::Playing { attempt: 7, input, microphone, .. } => Some((input, microphone)),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    assert_eq!(allowed, InputAllowed::ALL);
    assert!(microphone, "the stand-in PC takes a microphone");
    assert_eq!(desk.service.streaming(), Some(7));

    let key =
        Input::Key { key: Key::letter('L').unwrap(), down: true, modifiers: Modifiers::default() };
    desk.service.input([key]);
    let start = Instant::now();
    while host.inputs().is_empty() {
        assert!(start.elapsed() < PATIENCE, "the key never reached the host");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(host.inputs(), [key]);

    // Pictures reach the sinks the shell gave.
    let start = Instant::now();
    while desk.service.shell().counter.tally().frames == 0 {
        assert!(start.elapsed() < PATIENCE, "no picture arrived");
        std::thread::sleep(Duration::from_millis(10));
    }

    // The microphone goes the other way.
    let quiet = quiet_voice();
    let start = Instant::now();
    let mut frames = 0;
    while host.stream_report().is_none_or(|report| report.microphone_packets == 0) {
        assert!(start.elapsed() < PATIENCE, "the microphone never reached the host");
        assert!(desk.service.microphone(
            Duration::from_millis(20) * frames,
            &quiet,
            VoiceCoding::Opus
        ));
        frames += 1;
        std::thread::sleep(Duration::from_millis(10));
    }

    desk.service.ask(Request::Leave);
    assert_eq!(desk.service.streaming(), None);
    assert!(
        !desk.service.microphone(Duration::ZERO, &quiet, VoiceCoding::Opus),
        "nobody is listening any more"
    );
    // Left, not ended: the app keeps running on the PC.
    assert_eq!(host.running_app(), Some(1));
}

#[test]
fn a_pc_that_takes_no_microphone_says_so_and_gets_none() {
    let host = FakeHost::start_with(Options { microphone: false, ..Options::default() });
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 3,
        screen: None,
        choices: Choices::default(),
    });
    let microphone = desk.wait(|event| match event {
        Event::Playing { attempt: 3, microphone, .. } => Some(microphone),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    assert!(!microphone);
    assert!(!desk.service.microphone(Duration::ZERO, &quiet_voice(), VoiceCoding::Opus));
}

#[test]
fn the_clipboard_of_the_pc_is_written_and_read_for_the_stream_on_screen() {
    let clipboard = Arc::new(KeptText::default());
    let host =
        FakeHost::start_with(Options { clipboard: Some(clipboard.clone()), ..Options::default() });
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 4,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| match event {
        Event::Playing { attempt: 4, .. } => Some(()),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    desk.service.ask(Request::SendClipboard(ClipboardText("from the device".to_owned())));
    let start = Instant::now();
    while clipboard.text().is_none() {
        assert!(start.elapsed() < PATIENCE, "the text never reached the PC");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(clipboard.text().as_deref(), Some("from the device"));

    clipboard.set_text("from the PC");
    desk.service.ask(Request::FetchClipboard);
    let text = desk.wait(|event| match event {
        Event::Clipboard { attempt: 4, text } => Some(text),
        _ => None,
    });
    assert_eq!(text.0, "from the PC");
    // What was copied never shows in a log.
    assert!(!format!("{text:?}").contains("PC"));
}

#[test]
fn an_app_closed_on_the_pc_ends_the_stream_with_news() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 2,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::Playing { attempt: 2, .. }).then_some(()));

    host.close_app();
    let why = desk.wait(|event| match event {
        Event::StreamEnded { attempt: 2, why } => Some(why),
        _ => None,
    });
    assert_eq!(why, StreamEnd::AppClosed);
}

#[test]
fn a_lost_stream_comes_back_by_itself_while_the_person_watches_it() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 2,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::Playing { attempt: 2, .. }).then_some(()));

    // The PC loses the stream, and keeps the app running; it is busy a
    // moment, as a PC that has not yet noticed the client is gone.
    host.refuse_streams(true);
    host.drop_stream();
    desk.wait(|event| match event {
        Event::Reconnecting { attempt: 2 } => Some(()),
        Event::StreamEnded { why, .. } => panic!("the stream ended: {why:?}"),
        _ => None,
    });
    wait_for("what is left of the lost stream to go", || desk.service.streaming().is_none());
    host.refuse_streams(false);
    desk.wait(|event| match event {
        Event::Playing { attempt: 2, .. } => Some(()),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    assert_eq!(desk.service.streaming(), Some(2));
    wait_for("the stream to connect again", || {
        host.stream_report().is_some_and(|report| report.connected)
    });
    assert_eq!(host.running_app(), Some(1));
}

#[test]
fn a_stream_shown_on_another_screen_comes_back_to_fit_it() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    let choices = Choices::default();
    let screen = |width, height, refresh_hz| Some(ScreenMode { width, height, refresh_hz });
    let mode = || host.screen_asked().and_then(|asked| asked.mode);
    let comes_back = || {
        desk.wait(|event| match event {
            Event::Playing { attempt: 2, .. } => Some(()),
            Event::PlayFailed { message, .. } => panic!("{message}"),
            Event::StreamEnded { why, .. } => panic!("the stream ended: {why:?}"),
            _ => None,
        });
    };
    let fit = |screen| Request::Fit { host: id.clone(), attempt: 2, screen, choices };
    let two = screen(3840, 1080, 120);
    desk.service.ask(Request::Play { host: id.clone(), app: 1, attempt: 2, screen: two, choices });
    comes_back();
    assert_eq!(mode().as_deref(), Some("3840x1080x120"));

    // The external screens are gone: the laptop's own is left.
    desk.service.ask(fit(screen(1920, 1200, 60)));
    desk.wait(|event| matches!(event, Event::Reconnecting { attempt: 2 }).then_some(()));
    comes_back();
    assert_eq!(mode().as_deref(), Some("1920x1200x60"));

    // The cable went along with them: the stream is lost already, and
    // fits the new screen once it is back.
    host.refuse_streams(true);
    host.drop_stream();
    desk.wait(|event| matches!(event, Event::Reconnecting { attempt: 2 }).then_some(()));
    desk.service.ask(fit(screen(1280, 720, 60)));
    std::thread::sleep(Duration::from_millis(100));
    host.refuse_streams(false);
    comes_back();
    if mode().as_deref() != Some("1280x720x60") {
        // It was being asked for at that very moment: once more, then.
        comes_back();
    }
    assert_eq!(mode().as_deref(), Some("1280x720x60"));

    // One that fits already plays on.
    desk.service.ask(fit(screen(1280, 720, 60)));
    // And a stream left earlier is not asked for again.
    desk.service.ask(Request::Fit { host: id, attempt: 1, screen: two, choices });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(desk.service.streaming(), Some(2));
    assert_eq!(mode().as_deref(), Some("1280x720x60"));
}

/// The next piece of news of the bit rate of attempt 1.
fn rate(desk: &Desk) -> Rate {
    desk.wait(|event| match event {
        Event::Rate { attempt: 1, rate } => Some(rate),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    })
}

#[test]
fn a_stream_asks_for_less_while_it_plays_when_the_network_loses_it() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    let play = |attempt, choices| Request::Play {
        host: id.clone(),
        app: 1,
        attempt,
        screen: None,
        choices,
    };
    desk.service.ask(play(1, Choices { bitrate_kbps: Some(30_000), ..Choices::default() }));
    let started = rate(&desk);
    assert_eq!((started.kbps, started.most_kbps), (30_000, 30_000));
    assert!(started.live, "the stand-in host changes its rate as Leto's own does");
    let report = || host.stream_report().expect("a stream");
    wait_for("the first pictures", || report().frames_sent > 10);
    assert_eq!((report().bitrate_kbps, report().bitrate_changes), (30_000, 0));

    host.lose_packets(25);
    let less = rate(&desk);
    assert!(less.kbps < 30_000, "{less:?}");
    wait_for("the host to hear of it", || report().bitrate_kbps < 30_000);
    // It went on all the while: the stream was not started again.
    assert_eq!(host.streams_started(), 1);
    assert_eq!(desk.service.streaming(), Some(1));
    host.lose_packets(0);

    // The same PC is asked for what got through, not for all of it again.
    desk.service.ask(Request::Leave);
    desk.service.ask(play(2, Choices { bitrate_kbps: Some(30_000), ..Choices::default() }));
    let again = desk.wait(|event| match event {
        Event::Rate { attempt: 2, rate } => Some(rate),
        _ => None,
    });
    assert!(again.kbps < 30_000, "{again:?}");
}

#[test]
fn a_stream_starts_with_what_its_link_carries_and_spreads_its_pictures_there() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    // What a browser on a phone says of itself.
    let link = Some(Link { kind: LinkKind::Cellular, speed_kbps: None });
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices { bitrate_kbps: Some(50_000), link, ..Choices::default() },
    });
    let started = rate(&desk);
    assert_eq!((started.kbps, started.most_kbps), (15_000, 50_000));
    assert_eq!(started.link, LinkKind::Cellular);
    wait_for("the host to spread its pictures", || {
        host.stream_report().is_some_and(|report| report.spread && report.bitrate_kbps >= 15_000)
    });
    wait_for("pictures", || desk.service.shell().counter.tally().frames > 20);
    let tally = desk.service.shell().counter.tally();
    assert_eq!((tally.frames_missing, tally.frames_orphaned), (0, 0));
}

#[test]
fn a_bit_rate_that_does_not_adapt_stays_as_chosen() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    host.lose_packets(25);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices {
            bitrate_kbps: Some(30_000),
            adaptive_bitrate: false,
            ..Choices::default()
        },
    });
    wait_for("two seconds of pictures", || {
        host.stream_report().is_some_and(|report| report.frames_sent > 120)
    });
    let report = host.stream_report().expect("a stream");
    assert_eq!((report.bitrate_kbps, report.bitrate_changes), (30_000, 0));
    while let Ok(event) = desk.news.try_recv() {
        assert!(!matches!(event, Event::Rate { .. }), "{event:?}");
    }
}

#[test]
fn only_a_pc_that_sends_every_colour_is_asked_for_the_bit_rate_it_takes() {
    let sunshine = Options { full_colour: false, ..Options::default() };
    for (options, kbps) in [(Options::default(), 30_000), (sunshine, 20_000)] {
        let host = FakeHost::start_with(options);
        let desk = Desk::new();
        let id = desk.pair(&host);
        desk.service.ask(Request::Play {
            host: id,
            app: 1,
            attempt: 1,
            screen: None,
            choices: Choices { full_colour: true, adaptive_bitrate: false, ..Choices::default() },
        });
        wait_for("pictures", || desk.service.shell().counter.tally().frames > 0);
        assert_eq!(host.stream_report().expect("a stream").bitrate_kbps, kbps);
    }
}

#[test]
fn a_pc_that_cannot_change_its_rate_is_asked_for_the_stream_again_at_a_lower_one() {
    // As Sunshine and Apollo: they would not know what they are told.
    let host = FakeHost::start_with(Options { changes_bitrate: false, ..Options::default() });
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices { bitrate_kbps: Some(30_000), ..Choices::default() },
    });
    assert!(!rate(&desk).live);
    // A stream without a first picture is asked for again for that alone.
    wait_for("pictures", || desk.service.shell().counter.tally().frames > 20);
    host.lose_packets(30);
    let start = Instant::now();
    // Twenty seconds at least: a moment of trouble does not interrupt it.
    while host.streams_started() < 2 {
        assert!(start.elapsed() < Duration::from_secs(60), "the stream was never started again");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(start.elapsed() > Duration::from_secs(15), "{:?}", start.elapsed());
    let again = rate(&desk);
    assert_eq!(again.kbps, 18_000);
    wait_for("the host to stream at that rate", || {
        host.stream_report().is_some_and(|report| report.bitrate_kbps == 18_000)
    });
    assert_eq!(host.stream_report().expect("a stream").bitrate_changes, 0);
}

#[test]
fn a_stream_that_brings_no_picture_is_asked_for_again() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    // The first stream connects and brings nothing to see.
    host.send_no_pictures(1);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 2,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::Playing { attempt: 2, .. }).then_some(()));
    assert_eq!(host.streams_started(), 1);

    // Nobody leaves it: Leto gives it up by itself, and asks again.
    desk.wait(|event| match event {
        Event::Reconnecting { attempt: 2 } => Some(()),
        Event::StreamEnded { why, .. } => panic!("the stream ended: {why:?}"),
        _ => None,
    });
    assert_eq!(desk.service.shell().counter.tally().frames, 0);
    desk.wait(|event| match event {
        Event::Playing { attempt: 2, .. } => Some(()),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    wait_for("the pictures of the second stream", || {
        desk.service.shell().counter.tally().frames > 0
    });
    assert_eq!(host.streams_started(), 2);
    assert_eq!(host.running_app(), Some(1));
}

#[test]
fn a_pc_that_never_brings_a_picture_is_not_asked_for_ever() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    host.send_no_pictures(u32::MAX);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 2,
        screen: None,
        choices: Choices::default(),
    });
    // Asked for, then asked for again twice.
    for _ in 0..3 {
        desk.wait(|event| match event {
            Event::Playing { attempt: 2, .. } => Some(()),
            Event::PlayFailed { message, .. } => panic!("{message}"),
            Event::StreamEnded { why, .. } => panic!("the stream ended: {why:?}"),
            _ => None,
        });
    }
    wait_for("the third stream", || host.streams_started() == 3);
    // The third one is left to wait: it stays, and no fourth is asked for,
    // however long after. A slow machine can only make this pass.
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(host.streams_started(), 3);
    assert_eq!(desk.service.streaming(), Some(2));
    // Once the PC has pictures, they are shown.
    host.send_no_pictures(0);
    host.drop_stream();
    desk.wait(|event| match event {
        Event::Playing { attempt: 2, .. } => Some(()),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    wait_for("the pictures at last", || desk.service.shell().counter.tally().frames > 0);
    assert_eq!(host.streams_started(), 4);
}

#[test]
fn a_lost_stream_is_no_longer_asked_for_once_the_person_leaves() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 2,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::Playing { attempt: 2, .. }).then_some(()));

    host.refuse_streams(true);
    host.drop_stream();
    desk.wait(|event| matches!(event, Event::Reconnecting { attempt: 2 }).then_some(()));
    desk.service.ask(Request::Leave);
    host.refuse_streams(false);

    // Longer than the first waits before asking again.
    let quiet_until = Instant::now() + Duration::from_secs(5);
    while let Some(left) = quiet_until.checked_duration_since(Instant::now()) {
        match desk.news.recv_timeout(left) {
            Ok(Event::Playing { .. } | Event::PlayFailed { .. } | Event::StreamEnded { .. }) => {
                panic!("news of a stream the person left")
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    assert_eq!(desk.service.streaming(), None);
}

#[test]
fn a_lost_stream_the_pc_no_longer_lets_this_device_watch_ends_with_words() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 2,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::Playing { attempt: 2, .. }).then_some(()));

    host.refuse_streams(true);
    host.drop_stream();
    desk.wait(|event| matches!(event, Event::Reconnecting { attempt: 2 }).then_some(()));
    // Meanwhile the owner of the PC forgot this device: asking again would
    // never change that.
    host.forget_clients();
    let message = desk.wait(|event| match event {
        Event::PlayFailed { attempt: 2, message } => Some(message),
        Event::Playing { attempt: 2, .. } => panic!("the stream came back"),
        _ => None,
    });
    assert!(message.contains("Pair again"), "{message}");
}

/// Waits until `done` says so.
fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_camera_goes_along_with_a_stream_and_stops_when_it_is_left() {
    let host = FakeHost::start();
    let desk = Desk::with_camera();
    let id = desk.pair(&host);
    // The stand-in PC would take it, and the engine waits for a stream.
    assert!(desk.service.camera_open(CAMERA).is_err());
    assert!(!host.camera_report().open);

    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 4,
        screen: None,
        choices: Choices::default(),
    });
    // The news that the stream plays comes first: nothing waits for the
    // camera.
    let mut playing = false;
    let offer = desk.wait(|event| match event {
        Event::Playing { attempt: 4, .. } => {
            playing = true;
            None
        }
        Event::Camera { attempt: 4, offer } => Some(offer),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    assert!(playing);
    assert_eq!(offer, Some(CameraOffer { max_width: 1920, max_height: 1080, max_fps: 30 }));
    assert!(!host.camera_report().open, "nothing is sent until the person says so");

    let camera = desk.service.camera_open(CAMERA).unwrap();
    assert_eq!(host.camera_report().asked, Some((320, 240, 30)));
    // Three packets of something: what the pictures are is not the
    // engine's business.
    assert_eq!(desk.service.camera(camera, Duration::ZERO, true, &[7; 3000]), Some(true));
    wait_for("the camera to arrive", || host.camera_report().packets == 3);
    assert_eq!(host.camera_report().refused, 0);

    desk.service.ask(Request::Leave);
    assert_eq!(desk.service.camera(camera, Duration::ZERO, true, &[7; 3000]), None);
    wait_for("the PC to learn that the camera stopped", || !host.camera_report().open);
}

#[test]
fn a_camera_stops_with_a_stream_that_ends_and_when_asked() {
    let host = FakeHost::start();
    let desk = Desk::with_camera();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 2,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::Camera { attempt: 2, .. }).then_some(()));

    let first = desk.service.camera_open(CAMERA).unwrap();
    desk.service.camera_close(first);
    assert_eq!(desk.service.camera(first, Duration::ZERO, true, b"a picture"), None);
    wait_for("the PC to learn that the camera stopped", || !host.camera_report().open);

    // A camera that is asked for again takes the place of the one before,
    // and whoever still holds that one neither sends through it nor stops
    // it.
    let second = desk.service.camera_open(CAMERA).unwrap();
    let third = desk.service.camera_open(CAMERA).unwrap();
    assert_eq!(desk.service.camera(second, Duration::ZERO, true, b"a picture"), None);
    desk.service.camera_close(second);
    assert_eq!(desk.service.camera(third, Duration::ZERO, true, b"a picture"), Some(true));
    wait_for("the camera to arrive", || host.camera_report().packets == 1);
    assert!(host.camera_report().open);

    host.close_app();
    desk.wait(|event| matches!(event, Event::StreamEnded { attempt: 2, .. }).then_some(()));
    assert_eq!(desk.service.camera(third, Duration::ZERO, true, b"a picture"), None);
    wait_for("the PC to learn that the camera stopped", || !host.camera_report().open);

    // A stream that ended takes no camera, though nobody left it yet.
    assert!(desk.service.camera_open(CAMERA).is_err());
    assert!(!host.camera_report().open);
}

#[test]
fn a_camera_does_not_go_to_the_pc_of_the_stream_before() {
    let host = FakeHost::start();
    let desk = Desk::with_camera();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 2,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::Camera { attempt: 2, .. }).then_some(()));

    // Another stream is asked for, from a PC that is not there, with the
    // first one still connected: a camera is for the stream on screen, and
    // that one never played.
    let nobody = leto_client::HostId("nobody".to_owned());
    desk.service.ask(Request::Play {
        host: nobody,
        app: 1,
        attempt: 3,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::PlayFailed { attempt: 3, .. }).then_some(()));
    assert!(desk.service.camera_open(CAMERA).is_err());
    assert!(!host.camera_report().open);
}

#[test]
fn a_pc_that_takes_no_camera_says_so_and_one_that_refuses_is_explained() {
    let stock = FakeHost::start_with(Options { camera: None, ..Options::default() });
    let desk = Desk::with_camera();
    let id = desk.pair(&stock);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices::default(),
    });
    let offer = desk.wait(|event| match event {
        Event::Camera { attempt: 1, offer } => Some(offer),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    assert_eq!(offer, None);
    drop(desk);

    let host = FakeHost::start();
    let desk = Desk::with_camera();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::Camera { attempt: 1, .. }).then_some(()));
    host.refuse_camera(true);
    let message = desk.service.camera_open(CAMERA).unwrap_err();
    assert!(message.contains("does not let this device send its camera"), "{message}");
    assert!(message.ends_with('.'), "{message}");
    assert!(!host.camera_report().open);
}

#[test]
fn a_shell_without_a_camera_hears_nothing_about_one() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 2,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::Playing { attempt: 2, .. }).then_some(()));
    // Long enough for the news about a camera to have come, had the PC
    // been asked.
    host.close_app();
    desk.wait(|event| match event {
        Event::Camera { .. } => panic!("nobody has a camera to send"),
        Event::StreamEnded { attempt: 2, .. } => Some(()),
        _ => None,
    });
}

#[test]
fn a_shell_that_cannot_show_a_stream_says_why_and_starts_nothing() {
    let host = FakeHost::start();
    let desk = Desk::with(Some("This device cannot decode pictures."));
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices::default(),
    });
    let message = desk.wait(|event| match event {
        Event::PlayFailed { attempt: 1, message } => Some(message),
        _ => None,
    });
    assert_eq!(message, "This device cannot decode pictures.");
    assert_eq!(host.running_app(), None);
}

#[test]
fn what_apollo_refuses_is_explained_with_the_box_to_tick() {
    let host = FakeHost::start_with(Options {
        permissions: Some(permission::DEFAULT),
        ..Options::default()
    });
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices::default(),
    });
    let message = desk.wait(|event| match event {
        Event::PlayFailed { attempt: 1, message } => Some(message),
        _ => None,
    });
    assert!(message.contains("\"Launch Apps\""), "{message}");
}

#[test]
fn a_service_that_goes_away_leaves_its_stream() {
    let host = FakeHost::start();
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices::default(),
    });
    desk.wait(|event| matches!(event, Event::Playing { attempt: 1, .. }).then_some(()));
    // A host only misses a client it has met. The engine says that the
    // stream plays once the host has answered on the control connection,
    // which is a moment before the host hears that its answer arrived.
    let start = Instant::now();
    while !host.stream_report().is_some_and(|report| report.connected) {
        assert!(start.elapsed() < PATIENCE, "the host never met the client");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(host.stream_report().is_some_and(|report| !report.client_left));

    // The host is told. Were that one packet lost, it would have to miss
    // the client, which takes it seconds at best.
    drop(desk);
    let start = Instant::now();
    while !host.stream_report().is_some_and(|report| report.client_left) {
        assert!(start.elapsed() < CLIENT_MISSED_WITHIN, "the stream was never left");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn files_dropped_on_a_stream_go_to_its_pc_and_say_how_they_did() {
    use leto_client::engine::SendEnd;
    use leto_testhost::FilesTo;

    let desktop = Settings::new();
    let here = Settings::new();
    fs::create_dir_all(&desktop.0).unwrap();
    fs::create_dir_all(&here.0).unwrap();
    let host = FakeHost::start_with(Options {
        files: Some(FilesTo::folder(&desktop.0)),
        ..Options::default()
    });
    let desk = Desk::new();
    let id = desk.pair(&host);
    desk.service.ask(Request::Play {
        host: id,
        app: 1,
        attempt: 1,
        screen: None,
        choices: Choices::default(),
    });
    let taken = desk.wait(|event| match event {
        Event::Files { attempt: 1, taken } => Some(taken),
        Event::PlayFailed { message, .. } => panic!("{message}"),
        _ => None,
    });
    assert!(taken);

    fs::write(here.0.join("notes.txt"), b"hello").unwrap();
    desk.service.send_files(vec![here.0.join("notes.txt")]);
    let shown = desk.wait(|event| match event {
        Event::Sending(sending) => match sending.end {
            Some(SendEnd::Arrived { shown }) => Some(shown),
            Some(other) => panic!("{other:?}"),
            None => None,
        },
        _ => None,
    });
    assert_eq!(shown, ["notes.txt"]);
    assert_eq!(fs::read(desktop.0.join("notes.txt")).unwrap(), b"hello");

    // What cannot be read is told in words.
    desk.service.send_files(vec![here.0.join("gone.txt")]);
    let why = desk.wait(|event| match event {
        Event::Sending(sending) => match sending.end {
            Some(SendEnd::Failed(why)) => Some(why),
            Some(other) => panic!("{other:?}"),
            None => None,
        },
        _ => None,
    });
    assert_eq!(why, "Leto could not read \"gone.txt\" on this device.");
}
