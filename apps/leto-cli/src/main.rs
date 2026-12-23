//! Command-line interface to the Leto engine.
//!
//! Every capability of the engine is meant to be reachable from here, so that
//! scripts and agents can drive Leto without the graphical app. Each command
//! prints plain text by default and JSON with `--json`.

mod bridge;
mod companion;
mod pcs;
mod stream;
mod tunnel;

use std::{path::PathBuf, process::ExitCode, sync::Arc};

use clap::{Parser, Subcommand, ValueEnum};
use leto_client::{Client, Pin, StreamSettings};
use leto_core::{
    brand,
    engine::{Codec, Codecs, Decodable, SoundLayout},
    platform::Platform,
};
use leto_protocol::ports::{DEFAULT_BASE_PORT, PortMap, Service, Transport};
use serde::Serialize;

#[derive(Parser)]
#[command(name = "leto-cli", version, about = brand::TAGLINE)]
struct Cli {
    /// Print JSON instead of plain text.
    #[arg(long, global = true)]
    json: bool,

    /// Keep Leto's settings in this folder instead of the usual one.
    #[arg(long, global = true, value_name = "FOLDER")]
    settings: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the version and what this build can do on this system.
    About,
    /// List the network ports a host uses, for firewall and router rules.
    Ports {
        /// Base port every other port is derived from.
        #[arg(long, default_value_t = DEFAULT_BASE_PORT)]
        base: u16,
    },
    /// List the PCs Leto knows and the ones it finds on the network.
    Pcs {
        /// Seconds to listen for PCs announcing themselves.
        #[arg(long, default_value_t = 2, value_name = "SECONDS")]
        wait: u64,
    },
    /// Add a PC by address, for one the search does not find.
    Add {
        /// IP address or name, with `:port` if the PC does not use 47989.
        address: String,
    },
    /// Pair this device with a PC. Shows a PIN to type on the PC.
    Pair {
        /// Name, address or id of the PC.
        pc: String,
        /// Use this PIN instead of a random one.
        #[arg(long)]
        pin: Option<Pin>,
    },
    /// List the apps a paired PC offers.
    Apps {
        /// Name, address or id of the PC.
        pc: String,
    },
    /// Forget a PC, and ask it to forget this device.
    Forget {
        /// Name, address or id of the PC.
        pc: String,
    },
    /// Wake a paired PC that sleeps or is off, and wait until it answers.
    Wake {
        /// Name, address or id of the PC.
        pc: String,
        /// How long to wait for it, in seconds.
        #[arg(long, default_value_t = 120)]
        wait: u64,
    },
    /// Show the WireGuard tunnel Leto runs itself, give it one, or take it
    /// away. Through it Leto reaches a PC at home from anywhere, with no
    /// WireGuard app and no administrator rights.
    Tunnel {
        #[command(subcommand)]
        change: Option<TunnelChange>,
    },
    /// Stream an app for a moment and report what arrived. Shows no picture.
    Play {
        /// Name, address or id of the PC.
        pc: String,
        /// Title or id of the app.
        app: String,
        /// Seconds to stream for.
        #[arg(long, default_value_t = 5, value_name = "SECONDS")]
        seconds: u64,
        /// Width of the picture to ask for.
        #[arg(long, default_value_t = StreamSettings::default().width)]
        width: u32,
        /// Height of the picture to ask for.
        #[arg(long, default_value_t = StreamSettings::default().height)]
        height: u32,
        /// Pictures per second to ask for.
        #[arg(long, default_value_t = StreamSettings::default().fps)]
        fps: u32,
        /// Video bit rate to ask for, in kilobits per second.
        #[arg(long, default_value_t = StreamSettings::default().bitrate_kbps, value_name = "KBPS")]
        bitrate: u32,
        /// Ask the PC for a screen of its own in that size and pace. Apollo
        /// makes one; others ignore it.
        #[arg(long)]
        virtual_display: bool,
        /// Send the PC this device's microphone meanwhile, if it takes one.
        #[arg(long)]
        microphone: bool,
        /// Send the PC this device's camera meanwhile, if it takes one. With
        /// LETO_CAMERA=card in the environment, a test card instead.
        #[arg(long)]
        camera: bool,
        /// The codec to ask for. Automatic is the best one this device's
        /// graphics card decodes, AV1 then H.265, or else H.264. H.264 is
        /// offered too in any case: every PC sends it.
        #[arg(long, value_enum, default_value_t = CodecChoice::Automatic)]
        codec: CodecChoice,
        /// Ask for a colour for every pixel (4:4:4), which a PC shared by
        /// Leto itself sends.
        #[arg(long)]
        full_colour: bool,
        /// Ask for HDR, from a PC that encodes it in a codec this device's
        /// graphics card decodes with ten bits. Windows only.
        #[arg(long, conflicts_with = "software")]
        hdr: bool,
        /// The speakers to ask the sound for.
        #[arg(long, value_enum, default_value_t = SoundChoice::Stereo)]
        sound: SoundChoice,
        /// Decode on the processor, never on the graphics card.
        #[arg(long)]
        software: bool,
    },
    /// Close the app running on a PC.
    Quit {
        /// Name, address or id of the PC.
        pc: String,
    },
    /// Put files and folders of this device on the desktop of a PC shared
    /// by Leto itself. Nothing there is written over: a name that is taken
    /// gets a number.
    Send {
        /// Name, address or id of the PC.
        pc: String,
        /// The files and folders to send.
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// On the PC that is shared: take the camera of your devices, beside
    /// the Apollo or the Sunshine of this PC, until Ctrl+C. The Leto app
    /// does the same behind "This PC".
    Companion {
        /// The folder where Apollo keeps its settings, when it is not where
        /// Apollo usually installs itself.
        #[arg(long, value_name = "FOLDER")]
        apollo: Option<PathBuf>,
        /// Keep what the camera sees in this PNG file, written again every
        /// two seconds, to look at.
        #[arg(long, value_name = "FILE")]
        save: Option<PathBuf>,
        /// Answer this computer alone, not the network.
        #[arg(long)]
        local: bool,
    },
    /// Serve the web client to browsers and reach the PCs for them, until
    /// stopped. Shows the address to open and the code a new browser needs.
    Bridge {
        /// The port browsers open.
        #[arg(long, default_value_t = leto_bridge::DEFAULT_PORT)]
        port: u16,
        /// The folder `cargo xtask web` built the web client into.
        #[arg(long, default_value = "dist/web", value_name = "FOLDER")]
        web: PathBuf,
        /// Only for browsers on this computer.
        #[arg(long)]
        local: bool,
        /// Forget every browser: each one needs the code again.
        #[arg(long)]
        forget_browsers: bool,
    },
}

#[derive(Subcommand)]
enum TunnelChange {
    /// Use the tunnel a WireGuard file describes, instead of any other.
    /// Give Leto a peer of its own: keys that the WireGuard app uses at
    /// the same time would cut each other off.
    Use {
        /// The WireGuard file, as a server or the WireGuard app writes it.
        /// `-` reads it from the standard input.
        file: PathBuf,
    },
    /// Stop using the tunnel and forget its file.
    Remove,
}

#[derive(Serialize)]
struct About {
    name: &'static str,
    version: &'static str,
    homepage: &'static str,
    platform: Option<Platform>,
    can_host: bool,
    /// The folder of Leto's logs, to send to whoever helps.
    logs: Option<PathBuf>,
}

#[derive(Serialize)]
struct PortRow {
    service: Service,
    port: u16,
    transport: Transport,
    baseline: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // The bridge runs for long, beside other commands: it keeps its own log.
    let program =
        if matches!(cli.command, Command::Bridge { .. }) { "leto-bridge" } else { "leto-cli" };
    if let Ok(settings) = settings_folder(&cli) {
        leto_client::logs::start(program, &settings);
    }
    match run(&cli) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            log::error!("{message}");
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> Result<String, String> {
    let json = cli.json;
    match &cli.command {
        Command::About => about(settings_folder(cli).ok(), json),
        Command::Ports { base } => ports(*base, json),
        Command::Pcs { wait } => pcs::list(&client(cli)?, *wait, json),
        Command::Add { address } => pcs::add(&client(cli)?, address, json),
        Command::Pair { pc, pin } => pcs::pair(&client(cli)?, pc, *pin, json),
        Command::Apps { pc } => pcs::apps(&client(cli)?, pc, json),
        Command::Forget { pc } => pcs::forget(&client(cli)?, pc, json),
        Command::Wake { pc, wait } => pcs::wake(&client(cli)?, pc, *wait, json),
        Command::Tunnel { change: None } => tunnel::show(&client(cli)?, json),
        Command::Tunnel { change: Some(TunnelChange::Use { file }) } => {
            tunnel::use_file(&client(cli)?, file, json)
        }
        Command::Tunnel { change: Some(TunnelChange::Remove) } => {
            tunnel::remove(&client(cli)?, json)
        }
        Command::Play {
            pc,
            app,
            seconds,
            width,
            height,
            fps,
            bitrate,
            virtual_display,
            microphone,
            camera,
            codec,
            full_colour,
            hdr,
            sound,
            software,
        } => {
            let codecs = codec.offered(leto_media::decodable(), !*software);
            let settings = StreamSettings {
                width: *width,
                height: *height,
                fps: *fps,
                bitrate_kbps: *bitrate,
                virtual_display: *virtual_display,
                codecs,
                full_colour: *full_colour,
                hdr: if *hdr {
                    codecs.shared_with(leto_media::decodable_in_ten_bits())
                } else {
                    Codecs::NONE
                },
                sound: sound.layout(),
                ..StreamSettings::default()
            };
            let card = std::env::var_os("LETO_CAMERA").is_some_and(|camera| camera == "card");
            let which = if card { stream::WhichCamera::Card } else { stream::WhichCamera::System };
            let back = stream::Back { microphone: *microphone, camera: camera.then_some(which) };
            let client = Arc::new(client(cli)?);
            let asked = stream::Asked { settings, hardware: !*software };
            stream::play(&client, pc, app, *seconds, asked, back, json)
        }
        Command::Quit { pc } => stream::quit(&client(cli)?, pc, json),
        Command::Send { pc, files } => stream::send(&client(cli)?, pc, files, json),
        Command::Companion { apollo, save, local } => {
            companion::run(apollo.as_deref(), save.as_deref(), *local)
        }
        Command::Bridge { port, web, local, forget_browsers } => {
            let asked = bridge::Asked {
                port: *port,
                web,
                local: *local,
                forget_browsers: *forget_browsers,
            };
            // The bridge's own files go next to the engine's.
            let folder = settings_folder(cli)?.join("bridge");
            bridge::run(client(cli)?, folder, &asked, json)
        }
    }
}

/// The speakers `play` asks the sound for.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum SoundChoice {
    Stereo,
    #[value(name = "5.1")]
    Surround51,
    #[value(name = "7.1")]
    Surround71,
}

impl SoundChoice {
    const fn layout(self) -> SoundLayout {
        match self {
            Self::Stereo => SoundLayout::Stereo,
            Self::Surround51 => SoundLayout::Surround51,
            Self::Surround71 => SoundLayout::Surround71,
        }
    }
}

/// Where Leto's settings are, as the person asked.
/// The codec a stream is asked in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CodecChoice {
    Automatic,
    Av1,
    H265,
    H264,
}

