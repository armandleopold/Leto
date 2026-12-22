//! Keeps a stand-in host running, to try a Leto client by hand.
//!
//! ```sh
//! cargo run -p leto-testhost --example serve -- --port 47989 --announce
//! ```
//!
//! Pair from the client, then type the PIN it shows here and press Enter, as
//! you would in the pairing page of a real host. While a client is streaming,
//! type `close` to close the app as its owner would on the host, or `drop`
//! to break the stream and leave the app running.
//!
//! With `--apollo` the host behaves as an Apollo that already knows another
//! device: this one may only list the apps and watch. Type `allow` to give it
//! every permission, as on Apollo's PIN page, and `restrict` to take them
//! back.
//!
//! The host takes the microphone of a client that sends one, like the
//! microphone build of Apollo, and shows how loud it is on the test card.
//! Type `voice` to save what it heard lately as a sound file to listen to.
//! With `--no-microphone` it takes none, like a stock Sunshine or Apollo.
//!
//! It also takes the camera of a client, the way Leto's own host will, and
//! shows it in a corner of the test card. Type `camera` to save the last
//! picture it saw, `camera off` to refuse cameras as the owner of a host
//! could, and `camera on` to take them again. With `--no-camera` it takes
//! none, like every Sunshine and Apollo.
//!
//! It shares a clipboard with the device that streams, as Apollo and
//! Leto's own host share the PC's: type `clipboard` to see what is on it,
//! and `clipboard <text>` to put text there, as if copied on the PC.
//!
//! Type `lose 20` to lose that many of a hundred video packets on the way,
//! as a poor network does, `lose 0` to stop, and `rate` to see the bit rate
//! the stream is at and how many times the client changed it.
//!
//! With `--clear-pictures` it does not offer to encrypt its pictures, like a
//! Sunshine or an Apollo on a local network as they are installed.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use image::{ImageFormat, Rgb, RgbImage};
use leto_core::model::Pin;
use leto_host::pages::ONE_TIME_LASTS;
use leto_testhost::{
    ApolloPages, App, Clipboard, FakeHost, FilesTo, HOST_ID, KeptText, Options, permission,
};

/// How many inputs the "inputs" command prints, counted from the last.
const SHOWN_INPUTS: usize = 24;

/// Where the "voice" command saves what the client's microphone sent.
const VOICE_FILE: &str = "leto-voice.wav";
/// Samples per second in what the host heard.
const VOICE_RATE: u32 = 48_000;

/// Where the "camera" command saves the last picture of the client's camera.
const CAMERA_FILE: &str = "leto-camera.png";

/// Who signs in to the stand-in for Apollo's pages.
const PAGES_NAME: &str = "leto";
const PAGES_PASSWORD: &str = "leto";

const USAGE: &str = "\
Usage: serve [--name NAME] [--id ID] [--port PORT] [--announce] [--apollo]
             [--no-microphone] [--no-camera] [--camera WxH] [--clear-pictures]
             [--files FOLDER]

  --name NAME   The name the host gives itself (default: Salon)
  --id ID       The unique id it reports (default: a fixed one)
  --port PORT   The port to listen on (default: any free port). The other
                ports are then counted from it, as Sunshine and Apollo do:
                HTTPS 5 below, RTSP 21 above, pictures, control and sound
                9, 10 and 11 above, the camera 13 above
  --announce    Listen on every interface and announce the host on the
                network, so that clients find it on their own
  --apollo      Behave as an Apollo host that lets a newly paired device
                list the apps and watch, and nothing else
  --no-microphone
                Take no microphone from the client, like a stock Sunshine or
                Apollo
  --no-camera   Take no camera from the client, like every Sunshine and
                Apollo
  --camera WxH  Take pictures of a camera no larger than this, for example
                640x360 (default: 1920x1080). A client halves a larger
                camera until it fits
  --clear-pictures
                Do not offer to encrypt the pictures, like a Sunshine or an
                Apollo on a local network as they are installed
  --files FOLDER
                Take the files a client drops on its stream, as Leto's own
                host does, and put them in this folder
";

/// A width and a height, written like `640x360`.
fn largest(size: &str) -> Option<(u32, u32)> {
    let (width, height) = size.split_once('x')?;
    let size = (width.parse().ok()?, height.parse().ok()?);
    (size.0 > 0 && size.1 > 0).then_some(size)
}

