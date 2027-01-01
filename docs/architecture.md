# Architecture

Leto is one product: the host that shares a PC, and the clients that reach it
from a desktop, a phone or a browser. This document explains how the code is
organised so that it stays one product. It follows the structure of
[Craft Anything](https://github.com/storytold/craft-anything).

## Rules

1. **One engine, several shells.** Everything Leto can do lives in libraries
   under `crates/`. The programs under `apps/` are thin: they turn clicks,
   command-line arguments or web requests into calls to those libraries. A
   feature that exists only in one shell is a bug in the design.
2. **Simple by default, Advanced on demand.** The interface opens in Simple
   mode: a list of PCs, one button to connect, a few switches. Everything a
   streaming enthusiast expects (bitrate, codecs, ports, encoders) exists, but
   behind an Advanced switch, and every setting has a default that works.
3. **Compatible with what exists.** A Moonlight or Artemis client can use a
   Leto host. A Leto client can use a Sunshine or Apollo host. Leto's own
   additions are negotiated on the side and never required.
4. **Every platform compiles, always.** Leto targets Windows, Linux, macOS,
   Android, iOS and the web, and only three of them can be tested by hand.
   The automated checks keep the others compiling on every change.
5. **The same checks everywhere.** `cargo xtask ci` on a laptop runs what the
   pipeline runs.

## Layout

```
apps/
  leto/           The graphical app (egui), a library with a thin `main.rs`: desktop, and the browser through WebAssembly
  leto-android/   The same app on Android, in a NativeActivity: its entry, its log, its Wi-Fi lock, its manifest
  leto-cli/       The command line: the same engine, for scripts and diagnostics
crates/
  leto-core/      Shared types: brand, platforms, what the interface shows. No platform code
  leto-protocol/  Wire-level facts of the GameStream protocol. No networking
  leto-client/    The client engine: find a PC, pair, list its apps, stream one. Built on moonlight-common-rust
  leto-media/     Pictures and sound: video decoders (H.264 everywhere, H.265 and AV1 by Windows), Opus, the speakers, the microphone, the camera and its encoder, and, for a PC that is shared, its screen captured and encoded on its graphics card and the sound it plays (Windows only). No networking
  leto-system/    What Leto asks of the system itself: every key for a stream, what the screen is like, a clock that counts finely during a stream, a pane inside the window for pictures shown without it, the keyboard and the mouse of a shared PC moved for a device, and Leto's service of Windows with the pipe the app speaks to its host through. Windows only for now, `unsafe` allowed
  leto-tunnel/    A WireGuard tunnel inside Leto, for its own connections to a PC (boringtun and smoltcp). No administrator rights
  leto-return/    The part of the return channel that is Leto's own: the packets of the camera and the API it is asked on. No networking
  leto-update/    Leto kept up to date from its releases on GitHub: finds the latest, checks its file and puts it in place
  leto-bridge/    Lets browsers use the client engine: serves the web client and relays streams to it
  leto-host/      The host side: Leto's own host (pairing kept between launches, its own list of apps, the stream of a screen and its sound), that host with the screen of the PC and what it plays (`desktop`), that host run apart from the app by Leto's service and the link the app reaches it through (`service`, `link`), and the companion of an Apollo (what that Apollo knows, read and never written, its own pages asked to change what a device may do, Leto's API and the receiver of the camera)
  leto-testhost/  A stand-in for a Sunshine or Apollo host, for tests and for trying a client: Leto's own host with a test card for a screen
xtask/            Project automation, run with `cargo xtask`
assets/brand/     Logo, icons and colours
docs/             This documentation
vendor/
  moonlight-common/  moonlight-common-rust at one commit, with the change Leto needs (AV1). Not a workspace member
```

Crates planned by the [roadmap](roadmap.md). Names can still change:

| Crate | Purpose | Step |
|---|---|---|
| `leto-vdevices` | The virtual microphone and camera on the host. Platform code, `unsafe` allowed | 4 |
| `leto-host` (begun) | The rest of the host, ported from Apollo: screen, sound, input, apps | 4 |

## Platforms

| Platform | Client | Host | How it is verified |
|---|---|---|---|
| Windows | Yes | Yes | Tests run on Windows in the pipeline, and by hand |
| Web | Yes, through the bridge | No | Built in the pipeline, and by hand |
| Android | Yes | No | APK built and run on an emulator against the stand-in host in the pipeline, and by hand |
| Linux | Yes | Yes | Tests run on Linux in the pipeline |
| macOS | Yes | Yes | Compile check on every change (with zig as the C and C++ compiler), tests on `main` |
| iOS | Yes | No | Compile check only |

The code asks `leto_core::platform::Platform` what the current platform can do
instead of scattering `cfg` attributes through the interface.

## The app

`apps/leto` is an [egui](https://github.com/emilk/egui) app. The same code
draws the native window, the Android app (`cargo xtask android` builds it
into `dist/android/leto.apk`) and, compiled to WebAssembly, the web client
(`cargo xtask web` builds it into `dist/web`).

On Android the app runs in a NativeActivity: `apps/leto-android` hands the
activity to `leto::run_android`, which keeps the settings in the app's own
folder. Its only Java is one small class
(`apps/leto-android/android/java/re/leto/app/Screen.java`) for what Android
takes on the thread that draws its windows alone: hiding its bars during a
stream, and giving its own keyboard shortcuts to the window. A finger is the mouse; two fingers
tapped are the right button and moved together are the wheel
(`touch.rs`); the stream's bar has a button for the phone's keyboard.
Pictures are decoded by OpenH264 in software for now, and the sound plays
through AAudio.

The look is the "Braise" palette from `leto_core::brand`, by night and by day
(`theme.rs`): a warm black ground with ivory text, or the same turned over,
ivory under warm black, with the orange accent a little deeper so that it
shows on ivory. Leto wears the one the system asks for and changes with it
while it runs: Windows tells the app, and a browser tells the page
(`prefers-color-scheme`). Linux tells neither, so the app is dark there
unless `LETO_THEME=light` is in its environment. A stream is always shown by
night, whatever the system asks for: black surrounds its pictures, and what
is drawn over them has to be read on them. A test checks that what is
written can be read on both grounds.

It is made of three parts that do not reach into each other:

- `state.rs` decides what is on screen and what happens next. It draws
  nothing and opens no connection, so it is tested like any other logic.
- `backend/` does the work, and reports back with events. On the desktop it
  runs `leto-client` on worker threads. A browser page cannot open sockets, so
  the web build asks the bridge that served the page, which runs the same
  engine: see [The web client and its bridge](#the-web-client-and-its-bridge).
- `ui/` draws the screens from the state and tells the state what the person
  did.

On Windows the window has no title bar of the system's: Leto's own top bar
takes its place (`ui/frame.rs`). Dragged, it moves the window, with the
system's snapping to the sides; double-clicked, it maximizes the window or
gives the screen back. Its top right corner holds the buttons that minimize,
maximize and close it, as tall as the bar, and the window's edges resize it.
egui gives such a window the system's shadow. A stream in a window, rather
than full screen, has the same three buttons at the end of its bar, which
moves the window too; its edges are the PC's, for the mouse. `leto.exe`
carries the app's icon and name as Windows resources, made by
`apps/leto/build.rs` from `assets/brand/windows/leto.ico`: Explorer, its
search and the Task Manager show them before the app runs. Elsewhere the
system draws the frame.

## A stream

What a shell asks of the engine and what it hears back are the same for all
of them: `Request` and `Event` in `leto_core::engine`. `leto_client::Service`
does the asking on worker threads for a `Shell`, which is whoever gets the
news and provides the sinks of a stream. The desktop app is one shell, each
browser on the bridge is another.

Starting an app goes through the three parts of the app, and through two
crates that know nothing of each other:

1. `leto-client` asks the PC to start the app, or to go back to it when it is
   already running, and connects the stream (`Client::play`). The video,
   the sound and the control messages are encrypted with a key made for
   that stream, as far as the PC offers: Leto asks for all three, and a
   Sunshine or an Apollo on a local network keeps its pictures in clear
   unless its LAN encryption mode says otherwise. `Session::encrypted`
   says what was agreed on, the log notes it at every connection, and the
   statistics and `leto-cli play` say the same. What arrives is handed over still encoded, to a `VideoSink`
   and an `AudioSink`, on threads that belong to the stream.
2. The app's backend gives it two sinks built on `leto-media`. The video sink
   decodes each picture and keeps only the latest one for the window. A
   picture that newer ones already wait behind is decoded, since they build
   on it, but not copied out of the decoder: the engine tells the sink how
   many wait (a `Leto:` change in the vendored `moonlight-common`, as
   moonlight-common-c's `LiGetPendingVideoFrames`). A decoder slower than
   the stream, as at 144 pictures a second in 3840 × 1080, then skips
   pictures instead of falling further and further behind, which the mouse
   pointer shows first; one still goes through every 100 ms. The audio sink
   decodes each packet and queues it for the speakers.
3. The window picks the latest picture up when it redraws and shows it as
   large as fits, undistorted.

Leaving a stream keeps the app running on the PC, like closing Moonlight. The
apps screen then offers to resume it or to close it. The PC is told that the
client leaves, in one packet that is not waited for, as Moonlight tells it
(a change to the vendored engine): a PC that is told nothing keeps the place
of a client it no longer hears for seconds, up to a minute, and a client
that comes back within that time finds a PC still busy with the stream it
left.

A stream that loses its PC while the person watches it is not left. The engine
says so (`Event::Reconnecting`) and asks the PC for the stream again, after 1,
2 and 3 seconds and then every 5, until it plays, the person leaves it, or the
PC answers in a way that asking again will not change (`Event::PlayFailed`).
A PC that does not answer, or answers as one still busy with the stream it
lost, is asked again (`service.rs`, `passing`). The window keeps the last
picture and puts "Connection lost. Reconnecting…" over it once ten seconds
pass without a new picture, whether the engine is asking again or not. On a
network that comes and goes, as in a moving train, pictures stop for a few
seconds and come again: the stream shows what arrives without a sign, and
the sign does not come and go with each gap. The control connection waits
ten seconds at least before it gives a silent PC up, as Moonlight does
(`vendor/moonlight-common`, `ControlHost::connect`), so a short gap keeps the
same stream rather than asking the PC for a new one. The camera sent to the PC stops with the stream
and starts again when it is back. The stand-in host's `drop` breaks a stream
and `busy` makes it refuse new ones, which is how the tests lose a PC. A
browser that loses its bridge still ends the stream: only the bridge asks a
PC again.

Each time, the PC is looked for at every address known for it and through
Leto's tunnel, as when it is listed (`Client::find_again`): this device may
have left the network the stream came over. A laptop pulled off a dock that
has the cable is then on a Wi-Fi that may lead to the PC only through the
tunnel. When both lead to it directly, nothing fails at once: the PC goes on
sending to the address the device no longer has. The engine therefore looks
twice a second at which of its addresses the stream leaves from
(`adaptive::Exit`), and starts the stream again from the new one within about
a second, where the control connection takes ten to miss the PC. A lost PC is asked first whether
its owner closed the app, for two seconds at most (`lib.rs`, `Witness`).

A stream that connects and brings no picture is given up and asked for again
the same way, as a person does by leaving it and starting it once more
(`service.rs`, `first_picture`). A PC sends a picture as soon as a stream
starts, so four seconds without one is not a slow start. The log says what
came instead: how many packets of video, and how many times the PC was asked
for a picture to start from, which tells a PC that sends nothing from
pictures that never arrive whole. Twice in a row at most: after that the
stream waits, since a PC with nothing to show has nothing more for being
asked again. The window says "No picture yet. Asking the PC for the stream
again…" meanwhile. The counts come from the vendored engine
(`VideoArrivals`). The stand-in host's `blank` makes its next stream bring
no pictures. Why Apollo sometimes sends none is not known: it was seen twice
on one PC, and the second stream had its picture each time.

A stream is made for the screen it is shown on. When the person picks an
app, the window says what its screen is like (`window::screen`): its pixels
and its pace as Windows reports them (`leto_system::display`), elsewhere as
egui does at 60 pictures per second. The request carries it (`Request::Play::screen`), and the engine asks for a
stream of that size and pace (`StreamSettings::for_screen`), within what
H.264 carries, with a bit rate that grows with the pixels from Moonlight's
20 Mbit/s for Full HD at 60. It also asks the PC for a screen of its own in
that mode (`virtualDisplay`), which Apollo makes for the stream. It never
sends Apollo's `scaleFactor`: that is not the size of text but a factor on
the screen's size, so 125 for a laptop that draws text at 125 % made a
2400 × 1500 screen and stream for a 1920 × 1200 one. How large text is on
the PC's new screen is the PC's setting, which Windows keeps for that screen.
A screen the owner set for the device on Apollo's side wins. Sunshine ignores the question and shows its own screen. A browser says
its screen's size but not its pace: it gets 60, lying down.
"Span all external screens" makes the stream for several screens at once: see
[A stream across several screens](#a-stream-across-several-screens).

Those are the defaults, and the settings change them, after Moonlight's
(`settings.rs`, drawn by `ui/settings.rs` behind the cog on the list of PCs).
Every setting of the app is there, in sections: Picture, Sound, Camera &
microphone, Keyboard & mouse, Gamepads and Remote PC for a stream, the
WireGuard tunnel, Sharing, Apps and Camera & mic received for
this PC on a desktop, Appearance (light, dark or the system's) and Advanced. A wide
window lists the sections on the left of the one open; a phone, a
television or a narrow window shows their list first, and back goes from a
section to it.
The person may choose the stream's size and pace instead of the screen's, its
bit rate (from 0.5 to 150 Mbit/s, as in Moonlight) and whether it follows
the network, no screen of its own on
the PC, the PC's speakers playing too, no optimized game settings, the app
closed on the PC when the stream is left, no full screen when it connects,
V-Sync off, when the system's shortcuts go to the PC (always, in full screen
only, never), the PC's pointer drawn in the picture instead of this device's,
the mouse buttons swapped, the wheel reversed, A and B and X
and Y swapped on gamepads, Leto silent in the background, the statistics
from the start, decoding on the processor only, a codec of their own, and on
Windows pictures that stay on the graphics card or go straight from it to
the screen, both being tried. What the PC must know travels with the request
(`Request::Play::choices`, `StreamSettings::chosen`); the rest stays in the
app. The settings are kept as JSON: `settings.json` beside the paired PCs on
the desktop, the page's local storage in a browser. A choice that is missing,
as after an update, is its default, and a file that cannot be read is all
defaults. A change is saved at once and counts from the next stream; V-Sync
counts from Leto's next start, since the window is made with it. A browser
offers no full screen on connect, no V-Sync and no capture of the system's
shortcuts, which it does not let a page have.

The window fills the screen as the stream connects, and gives it back when
the stream is left. Ctrl+Alt+Shift+S shows statistics in a corner, as in
Moonlight: what the PC sends, what arrives, what is lost, decoded, skipped to
keep up and shown per second, how long a picture takes to decode, how much of
that goes to copying it out of the decoder (from the graphics card, waiting
for the card included) or to leaving it on the card, how long the PC takes
to make it, and the time to the PC and back (`stats.rs`, counted by the
backend).

The work follows the person's attention. While another window has the
keyboard the video sink still decodes every picture, since the next ones
build on it, but hands only one a second on to be drawn, which is most of
the work; the window then draws once a second. While the window is out of sight
nothing is decoded, and the PC is asked for a keyframe when it is back. What
the PC sends stays the same: the protocol has no way to slow a PC down during
a stream, and Moonlight does not either (it can mute the sound when it loses
the keyboard). A browser slows a page out of sight down by itself.

Apollo lets its owner decide what each paired device may do. The first device
paired with it may do everything. Every device paired after that may only
list the apps and watch one that is already running, until the owner ticks
more boxes on Apollo's PIN page, under "Device Management". Apollo reports the
permissions in `serverinfo`, so the engine checks them before it asks, and
says which one is missing (`Error::NotAllowed`) instead of passing on Apollo's
bare "Permission denied".

Leto's own host does the same with the same bits (`leto_host::rights`), and two
of its own for the microphone and the camera, which it tells no device. Every
device newly paired, the first included, may only list the apps and watch what
already runs (`rights::AT_FIRST`). The owner lets it do more on the device's
page, with no password since the page is on the PC itself. A device paired
before there were rights keeps doing everything, and one that pairs again keeps
what it had. The host checks every request and every key, move and button
against what is allowed at that moment, whatever the device was told: what is
taken away during a stream stops at once, keys held included, and a device that
may no longer watch has its stream ended. A client reads what it may do when a
stream starts, so what is given meanwhile may wait for its next one. What each
device may do is kept in `host.json` with the pairings. Nothing is written for
a device that may do everything, which therefore gets the rights a later
version adds; one that was limited does not.

What this first version does, and what it leaves for later:

- Video is AV1, H.265 or H.264. The PC is offered the codecs this device
  decodes on its graphics card, and H.264 always, which every PC makes; the
  PC takes the best of them it encodes, AV1 first (`Settings::codecs`,
  `Choices::codecs`, `StreamSettings::codecs`). Choosing AV1 needed a change
  to moonlight-common-rust, which never chose it: Leto builds a copy of it
  with that change (`vendor/moonlight-common`, see its README).
- On Windows, the pictures are decoded by Windows' own Media Foundation
  decoders, given a Direct3D 11 device so that the graphics card does the work
  (`leto-media/src/video/windows.rs`). Windows has the H.264 one, and the
  Store's video extensions bring H.265 and AV1. What this device decodes is
  found once, in the background as Leto starts: each decoder is started at
  1280 × 720, and the card has to name the codec among its decoder profiles to
  count as decoding it. The decoded picture comes back from the card in NV12,
  as planes of brightness and colour.
- Decoded pictures stay in planes (`leto_media::Planes`), from Windows'
  decoders and OpenH264 alike, and go back to the graphics card as they are
  when the window draws: `leto_media::Card` puts them in two textures and a
  small program on the card turns them into pixels, BT.601 in limited range
  as `convert.rs` has it (`ui/card.rs`, through egui's paint callback). A
  colour serves two pixels across and two down, and the PC's encoder puts it
  where the left one of the two is; a texture has it between the two. The
  program reads the colours half a pixel to the right for that: read at the
  same place as the brightness, every edge of colour is drawn half a pixel
  off and smeared. On a pattern of hard edges of colour, with the colours
  placed as Sunshine places them, that takes a third off the largest error
  and a sixth off the average one. The processor's `convert.rs` gives each
  colour to its four pixels unmixed, and is not changed. That
  is less than half the bytes of the pixels, and the processor no longer
  spends 6 ms a picture at 1920 × 1200 making pixels. It needs OpenGL 3.1 or
  OpenGL ES 3: where the card offers less, or turns the program down, the
  processor makes the pixels as before. Where nothing gives the window
  OpenGL 2 at all, as in a virtual machine with Windows' basic display
  adapter, whose OpenGL stops at 1.1, the window draws through wgpu instead
  (`apps/leto/src/drawing.rs`): on Direct3D 12, which Windows always has
  with its card made of software (WARP), or on Vulkan. The pictures then
  come through memory and the processor makes their pixels. When neither
  opens the window, the log says what each said and Windows shows it in a
  message box: before, the app ended without a word. `LETO_RENDERER=wgpu`
  or `glow` in the app's environment keeps to one of the two. On Windows,
  wgpu comes first and OpenGL second where none of the graphics cards that
  are there declares an OpenGL driver (`OpenGLDriverName` in the registry,
  `leto_system::opengl`), as on a PC with a Qualcomm Adreno: the OpenGL a
  program gets there is made out of Direct3D 12 by Microsoft, and streams
  showed black with it. One card that declares one is enough to keep OpenGL
  first, so a virtual screen beside it changes nothing, and so does what
  cannot be read. A PC with no card at all goes to wgpu first too: it draws
  with Windows' software card, which is all that OpenGL could reach there.
  wgpu is kept off OpenGL on Windows, since it would take Microsoft's over
  the software card for a card. The log says which way is tried first and
  why, then what the window draws with. With V-Sync on, each drawing first
  waits until the card is done with the one before (`glFinish`), so that a
  picture never waits behind others to reach the screen: the driver would
  otherwise queue two or three, each a refresh later.
- A picture decoded on the graphics card still goes from the card to memory
  and back that way, and reading it waits until the card has finished it,
  which is most of what "decoding" takes. On Windows it stays on the card
  instead, with no setting to turn it off since 0.0.3 (`leto-media/src/kept.rs`).
  The decoder's pictures are Direct3D's and the window draws with OpenGL.
  The decoder has the card copy each picture into a texture of Leto's, as
  Moonlight does, and waits for nothing. When the window is about to draw,
  the card's video processor turns the latest picture into pixels in a
  texture of Direct3D's (BT.601 in limited range, colour to the left of its
  pixels, nothing "improved"), and the driver gives the window's OpenGL that
  same texture to draw from (`WGL_NV_DX_interop2`). The planes then say
  where the picture is and hold nothing (`Planes::kept`). The log says every
  ten seconds what a drawing costs the window. The app asks for it each
  frame, when the window's card says it shares
  (`Card::keeps`, `Outlet::set_kept`, `VideoDecoder::keep_on_card`). It
  falls back by itself, with one line in the log: a decoder that cannot
  leave a picture there reads it as before, and a window that cannot draw
  one (a laptop that decodes on one card and draws on the other) says so,
  after which pictures come through memory until Leto starts again. The log
  says at the first picture of every stream which way its pictures go. It
  has run on Armand's two Windows laptops: 0.5 ms for a picture to leave
  the decoder, against 6 to 17 ms through memory. The settings
  `keep_on_card` and `straight_to_screen` that older Leto saved are no
  longer read.
- On Windows, the window does not draw the pictures at all: the card that decoded one draws it itself
  and shows it at once, with Direct3D 11 and no OpenGL, the way Moonlight
  does on Windows (`leto-media/src/straight.rs`; `d3d11va.cpp` of
  moonlight-qt was read for it, not copied). The app opens a pane over the
  place of the pictures: a window of its own inside Leto's, which takes no
  click and no key (`leto_system::pane`). On the decoder's thread the card
  copies each picture to be shown out of the decoder's textures into one a
  small program reads, that program turns brightness and colours into
  pixels as it draws them over the whole pane (the numbers of `card.rs`,
  colour to the left of its pixels), and the pane's pictures are swapped at
  once (`Present` with no interval, torn where Windows allows it and V-Sync
  is off). A picture shown that way has nothing left to show
  (`Planes::shown`): the interface hears only how large the pictures are,
  leaves them their place as it does in a browser (`Picture::Behind`), and
  draws only when it has something of its own to show. What it shows over
  the pictures (the bar, its grip, the statistics, the signs) is under the
  pane, so the card draws it too, over each picture, and what is see-through
  lets the picture through: the app hands it over as the triangles egui makes
  of it (`ui/over.rs`, `leto_media::Overlay`), and has the last picture drawn
  again when they change while no other arrives (`leto_media::Front`). While
  the card draws none, as when a decoder is gone, it shows through holes cut
  in the pane, on black (`Player::over`, `LetoApp::place_pane`).
  The app asks for it each frame of a stream (`Outlet::set_pane`, `VideoDecoder::show_on`), and it falls back by
  itself with one line in the log: a card that makes no such program or
  shows no picture there leaves the pictures to the paths above. Only
  pictures of eight bits a colour in NV12 go that way. The tests on Windows
  compile the card's programs and have Windows' own card made of software
  (WARP) draw a picture, laid out as a decoder lays it, on a pane inside
  another window, read its pixels back and show it. No real graphics card
  and no decoder has run it yet, and whether Windows honours holes in such
  a pane is not known.
- H.264 is decoded by OpenH264 on the processor where the graphics card does
  not decode it, on every other system, and from the moment Windows fails
  three pictures in a row. It works on every desktop with nothing to install.
  A browser decodes what it gets with WebCodecs, and the bridge asks PCs for
  H.264 alone for it: it reads what H.264 pictures are made of to tell the
  browser, and does not know how for the others yet.
- The video decoder (automatic, or software only) and the codec (automatic,
  or one of the three) are settings, and the statistics say which codec
  arrived and who decodes it. A codec this device turns out not to decode at
  the size the PC sends leaves the stream without pictures, and the screen
  says why instead of waiting.
- Leto asks the PC for BT.601 colours in limited range, in standard dynamic
  range, or in HDR where the screen here shows it: see [HDR](#hdr).
- A stream waits a few milliseconds at a time in many places: the engine
  for packets, the decoder for the graphics card, the sound for its queue.
  Windows wakes such a wait on the ticks of its clock, 15.6 ms apart unless
  a program asks for finer ones, which is two pictures of a fast stream. So
  each `Session` asks for ticks a millisecond apart for as long as it lives
  (`leto_system::clock`), as Moonlight does through SDL. Other systems count
  finely by themselves.
- Sound is Opus in stereo, 5.1 or 7.1. "Surround sound", in the Sound
  section of the settings, chooses; left on Automatic, a stream asks for what
  the sound output of this device has, on Windows and macOS, and for stereo
  elsewhere, where the system does not say it reliably. Surround travels as
  several Opus streams in one packet, one for a pair of speakers or for a
  single one (`leto_media::surround`), and a host says in its DESCRIBE which
  speaker each is. From 15 Mbit/s up Leto asks for the high quality, a stream
  for each speaker, as Moonlight does. A host without surround sends stereo,
  and an output with fewer speakers than the stream gets them mixed into those
  it has. The statistics say what arrives. A browser stays in stereo.
- Sound is decoded in Rust, or by the system on Android, and played on the
  output chosen in the settings, the system's own by default. Between the network and the speakers sits a queue of a few tens of
  milliseconds: it waits for a small cushion before playing, fills up again
  after running dry, and skips ahead when sound piles up, so that sound never
  drifts behind the picture. A stream whose first second of sound did not
  decode shows "No sound" in its bar and says why in the log, as speakers
  that did not open do. A stream that has had no sound at all does not:
  Sunshine and Apollo send nothing while the PC plays nothing, as a real
  Apollo showed, and nothing tells that apart from sound lost on the way.
  The log notes it after five seconds, for whoever reads it.

The stand-in host streams for real: it speaks RTSP, encrypts, and sends a
moving test card as H.264 and a melody as Opus, so the whole path is tested
on every change without a gaming PC. The card is made to be judged at a
glance: a sun passing behind a moon shows stutter, a marker crossing the top
edge once a second shows dropped pictures, and colour bars show wrong colours.
It can also say it encodes H.265 and AV1, the way Sunshine and Apollo say it,
and reports which codec the client asked for, though its pictures stay H.264:
that is how the choice of codec is tested.

### A bit rate that follows the network

A stream that asks for more than the network carries does not look a little
worse: it stutters and stops. With "Adaptive bitrate", on by default, the bit
rate of the settings is the most a stream gets, and the engine's `Governor`
(`leto_client::adaptive`) decides what it has now. It knows three things.

- The kind of link: `leto_system::link::towards` asks the system which card
  the PC is reached over, and whether that is a cable, Wi-Fi or a mobile
  network. It is asked again during the stream, so a phone that leaves the
  house changes link without being told. A browser on a phone says what it
  knows itself (`Choices::link`), as its engine runs on the bridge.
- Its speed, as far as the card says. A stream never takes more than six
  tenths of a Wi-Fi link or nine of a cable, and on a mobile network or
  towards a PC far away it starts at 15 or 20 Mbit/s and climbs from there. A
  rate that got through in the last hour is what the next stream starts with,
  but never less than half of those.
- How steady it is, twice a second: the packets that never came, and how much
  longer than at its best the PC takes to answer. Answers that slow down come
  before any loss, and cost 15 % of the rate, down to a third of what a
  stream starts with: when that did not help, the stream is not the cause.
  Slow answers only count while the stream uses enough of its rate to be the
  cause, on a cable too: a PC that encodes on its processor answers late
  when it is busy, with next to nothing on the network.
  Losses that break pictures cost 30 % or more. On anything but a cable at
  home a bad moment is an accident, and only trouble that goes on for a
  second or two counts, while the stream uses enough of its rate to be the
  cause. The rate goes up by a quarter after each two or three seconds
  without trouble, and by small steps with longer waits near one that failed.

A stream that is lost and asked for again starts as a new one on the link it
finds (`Governor::again`). A Wi-Fi that is left looks, as it dies, like one
that carries less and less: a phone that went over to 5G used to come back at
1 Mbit/s and took minutes to climb.

Nothing in the GameStream protocol changes a bit rate once a stream plays.
Leto's own host says that it can (`<LetoBitrate>1</LetoBitrate>` in its
`serverinfo`), and takes a control packet of its own (`LetoPace`), which goes
to the encoder: NVENC is configured again, Media Foundation is given another
mean rate, and neither starts over with a whole picture. The same packet asks
the host to spread the packets of a picture over the time until the next, on
links that choke on a burst. Sunshine and Apollo are never sent it. There the
rate is only that of the start, and a stream that lost pictures for half of
the last ten seconds is started again at six tenths of it, which shows as a
second or two of interruption: never within 20 seconds of its start, and
three times at most.

The statistics show the rate, the most it may reach and the link.

### A stream across several screens

Some graphics drivers make one wide screen of two, as Intel's Collage does.
Qualcomm's has no such thing: a Snapdragon laptop with two external screens
has two screens side by side, and full screen, in winit as in Windows, is the
whole of one. "Span all external screens" (Picture, on Windows only, off by
default) has a stream open without borders over all of them.

- **Which screens.** Every active one but the laptop's own panel, which
  Windows tells by how it is connected (`QueryDisplayConfig`). A PC without a
  panel uses all of its screens. Two that show the same thing are one.
- **Which rectangle.** The one around them, in physical pixels, below zero
  for a screen left of the main one or above it. They have to fill it: with a
  gap, a step or different heights, the stream fills one screen as usual, and
  the settings, the stream's bar and the log say why. With fewer than two,
  nothing changes at all. This is worked out by plain functions of
  `leto_system::span`, tested without a screen.
- **What the PC is asked for.** That size, at the pace of the slowest of the
  screens, from the first request. A size or a frame rate chosen by hand comes
  first, and "Scale" applies as to one screen. HDR is asked for only if every
  one of the screens shows it. The protocol is the usual one, so any host
  will do. A rectangle wider than 4096 pixels, as two screens of 2560 make, is
  asked for smaller in the same shape, as a screen that large is: it is not
  drawn pixel for pixel.
- **The window.** `leto_system::span::Held` puts it there itself, behind
  egui's back. As long as it is held, it listens to the window before winit:
  whatever moves or resizes it is given the same rectangle, since winit
  changes the size of a window whose scale changes, as one across two screens
  of different scales may. Its inside is the whole of it: winit otherwise
  moves the inside of a window without a frame one pixel down, for its shadow.
  Windows 11 is asked for no round corners and no border. While it has the
  keyboard it is above every window, so that no taskbar covers it.
- **Full screen, for the rest of the app.** `window::fills_screen` says yes,
  so the shortcuts, the bar, the edges and the buttons behave as in full
  screen. Ctrl+Alt+Shift+X, the button of the bar and the end of the stream
  give the window its place, its size and its maximized state back, and so
  does F11 while a stream connects. Once connected, F11 is the PC's, as every
  key is.
- **Screens that change.** They are looked at twice a second, and as soon as
  Windows says that they changed. If they still make a rectangle, as when
  another becomes the main one, the window goes along. If one is unplugged,
  the window fills one screen that is left, with the whole picture in it. Once
  that screen has been the same for a second and a half, the stream is asked
  for again to fit it (`Request::Fit`), unless a size chosen by hand already
  makes it the same: it is off for about a second, with its last picture, and
  the bar says so. The camera, the microphone and the app on the PC go on.
  Ctrl+Alt+Shift+X twice fills all the screens again once they are back, and
  the stream fits them again the same way.

The switch comes before "Full screen when a stream starts": with both screens
there, a stream opens over them even when that one is off. It was tried on a
laptop with two external screens; the change of size when they go was not. The pipeline holds a window on a
rectangle of the one screen its Windows runners have.

### A colour for every pixel

A video carries a brightness for every pixel, but one colour for every four
(4:2:0). Films do not show it. Small coloured text does: its edges blur.
Codecs have a 4:4:4 form without that, but few graphics cards decode it, and
Windows' own decoders may not either. So "Full colour (4:4:4)", on by
default, does not depend on it.

Leto's own host packs the picture in an ordinary 4:2:0 one twice as high
(`leto_media::full`): the top half is the ordinary picture, and the bottom
half holds the three colours out of four that it leaves out. Nothing is
averaged or thrown away before the encoder, which still compresses all of it.
Any encoder takes such a picture and any decoder gives it back, on the card
as ever; the shader that draws it puts each colour back on its pixel.

- The host says that it can (`<LetoFullColour>1</LetoFullColour>` in its
  `serverinfo`), and a client asks with `letoFullColour=1` when it starts or
  resumes an app. Sunshine and Apollo know nothing of it, and stream in 4:2:0
  as before.
- The client tells by the height of each picture whether it holds every
  colour. A host that cannot after all, because its encoder refuses so high a
  picture, sends ordinary ones, and nothing else changes.
- It takes twice the pixels to encode and decode, so there is a limit to the
  size (`leto_core::engine::full_colour_fits`), much lower in H.264 than in
  H.265 and AV1. A client whose card does not decode that size does not ask.
- Windows on Arm has a limit to the pace too
  (`leto_core::engine::FULL_COLOUR_PIXEL_RATE`): no more pixels a second than
  3840 × 2160 at 60, the doubled height counted. 1920 × 1080 at 120 is just
  within it, 3840 × 1080 at 120 is twice that and comes in 4:2:0, and the log
  says so. It is a careful guess, measured on no device yet. `leto-cli play
  --full-colour` does not heed it, which is how to measure. Elsewhere there is
  none.
- An automatic bit rate is half as high again, from a PC that sends it. The
  others are asked for the ordinary one.
- The browser and Android do not have it yet.

The statistics say "4:4:4" or "4:2:0", after what the pictures hold and not
what was asked. The stand-in host's test card has stripes one pixel wide in
its top left corner: red and blue in 4:4:4, purple in 4:2:0.

### HDR

A screen that shows HDR has brighter lights and more colours than an ordinary
picture can say. Such a picture is written with ten bits for each number
instead of eight, in the colours of BT.2020 along the PQ curve. "HDR", on by
default, asks for it. So far it is for Windows on both sides.

- The client asks only while the screen its window is on shows HDR
  (`leto_system::hdr`), and only in a codec its graphics card decodes with ten
  bits: H.265 or AV1. The host says in `ServerCodecModeSupport` which of them
  it encodes that way. When there is one, the client offers nothing better
  that has no HDR. All of this is the protocol of Moonlight, so it works with
  Sunshine and Apollo too, and a Moonlight gets HDR from Leto's own host.
- Leto's own host sends HDR while its screen shows it. It does not switch the
  screens of the PC, which are their owner's. The screen it makes itself, on a
  PC that has none, is switched as the device asks. It is made by a driver that
  promises HDR on Windows 11 24H2 and later only.
- The host captures the light of an HDR screen (`DuplicateOutput1`, sixteen
  bits for each colour), writes it as BT.2020 and PQ, and has NVENC encode it
  as Main 10. The encoders of the other cards are not asked: a PC without one
  of NVIDIA offers no HDR.
- A screen that starts or stops showing HDR does so in the stream as well. The
  host makes its next picture a whole one, and tells the client with the
  control message of Sunshine. When the screen shows none, a client that asked
  for HDR gets ordinary pictures of ten bits.
- The client shows it straight on the screen from the graphics card. A picture
  that goes through the interface instead gets its lights brought down to what
  an ordinary screen shows.
- It goes together with a colour for every pixel, in the same pictures twice
  as high. A card that decodes that size in eight bits and not in ten gets the
  colours, without HDR.

The statistics say "HDR" while the pictures are in it. The pipeline checks the
numbers on Windows' card made of software, what NVENC is asked with the stand-in
driver, and what both sides agree on with the stand-in host. No real screen has
shown it yet.

### What goes first

Input goes first, then sound, then pictures.

- On the network, each socket's packets carry a class
  (`leto_system::priority`), which Wi-Fi cards, access points and many
  routers heed: DSCP 56 for input and what steers the stream, 48 for sound,
  40 for pictures. Windows only marks packets through its Quality of Service
  (qWAVE). Packets that leave the local network are not marked, as in
  Moonlight: some providers drop those that are.
- From the bridge to a browser everything shares one connection, so the
  bridge keeps its own short queue (`relay::Parcels`), where sound passes the
  pictures that wait.
- Files on their way to the PC slow down while the stream has trouble. What a
  device answers may still wait behind one, so Leto's own host gives up on a
  device after ten seconds without an answer at least (`ANSWERS_WITHIN` in
  `server/stream.rs`), as the device does on its PC, and not ENet's five.
- When there is too little for all, only the pictures shrink: the rate of the
  sound never changes.

## Keyboard, mouse and gamepads

What a person does is described once, in `leto_core::input`: a key by its
Windows code, a mouse movement or position, a wheel turn, the state of a
gamepad. The app produces these and `Session::send` turns them into Moonlight
control messages. In the browser the same app produces them and the bridge
passes them on.

- **Keys are named by where they sit**, not by what the layout prints on
  them: the code sent is the one of the American keyboard for that place, and
  the PC applies its own layout. A French keyboard types French on a French
  PC. A key that is held is sent once, since the PC repeats on its own.
- **Order is kept.** moonlight-common-rust holds mouse movement back for up
  to a millisecond while clicks leave at once, so a click could overtake the
  movement before it. The engine sends movement and the wheel around that
  queue. The app merges movement that follows movement, never across a click.
- **A precision touchpad says more than a mouse.** Windows tells a window of
  one finger and two scrolling, which go to the PC as the mouse and the
  wheel. Pinching and three or four fingers swiping or tapping it keeps for
  itself, so on Windows Leto reads the fingers from the touchpad too
  (`leto_system::touchpad`, raw input of the digitizers' page, on a thread of
  its own), recognises those gestures, and sends what Windows does by
  default for them: the wheel with Ctrl held, Windows+Tab, Windows+D,
  Alt+Tab, Ctrl+Windows+arrows, Windows+S and Windows+A. While two fingers
  pinch, the wheel Windows makes of them is left out.
- **The mouse has two modes.** By default the pointer of the PC goes where
  the pointer of this device is on the picture. The "game mouse" sends how
  far the mouse moved instead, with the pointer kept inside the window, for
  games that turn the view with it.
- **The last pixel of the picture is the far edge of the PC's screen.** The
  PC is told which pixel of the window the pointer is on, counted from the
  picture's corner, out of one less than the pixels the picture covers
  there (`Controls::pointer_at`), as Moonlight tells it. Told a place on
  the picture out of the picture's size, a PC stops one row and one column
  short of its far edges, since a pointer is never further than on the last
  pixel: a taskbar that hides at the bottom of the PC's screen then never
  comes out.
- **The pointer on the picture is this device's own**, which moves the
  moment the mouse does, rather than the PC's, which shows a round trip and
  a picture later. Sunshine, Apollo and Foundation Sunshine leave their
  pointer out of the pictures when they hear Ctrl+Alt+Shift+N, and put it
  back the next time: Leto sends that as the stream connects
  (`Controls::switch_pc_pointer`), and again for the game mouse, which has
  no pointer here, and before leaving, closing the window included (it
  waits `CLOSES_AFTER_LEAVING` for that). Only the PC's pictures change, not
  its own screen. The switch is the host's, global and never reset by
  itself, so Leto remembers for each PC whether it hides its pointer, in its
  saved settings (`pointers_left_out`): it still knows once it was closed
  in the middle of a stream and started again. A host that restarts, or
  another device that left the PC's pointer out, can still leave the two
  out of step, with two pointers or none, and Ctrl+Alt+Shift+N, which Leto
  keeps no shortcut on, puts them back in step: the bar says so with the
  game mouse and when the pointer is switched.
  A PC that refuses the keyboard or the mouse, or GameStream, draws its own
  pointer, and so does a person who turns "This device's pointer" off. A
  phone has no pointer of its own (`input::HAS_POINTER`): there the PC
  always draws its pointer, the setting and the switch are not offered, and
  an app closed in the middle of a stream leaves nothing to put back. The
  pointer here is an arrow whatever the PC shows: the protocol does not say
  the PC's shapes, so the arrows that resize a window or the bar of a text
  field only show in the PC's own pointer. Ctrl+Alt+Shift+P and a button
  of the bar switch between the two during a stream, where there is a
  choice: they turn the same setting, which is kept. Leaving lets the last
  keys go out first (`LAST_WORDS` in `Session::stop`): stopping the stream
  drops what still waits to be sent, which the stand-in host showed for
  almost half of the streams left.
- **While a stream is connected the keyboard is the PC's.** The app takes
  the keys away from egui before it acts on them (`raw_input_hook`), Tab and
  Escape included. Some combinations stay on this device, as in Moonlight,
  found by the letter the layout prints: Ctrl+Alt+Shift with Q leaves, with X
  fills the screen, with M switches the mouse mode, with T turns the
  microphone on or off, with C the camera, with S the statistics, with P
  shows the other pointer, and with Z gives the keyboard and the mouse back
  to this device until Z again or a click on the picture. Everything held
  down is let go of when the window loses the keyboard, when it is given
  back and before leaving, so nothing stays stuck on the PC.
- **On Windows the system's own shortcuts are the PC's too**: the Windows
  key, Alt+Tab, Alt+F4. Windows acts on them before any window hears of them,
  so while a stream has the keyboard `leto-system` listens to the keyboard
  ahead of Windows with a low-level hook, and keeps every key from going
  further while Leto's window is in front. Windows waits for the hook's
  answer only so long, then hands the key on anyway and removes the hook
  without a word, so the hook has a thread of its own at a high priority,
  only decides and waits for no other thread: another thread tells the
  window. Windows asks the hook set last first, so Leto sets it each time
  its window comes in front, again when a key gets past it to the window or
  reaches it late, and every second besides. The new one is set first, and
  the old one goes half a second later, since Windows may be handing it a
  key at that moment. On some computers Windows never calls the hook at all, security
  software perhaps seeing to it: the keys then reach Leto's window, which
  takes each from its messages for the stream before acting on it, so that
  Alt+F4 does not close Leto, and Windows is asked to leave aside the
  shortcuts programs registered (`RIDEV_NOHOTKEYS`), which it does for a
  program that reads the keyboard itself: the Start menu is Explorer's, as
  are Windows+E, Windows+D and the rest. Alt+Tab and Alt+Esc never reach a
  window: Windows sees them as the Tab or Esc goes down with Alt held. So
  each time an Alt reaches the window for the stream, Leto tells Windows
  that it came up again, with a key of its own making (`SendInput`, marked
  as Leto's): the stream still holds Alt, Windows sees a plain Tab, and the
  window gets it for the PC. That Alt coming up reaches the window too,
  where its mark has it dropped, and the low-level hook lets it go its way.
  Held down, Alt repeats, and Windows hears it go down again, so each repeat
  is let go of too. For a Tab that comes before that, Leto also registers
  Alt+Tab and Alt+Esc as its own shortcuts while the stream has the keyboard
  (`RegisterHotKey`), which a program in front may do, and Windows then
  tells the window's thread of them instead of switching windows. The log
  says when Windows did not let Leto have them, another program having them
  already, or did not take the Alt Leto let go of. The log counts the keys, how
  long they waited, how many came late and how many reached the window,
  never which. Keys are named by their scan code, the numeric keypad
  included. A key goes back to whoever got it go down, so nothing stays held
  on either side, and the Ctrl that AltGr makes up is dropped: the PC makes
  up its own. Ctrl+Alt+Del and Windows+L stay with Windows, which no program
  can take. Leto's own
  shortcuts are found by the letter the layout prints on the key, which
  Windows tells even when Ctrl and Alt held together, AltGr on a French
  layout, change what the key types. The person can keep the system's
  shortcuts for Windows in the settings, always or while Leto does not fill
  the screen: the hook is then not set, and the other keys still go to the
  PC through the window.
- eframe would turn Ctrl+C, Ctrl+X and Ctrl+V into clipboard events and keep
  those keys from the PC, so that is turned off, and `clipboard.rs` does it
  for Leto's own text fields when no stream has the keyboard.
- The **clipboard** of this device and the one of the PC are kept as one
  during a stream (`shared_clipboard.rs`), on Apollo's own
  `/actions/clipboard` over the paired HTTPS connection: `POST` puts text
  on the PC's, `GET` reads it, only while the device streams. What was
  copied here goes to the PC when the stream starts and each time its
  window comes back in front; what was copied there comes here when the
  window loses the person's attention, and 0.3 and 1.2 seconds after
  Ctrl+C, Ctrl+X, Ctrl+Insert or Shift+Delete went to the PC. Neither side
  gets again what it gave, so a newer copy is never overwritten. Apollo
  says with its permission bits what a device may do; Leto's own host
  says so too, device by device, and that it has a clipboard at all with
  `<LetoClipboard>1</LetoClipboard>` in its `serverinfo`. On Android, whose
  system shows that an app read the clipboard each time it does, the
  clipboard is read only when its stamp changed. What was copied never goes
  to a log (`ClipboardText`).
- **Gamepads** are followed by one thread of the backend (`backend/gamepad.rs`,
  on [gilrs](https://gitlab.com/gilrs-project/gilrs)). Each stream hears of
  every gamepad once, then of each change, sent reliably as Moonlight sends
  it: a change that was lost would leave a button held on the PC until the
  next one. Buttons are named by place: A is
  the lowest of the four. A browser says nothing when a button moves, so the
  web build looks at the gamepads itself, 125 times a second while a stream is
  connected (`backend/web/gamepad.rs`). On Android a trigger is often told as
  an axis and as a button at once (`backend/phone_pads.rs`): the button counts
  only for a gamepad whose axis never moves. What a PC is told is decided once
  for all of them, in `backend/pads.rs`.
- Apollo decides per device which of keyboard, mouse and gamepad it accepts.
  The engine reports it when the stream connects (`Session::input_allowed`),
  and the bar over the picture says which permission to tick when one is
  missing, again whenever a refused key or click is tried.

The stand-in host records what it receives (`FakeHost::inputs`) and draws it
on its test card: a disc where the pointer is, lit while a button is held, a
square per key held, and a dial for the first gamepad.

## The microphone

A PC can take the microphone of the device that watches it, when its host
knows how: the microphone build of Apollo and Foundation Sunshine today,
Leto's own host later. The protocol is theirs and is described in
[return-channel.md](return-channel.md). The switch is in the bar over the
picture.

- **The engine asks first.** A host says that it takes a microphone in the
  session description of the RTSP handshake. moonlight-common-rust has to
  know before that handshake whether to set the stream up, and only does so
  for a host it knows as Foundation Sunshine. So the engine asks for the
  description itself, on a connection of its own
  (`leto-client/src/describe.rs`), and presents a host that offers a
  microphone to the library under that name, which changes nothing else in
  it. An encrypted request is encrypted with its number: this one has a
  number the handshake that follows never reaches.
- **Never in clear.** The microphone travels encrypted with the key of the
  stream. A host that does not offer that is treated as taking none.
- **What is sent** is what those hosts decode: one channel at 48 kHz, in Opus
  frames of twenty milliseconds. `leto-media` captures the system's default
  input (`Microphone`), mixes its channels into one, brings it to 48 kHz and
  encodes it (`VoiceEncoder`), and `Session::send_microphone` sends each
  frame. The news that a stream is connected says whether the PC takes a
  microphone. In a browser the same frames are made by the browser, and
  reach the engine through the bridge: see
  [the web client](#the-web-client-and-its-bridge).
- **Off until the person turns it on,** in every stream. The system, or the
  browser, is asked for the microphone the first time the switch is turned
  on. While it is on, the switch is lit and fills with what the microphone
  hears, and a small microphone stays in a corner of the picture when the
  bar is away. A PC that takes none has the switch dimmed, with the reason.
  A browser asks the person before it hands a microphone over: until it
  answers, the switch is not lit and the bar says that the PC hears nothing
  yet.
- **Nothing is captured without a listener.** The backend only opens the
  microphone for a connected stream to a PC that takes one, and lets go of
  it when the stream is left, fails or ends, on the engine's thread, without
  waiting for the window. In a browser the microphone belongs to the stream
  the page is showing and goes with it, and one that the browser hands over
  after the switch went off is let go of unused.

The stand-in host takes a microphone the way the Apollo build does: it
decodes what arrives, shows how loud it is on the test card, and saves it as
a sound file when asked (`voice` in its terminal), to be judged by ear.
`leto-cli play --microphone` sends the microphone without the window, and
says whether a PC takes one at all.

Opus is encoded by `opus-rs` and decoded by `opus-decoder`, both in plain
Rust. Three seconds of the encoder's frames, a quiet room with sudden bursts,
were given to libopus 1.4 as a referee: it decodes them all, to the same
samples as `opus-decoder`.

## The camera

The camera of the device that watches is meant to appear on the PC as a
webcam: see [return-channel.md](return-channel.md). What exists is the side
of the device: capturing it, showing it to the person, and sending it to a PC
that takes one. No Sunshine or Apollo does. Leto on the PC does, when it shares the PC, and hands it to the apps there
(`leto_host::received`).

- **A section of its own.** "Camera & microphone", in the settings, which
  the camera's button on the list of PCs opens, shows what the camera sees
  and how loud the microphone is, with no PC involved. Both are off at every
  visit, each has its switch, and leaving the section lets go of both.
  While one captures, its icon is lit and a line under it says so.
- **Which camera, microphone and sound output.** On the desktop the same
  section has a list for the camera and the microphone, and the Sound
  section one for the sound output, for a device that has several: a laptop's own
  camera and one on USB, a headset beside the loudspeakers. A device is
  chosen by the name the system gives it, kept with the settings
  (`DeviceChoices`), and "Restore the defaults" leaves it alone. The first
  choice of each list leaves it to Leto (the first camera with colour) or to
  the system (its default microphone and output), and so does a device that
  is not there when it is wanted. The lists are made when the screen opens
  and again when one is opened, the cameras on their own thread
  (`leto_media::look_for_cameras`). A camera or microphone at work changes at
  once, the sound output at the next stream, and a short test sound tells
  where sound goes. During a stream the sound goes where it belongs by
  then: to the system's default output when that changes, as when Bluetooth
  headphones connect, and to the chosen one when it comes back. On Windows
  Leto looks for that itself every second (`endpoints::better_output`) and
  opens the very device, since Windows does not reliably move what plays on
  "the default output". A browser asks the person itself and has no lists.
- **On the desktop**, `leto-media` reads the camera (`Camera`) through
  nokhwa: Media Foundation on Windows, V4L2 on Linux, nothing on macOS yet.
  It opens the first camera that has colour, because laptops that recognise a
  face list a second one that sees in grey. Among the formats it can read
  (YUYV, NV12, Motion JPEG, grey) it takes the one closest to 1280 by 720 at
  thirty pictures a second, a smooth one before a large one
  (`camera/format.rs`). It turns the pictures into pixels itself
  (`camera/pixels.rs`), as BT.601 in limited range, tolerating rows that a
  system padded and a compressed picture that arrives cut short.
- **One thread for every camera.** Opening a camera takes a moment and
  reading it waits for each picture, so neither happens where the window is
  drawn, and Windows wants its cameras used from the thread that first asked
  about them. One thread opens and reads them, one after the other. The
  window takes the latest picture when it draws, and a camera that was let
  go of before its turn is never opened.
- **In a browser**, the page asks for the camera, plays it in a `<video>`
  that nobody sees and copies it through a canvas into the window, at most
  thirty times a second and no larger than 960 pixels. The preview is then
  drawn by the same code as on the desktop. The microphone of that screen is
  captured exactly as for a PC, encoder included, so that what works there
  works in a stream.
- **Shown as in a mirror,** which is how people expect to see themselves.
  What a PC gets is not mirrored.

There is no choice of camera yet: the first one that fits is used. On Linux a
camera that stops answering without an error holds the thread, and with it
every later camera, until the app is restarted.

### On its way to a PC

- **Asked beside the stream.** GameStream has no word for a camera, so a PC
  that takes one says so on an API of Leto's own, thirteen ports above the
  GameStream one, and agrees there on where the pictures go and on the key
  that seals them. `leto-return` holds what both sides say (`api`) and the
  packets (`camera`): it does no networking, so that the host of step 4 and
  the stand-in host of today read and write the same bytes as the client.
- **Only the PC this device knows is asked.** `leto-client` talks to that API
  with the certificates of the pairing, both ways, as it does for everything
  else that concerns a paired PC (`transport.rs`, `camera.rs`). A PC that
  forgot this device answers it nothing, and something else that answers at
  the address of the PC is not even told what this device would like to send.
- **The question never delays a stream.** The engine asks once the stream
  plays, and tells the answer as news of its own (`Event::Camera`) up to
  three seconds later. Until then the app shows no camera switch at all; a
  PC that takes none gets a dimmed one, with the reason. Only a shell that
  can send a camera has the engine ask (`Shell::sends_camera`): the app
  does, and the bridge for its browsers.
- **Never in clear.** Every packet is sealed with AES-128-GCM under a key the
  PC made for this camera. There is no way to send one unsealed.
- **Encoded in software,** as pictures are decoded: `PictureEncoder` in
  `leto-media` wraps OpenH264. It is given a bit rate to keep (2.5 Mbit/s at
  1280 by 720 and thirty pictures a second, less for smaller pictures),
  leaves pictures out rather than exceed it, and makes one that decodes on
  its own every two seconds. A camera larger than what the PC takes is
  halved until it fits. That rule, with the bit rate, is the engine's
  (`CameraOffer::fit` in `leto_core::engine`): a browser encodes its camera
  itself and follows it too. At 1280 by 720 it takes about 3 ms a picture in
  a release build on the four cores of the machine this was written on.
- **One feed from the camera to whoever carries it.** `CameraFeed` in
  `leto-media` opens the camera, encodes on a thread of its own and hands
  each picture to a `Carrier`, which is the only thing it knows about where
  they go. The app's carrier gives them to the engine
  (`Service::camera_open`, `camera`, `camera_close`); `leto-cli` has one
  that sends them itself. The feed keeps to thirty pictures a second
  whatever the camera delivers.
- **It belongs to the stream.** The engine lets go of the camera when the
  stream is left, fails or ends, and when another one starts, without waiting
  for the window. It asks no PC for one unless a stream plays: not for a
  stream that ended and was not left yet, and not the PC of the stream
  before while the next one starts. The PC is told that it stopped, and by
  which key, so a
  goodbye that arrives late never ends the camera that followed. The cameras
  of an engine are numbered for the same reason: a feed that was let go of
  can neither send through, nor stop, the one that came after it.
- **Off until the person turns it on,** in every stream, with one switch in
  the bar over the picture and Ctrl+Alt+Shift+C. While pictures leave, the
  switch is lit and a small camera stays in a corner of the picture when the
  bar is away. A PC that refuses is explained in the bar: its owner does not
  allow it, another device is sending, or it cannot take these pictures.

The stand-in host takes a camera the way Leto's host will: it answers the
API, opens and decodes what arrives, shows it in a corner of the picture it
streams, counts what it received and lost, and saves the last picture when
asked (`camera` in its terminal). `leto-cli play --camera` sends the camera
without the window, and says whether a PC takes one at all. Both the app and
the command line send a test card instead of a camera when `LETO_CAMERA=card`
is set, which is how a machine without a camera checks the way there.

### From a browser

A page can neither send UDP packets nor show a PC the certificates of the
pairing, so its camera goes through its bridge, which is the device the PC
knows.

- **The browser encodes**, with the H.264 encoder it offers pages
  (WebCodecs): the constrained baseline profile, with start codes, in the
  mode meant for calls, where no picture waits for the next. Size, pictures
  a second and bit rate come from the engine's rule and what the PC said it
  takes, and the browser scales what the camera gives (`backend/web/film.rs`).
  It is asked whether it can before the PC is.
- **A timer takes the pictures**, thirty times a second, from the `<video>`
  the camera plays in. A picture that would only wait is not taken: when the
  encoder has more than two before it, or when more than 256 KiB wait to
  leave for the bridge. Every two seconds a picture decodes on its own, and
  so does the one after a picture that was lost once encoded (`Shutter` in
  `backend/flow.rs`).
- **One more kind of message.** The page says `CameraOn` with what it would
  send and a number, the bridge answers `Camera` with that number, and
  pictures follow as binary messages: when each was taken, whether it
  decodes on its own, and the H.264 of it. One picture is 1 MiB at most,
  which is why a browser's WebSocket takes messages that long. Text stays
  held to 64 KiB, and a browser the gate has not let in is hung up on when
  it sends anything else.
- **The bridge asks the PC, and passes on.** It does what the app's carrier
  does (`Service::camera_open`, `camera`, `camera_close`), for the stream
  that browser is watching, and never looks into a picture
  (`leto-bridge/src/camera.rs`). Asking a PC waits for its answer, so it
  happens on a thread that may wait, one question at a time: what the page
  says meanwhile replaces what it said before, and only its last asking is
  answered. `CameraOff`, leaving the stream or closing the tab stops the
  camera, and the PC is told.
- **Never in clear** here either: the pictures travel inside the TLS of the
  WebSocket to the bridge, and sealed from there to the PC.
- **The same switch.** The page hears what camera the PC takes as the app
  does, and the bar, the shortcut, the lit switch and the refusals are the
  desktop app's code.

A tab nobody looks at sends a picture a second at most, because browsers
slow its timers. The bridge cannot ask a browser for a picture that decodes
on its own: a PC that lost one waits for the next, two seconds at most.

## The web client and its bridge

A browser page cannot open the sockets the Moonlight protocol needs. The
bridge can. It is a library, `leto-bridge`, started with
`leto-cli bridge` for now: it serves the web client that `cargo xtask web`
built and runs the client engine for each browser that opens it. To a PC the
bridge is one more paired device. Every browser on a bridge sees the PCs that
bridge is paired with.

```
browser  <-- HTTPS and a WebSocket -->  bridge  <-- the Moonlight protocol -->  PC
```

- **HTTPS, with a certificate of its own.** Browsers only give a page their
  decoders, their microphone and their camera when it came over HTTPS. The
  bridge makes itself a certificate on first run, for its name and its
  addresses, and renews it before it runs out. No authority vouches for it, so
  a browser warns once and the person goes on. `leto-cli bridge` prints the
  certificate's fingerprint to compare. Plain HTTP on the same port is sent
  to HTTPS.
- **A browser has to be known.** Whoever reaches the bridge reaches the PCs,
  keyboard and mouse included. A new browser is asked for the eight digits the
  bridge shows where it runs, then keeps a key in its own storage. The bridge
  keeps only a hash of that key. A wrong code is answered after two seconds
  during which no code is looked at, five wrong codes draw a new code, and
  each code lets one browser in. The WebSocket is only opened for the page the
  bridge served itself.
- **One language**, in `leto_core::bridge`: the browser sends `Request`s and
  `Input`s, the bridge sends `Event`s, as JSON. Pictures and sound, and the
  microphone and the camera the other way, travel as binary messages and
  stay encoded all the way: the bridge never decodes.
- **The browser decodes**, with WebCodecs. The bridge reads the codec of each
  keyframe from its parameters and says it before the first picture.
  Pictures are drawn on a canvas of their own *behind* the app's canvas, and
  the app leaves a hole over it: a picture goes from the decoder to the
  screen without egui drawing a frame. Sound is decoded the same way and
  played piece after piece, 40 ms ahead of the speakers, skipping ahead when
  more than 120 ms piles up.
- **Late is worse than lost.** A WebSocket never loses anything, so a browser
  that falls behind would see the past. The bridge lets 30 pictures wait for
  a browser, then drops what comes until a keyframe finds room, and asks the
  PC for that keyframe. The browser does the same with its decoder, and asks
  the bridge for a keyframe when a picture fails to decode.
- **The browser encodes its microphone**, with WebCodecs too. It captures
  with the echo cancellation, the noise suppression and the gain control it
  has for calls, and brings the result to the rate of the page's sound,
  48 kHz. A script on its sound thread (`web/microphone.js`, an audio
  worklet) cuts that into pieces of twenty milliseconds, its Opus encoder
  makes one packet of each, and the page sends each packet as one message.
  The bridge hands them to the stream that browser is watching. They go the
  way input does: a browser the gate does not know has no engine to take
  them.
- **Input** is the desktop app's code: the same keys by place, the same two
  mouse modes, the same shortcuts. What differs is asked of the browser
  in one module, `window.rs`: the full screen, the pointer for the game
  mouse, and the keys. While a stream has the keyboard, the browser's own
  shortcuts are kept from acting where the browser allows it, and in full
  screen Chrome and Edge also hand over Escape and the system's shortcuts.

The rules that need no browser are plain Rust, tested with the rest: when a
piece of sound plays, which pictures a decoder may be given and which
pictures of the camera are taken (`backend/flow.rs`), the gate, the relay,
the HTTP the bridge speaks. The
bridge is tested end to end against the stand-in host with a WebSocket
client. The browser's half was checked by hand in Chromium, against the same
host: nothing runs a browser in the pipeline yet.

## The ways to a PC

A PC can often be reached in more than one way: on the local network,
through a VPN, by a name. `leto-client` keeps up to four addresses for each
PC: the ones it was added by or found at on the network, and the one the PC
gives itself. Sunshine and Apollo tell which of their addresses a question
came in on, which, asked from beyond a forwarded port, is their address on
their own network.

A PC known only through a VPN tells its address there, and its address
nearby has to come from somewhere else. One way is the announcement the PC
makes on the local network, which a firewall can keep from Leto. The other
is its name: a PC says the name of the computer it runs on, and this
device's own system often knows where that name leads, from the router or
by asking the network as Windows and macOS do for the names of computers.
So while Leto listens for announcements it also asks the system, once a
minute at most, for the name of each PC it keeps and for that name with
`.local` (`discovery::by_name`). Only an address of a local network is
asked at, since a name can mean something else on the internet, and only a
name that can be a computer's. An address where the PC answers, and proves
who it is when it is paired, joins the others.

Neither worked on the first laptop it was tried on: nothing was announced
to Leto there and the name led nowhere. So a third way needs nothing from
the network but what a stream needs. While a paired PC answers, but not at
an address of a local network this device is on, Leto looks around on that
network (`Client::look_around_on`): it tries a connection on the PC's port
at each address around its own, the 253 that share its first three numbers
at most, for a third of a second, all at once (`discovery::listening`).
What takes one is asked who it is, and only a PC that proves to be one Leto
paired with is kept, at that address too. Each network is looked around on
once while Leto runs. It is some 250 connections tried on whatever local
network the device is on, at home or not, which a network that is not the
person's own may notice: that is its cost.

Each time it looks for a PC, it asks at every address at once and uses the
first that answers: the nearest way there, the one with the shortest round
trip. Moonlight prefers a PC's address on the local network for the same
reason. The other addresses stay for when that one stops answering, for
example away from home. A paired PC must prove who it is at each address; an
answer that does not prove it is only taken when no address does better, and
then shows the PC as not paired, as before. An address where another PC now
answers adds that PC to the list. The addresses are kept in `client.json`,
the one that answered last as `address` and the others as `other_addresses`.

## Through a WireGuard tunnel

Away from home, a PC is safest reached through a VPN rather than through
ports opened on the router. With WireGuard that used to mean the WireGuard
app, connected by hand before Leto. Leto can now open the tunnel itself:
the person gives it a WireGuard file, as their server or the WireGuard app
writes one, in the settings (pasted, dropped on the window, or read from
its QR code) or with `leto-cli tunnel use <file>`. `leto-cli tunnel` shows
it, and `tunnel remove` takes it away.

The QR code is the one WireGuard servers and the WireGuard app show to add
a phone: the whole file, as text. "Scan a QR code" on the tunnel's card
turns the camera to it, the one on the back of a phone, the chosen one on
a computer, and shows what it sees, not mirrored. A thread of its own reads
the pictures (`apps/leto/src/qr.rs`, with `rxing`, a port of ZXing), one
at a time and at most 1280 pixels a side, so the camera never waits. rqrr,
used before, found no code at all once its edges were a little soft, as in
any webcam's picture. A code that holds a
WireGuard file (an `[Interface]` line) fills the form, where the person
looks at it and chooses to use it; another code only says so, and the
camera goes on looking. A picture of the code dropped on the window (PNG or
JPEG) is read the same way. Only a device with a tunnel of its own scans:
a browser has the one of its bridge. Never tried with a real camera: the
tests read codes drawn as a camera would see them.

The system's WireGuard makes a network card of its own, which takes
administrator rights, and carries everything. Leto's tunnel
(`crates/leto-tunnel`) is a UDP socket like any other and carries only
Leto's own connections to a PC. WireGuard itself is boringtun, which only
turns packets into packets; TCP inside the tunnel (pairing, the list of
apps, starting a stream) is smoltcp; UDP, the pictures, the sound and the
input of a stream, is written by hand to stay out of a stack's way.

The rest of Leto, and moonlight-common-rust, open ordinary sockets. So each
address of a PC that the tunnel leads to (its `AllowedIPs`) gets a *door*: a
local address, `127.77.0.1` for the first, that leads through the tunnel to
that address, port for port. A door listens on the ports a host uses, all
derived from its base port as Sunshine and Apollo do: what connects to
`127.77.0.1:47989` reaches `10.8.0.3:47989`. The door is one more way in
[the race for the nearest](#the-ways-to-a-pc), and starts 150 ms after the
direct ways: at home the local network still wins, and with the system's
WireGuard connected the PC is still reached through it. A PC reached
through Leto's tunnel has WireGuard's logo after its address in the list,
with its own address inside the tunnel when Leto knows one (an address of
the PC in a range of `AllowedIPs` that also holds this device's, as
`10.8.0.3` beside `10.8.0.2`), else the address the tunnel led to. A PC
reached directly on a network this device is on too shows "LAN" and its
address there; any other way, the address alone. Its stream asks for
video packets of 1024 bytes, as Moonlight does for a PC far away, so that
each fits in a WireGuard packet.

A PC that is a peer of the same WireGuard server has an address inside the
tunnel (`10.8.0.3` beside this device's `10.8.0.2`) that neither Sunshine
nor Apollo tells: they give one address, the one at home. So when a paired
PC answers at none of the addresses Leto knows, none of them inside the
tunnel, Leto looks for it there: it knocks, through the tunnel, at the
port of the PC on each address that shares this device's first three
numbers, 64 at a time and for a second and a half each, then asks those
that took the knock who they are. The PC that answers keeps that address
among its own, for the next times. It looks at most once a minute for a
port, since a WireGuard server drops what goes to a peer it lacks and a
round takes a few seconds. A tunnel whose `AllowedIPs` lead only to a
network at home has no such addresses: there, the address at home is
reached through it, as above.

The tunnel's card has "Edit": the file in use comes back into the form, to
be changed and used again. A browser cannot ask for it through the bridge:
it holds the private key.

The tunnel opens the first time a PC it leads to is looked for, and tries
again ten seconds after a failure. The settings show whether the other end
answers, this device's address in the tunnel and its public key, which the
server must know. The peer's name is looked up again when it stops
answering, since an address at home changes.

The file holds a private key. It is kept as `wireguard.conf` beside
`client.json`, which holds the pairing key, and both as private: readable by
their owner alone on systems with Unix permissions, and in the person's
profile on Windows, where the pairing key and the whole WireGuard file are
also locked for their account (`leto_system::secret`, Windows' Data
Protection API). Its text never reaches a log, and a browser
cannot give or remove one through the bridge: the tunnel belongs to the
device the engine runs on.

Files from before Leto locked them are read as they are and written again
locked when Leto next opens them. The new file is opened once before it takes
the place of the old one, in one step, so a stop midway leaves one that is
whole. A key that does not open is an error, and the file stays: it comes from
another account or another PC, or the password of the account was reset
rather than changed. Leto never makes a new identity in its place, since every
PC would then have to be paired again. An earlier version of Leto does not
read a locked file, and says so. A program that runs as the same person can
still open both: what the lock keeps out is whoever gets a copy of the files,
or the disk.

The private key of the bridge's certificate (`bridge/certificate.json`) and that
of Leto's own host (`host/host-key.pem`) are locked the same way, under the same
rules. The host that Leto's service runs is apart: its key is in clear in a
folder that only the system and administrators may open. The administrator who
sets the service up may be of another account than the person, and would not
open their lock. So the app locks the key for the PC instead of the person
(`CRYPTPROTECT_LOCAL_MACHINE`) while Windows asks for an administrator, and for
the person again once the change is made or refused. The key comes back from the
service locked for the PC too, until the person's Leto starts. A key that does
not open stops the change before the service is set up.

What it does not do, and what was tried:

- It met one real WireGuard server, on 2026-11-21: the Windows app reached
  a PC through the WireGuard of a Raspberry Pi at home, of which the PC is
  a peer too, and the person who tried it reports that it works well. Which
  of pictures, sound and input were looked at is not known, and no other
  server was tried, a router's among them. In the tests two of Leto's own
  tunnel ends talk to each other, and a whole session goes through them to
  the stand-in host: finding it, pairing, the apps, pictures, sound and
  input.
- Leto should have a peer of its own on the server. The same keys in use at
  the same time by the WireGuard app, on this device or another, take the
  tunnel from each other every few seconds.
- One file, with one peer, and IPv4 inside the tunnel. `MTU`,
  `PersistentKeepalive` and a pre-shared key are followed; `DNS`, scripts
  and routing lines mean nothing to a tunnel that carries Leto alone, and
  are ignored.
- Doors need local addresses other than `127.0.0.1`. Windows, Linux and
  Android have all of `127.0.0.0/8`; macOS and iOS only have `127.0.0.1`
  unless more are added by hand, so there the tunnel cannot open a door
  yet.
- The packet that wakes a PC goes through the tunnel too, to the PC's own
  address, since a broadcast does not cross WireGuard. That wakes it only
  while the device the tunnel ends on still knows which card has that
  address, which routers forget after a while, and never when the tunnel
  ends on the sleeping PC itself. A PC that is a peer of the server, and
  known to Leto by its address inside WireGuard, is in that case: that
  address is the PC's own end of a tunnel, asleep with it. See below.
- Not in the browser: the web client reaches PCs through the bridge, which
  uses the tunnel of the device it runs on.

## Waking a PC

A PC that sleeps or is off can be woken by its network card, which still
listens for a "magic packet": six bytes of `0xFF`, then the card's address
sixteen times (Wake-on-LAN, `leto_client::wake`). Sunshine, Apollo and
Leto's own host tell that address only to a device they paired with, over HTTPS, and zeros to
anyone else, so `leto-client` learns it when pairing and again each time it
reaches the paired PC, and keeps it in `client.json` as `card`. A PC added
but never paired cannot be woken.

Choosing an offline PC that Leto can wake, in the app, or `leto-cli wake`,
sends the packet and then asks the PC every two seconds until it answers,
for two minutes, sending it again every ten seconds in case one was lost.
The PC then opens as if it had been on. A sleeping PC answers nothing, so
the packet goes everywhere it could land, as Moonlight does: to each of the
PC's addresses, to every local network this device is on as a broadcast,
and to the IPv6 address every device on a link listens to, each on ports 9
and 47009 and on the ports of the streaming software, moved with the PC's
own port.

What it needs on the PC: Wake-on-LAN turned on in its firmware and in the
settings of its network card, and a wired connection, as few Wi-Fi cards
wake. The packet reaches it on the same network. From elsewhere it needs a
router that forwards one of those ports to the PC's network as a broadcast,
or a device at home that is awake and passes it on: a tunnel that ends on
the sleeping PC itself is asleep with it.

## A PC shared by Leto itself

"Share this PC", in the settings under Sharing, off by default. All that is
set and shown about it is in the settings, in the sections of "This PC":
Sharing (the switch, how it goes, the rules of its streams), Apps, and Camera
& mic received. The card of this PC on the first screen opens Sharing. The app
no longer works beside an Apollo: only `leto-cli companion` does. Leto is then
a host of its own
(`leto_host::desktop::Shared`), which a Leto, a Moonlight or an Artemis
pairs with as with a Sunshine. It is made of these parts.

- What speaks to a device is `leto_host::server`, the same code the
  stand-in host of the tests is made of: pairing, the apps, the RTSP
  handshake, the control connection and the packets of pictures and sound,
  encrypted for a device that asks. It is given a `Screen` and a `Sound`
  and knows nothing of where they come from. Of the bits a second a device
  configured, the encoder is asked for the share of the pictures, counted
  as Sunshine and Apollo count it: what is left once the recovery packets
  (a fifth more packets), the sound and what wraps each packet have theirs,
  15,308 kbit/s of 20,000. The stream then takes of the network what was
  configured, and no more.
- Its connections are bounded (`leto_host::guests`), on the ports of the
  host, of the RTSP handshake and of Leto's API, beside an Apollo too. Each
  has a thread of its own. Until the host knows who is at the other end, by
  the certificate of a paired device or by a request encrypted with the key
  of the stream, a connection has a few seconds in all to say what it wants,
  and the oldest of these makes room when there are too many. A device whose
  PIN is waited for keeps its place. The host stops once every connection is
  over. The control port of a stream only listens to who opens the
  connection with the secret of that stream.
- Several devices watch the PC at once, as with Apollo, each with its own
  size, codec, bitrate and encryption. The streams share the ports of the
  host (`server/ports.rs`): what comes in is dealt to the stream it is of,
  by the key its handshake is sealed with, by what the device says first on
  the ports of pictures and sound, and by the secret its control connection
  opens with. A device that starts a stream while it has one replaces its
  own and no other. A device that starts the app that runs joins it; one
  that starts another app is told that one runs already. A device that
  leaves leaves the others alone, and so does ending the stream of one on its
  page. Quitting the app from a device closes it for everyone, as with
  Apollo. The keyboard, the mouse and the gamepads of all of them act on the
  one PC, within what each may do, and the keys a device holds are let go
  when it leaves. The PC hears the microphone of the device that turned
  its own on last.
- A packet of the control connection is taken once, when it is encrypted. The
  numbers of those that came go with the key of the stream and not with the
  connection, and only a packet that opened counts. One may come up to 65,536
  numbers late, as the channels of ENet overtake each other.
- Its owner can require encryption, under Sharing in the settings, off by
  default (`Host::require_encryption`, kept in `host.json`). A stream then has
  its RTSP handshake, control connection, pictures and sound all encrypted, or
  is refused: at `/launch` when the device does not encrypt the handshake, and
  at `ANNOUNCE` when it settles for less than the rest, as a Sunshine does
  whose encryption is mandatory. The device is asked for all of it first, so a
  Moonlight that can encrypt its pictures does. A stream that is in clear when
  the owner turns it on ends. A Leto always encrypts all four.
- Its owner can have the stream of an idle device end, under Sharing in the
  settings, never by default (`Host::end_idle_after`, kept in `host.json`).
  Idle means that no key, mouse or gamepad of that device was touched,
  that the PC played nothing and that no file of that device was arriving: a
  gamepad at rest that trembles does not count,
  and an input the device is not allowed does. Sound counts once it has gone
  on for three seconds (`Listening` in `server/stream.rs`), so a film keeps
  its stream and the chime of a message does not; a film without sound counts
  as nothing. Each device is looked at by itself, and what runs on the
  PC stays open. A device whose stream ends while its app runs would ask for
  it again, so for thirty seconds it is told that no app runs, with
  `<LetoIdle>1</LetoIdle>` in `serverinfo` for a Leto to say why.
- The service of Leto moves the mouse and types where Windows asks for an
  administrator too, so a device with the keyboard or the mouse can answer
  there. The page of the device says so when the service streams the PC.
- The screen is `leto_media::ScreenStream`, on Windows. Windows hands over
  each picture of the main screen as the graphics card shows it (DXGI
  desktop duplication, `screen/windows/capture.rs`), the card draws it as
  brightness and colours (NV12) at the size the device asked for, fitted in
  the middle when the shapes differ (`convert.rs`), in the colours the
  device asked for (`encoderCscMode`; BT.2020 goes with pictures of ten
  bits, and BT.709 is given in its place in the others, as Sunshine and
  Apollo do), and an encoder takes it from there, with the
  picture never leaving the card. On a card of NVIDIA that is the
  card's own encoder, spoken to itself (NVENC, `nvenc.rs`, described
  below). On the other cards, and when that one fails, it is an encoder of
  Media Foundation (`encode.rs`): the one the maker of the card ships with
  its driver, which reaches NVIDIA's, AMD's and Intel's alike, and
  otherwise Microsoft's own H.264 encoder on the processor, which reads the
  picture back to memory. That last one keeps a bit rate badly: once a page
  has scrolled it stays at its coarsest, whatever is left of the rate, and
  what stopped moving is never clear again. So Leto tells it how coarse
  each picture is to be (`steer.rs`): as fine as its share of the rate
  allows while the screen moves, then finer each time the same picture is
  sent again. H.264 and H.265 are offered where an encoder
  starts. AV1 is offered where the encoder of an NVIDIA card proved itself
  with it, since it is set there as Apollo sets it; the encoders of the
  other cards were not seen to make AV1 a device decodes, and are only
  tried with `LETO_HOST_AV1=1` in the host's environment (`0` offers no
  AV1 at all). An encoder of AV1 that fails in a stream, or does not start
  for one, has AV1 offered no more until Leto starts again: the stream
  ends as a lost one (`Screen::encodes`), a Leto asks for it again by
  itself, and gets the best codec that is left. A picture is sent when the screen changes, no more often than the
  device asked, and a still screen ten times a second. The first picture
  of a stream is asked whole, as Apollo asks its first; after it a whole
  picture is made when a device asks for one, and otherwise never: one
  that is asked for while the encoder still holds a picture back is made
  right after that one. The card is asked to be able to do what Apollo
  asks of it (Direct3D 11.1 first). A PC that shows no screen when it is
  asked, or encodes nothing then, is asked again at the next try.
- Windows hands a screen over to a program once, so the streams of several
  devices share what captures it (`screen/windows/shared.rs`), and each has
  its own converter and encoder. A stream that is alone draws straight from
  what Windows hands over. When a second one joins, the screen is captured
  on a device of its own from then on, and each picture is copied, on the
  card, into a texture the streams open on theirs. Whichever stream waits
  for a picture first captures it for all, so that a slow one holds nobody
  up. HDR is captured while every device that watches takes it.
- A PC with no screen (nothing plugged in, or a virtual machine with a card
  of its own) gets one for the stream (`leto_system::virtual_screen`), of
  the size and the pace the device asked for. Windows still tells programs
  of a screen then, on which it draws nothing: Leto asks Windows which of
  its screens have a monitor at their end, as Apollo does, and when none has,
  asks the SudoVDA driver, which Leto's installer and Apollo's put in,
  for one. A stream whose
  screen goes away on the way, as when an Apollo takes back the one it had
  made, gets one too. It stays thirty seconds after the last stream, so that
  one that comes back finds its windows as they were, and is then taken
  away. The driver takes it away by itself when nothing speaks to it any
  more; an Apollo that runs does speak to it, so Leto's service and the next
  Leto take away what a Leto that was ended left behind. Without the driver
  the stream is black as before, and the log says why. A PC that has a
  screen streams that one, whatever its size. Every device watches the same
  screen: while one does, it keeps the size the first asked for, and a
  device of another shape sees it fitted in the middle of its own. Made
  again, it would take the windows of the first away, and its stream with
  it. Once nobody watches, the next device has it in its own size.
- The encoder of an NVIDIA card (`screen/windows/nvenc.rs`) is a program of
  its driver, `nvEncodeAPI64.dll`, loaded from Windows' own folder when the
  card that shows the screen is NVIDIA's. Leto sets it as Apollo and
  Sunshine do (`src/nvenc/nvenc_base.cpp` there), whose settings years of
  streams have tuned: the fastest preset (P1) tuned for the least delay
  (ultra low latency), a first look at a quarter of the size (two passes),
  the same number of bits every second (CBR) with room for one picture
  only, so that no picture is larger than its share and waits on the
  network for the one before, no picture that waits for a later one, one
  slice a picture, the colours said in the stream as the device asked for
  them, and a whole picture only when one is asked for. Each picture is
  made from the one before and from no older one. As they do, Leto speaks
  the oldest version of the driver's interface that knows the codec, 11.0,
  and 12.0 for AV1, so that a driver of some years ago answers. The
  structures of that interface are not written by hand: `bindgen` writes
  them from NVIDIA's header (`nvenc/api.rs`, which says how at its top),
  and their sizes and the places of their fields are checked when Leto is
  compiled. Before a stream uses it, the encoder takes two pictures of
  nothing all the way through, once for each codec, and the first must be
  one a decoder can start with. When that fails, Windows' encoders are
  used as before until Leto starts again, and the log says which call the
  driver refused. A picture that fails in a stream ends that encoder, which
  encodes no other, and the screen is asked for again a second later.
  After three such failures, none more than ten minutes after the one
  before, the encoder of NVIDIA is left alone until Leto starts again and
  Windows' encoders are used instead: the pictures encoded in between
  forgive nothing, or an encoder that fails at the same picture of every
  stream would be started again for ever.
  A card that a game keeps busy is another matter. Leto asks Windows to
  have the card serve it before the other programs (the "high" class, as
  Sunshine asks for on these cards), waits up to a second for a picture,
  and does not count as a failure one that is late once the encoder has
  made sixty: the encoder is started again, and neither it nor AV1 is
  given up.
  While a codec is tried, a note of it lies in Windows' folder for what
  does not last, named after the codec and after the Leto that tries it,
  by the size and the date of its program
  (`leto-nvenc-trial-<codec>-<size>-<date>.txt`). Windows is asked to put
  it on the disk before the trial starts. A driver that takes Leto down
  with it in the trial, or the whole PC, or never answers, leaves that
  note behind, and so does a Leto that is ended for any other reason while
  the trial runs. The same Leto then leaves the encoder of NVIDIA alone at
  its next starts, whatever the codec, uses Windows' encoders and says so
  in the log, with the names of the notes, until they are deleted: what
  took Leto down for one codec may well take it down for the next. A
  newer Leto has notes of its own: it tries again by itself, and neither
  writes over the notes of an older one nor takes them away, so that two
  of them used in turn are each taken down once at most. A note that is
  there and cannot be read counts as one left behind. One that cannot be
  written keeps no trial from being run, and the log says so. Without the
  note, a PC set to be streamed would lose its Leto at every start, before
  anyone could switch that off.
  `LETO_HOST_NVENC=0` in the app's environment leaves it alone, which is
  the way to compare the two.
- The sound is `leto_media::Played`: what the default sound output plays,
  as Windows hands it over (WASAPI loopback, through cpal), mixed to the
  channels the device asked for (2, 6 or 8), brought to 48 kHz and encoded with Opus in packets of five
  milliseconds. An output that plays nothing hands nothing over, and
  silence is sent then.
- A game plays surround only when the PC's output has the speakers, and
  most have two. When a device asks for more than the output has, Leto looks
  for "Steam Streaming Speakers", the output without loudspeakers that Steam
  installs for Remote Play, gives it the speakers and makes it the PC's output
  for the length of the stream, as Sunshine and Apollo do
  (`leto_media`'s `sink.rs`). Windows has no documented call for that: Leto
  uses the one they use, `IPolicyConfig`. The outputs the PC had come back
  when the stream ends; what they were is also written to a file in `%TEMP%`,
  so that a Leto that was cut short puts them back when it next shares the PC.
- A PC whose default output is the virtual cable of the microphone would send
  a device its own voice back. When a stream starts, Leto has such a PC play on
  another output in the same way ("Steam Streaming Speakers" first, or else one
  that carries no microphone), in stereo as well, and puts the default one back
  when it ends. A PC that has no other output keeps it, and the log says so.
  Without that output the stream still has the speakers asked for, filled
  from the two channels the PC plays. Leto does not install it. None of this
  ran on a real PC yet.

- The keyboard and the mouse of a device become the PC's own
  (`leto_system::hands`, through `SendInput`). A key arrives as its place
  on a US keyboard and is handed on as that place, its scan code, so the PC
  applies its own layout and games that read the keyboard below Windows'
  letters see it, as with Sunshine. A position of the pointer is brought
  from the picture to the main screen, past the black around a screen of
  another shape. What a device held is let go when its stream ends. An
  ordinary program does not reach the windows of programs started as
  administrator: Leto started as administrator does.
- The gamepads of a device are plugged into the PC (`leto_system::pads`).
  Windows lets no ordinary program be a gamepad: the ViGEmBus driver is one
  for it, the driver Sunshine and Apollo use, which Leto's installer puts
  in as theirs do, and which Leto talks to itself. Each gamepad of the device becomes an Xbox 360 gamepad, which
  every game understands, when it arrives or at the first thing it does,
  and is unplugged when it leaves and when the stream ends. Without the
  driver nothing is plugged, and Sharing says so. A
  PlayStation gamepad is an Xbox one on the PC, and what a game makes a
  gamepad feel is not sent back to the device.
- A gamepad leads Leto's own screens only while its window is the one in
  front (`leto_system::shown::in_front`): on a PC that is shared, the
  gamepads plugged for a device are gamepads of the PC, and Leto beside the
  clock must not act on what is played in a game.

It answers on port 48089, a hundred above the port of Apollo and Sunshine,
with its other ports counted from it as theirs are, so both run on one PC.
It calls itself by the computer's name, announces
itself on the network as they do, and keeps its certificate, its key and
the devices paired with it, each with its name, in a `host` folder next to
the settings: it is the same PC after a restart. No administrator rights
are needed, but to start it with Windows (below).

Any device, a Leto as well as a Moonlight, pairs with the code it shows,
typed on the PC: the code never goes over the network, whatever the host
says it is, and goes into no log on either side. Up to 0.2.4 a Leto sent its
code to Leto's own host, as `letopin`, for the person to accept it there.
Leto's own host now ignores it, so an earlier Leto still pairs, by the code
typed as any other. `<LetoPairing>1</LetoPairing>` in `serverinfo`, which
only Leto's own host sends (`Options::takes_pin`), stays: it tells a client
which host it is, for what the client shows and for the proof of a QR code
(below). It comes before pairing, so it proves nothing, and a client gives
no secret on its word.

An address typed without a port is tried on Leto's port too (48089), and
both PCs are kept when Apollo answers on its own.

When a device asks, a window comes over whatever Leto shows, except a stream
of another PC (`apps/leto/src/host/own.rs`). It says who asks: the name the
device gives, when that says anything, and its address. It takes the four
digits in four large boxes, and a name for the device, proposed from what
the device calls itself, or from the name it already has on this PC when it
pairs again. A Leto put away beside the clock comes back in front
(`leto_system::shown::raise`), and leaves the keyboard to what the person
was doing unless Windows hands it over. The window then says how the pairing
ended: paired, the code was not the one the device shows, the device said
nothing more, or the device no longer asks. It says so until it is read, but
for the last, said for eight seconds since nobody may be there: a window
that went by itself as the person reached for it would hand their Enter or
their click to the screen under it. "Not now" puts the window away for that
request, and for ten seconds for any other, so that a device that asks over
and over does not keep it open. Sharing offers the window
again for as long as the device waits. While the window shows, what the
keyboard, a gamepad or a remote presses goes to it: Enter closes it once the
pairing ended, and opens nothing under it.

One device pairs at a time, and the one that asks last is the one the
person holds. A device waits ninety seconds for its code and its Cancel
does not end its request, so a PC that kept every request handed the code
to one that had been given up, with a salt that was not that of the device
in hand: seen on 2026-11-30, the first time a real PC was paired with.
Here a request ends the one before it, a device that hangs up no longer
waits, a code typed before a device asked is not kept for it, and a code
typed in the window goes to the request the window shows and to no other
(`Host::type_pin_for`). Sunshine and Apollo keep an attempt that never got
its code, with its certificate. The stand-in host of the tests keeps it as
they do (`Options::keeps_attempts`), since a client has to get past that
on a real PC.

A device with a camera pairs without a code typed anywhere. The page "Pair
a device", behind the last card under the devices, shows a QR code under
the PIN (`apps/leto/src/host/invite.rs`), and "Add a PC", on the device,
offers to scan it once a camera was found there. The code is an address of
its own, `leto://pair?…` (`leto_core::invite`), with all the device needs:
the id and the name of the PC, the addresses it has at that moment (IPv4,
a VPN's among them), its port, the SHA-256 of its certificate, a PIN, and
a secret of 128 random bits. The device asks at every address at once,
keeps the answer of the PC of that id, and pairs with the proof that it
read the code; the pairing goes on as any other, each side proving that it
holds the PIN and the key of its certificate. What the proof is depends on
who hosts the PC:

- Leto's own host takes it as `letoinvite` in the first request: a SHA-256
  over the secret, the salt and the certificate of the device
  (`leto_proof` in moonlight-common), so that nobody between the two can
  put a certificate of their own in its place. The host asks nobody
  (`Host::invite`). The secret works once, for five minutes.
- Apollo takes it as `otpauth`: its own one-time PIN (`/api/otp` on its
  pages), with the secret as its passphrase. The app no longer makes such a
  code, and a device still reads one. It works once, for three minutes. The proof does not
  cover the certificate of the device: that is Apollo's protocol.

Either way the device stops at the first answer when the certificate is
not the one of the code (`PairingFailedOtherHost`). Where a typed PIN
trusts the certificate that arrives, a scanned code has said which one to
expect. The page makes another code before one ends, or once one was used,
and Leto's own host takes the last one back when the page is left. A
picture of the code dropped on the form of "Add a PC" is read as well.
Whoever photographs the code while it is on screen can pair in the place
of the device it was meant for, and is then in the list of devices. A
browser scans nothing: the paired device would be its bridge.

A paired device has a card on the first screen, under the PCs: its name, an
icon, and whether it streams. Its page renames it, ends its stream, and unpairs it, which ends
its stream as well. The desktop closes with a stream ended there: a device
takes a stream that ends while its app runs for a lost one, and a Leto
would take it up again by itself a moment later. A device paired before
devices had names is listed as "A device" until it is given one.

### Files from a device

Files and folders dragged from a desktop onto the window of a stream land
on the desktop of the PC, when that PC is shared by Leto itself: the
engine asks the PC once the stream plays (`Event::Files`), and the stream
screen then says, while files are dragged over it, what dropping them
does, or why it does nothing. Dropped, they go one after the other on
Leto's API (`leto_client::files`, `Service::send_files`), with a card at
the bottom of the stream that says which file goes, how much of it left,
and that stops them; then that they are on the PC's desktop, or why not.
Leaving the stream stops them. A browser and a phone send none: a browser
keeps where a dropped file is to itself. How they travel, and what the PC
does with them, is in `return-channel.md`, under "Files".
`leto-cli send <pc> <files>` does the same without a window.

### Started with Windows

On Windows, turning on "Share this PC" sets Leto's service up, as Apollo and Sunshine have theirs, once Windows asked for an
administrator (`apps/leto/src/host/own/apart.rs`). The app has this same
program do it as one (`leto_system::elevate::run_as_administrator`), with
`--install-service` and who the person is. That copy of Leto:

- empties `C:\ProgramData\Leto` the first time, which any program may have
  made before, makes it the administrators' own with nothing left in it,
  and writes its log there (`logs\leto-install.txt`);
- copies itself, and the libraries beside it, to `C:\Program Files\Leto`,
  where only an administrator writes;
- takes over the host of the app the first time, its certificate, its key
  and its devices, in `C:\ProgramData\Leto\host`, which only the system
  and the administrators reach: the same PC to every device;
- lets that program through Windows' firewall on private networks and those of
  a company, not on public ones, and sets the service up to
  start with Windows, as the system, and to be started again when it fails
  (`leto_system::service`).

The service, `leto --service`, does what Apollo's `sunshinesvc` does
(`tools/sunshinesvc.cpp` there): it starts the host with no window,
`leto --host`, as the system, in the session on the screen, and starts it
again when it ends, and when another session comes on the screen. After a
host that lived less than thirty seconds it waits longer each time, up to a
minute. The host is in a job of Windows that ends it with the service.
Being the system, it captures and controls the screens Windows keeps to
itself, where it asks for a password and where it asks for an
administrator. Before it asks for the screen, and when a key or a click is
refused, it follows the screen Windows shows at that moment
(`leto_system::input_desktop`, as Apollo's `syncThreadDesktop`). A device
paired with this PC can therefore answer Windows when it asks for an
administrator, as with Apollo: only devices of people trusted with the PC
are to be paired.

The host looks at the networks of the PC every three seconds
(`leto_system::networks`). Windows mostly counts a tunnel of WireGuard as
public, so a rule apart, "Leto (WireGuard)", is for the cards of WireGuard's
driver alone and follows them as tunnels open, close or change. It also
replaces the rule an earlier version made, which was for every network. On a
public network that leads somewhere, Sharing says that devices cannot reach
the PC, and offers to make that network private, which the service does. The
tunnels of other programs only pass where their network is private.

The app is then only the window of that host. It asks the host how it goes
a few times a second, through a named pipe (`leto_host::link`,
`leto_system::pipe`, `\\.\pipe\leto-host`): one question and one answer,
each a line of JSON. Only the person who set the service up, the system and
the administrators may open the pipe, and only from this PC. Through it the
app sees a device ask, types its code with a name, and renames, unpairs and
ends the stream of the devices, as with its own host. It also adds, changes
and removes the apps that host offers, covers included. A pairing code goes
through it, and into no log. The app has to be open for a new device to pair. A Leto
opened on another account of the PC is told that the service is another
account's. When the service runs another copy of Leto than the app, a
button brings it to the app's copy. A PC streamed by the app alone, as
before the service, gets a button "Start with Windows" that sets it up; when
Windows is not allowed to, the switch goes back off.

Turning off "Share this PC" takes the service away once Windows asked again. The host goes back to the
app, written in the person's settings only when no link or junction leads
elsewhere from there, and the app streams the PC itself again, or not at
all. The service, its host and the copy of Leto that sets it up log in
`C:\ProgramData\Leto\logs`, which the people of the PC may read.

Elsewhere than on Windows there is no service, but `leto --host` runs the
same host with no window, with what is kept beside the person's settings
and its link a socket there (`host.sock`) that only the person opens. An
app that finds it answering leaves the PC to it, and takes the PC back when
it ends: the way to try all of this on Linux. The pipeline does
(`apps/leto/tests/service.rs`), with the test card for a screen. On its
Windows runner, which is an administrator, it sets the service up, pairs a
device through the link when the runner's screen can be streamed, and takes
the service away (`LETO_TRY_SERVICE`). None of it ran on a PC someone looks
at yet.

Leto's installer for Windows (`installer/leto.nsi`, made by `cargo xtask
installer`) puts in what a PC needs to be streamed without Apollo: Leto in
`C:\Program Files\Leto`, its service, SudoVDA and ViGEmBus, each to be left
out, or only what watches other PCs. What takes more than copying files is
Leto's own (`apps/leto/src/modes.rs`):

- `--make-way`, run from a copy elsewhere, stops the service and ends every
  Leto that runs from that folder, so that its files can be replaced;
- `--install-service --signed-in` sets the service up for the person signed
  in, who may not be the administrator that lent their rights, and takes
  over the host of their app when it is them. A service that is there keeps
  its owner;
- `--install-screen-driver` puts SudoVDA in (`leto_system::screen_driver`),
  unless one that answers is there. Its author signs it with a certificate
  of their own, which Windows has to trust first, as Apollo's installer has
  it do: the installer says so. The files are those of Apollo 0.4.6, kept in
  `installer/sudovda`. ViGEmBus has its own installer, fetched when Leto's is
  made; both are held to the SHA-256 they had when they were chosen;
- `--open` opens the app as the person signed in, never as an administrator
  or the system.

Run again, it brings an installed Leto to its version, and `/S` asks
nothing: it installs everything the first time and keeps what was chosen
after that. `/S /OPEN` also opens the app, which is how Leto can update
itself. It ends with 0 when it is done; a driver that Windows refuses is
said in `install.log`, beside `leto.exe`, and is no failure. The uninstaller,
`uninstall.exe` there, hands the paired devices back to the person's app, and
asks before it takes SudoVDA away, which an Apollo may use; ViGEmBus stays,
in Windows' list of apps. The pipeline installs, updates and takes it away
on a real Windows (`installer/try.ps1`), and streams there a screen that
SudoVDA made.

What it does not do yet:

- Take the touches of a device or its pen, or make its gamepads shake.
- Go on without a whole picture after a device lost some. Apollo tells the
  encoder of NVIDIA which pictures were lost, and it makes the next one
  from an older picture the device still has. Leto makes a whole picture,
  which is larger or coarser for a moment.
- Put its work before a game's on the card as far as Apollo does. Leto
  asks for the highest priority a thread may ask the card for. Apollo also
  has Windows count the whole program above the games, which Windows
  grants a program started as administrator. Beside a game that takes all
  of the card, a picture may wait longer for its turn than with Apollo.
- Show the pointer of the PC. Windows draws it apart from the screen it
  hands over. A Leto shows its own pointer by default; a Moonlight shows
  none unless it draws its own.
- Capture the screens Windows keeps to itself, where it asks for a password
  or for an administrator, unless Leto's service streams the PC: the last
  picture stays, and the screen is asked for again every second.
- Make a screen for a device, or more than the main
  screen.
- Encode HDR on a card that is not NVIDIA's.
- Let a device do less than everything. Apollo grants what a device may
  see, hear and control one by one; here a paired device sees the screen,
  hears the PC, uses its keyboard, its mouse and its gamepads, and sends it
  its camera, its microphone and files.

Of all this, the pipeline runs what needs no card of a maker: on Windows'
card made of software, a screen is drawn as brightness and colours and
compared with the numbers, encoded by Windows and decoded again; the
screen of the runner itself is captured, encoded and decoded; the host is
paired with and restarted with the test card for a screen, and what a
device does with its keyboard and mouse is seen handed over and let go.
A PC someone looks at was streamed by it for the first time on 2026-11-30:
Armand's, with a card of NVIDIA, to a Leto that paired with it, and it
worked very well by his account. Which encoder made its pictures there is
not known, and nothing was said of the sound, the keyboard, the mouse or
the gamepads. The window that asks for a code was tried on Linux with a
second Leto and never on Windows, where coming back in front from beside
the clock was never run either.
Of the encoder of NVIDIA the pipeline checks the numbers it is set with,
the places of the bits in its structures, and that a PC without the driver
is told so and uses Windows' encoders. It also runs that encoder with a
stand-in in the driver's place (`nvenc/stand_in.rs`), which holds it to
what NVIDIA's header asks and to the order Apollo keeps: the list of what
the driver can be asked, the order of what it is asked, the trial before a
stream, a stream of the runner's screen, what happens when the driver
refuses a call, when a picture is late or comes out empty, that everything
is given back at the end, and that Windows' encoders are used after three
failures. Finding the driver's program in Windows' folder, and telling a
card of NVIDIA's from another, are left to a PC that has one. The stand-in
was written from the same reading of the header as the encoder, and no
machine that builds or tests Leto has such a card: not one picture was
encoded by a card of NVIDIA there. With
`LETO_HOST_SCREEN=card` in its environment the app streams the test card
and its melody instead, on any system.

## Trust between a client and a PC

Pairing gives each side the other's certificate. From then on the client only
talks to a PC that presents exactly that certificate, and the PC only answers
a client it knows. `leto-client` has its own HTTPS transport for this, because
the ones shipped with moonlight-common-rust accept any certificate. A PC that
was reinstalled therefore has to be paired again, and something else on the
network cannot pass for it. A PC paired by its QR code is held to its
certificate from the very first request: see
[above](#a-pc-shared-by-leto-itself).

Every HTTPS connection to a PC is a full TLS handshake, in which the client
shows its certificate again: the transport never resumes a session. Apollo
asks for the client's certificate without giving OpenSSL a session id
context, and OpenSSL answers a resumed session with an `internal_error`
alert, so every request after the first would fail (Sunshine, whose code
that is, most likely behaves the same). The stand-in host hangs up on a
resumed session for the same reason, so the tests catch a client that tries.

The bridge adds nothing to this and takes nothing away: it is the paired
device, and the check is the engine's. What it adds is the gate described
above, between itself and browsers.

## Updates

Leto asks GitHub for its latest release when it starts and every six hours
(`leto-update`), and what it does next depends on the copy that runs:

| Copy | What happens |
|---|---|
| Unpacked from an archive (Windows, Linux, macOS) | Once no stream runs, the app downloads the archive and moves its files in the place of the old ones, beside a folder `.leto-update` it works in. The old Leto goes on until it is started again, which a button offers |
| Installed on Windows, with Leto's service | The host of the service runs the installer of the new release in silence, once no device streamed for two minutes and the app was not touched for five. The app tells it so through the link |
| Installed on Windows, without the service | The app offers it, and Windows asks for an administrator |
| Android, and a copy in a folder it may not write in | The app says so and opens the page of the release |
| The web client | Comes with its bridge, and is as new as it |

Only a build of `release.yml` replaces itself: it is built with
`LETO_RELEASE` set. A build from the sources, or one handed over to try a
change, only says that a release is out. A release whose file for this system
is not there yet, or never came, is not offered.

An installed Leto is replaced by code that runs with every right, so what it
runs is chosen with care. The person's app never says what to install: the
host of the service, or the copy started as an administrator, asks GitHub
itself, downloads the installer into Leto's folder of `Program Files`, where
no ordinary program can swap it, and runs it only if its size and SHA-256 are
those GitHub gives for that file. That proves the file is the release's, not
who made the release: whoever could publish one on Leto's repository could
reach every Leto that updates itself. An update that did not come is tried
again by itself after a day at the earliest.

"Updates" in the settings turns all of it off: Leto then asks GitHub nothing
unless told to. GitHub sees the address of the device and the name "Leto",
and no version.

## Logs

The app, the command line and the bridge each write a log in the `logs`
folder beside Leto's settings: `leto.txt`, `leto-cli.txt` and
`leto-bridge.txt` (`leto_client::logs`). `leto-cli about` prints where.
Leto's service writes `leto-service.txt`, its host `leto-host.txt`, and the
copy of Leto that sets it up or takes it away `leto-install.txt`, in
`C:\ProgramData\Leto\logs`; `leto --host` elsewhere writes
`leto-host.txt` beside the person's settings. Each
run adds to its file; a file that reached 10 MB is set aside as
`*.previous.txt` the next time its program starts. A bug that stops a program
is written there too, which matters on Windows, where the app has no
terminal. Leto's own crates log in detail, other libraries only what they
find worth telling; `RUST_LOG` changes that and also prints to the terminal.

During a stream the app writes a line every ten seconds with what its
statistics show: pictures arrived, decoded and skipped in a second, the bit
rate, the loss, how long a picture took to decode and how much of that to
leave the decoder, how long the PC took to make one, the way to the PC and
back, and on how many pixels of the screen the pictures are drawn: one for
each of theirs, or more or fewer, which makes them less sharp. A log of a
stream that felt slow or looked soft says where to look.

A log names PCs and their addresses, and each request's path, but never a
secret: the folder can be sent as it is. The settings folder around it holds
this device's key and is never to be sent.

## Dependencies and licences

Leto is GPL-3.0-only because the host is a port of Apollo, which is
GPL-3.0-only (see [inventory.md](inventory.md)). `deny.toml` lists the licences
accepted for dependencies and the pipeline rejects anything else, along with
known security advisories. An advisory can only be accepted in `deny.toml`
with a comment that says why it does not apply and when to remove it.

One file is made from another's and is no crate: the structures of NVIDIA's
encoder (`crates/leto-media/src/screen/windows/nvenc/api.rs`) are written
from NVIDIA's header `nvEncodeAPI.h`, which NVIDIA gives under the MIT
licence. Its notice is kept at the top of that file.

## Unsafe code

`unsafe` is denied across the workspace. A crate that has to call the
operating system directly (capture, codecs, virtual devices) opts back in with
`#![allow(unsafe_code)]` at its top, and keeps that code in as few modules as
possible. `leto-system` is one: its `unsafe` is in the modules for Windows,
and on Unix in the one that marks packets (`priority.rs`),
each call with the reason it is sound. `leto-media` opts in for six modules
only: its Windows video decoder (`video/windows.rs`), which calls Media
Foundation and Direct3D 11, the drawing of pictures by the graphics card
(`card.rs`), which calls OpenGL, the pictures that stay on the card
(`kept.rs`), which calls Direct3D 11 and the driver's sharing with OpenGL,
the pictures the card shows itself (`straight.rs`), which calls
Direct3D 11 and DXGI, and the screen of a shared PC (`screen/windows.rs` and
the files under it), which calls DXGI's desktop duplication, Direct3D 11,
Media Foundation's encoders and the encoder of NVIDIA's driver, and the
output a shared PC plays on during a surround stream (`sink.rs`), which calls
Windows' sound devices.