impl CodecChoice {
    /// The codecs the PC is offered by a device that decodes `decodable`,
    /// on its graphics card when `hardware`.
    fn offered(self, decodable: Decodable, hardware: bool) -> Codecs {
        let chosen = match self {
            Self::Automatic if hardware => decodable.hardware,
            Self::Automatic => Codecs::NONE,
            // Asked for by name, it is offered whether it decodes or not:
            // the report says what came of it.
            Self::Av1 => Codecs::of(Codec::Av1),
            Self::H265 => Codecs::of(Codec::H265),
            Self::H264 => Codecs::NONE,
        };
        chosen.with(Codec::H264)
    }
}

fn settings_folder(cli: &Cli) -> Result<PathBuf, String> {
    match &cli.settings {
        Some(folder) => Ok(folder.clone()),
        None => leto_client::default_directory().map_err(|error| error.to_string()),
    }
}

/// Opens the client engine with the settings the person asked for.
fn client(cli: &Cli) -> Result<Client, String> {
    match &cli.settings {
        Some(folder) => Client::open(folder),
        None => Client::open_default(),
    }
    .map_err(|error| error.to_string())
}

fn about(settings: Option<PathBuf>, json: bool) -> Result<String, String> {
    let platform = Platform::current();
    let about = About {
        name: brand::NAME,
        version: leto_core::VERSION,
        homepage: brand::HOMEPAGE,
        platform,
        can_host: platform.is_some_and(Platform::can_host),
        logs: settings.as_deref().map(leto_client::logs::folder),
    };
    if json {
        return to_json(&about);
    }
    let platform_name = platform.map_or("unsupported platform", Platform::name);
    let role = if about.can_host { "host and client" } else { "client only" };
    let logs = about.logs.as_ref().map_or("none".into(), |folder| folder.display().to_string());
    Ok(format!(
        "{} {}\n{}\n{}\nPlatform: {platform_name} ({role})\nLogs: {logs}",
        about.name,
        about.version,
        brand::TAGLINE,
        about.homepage
    ))
}

