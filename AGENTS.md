# Working on Leto

Guide for anyone changing this repository, people and coding agents alike.

## What Leto is

One app for remote desktop and game streaming, written in Rust: the host that
shares a PC and the clients for desktop, mobile and the web. It stays
compatible with the Moonlight protocol and starts from Apollo, Artemis and
Super Artemis. Read `docs/architecture.md` first, then `docs/roadmap.md`.

## Commands

```sh
cargo run -p leto          # the app
cargo run -p leto-cli -- pcs
cargo xtask ci             # everything the pipeline checks
cargo xtask web            # the web client, into dist/web
cargo xtask installer      # the Windows installer, from the files of a release
cargo xtask android        # the Android app, into dist/android/leto.apk
cargo run -p leto-cli -- bridge   # serves the web client to browsers
```

Building needs a C++ compiler, for the H.264 codec (OpenH264, built from
source). With [NASM](https://www.nasm.us) on the `PATH` the codec is built
with its fast assembly routines; without it the build still works and
decoding is several times slower. On Linux, sound needs the ALSA headers,
gamepads need the udev headers and the camera needs libclang
(`libasound2-dev`, `libudev-dev` and `libclang-dev` on Debian and Ubuntu).

No gaming PC at hand? This keeps a stand-in host running on this machine. The
app finds it, and you type the PIN the app shows into its terminal. It streams
a test card and a melody, and draws on the card what your keyboard, mouse and
gamepad do. Type `close` to close the running app as its owner would, `drop`
to break the stream, `busy` and `free` to refuse new streams for a while, or
`inputs` to list what it received:

```sh
cargo run -p leto-testhost --example serve -- --port 47989 --announce
```

With `--apollo` it behaves as an Apollo that already knows another device: a
newly paired one may list the apps and watch, and nothing else. Type `allow`
to give it every permission, as on Apollo's PIN page, and `restrict` to take
them back.

The stand-in host takes a microphone, like the microphone build of Apollo. A
meter on the right of its test card rises with what the client sends, and
`voice` saves the last ten seconds it heard to `leto-voice.wav`, to listen
to. With `--no-microphone` it takes none, like a stock Sunshine or Apollo.

It takes a camera too, as Leto's own host will and as no Sunshine or Apollo
does: what a client sends shows in a corner of its test card. `camera` says
what arrived and saves the last picture to `leto-camera.png`, `camera off`
refuses new ones as an owner would, and `camera on` takes them again. With
`--no-camera` it takes none, and with `--camera 640x360` none larger than
that, which a client answers by halving its own.

It shares a clipboard with the device that streams, as Leto's own host
shares the PC's: `clipboard` shows what is on it, and `clipboard <text>`
copies text there, as if copied on the PC. With `--apollo` only as far as
the device is allowed, as on Apollo, which `allow` does.

Type `lose 20` to lose that many of a hundred video packets, as a poor
network does (`lose 0` stops), and `rate` to see the bit rate the stream is
at: with "Adaptive bitrate" on, the client brings it down.

With `--clear-pictures` it does not offer to encrypt its pictures, like a
Sunshine or an Apollo on a local network as they are installed: the statistics
of the stream and the log say so.

Leto is one program, host and client: the app shares the PC it runs on
from its settings (`apps/leto/src/host.rs`): the sections Sharing, Apps, and
Camera & mic received hold all that is set and shown about it. There is no
separate host program. Only one app runs at a time for one settings
folder (`leto_system::instance`): started again, it asks the one that runs
to show its window, even put away beside the clock, and ends. On Linux,
give a second one its own `XDG_CONFIG_HOME` to run two. The app shows a PC at an address of the computer
it runs on as "This PC", which is shared and not streamed: reach a stand-in
host on the same computer at `127.0.0.1`.

The app works beside no Apollo any more. `leto-cli companion` still does: it
takes the camera of the devices an Apollo or a Sunshine is paired with
(`crates/leto-host`), and reads their settings folder without ever writing
there. No Apollo at hand? `FakeHost::write_apollo_folder` writes the folder of
one, as `crates/leto-host/tests/companion.rs` does, and so does `folder <path>`
typed into the stand-in host; `--apollo` names it for `leto-cli`. Never log
what `apollo.rs` reads from `credentials`. `leto_host::pages` asks Apollo's own
pages for what its owner changes about a device; only its tests use it now
(`crates/leto-host/tests/pages.rs`), with stand-in pages
(`leto_testhost::ApolloPages`), which `folder <path>` starts too (name `leto`,
password `leto`; `streaming <uuid>`, `await <pin>` and `sign out` typed there
drive them). Never log that password, nor what Apollo gives back for it.

While this PC is shared, the first screen shows a card for each device paired
with it, under the PCs, with an icon its owner picks (kept in the settings,
guessed from its name until then). A card opens the device's page: its icon,
its name, what it may do, its stream and unpairing; a last card pairs one more
(`apps/leto/src/host/own.rs`, `registered.rs`).

The page "Pair a device" also shows a QR code that pairs a device with a
camera, made by Leto's own host (`apps/leto/src/host/invite.rs`,
`leto_core::invite`; the stand-in pages of Apollo make one of Apollo's too).
To try the scan without a camera, take a picture of the
window that shows the code, start a second app with its own
`XDG_CONFIG_HOME` and `LETO_CAMERA=<that picture>`, and choose "Add a PC",
then "Scan a QR code". What the code holds is a secret: never log it.

"Share this PC", in the settings under Sharing, makes the app a host
of its own on port 48089 (`leto_host::desktop`): the screen and the sound of
a Windows PC, its keyboard and mouse, and the gamepads of a device plugged
into it through the ViGEmBus driver (`leto_system::pads`; the
pipeline has that driver only in its installer job), with no Apollo. When a
device asks to pair, a window comes over whatever the app shows, except a
stream, and asks for the code the device shows and for a name
(`apps/leto/src/host/own.rs`); a Leto put away beside the clock comes back
in front for it. Once paired, the device has its card under the PCs, and a page that renames it, ends its stream and unpairs
it. Anywhere else than on Windows, `LETO_HOST_SCREEN=card` in the app's
environment has it stream the test card and its melody, which is enough to
try all of that: `leto-cli add 127.0.0.1:48089`, `leto-cli pair
127.0.0.1:48089 --pin 1234`, type 1234 in the window, then `leto-cli play
127.0.0.1:48089 Desktop`. Give `leto-cli` its own `--settings` folder: the
app holds the usual one. What the host keeps is in the `host` folder next
to the settings, its list of apps with it (`apps.json`,
`leto_host::apps`): the first start takes over the list of the Apollo or
Sunshine it finds, and never reads it again.
Remove `apps.json` there to try that first start again. That host takes the files a device drops on its
stream (`leto_host::files`) and puts them on the desktop of the person
signed in, or in the folder `LETO_HOST_FILES` names in the app's
environment: `leto-cli send 127.0.0.1:48089 <files>` sends some. On this host a device that asks to pair ends the request
before it, and a PIN is only for the request it was typed for
(`Options::keeps_attempts` is off). The stand-in host of the tests keeps
what Sunshine and Apollo keep, since a client has to get past that on a
real PC.

On Windows, turning its card's switch on sets up Leto's service, which
starts that host with no window (`leto --host`) as the system, before
anyone signs in (`leto_system::service`, `leto_host::service`); the app is
then only its window, and reaches it through a pipe (`leto_host::link`).
Setting it up and taking it away runs this same program as an
administrator (`--install-service`, `--uninstall-service`), which writes
its log in `C:\ProgramData\Leto\logs` with those of the service and its
host. Elsewhere, `leto --host` with the same settings runs that host by
itself, beside the app, which then leaves the PC to it: with
`LETO_HOST_SCREEN=card` for both, start `leto --host` and then the app, and
pair as above. End `leto --host`, the app and Xvfb when done.
`apps/leto/tests/service.rs` tries `leto --host` on Linux and macOS, and on
Windows sets the real service up and takes it away, only where
`LETO_TRY_SERVICE` is set: the Windows job of the pipeline sets it, since
its runner is an administrator and gone after. Never set it on a PC that is
used. The same goes for `installer/try.ps1`, which installs Leto with its
drivers on the PC that runs it, updates it and takes it away: the installer
job of the pipeline runs it. `LETO_HOST_VIRTUAL_SCREEN=1` has streams
show a screen Leto makes through SudoVDA, on a PC that has one too. The
tests of capturing and
encoding (`crates/leto-media/src/screen/windows.rs`) run on Windows only:
on its card made of software, and on the screen of the PC that runs them,
which the runners of the pipeline hand over. Windows hands a screen over
to a program once at a time, so a test that captures it takes its turn
(`captured`). The streams of one test share it (`windows/shared.rs`).

On a card of NVIDIA the screen is encoded by the card's own encoder, spoken
to itself (`crates/leto-media/src/screen/windows/nvenc.rs`, set as Apollo's
`src/nvenc/nvenc_base.cpp` sets it). No machine that builds or tests Leto
has such a card. Its tests check the numbers it is set with, and run it
with a stand-in in the driver's place (`nvenc/stand_in.rs`), from the list
of what a driver can be asked to the end of a session: it holds the encoder
to what the header asks and to the order Apollo keeps, call by call,
refuses a call or stays silent when a test says so, and tells afterwards
what it was asked and what was left with it. `stand_in::in_place` puts it
where an encoder looks for the driver, so that the trial before a stream,
a stream of the captured screen, and the giving way to Windows' encoders
after three failures run as on a PC that has the card. What only such a PC
runs is kept small: finding the driver's program in Windows' folder and
its two functions (`library`), and telling a card of NVIDIA's from another
(`of_nvidia`). The stand-in was written from the same reading of the
header as the encoder, so it shows that the encoder does what was meant,
not that a driver takes it: a change to what the encoder asks of the driver
is made in the stand-in too, and can only be tried on a PC that has such a
card. `LETO_HOST_NVENC=0` in the app's environment leaves it alone and has
Windows' encoders used, to compare the two; the log names the encoder of
each stream, and again when a screen that was lost is captured again.
After three failures in streams, none more than ten minutes after the one
before, it is left alone until Leto starts again. AV1 is encoded by it
alone, and is offered no more after one failure: `LETO_HOST_AV1=0` never
offers it, and `LETO_HOST_AV1=1` tries Windows' encoders for it too. A trial of it that takes
Leto or the PC down, or during which Leto is ended, leaves a note in the
folder for temporary files (`leto-nvenc-trial-<codec>-<size and date of
the program>.txt`, on the disk before the trial starts), and the same
program then leaves the encoder of NVIDIA alone, whatever the codec: a
program built again has notes of its own and tries again, and so does the
same one once its notes are deleted and it is started again. `nvenc/api.rs`
is written by
`bindgen` from NVIDIA's header and is not edited by hand: the command is at
its top, with the version of the header. A new header must keep
`the_bits_are_where_the_header_puts_them`
green, and the versions of the structures in `nvenc.rs` are then read
again from it.

The app that shares a PC takes a microphone
when the PC has a virtual cable to play it on, which only Windows has
(`leto_host::received`; `leto --host` does the same). Anywhere else, `LETO_CABLE=<name of
a sound output>` in the app's environment names one: with PulseAudio, a
second null sink and `PULSE_SINK=<that sink>` for the app, the output named
"Playback/recording through the PulseAudio sound server" (the one named
"PulseAudio Sound Server" fails there), and `parecord` on the sink's
monitor hears what a device sent. `leto-cli play --microphone` sends this
device's microphone to such a PC.

To check a stream without the window, `leto-cli play` streams an app for a few
seconds, decodes it and reports what arrived, and `leto-cli quit` closes it:

```sh
cargo run -p leto-cli -- play Salon Desktop --seconds 10
```

With `--full-colour` it asks for a colour for every pixel, and says "in 4:4:4"
if that is what came. Only Leto's own host and the stand-in host send it.

With `--hdr`, on Windows, it asks for HDR if the graphics card decodes it, and
says "in HDR" if that is what came.

With `--sound 5.1` or `--sound 7.1` it asks for surround sound, and reports
the loudest of each speaker. The melody of the stand-in host goes round the
speakers, so all of them have to be heard; with `--bitrate` at 15 Mbit/s or
more the sound comes in high quality, a stream for each speaker.

It also says whether the PC takes a microphone and a camera, and with
`--microphone` and `--camera` it sends this device's meanwhile.

`leto-cli wake Salon` wakes a paired PC that is off and waits for it to
answer. The stand-in host tells its card (`leto_testhost::HOST_CARD`) only to
a paired device, as Apollo does; to see a packet arrive, listen on UDP at its
port plus 9 once it is stopped, as the tests in
`crates/leto-client/tests/wake.rs` do.

`leto-cli tunnel use home.conf` gives Leto a WireGuard tunnel of its own to
reach PCs through, `leto-cli tunnel` shows it and `tunnel remove` takes it
away. No WireGuard server at hand? `crates/leto-client/tests/tunnel.rs` puts
the stand-in host behind a tunnel end of Leto's own (`leto_tunnel::Relay`).
A host reached through a tunnel must use the ports of a real one, counted
from its own: `--port` on the stand-in host, `Options::real_ports` in a test.

`cargo xtask android` lints the Android app and builds its APK. It needs the
Android SDK in `ANDROID_HOME` with build tools, a platform and the NDK, plus
Java and `zip`, as GitHub's Ubuntu runners have. The APK is signed with the
keystore in `LETO_ANDROID_KEYSTORE` (its password in
`LETO_ANDROID_KEY_PASSWORD`), or else with a test key made once in
`target/android`: a phone only takes an update signed with the key of the
version it has. The `Android` workflow runs the APK on an emulator against the
stand-in host (`apps/leto-android/ci/emulator.sh`) and keeps its
screenshots. The emulator reaches the computer it runs on at `10.0.2.2`.

The web client needs its bridge: `cargo xtask web` builds the client, then
`leto-cli bridge` serves it on port 5386 and prints the address to open and
the code a new browser has to be given. The address is HTTPS with a
certificate the bridge made itself, so the browser warns once. With `--local`
only this computer can reach it. The bridge keeps its certificate and the
browsers it knows in a `bridge` folder next to the client's settings.

To check the browser's microphone without one, start Chromium with
`--use-fake-device-for-media-stream --use-fake-ui-for-media-stream
--use-file-for-fake-audio-capture=<a WAV file>`: the file plays as the
microphone, and `voice` on the stand-in host saves what arrived. The browser
treats a steady tone as noise and turns it down, so use a voice, or a tone
only to check the pitch. The same two first flags give the browser a made-up
camera, which the page sends to the stand-in host like a real one: `camera`
there says what arrived.

The desktop app has a made-up camera too: with `LETO_CAMERA=card` in its
environment, the screen "Camera and microphone" shows a test card instead of
the system's camera, read and converted as a camera's pictures are. The same
card is what the app and `leto-cli play --camera` then send to a PC. With the
path of a picture instead, that picture is what the app's camera sees while
it looks for a QR code.

The window draws with OpenGL, and through wgpu (Direct3D 12 or Vulkan) where
OpenGL cannot open it, as in a virtual machine with no 3D. On Windows, wgpu
comes first where no graphics card declares an OpenGL driver, as on a
Qualcomm Adreno; the log says why a way was chosen. To try the
second way on a computer that has OpenGL, set `LETO_RENDERER=wgpu` in the
app's environment; under Xvfb, `MESA_GL_VERSION_OVERRIDE=1.1
MESA_GLES_VERSION_OVERRIDE=1.0` has OpenGL fail as it does there, and adding
`VK_ICD_FILENAMES=/nonexistent.json` has wgpu fail too, to see the message.

Leto keeps itself up to date from its releases (`crates/leto-update`), and
only a build of `release.yml` ever replaces itself. To try it with a build of
your own, copy the program into a folder of its own, serve that folder's
stand-in for GitHub over HTTP, and start the copy with `LETO_UPDATES=<its
address>`: it asks `<address>/latest` for what GitHub's API answers about a
release (`tag_name`, `html_url`, and `assets` with `name`, `size`, `state`,
`digest` and `browser_download_url` under that address). Never start the
program in `target/` that way: it is the one replaced. A release does not
read that variable. The installer of an installed Leto (`installed.rs`) only
runs on Windows, and is started with `/S`, and `/OPEN` to show Leto again: the
job "Installer (Windows)" has an installed Leto update itself that way, by its
service and by hand (`installer/try.ps1 -Step update`).

The app is light or dark as the system asks. On Windows it reads the
system's setting itself and hears when it is written (`leto_system::look`),
since a program that turns it at a given hour may reach no window. To see one look on a system
that does not say which it wants, as the container, set `LETO_THEME=light`
or `LETO_THEME=dark` in the app's environment. A colour is asked of
`theme.rs` when it is used (`theme::text()`), never kept: the look can change
between two frames.

`cargo xtask ci` runs, in order: `fmt`, `clippy` (warnings are errors), `test`,
and `targets` (a compile check for macOS, the web, Android and iOS). Each is
also a command of its own, for example `cargo xtask clippy`. Run
`cargo xtask ci` before opening a pull request.

The toolchain version is pinned in `rust-toolchain.toml`, and rustup installs
it together with the targets on first use. Two commands need one more tool
each, and say how to install it when it is missing:

- `cargo xtask web` needs `wasm-bindgen`.
- The macOS part of `cargo xtask targets` needs zig (`pipx install ziglang`),
  as the C and C++ compiler for the TLS code and the H.264 codec. Without zig
  that part is skipped on your machine. The pipeline always runs it.

On macOS the tests of a PC behind WireGuard, with both ends of the tunnel on
one machine, need local addresses the system does not have until they are
added, and say so when one is missing: `for n in $(seq 1 20); do sudo ifconfig
lo0 alias 127.77.0.$n; done`. Each door a program opens takes the next one.
The pipeline adds them before it runs the tests.

The Windows build is not part of `targets`: the Windows job of the pipeline
builds and tests it for real.

## Commits, pull requests and releases

Pull requests are squashed into `main`, with their title as the commit
message. Titles follow [Conventional Commits](https://www.conventionalcommits.org):
`feat: …` for something people can use, `fix: …` for a fix, `perf: …`,
`docs: …`, `ci: …`, `chore: …` and so on, and `feat!: …` for a change that
breaks something. A check on every pull request refuses another title.

Release Please reads those titles on `main` and keeps a release pull request
open, titled `chore: release x.y.z`, that bumps the version in `Cargo.toml`,
`Cargo.lock` and `version.txt` and writes `CHANGELOG.md`. `fix` bumps the
patch number, `feat` the minor one, and a breaking change the major one. To
choose the version instead, end the message of the squashed commit with
`Release-As: x.y.z`. Merging the
release pull request tags the version, publishes the GitHub release with
those notes, builds Windows, Linux, macOS, the web client and the Android APK
(`.github/workflows/release.yml`), attaches them with the source and
`SHA256SUMS.txt`, and puts them on leto.re for download.

- A new workspace crate goes in the `Cargo.lock` path of
  `release-please-config.json`, or the Release Please workflow fails and
  says which crate is missing.
- Do not change the version by hand: Release Please owns it.
- The Release builds workflow can be started by hand from the Actions tab
  with a tag, to rebuild the files of a release or make the first one.
- Publishing a release cancels the macOS tests (`macos.yml`) still going on
  `main` for commits it holds, its own included, to leave the runners to its
  macOS build (`release-please.yml`). No pull request and no release build
  runs those tests: start the macOS workflow by hand on `main` to have them.
  A newer commit, a run started by hand and the other checks are not
  cancelled.
- Release files are signed where their secrets are set, and skipped with a
  warning where they are not: the APK with the release keystore, the
  Windows programs through SignPath, the macOS ones with a Developer ID and
  Apple's notarization. Every file gets a GitHub attestation, which needs
  no secret. `docs/signing.md` lists the secrets and how each is made.
  Without the APK's secrets each release has a key of its own, and a phone
  cannot update from one to the next without uninstalling.

## Where things go

- `crates/`: everything Leto can do. Libraries, tested, no user interface.
- `apps/`: thin shells over the crates. If a shell contains logic another
  shell would need, move that logic into a crate.
- In `apps/leto`, what the app does goes in `state.rs` with a test, the work
  goes in `backend/`, and `ui/` only draws. See `docs/architecture.md`.
- What the app asks of the operating system beyond what egui does (the
  keyboard below the window, the mode of a screen) goes in `leto-system`,
  and the app asks for it through `window.rs`. The engine asks it for a
  clock that counts finely while a stream runs, for the link a PC is reached
  over (`link`), and to mark packets so that input goes before sound and
  sound before pictures (`priority`). A socket of a stream that is added
  gets its class there.
- `leto-client` hands a stream over still encoded and `leto-media` decodes
  it. Neither depends on the other, outside the tests of `leto-client`: the
  app's backend joins them. The camera goes the other way under the same
  rule: `leto-media` encodes it and hands it to a `Carrier`, which the app
  makes out of the engine.
- What a client and a host say about the camera, and its packets, are in
  `leto-return`, which does no networking. The client, the stand-in host and
  later the host all use it: change it there, not at one end.
- `leto-bridge` relays a stream to a browser still encoded, and the browser
  decodes it. The browser's microphone and camera come back the same way,
  encoded by the browser. What the two say to each other is in
  `leto_core::bridge`: change both ends together.
- WireGuard, and everything that goes through it, is in `leto-tunnel`, which
  knows nothing of PCs. `leto-client` only decides which addresses get a
  door (`tunnel.rs`), and everything else opens ordinary sockets to it.
- How a camera is fitted to what a PC takes (size, pictures a second, bit
  rate) is one rule for every client, in `leto_core::engine`.
- Code of the web build that needs no browser goes outside
  `apps/leto/src/backend/web/`, where the desktop tests run it. Nothing runs
  a browser in the pipeline.
- `xtask/`: automation. Add a command there instead of a shell script.
- `docs/`: decisions and designs. Update them in the same pull request as the
  code they describe.
- `installer/`: the Windows installer (NSIS) and the driver of virtual
  screens it brings, signed as it is: never edit those files.
- `site/`: the presentation site for leto.re, in English, published by
  GitHub Pages. See `site/README.md`.
- `assets/brand/`: logo and colours. The colours also live in
  `crates/leto-core/src/brand.rs`. Change both together.

## Rules

- **Simple by default.** A new setting needs a default that works and belongs
  behind Advanced mode unless most people must touch it.
- **Stay compatible.** Do not change a GameStream message in a way a Moonlight
  or Artemis client, or a Sunshine or Apollo host, would not understand. Leto's
  own features are negotiated separately. See `docs/return-channel.md`.
- **Every target compiles.** Code that only makes sense on one platform goes
  behind `cfg` in a platform module, with a fallback that compiles elsewhere.
- **No `unsafe`** outside crates that opted in with `#![allow(unsafe_code)]`.
- **No `unwrap`, `todo!` or `dbg!`** in committed code. Use `expect` with a
  message that says why it cannot fail, or return an error.
- **Dependencies** must pass `cargo deny check` (licences in `deny.toml`).
  Leto is GPL-3.0-only.
- **A UDP socket is not read with `set_read_timeout`.** Windows loses packets
  of one that is. Use `leto_system::datagram::receive`.
- **A paired PC is recognised by its certificate.** Never add a way to talk to
  a paired PC that skips that check.
- **A browser has to be known to the bridge.** Never add a way to ask the
  bridge for anything, or to send it input, that skips its gate.
- **A log tells no secret.** People send their logs to whoever helps them.
  Never log a PIN, a key, a bridge code, the text of a WireGuard file, the
  password of Apollo's pages or what they give back at sign-in, or
  the query of a request (during pairing it carries the challenges). See
  `leto_client::logs`.
- **Code ported from another project** says so in a comment at the top of the
  module: which project, which file, which commit.
- Write code, comments, documentation and commit messages in English.

## Testing by hand

Only Windows, Android and the web can be tested by hand at the moment. A change
to Linux, macOS or iOS code must at least keep `cargo xtask targets` green, and
should say in the pull request that it was not run on a real device.