fn main() -> ExitCode {
    let mut options = Options {
        // Real hosts wait until someone types the PIN.
        pin_patience: Duration::from_secs(300),
        apps: vec![
            app(1, "Desktop", true, [38, 70, 83], [20, 33, 61]),
            app(881_448_767, "Steam Big Picture", false, [27, 40, 56], [102, 192, 244]),
            app(1_093_255_277, "Hades II", true, [120, 28, 40], [245, 150, 60]),
            app(205_433_908, "Blender", false, [234, 118, 0], [60, 60, 60]),
            // An app whose cover is not a picture Leto can show.
            App { id: 7, title: "Notepad".to_owned(), hdr: false, cover: b"not an image".to_vec() },
        ],
        id: HOST_ID.to_owned(),
        ..Options::default()
    };
    // The clipboard of the "PC", which the "clipboard" command shows.
    let clipboard = Arc::new(KeptText::default());
    options.clipboard = Some(clipboard.clone());
    let mut announce = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(());
        let parsed = match arg.as_str() {
            "--name" => value().map(|name| options.name = name),
            "--id" => value().map(|id| options.id = id),
            "--port" => value().and_then(|port| port.parse().map_err(|_| ())).map(|port| {
                options.port = port;
                // A port asked for by number brings the others with it, as
                // on a real host: a firewall or a tunnel can name them.
                options.real_ports = true;
            }),
            "--announce" => {
                announce = true;
                Ok(())
            }
            "--apollo" => {
                options.permissions = Some(permission::DEFAULT);
                Ok(())
            }
            "--no-microphone" => {
                options.microphone = false;
                Ok(())
            }
            "--clear-pictures" => {
                options.encrypt_video = false;
                Ok(())
            }
            "--no-camera" => {
                options.camera = None;
                Ok(())
            }
            "--camera" => value().and_then(|size| largest(&size).ok_or(())).map(|size| {
                options.camera = Some(size);
            }),
            "--files" => value().map(|folder| options.files = Some(FilesTo::folder(folder))),
            _ => Err(()),
        };
        if parsed.is_err() {
            eprint!("{USAGE}");
            return ExitCode::FAILURE;
        }
    }
    if announce {
        options.interface = "0.0.0.0".to_owned();
    }

    let name = options.name.clone();
    let host = Arc::new(FakeHost::start_with(options));
    println!("Stand-in host \"{name}\" is listening on port {}.", host.port());
    match host.camera_port() {
        Some(port) => println!("It takes a camera, asked for on port {port}."),
        None => println!("It takes no camera."),
    }

    // Kept alive until the end: dropping it withdraws the announcement.
    let _announcement = announce.then(|| {
        let daemon = mdns_sd::ServiceDaemon::new().expect("mDNS needs a network interface");
        let service = mdns_sd::ServiceInfo::new(
            "_nvstream._tcp.local.",
            &name,
            &format!("{}.local.", name.to_lowercase().replace(' ', "-")),
            "",
            host.port(),
            None,
        )
        .expect("the service description is valid")
        .enable_addr_auto();
        daemon.register(service).expect("the announcement can be registered");
        println!("It announces itself on the network.");
        daemon
    });

    println!("Pair from a client, then type the PIN it shows here and press Enter.");
    println!("Type \"close\" to close the running app, \"drop\" to break the stream.");
    println!(
        "Type \"lose 10\" to lose a tenth of the pictures' packets, \"rate\" for the bit rate."
    );
    println!("Type \"busy\" to start no stream for now, \"free\" to start them again.");
    println!("Type \"blank\" for the next stream to bring no pictures.");
    println!("Type \"allow\" or \"restrict\" to change what paired devices may do.");
    println!(
        "Type \"folder <path>\" to write there what an Apollo keeps, for a Leto that shares this PC, and to answer as Apollo's pages do."
    );
    println!(
        "With pages: \"streaming <uuid>\" for a device to be streaming, \"await <pin>\" for a PIN to be waited for, \"sign out\" to forget who signed in."
    );
    println!("Type \"inputs\" to see what the keyboard, mouse and gamepads of the client sent.");
    println!("Type \"voice\" to save what the microphone of the client sent to {VOICE_FILE}.");
    println!("Type \"camera\" to save what the camera of the client shows to {CAMERA_FILE},");
    println!("\"camera off\" to refuse cameras and \"camera on\" to take them again.");
    println!(
        "Type \"clipboard\" to see what is on the clipboard, \"clipboard <text>\" to copy text."
    );
    // Apollo's own pages, once a folder was written for them.
    let mut pages: Option<ApolloPages> = None;
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        match line.trim() {
            "close" => {
                host.close_app();
                println!("The app is closed.");
            }
            "drop" => {
                host.drop_stream();
                println!("The stream is broken. The app keeps running.");
            }
            "busy" => {
                host.refuse_streams(true);
                println!("The host starts no stream for now, and says it is busy.");
            }
            "blank" => {
                host.send_no_pictures(1);
                println!("The next stream brings no pictures. The one after does.");
            }
            "free" => {
                host.refuse_streams(false);
                println!("The host starts streams again.");
            }
            losing if losing.starts_with("lose ") => {
                match losing.trim_start_matches("lose ").trim().parse() {
                    Ok(percent) => {
                        host.lose_packets(percent);
                        println!("Of a hundred packets of pictures, {percent} do not leave.");
                    }
                    Err(_) => println!("Type how many of a hundred: \"lose 10\"."),
                }
            }
            "rate" => match host.stream_report() {
                Some(report) => println!(
                    "The client asks for {} kbit/s, changed {} times, pictures {}.",
                    report.bitrate_kbps,
                    report.bitrate_changes,
                    if report.spread { "spread out" } else { "sent at once" }
                ),
                None => println!("No stream was started."),
            },
            "allow" => {
                host.set_permissions(Some(permission::ALL));
                println!("Paired devices may do everything.");
            }
            "restrict" => {
                host.set_permissions(Some(permission::DEFAULT));
                println!("Paired devices may list the apps and watch.");
            }
            "inputs" => {
                // The most recent ones: a mouse alone sends hundreds.
                let inputs = host.inputs();
                let skipped = inputs.len().saturating_sub(SHOWN_INPUTS);
                println!("{} inputs received in this stream.", inputs.len());
                for input in &inputs[skipped..] {
                    println!("  {input:?}");
                }
            }
            "voice" => {
                let heard = host.heard();
                if heard.is_empty() {
                    println!("The microphone of the client sent nothing in this stream.");
                    continue;
                }
                // As loud as the client's own meter says: 1 for a tone that
                // reaches the limits.
                let last = &heard[heard.len().saturating_sub(VOICE_RATE as usize)..];
                let mean =
                    last.iter().map(|sample| sample * sample).sum::<f32>() / last.len() as f32;
                println!(
                    "Heard {:.1} seconds lately, the last one at {:.0}% of the loudest.",
                    heard.len() as f32 / VOICE_RATE as f32,
                    (mean * 2.0).sqrt().min(1.0) * 100.0
                );
                match fs::write(VOICE_FILE, wav(&heard)) {
                    Ok(()) => {
                        println!("Saved to {VOICE_FILE}: play it to hear what the host heard.")
                    }
                    Err(error) => println!("Could not save {VOICE_FILE}: {error}"),
                }
            }
            "camera" => {
                let report = host.camera_report();
                println!(
                    "{} pictures received, {} of them key frames, {} lost; {} packets, {} refused.",
                    report.pictures, report.key_frames, report.lost, report.packets, report.refused
                );
                let Some(seen) = host.seen() else {
                    println!("No client is sending its camera.");
                    continue;
                };
                let saved = image::save_buffer(
                    CAMERA_FILE,
                    &seen.rgba,
                    u32::try_from(seen.width).expect("a picture is not that wide"),
                    u32::try_from(seen.height).expect("a picture is not that tall"),
                    image::ColorType::Rgba8,
                );
                match saved {
                    Ok(()) => println!(
                        "Saved the last one, {} by {}, to {CAMERA_FILE}.",
                        seen.width, seen.height
                    ),
                    Err(error) => println!("Could not save {CAMERA_FILE}: {error}"),
                }
            }
            "clipboard" => match clipboard.text() {
                Some(text) => println!("On the clipboard: {text:?}"),
                None => println!("Nothing is on the clipboard."),
            },
            copied if copied.starts_with("clipboard ") => {
                let text = copied.trim_start_matches("clipboard ");
                clipboard.set_text(text);
                println!("Copied {text:?}: the device that streams can paste it.");
            }
            "camera off" => {
                host.refuse_camera(true);
                println!("Devices may no longer send their camera.");
            }
            "camera on" => {
                host.refuse_camera(false);
                println!("Devices may send their camera.");
            }
            folder if folder.starts_with("folder ") => {
                // Every device as the first one paired with Apollo, which
                // may do everything.
                let folder = folder["folder ".len()..].trim();
                match host.write_apollo_folder(Path::new(folder), Some(permission::ALL)) {
                    Ok(()) => println!(
                        "Wrote in {folder} what an Apollo keeps: `leto-cli companion --apollo {folder}`."
                    ),
                    Err(error) => println!("Could not write in {folder}: {error}"),
                }
                // Its pages too, for a Leto that changes what a device may
                // do: the ones before are let go of first, for their port.
                pages = None;
                match ApolloPages::start(Path::new(folder), PAGES_NAME, PAGES_PASSWORD) {
                    Ok(started) => {
                        println!(
                            "Apollo's pages answer on port {}: sign in as {PAGES_NAME} with the password {PAGES_PASSWORD}.",
                            started.port()
                        );
                        started.give_one_time_pins_to(one_time_pins(&host, folder));
                        pages = Some(started);
                    }
                    Err(error) => println!("Apollo's pages did not start: {error}"),
                }
            }
            "sign out" => match &pages {
                Some(pages) => {
                    pages.sign_out();
                    println!("Apollo's pages forgot who signed in.");
                }
                None => println!("No pages yet: type \"folder <path>\" first."),
            },
            asked if asked.starts_with("streaming ") || asked.starts_with("await ") => {
                let (what, about) = asked.split_once(' ').unwrap_or((asked, ""));
                match (&pages, what) {
                    (Some(pages), "streaming") => {
                        pages.connect(about.trim());
                        println!("The pages say the device {} is streaming.", about.trim());
                    }
                    (Some(pages), _) => {
                        pages.await_pin(about.trim());
                        println!("The pages wait for the PIN {} to be typed.", about.trim());
                    }
                    (None, _) => println!("No pages yet: type \"folder <path>\" first."),
                }
            }
            other => match other.parse::<Pin>() {
                Ok(pin) => {
                    host.type_pin(pin);
                    println!("PIN {pin} entered.");
                }
                Err(error) => println!("{error}"),
            },
        }
    }
    ExitCode::SUCCESS
}