fn ports(base: u16, json: bool) -> Result<String, String> {
    let map = PortMap::new(base).map_err(|e| e.to_string())?;
    let rows: Vec<PortRow> = Service::ALL
        .into_iter()
        .map(|service| PortRow {
            service,
            port: map.port(service),
            transport: service.transport(),
            baseline: service.is_baseline(),
        })
        .collect();
    if json {
        return to_json(&rows);
    }
    let mut lines = vec![format!("{:<11} {:>5}  {}", "SERVICE", "PORT", "TRANSPORT")];
    for row in &rows {
        let note = if row.baseline { "" } else { "  (extension)" };
        lines.push(format!("{:<11} {:>5}  {}{note}", row.service.name(), row.port, row.transport));
    }
    Ok(lines.join("\n"))
}

fn to_json<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string_pretty(value).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_definition_is_consistent() {
        use clap::CommandFactory as _;
        Cli::command().debug_assert();
    }

    #[test]
    fn ports_lists_every_service_from_the_default_base() {
        let text = ports(DEFAULT_BASE_PORT, false).expect("default base is valid");
        assert_eq!(text.lines().count(), 1 + Service::ALL.len());
        assert!(text.contains("HTTP        47989  TCP"));
        assert!(text.contains("Microphone  48001  UDP  (extension)"));
    }

    #[test]
    fn ports_as_json_is_machine_readable() {
        let json = ports(DEFAULT_BASE_PORT, true).expect("default base is valid");
        let rows: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(rows[1]["service"], "http");
        assert_eq!(rows[1]["port"], 47989);
        assert_eq!(rows[1]["transport"], "tcp");
    }

    #[test]
    fn an_invalid_base_port_is_reported() {
        let error = ports(80, false).expect_err("port 80 is out of range");
        assert!(error.contains("out of range"));
    }
}