/// One channel of sound as a WAV file: 16 bits a sample, uncompressed.
fn wav(samples: &[f32]) -> Vec<u8> {
    let data = u32::try_from(samples.len() * 2).expect("ten seconds of sound are small");
    let mut file = Vec::with_capacity(44 + samples.len() * 2);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(36 + data).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt ");
    // A format block of 16 bytes: plain samples, one channel.
    file.extend_from_slice(&16u32.to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&VOICE_RATE.to_le_bytes());
    // Bytes per second, bytes per sample, bits per sample.
    file.extend_from_slice(&(VOICE_RATE * 2).to_le_bytes());
    file.extend_from_slice(&2u16.to_le_bytes());
    file.extend_from_slice(&16u16.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend_from_slice(&data.to_le_bytes());
    for sample in samples {
        let level = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
        file.extend_from_slice(&level.to_le_bytes());
    }
    file
}

/// An app with a generated cover: a gradient in the usual box-art shape.
fn app(id: u32, title: &str, hdr: bool, top: [u8; 3], bottom: [u8; 3]) -> App {
    const WIDTH: u32 = 300;
    const HEIGHT: u32 = 450;
    let image = RgbImage::from_fn(WIDTH, HEIGHT, |x, y| {
        // Top colour to bottom colour, a little lighter towards the right.
        let down = y as f32 / HEIGHT as f32;
        let across = x as f32 / WIDTH as f32;
        let mix = |from: u8, to: u8| {
            let mixed = f32::from(from) * (1.0 - down) + f32::from(to) * down;
            (mixed + across * 24.0).clamp(0.0, 255.0) as u8
        };
        Rgb([mix(top[0], bottom[0]), mix(top[1], bottom[1]), mix(top[2], bottom[2])])
    });
    let mut cover = io::Cursor::new(Vec::new());
    image.write_to(&mut cover, ImageFormat::Png).expect("a PNG can be written to memory");
    App { id, title: title.to_owned(), hdr, cover: cover.into_inner() }
}

/// What the pages do with a one-time PIN: the host pairs with it, and the
/// folder says so once it has, as Apollo's own file does.
fn one_time_pins(host: &Arc<FakeHost>, folder: &str) -> impl Fn(Pin, &str) + Send + 'static {
    let (host, folder) = (Arc::clone(host), PathBuf::from(folder));
    move |pin, passphrase| {
        host.invite(pin, passphrase, ONE_TIME_LASTS);
        let (host, folder, before) = (Arc::clone(&host), folder.clone(), host.paired_clients());
        thread::spawn(move || {
            let start = Instant::now();
            while host.paired_clients() == before {
                if start.elapsed() > ONE_TIME_LASTS {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
            if let Err(error) = host.write_apollo_folder(&folder, Some(permission::ALL)) {
                println!("Could not write in {}: {error}", folder.display());
            }
        });
    }
}
