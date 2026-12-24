# Roadmap

Four steps. Each one ends with something that can be used and tested on
Windows, Android or the web, the three platforms available for manual tests.

## 1. Foundations

Done.

- The repository: Cargo workspace, lint rules, `cargo xtask`, the pipeline.
- A first app that starts on the desktop and in the browser, with the brand.
- The [inventory](inventory.md) of the projects Leto builds on.
- The design of the [return channel](return-channel.md) for microphone and
  camera.

## 2. One client for Windows and the web

Done. What it leaves for later is listed at the end of its progress.

- Find hosts on the network, pair with a PIN, list apps, start a stream from a
  Sunshine or Apollo host, built on moonlight-common-rust.
- Video and audio playback, keyboard, mouse and gamepad.
- The same interface in the browser, through a bridge next to the host.
- Simple mode first. Advanced mode for the settings Moonlight users expect.
- Capture of the microphone and the camera, sent over the return channel.

Progress:

- Done: find PCs on the network or by address, pair with a PIN, list the apps
  and their covers, in the desktop app and on the command line.
- Done: start an app, see its picture and hear its sound, leave, resume and
  close it. H.264 in software for now.
- Done: play with the keyboard, the mouse and gamepads. Ctrl+Alt+Shift+Q
  leaves a stream, as in Moonlight, because every other key is the PC's.
- Done: a stream feels like Moonlight's. It fills the screen as it
  connects; on Windows every key goes to the PC, the Windows key, Alt+Tab
  and Alt+F4 too; Ctrl+Alt+Shift+Z gives the keyboard and the mouse back and
  Ctrl+Alt+Shift+S shows the statistics. The pointer is this device's own,
  as smooth as the mouse, and the PC is asked to leave its own out of the
  pictures; Ctrl+Alt+Shift+P shows the PC's own
  instead, with its shapes, and back. The pointer reaches the far edges of
  the PC's screen. The PC is asked for a screen of its own just like this device's,
  in size and pace, which Apollo makes. A window another one hides or covers
  shows one picture a second, or
  none. See [architecture.md](architecture.md#a-stream).
- Done: the same in the browser. `leto-cli bridge` serves the web client and
  relays the stream, which the browser decodes itself. See
  [architecture.md](architecture.md#the-web-client-and-its-bridge).
- Done: the microphone, from the desktop app and from the browser, to a PC
  that takes one (the microphone build of Apollo, Foundation Sunshine). One
  switch in the bar over the picture, off at the start of every stream. See
  [architecture.md](architecture.md#the-microphone).
- Done: the camera of this device captured and shown to the person, in the
  desktop app (Windows and Linux) and in the browser, on a screen that also
  shows whether the microphone hears. Nothing of the camera is sent yet. See
  [architecture.md](architecture.md#the-camera).
- Done: the camera on its way to a PC that takes one, from the desktop app
  and the command line: asked on Leto's API, encoded as H.264, sealed. One
  switch in the bar over the picture, off at the start of every stream. No
  Sunshine or Apollo takes a camera, so for now it reaches the stand-in host
  only. See [architecture.md](architecture.md#on-its-way-to-a-pc) and
  [return-channel.md](return-channel.md#camera-new-leto-extension).
- Done: the same from the browser. The page encodes its camera with the
  browser's own encoder and hands the pictures to the bridge, which asks the
  PC and passes them on. See
  [architecture.md](architecture.md#from-a-browser).
- Done: choosing the camera, the microphone and the sound output on the
  desktop, where a device has several, on the screen that tries them out.
  The lists were only seen with made-up devices on Linux: what Windows
  names its devices, and whether the choice holds there, was not tried. See
  [architecture.md](architecture.md#the-camera).
- Done: the settings, behind the cog on the list of PCs, after Moonlight's:
  size, pictures per second and bit rate of the stream, full screen, V-Sync,
  the PC's screen of its own, its speakers and game settings, closing the app
  when leaving, the system's shortcuts, whose pointer shows, the mouse
  buttons and wheel, gamepad
  buttons, silence in the background and statistics. Leto keeps them. See
  [architecture.md](architecture.md#a-stream).
- Done: a stream across several external screens as one ("Span all external
  screens", off by default), on Windows, for graphics cards whose driver does
  not make one screen of them. Tested with made-up layouts, never yet on real
  external screens. See
  [architecture.md](architecture.md#a-stream-across-several-screens).
- Done: a colour for every pixel ("Full colour (4:4:4)", on by default), for
  sharp coloured text, from Leto's own host to the desktop app. Seen
  in AV1 between two real PCs. See
  [architecture.md](architecture.md#a-colour-for-every-pixel).
- Done: a bit rate that follows the network ("Adaptive bitrate", on by
  default), by the kind of link, its speed and how steady it is, and input
  sent before sound and sound before pictures. With Leto's own host the rate
  changes while the stream plays. Sunshine and Apollo cannot, and get a
  careful start. Tested against the stand-in host losing packets, never on a
  real Wi-Fi or mobile network, nor on a real graphics card. See
  [architecture.md](architecture.md#a-bit-rate-that-follows-the-network).
- Being tried: on Windows, a picture decoded on the graphics card stays
  there until the window draws it, instead of coming through memory. Behind
  a setting under Advanced, off by default, and never run on a real graphics
  card yet. See [architecture.md](architecture.md#a-stream).
- Being tried: on Windows, the graphics card that decodes a picture draws
  and shows it itself with Direct3D 11, as Moonlight does, with no OpenGL
  and without waiting for the window. Behind a setting under Advanced, off
  by default, and run so far only by Windows' software card in the tests. See
  [architecture.md](architecture.md#a-stream).
- Done: decoding on the graphics card on Windows, and AV1 and H.265 with it.
  The PC is offered what the card decodes, AV1 first, then H.265, and H.264
  always; the settings choose the codec and the decoder. See
  [architecture.md](architecture.md#a-stream).
- Done: a light look beside the dark one. The app wears the one the system
  asks for, on Windows and in a browser, and a stream stays dark.
- Done: waking a PC that sleeps or is off. Leto learns the address of its
  network card when pairing and sends it the packet that wakes it when the
  PC is chosen while offline, or with `leto-cli wake`. See
  [architecture.md](architecture.md#waking-a-pc).
- Done: a WireGuard tunnel inside Leto. Given a WireGuard file, in the
  settings or with `leto-cli tunnel use`, Leto reaches a PC at home through
  it by itself, with no WireGuard app and no administrator rights. Tried
  once against a real WireGuard server, on a Raspberry Pi, from the Windows
  app. See
  [architecture.md](architecture.md#through-a-wireguard-tunnel).
- Done: HDR ("HDR", on by default), between two Windows PCs, from Leto's own
  host with an NVIDIA card, or from Sunshine and Apollo. Not seen on a real
  screen yet. See [architecture.md](architecture.md#hdr).
- Done, but never heard on real surround speakers: 5.1 and 7.1 sound, from
  Sunshine, Apollo and Leto's own host. See
  [architecture.md](architecture.md#a-stream).
- Later in this step: HDR on the other systems, decoding on the graphics
  card on macOS and Linux, and H.265 and AV1 in the browser.

What the web client does not do yet:

- Gamepads whose layout the browser does not know. It names the buttons of
  the usual ones ("standard" in its words), and Leto leaves the others out
  instead of guessing which button is which.
- Starting the bridge from the app. It is a command for now, and the code it
  asks a new browser for is printed in its terminal.
- Reaching the bridge from outside the home network. It is built for the
  network it runs on.
- H.265 and AV1: the bridge asks PCs for H.264 alone, which it reads to tell
  the browser what the pictures are made of.
- It was checked in Chromium only. Firefox and Safari have the same decoders
  in their recent versions, and nothing here was tried in them.
- The web client is one file of 5 MB that the bridge sends as it is, without
  compressing it.

What the microphone does not do yet:

- It was never sent to a real host. The stand-in host follows the Apollo
  microphone build and Foundation Sunshine as read in their source, and what
  it hears was checked there. The microphone itself was a made-up one, on
  Linux and in Chromium: no real microphone was captured, on any system.
- In the desktop app it is the microphone chosen, or the system's default
  one, as the system gives it: no noise suppression, no echo cancellation.
  With loudspeakers instead of a headset, the PC hears its own sound again.
  A browser is asked for its own echo cancellation and noise suppression,
  and chooses the microphone. Whether that keeps the PC's sound out of a
  real room was not tried.
- In a browser it needs the browser's own sound encoder, which Firefox and
  Safari got later than Chrome and Edge. A browser without it says so when
  the switch is turned on. It was checked in Chromium only.
- Sent to a stock Apollo or Sunshine it would go nowhere, so the switch is
  dimmed there. The receiver that changes this is the companion of step 4.
- Nothing remembers that it was on: it is off at the start of every stream.

What the camera does not do yet:

- It reaches no real PC. The receiver is the companion of step 4, and until
  then the switch is dimmed on every Sunshine and Apollo. What was checked is
  the way to the stand-in host, which decodes the pictures and shows them.
- No real camera was captured, on any system: the container this was written
  in has none, and sends a test card. The Windows capture compiles and passes
  its tests in the pipeline, and was never run by hand.
- How a real Apollo or Sunshine reacts to the question on port + 13 was not
  tried. A PC whose firewall drops it without a word delays the answer by
  three seconds, after the stream plays.
- From a browser it was checked in Chromium only, with the camera Chromium
  makes up for tests. It needs the browser's own H.264 encoder, which
  Firefox and Safari got later than Chrome and Edge, and which may be
  missing where the system has none. A browser without it says so when the
  switch is turned on.
- A tab nobody looks at sends a picture a second at most: browsers slow its
  timers.
- The desktop app encodes in software. A hardware encoder comes with the
  hardware decoder. A browser uses what it has.
- No choice of camera, of size or of bit rate, and nothing remembers that it
  was on: it is off at the start of every stream.
- Nothing is repaired on a poor network: a picture that lost a packet is
  dropped, with the ones after it until the next that decodes on its own, two
  seconds later at most.

What input does not do yet:

- On Linux, on macOS and in a browser, the numeric keypad is sent as the
  row of digits above the letters, because egui reports both as the same
  keys. On a PC with a French layout its digits therefore come out as the
  signs of that row. On Windows Leto reads the keyboard below egui, and the
  keypad is the keypad.
- Outside Windows, keys the system keeps for itself stay on this device: the
  Windows key, Alt+Tab, Alt+F4. On Windows they go to the PC, except
  Ctrl+Alt+Del and Windows+L, which no program can take.
- The keyboard and the mouse are read once per drawn frame, not at the
  mouse's own rate. Fast games may want better.
- Gamepads do not rumble, and their motion sensors and touchpads are not
  sent. Touch screens act as a mouse. Pens are not sent.
- A laptop's precision touchpad is read on Windows only: pinching is sent as
  the wheel with Ctrl held, and three- and four-finger swipes and taps as
  the Windows shortcuts they stand for, not as a touchpad of the PC's own.
  Windows also acts on those gestures on this device unless they are turned
  off in its touchpad settings, which no program can do for the moment.
- The clipboard is shared with a PC that shares its own, text only: Apollo,
  as far as its owner allows the device ("Clipboard Set", "Clipboard Read"
  on its PIN page), and Leto's own host. Sunshine has no way for it, and a
  browser page through the bridge does not share it yet. A PC says nothing
  when its clipboard changes, so it is asked when the stream's window loses
  the person's attention and a moment after a shortcut that copies.

The receiver for microphone and camera on the PC (the companion in
[return-channel.md](return-channel.md)) stays at the start of step 4. In this
step, capture is checked with a preview and a level meter in the app, and the
microphone can be tested end to end against the microphone build of Apollo,
or against the stand-in host, which saves what it heard to listen to.

Questions settled in this step:

- How the web client shows video inside an egui page: WebCodecs, drawn on a
  canvas behind the app's. A WebGL texture would have gone through egui for
  every picture.
- How a browser and the bridge talk: a WebSocket, not WebRTC. The reasons are
  in the [inventory](inventory.md#the-web-client-moonlight-web-stream).
- Which hardware decoder the Windows client uses: Media Foundation's, given a
  Direct3D 11 device. They hide the differences between graphics cards, and
  OpenH264 stays as the H.264 decoder that works everywhere.
- How to get AV1 when moonlight-common-rust never chooses it: a copy of it
  that Leto changed, until the project chooses it itself.

## 3. The Android client

Done: the Leto app on phones, Android TV and Fire TV. The next steps
below stay open.

- Started as the Leto app itself in a NativeActivity (`apps/leto-android`),
  rather than from Super Artemis: one Rust app everywhere, as the goal is.
  Super Artemis stays the reference for what a phone needs.
- The v0 lists and pairs PCs, streams with sound, a finger as the mouse
  and the phone's keyboard. Next: hardware decoding with MediaCodec, the
  clipboard, gamepads, the microphone and the cameras, and a touch
  interface beyond the desktop one.
- Microphone (already there) and the phone's cameras over the return channel.
- Move protocol code to the shared Rust core where it pays off.

## 4. The host

Done on Windows, and what is left is listed below.

Progress:

- Leto stays one program: the app that reaches a PC also shares the one it
  runs on, from its settings. On Windows it goes on beside the
  clock, behind an icon, once its window is closed.
- Done: the companion takes a camera. `leto-cli companion`, on the PC beside Apollo or Sunshine, reads their
  certificate, key and paired devices from their settings folder, without writing there, and answers
  Leto's API thirteen ports above theirs. A paired device that Apollo lets
  use the keyboard and the mouse may send its camera; every paired device of
  a Sunshine may. The pictures are decoded and shown on "This PC", and
  `--save` keeps the last one in a file. On Windows, where OBS Studio is
  installed, the app also hands them to OBS's virtual camera, so Teams and
  other apps see them as "OBS Virtual Camera" while OBS itself is not
  using it; written from OBS's source and never run on Windows.
- Done: the companion takes a microphone. A device whose PC takes none
  inside the stream asks Leto's API, and the app on the PC plays the voice
  into a virtual cable (VB-CABLE, or Steam Streaming Microphone), whose
  microphone the apps of the PC pick. Checked in the container from the
  microphone of one Leto to a recording of what the other played. Never run
  on Windows, nor with a real cable. `leto-cli companion` takes the camera
  only. A camera under Leto's own name is next. Checked against the stand-in host set up as an Apollo, with a
  folder written the way Apollo's source writes it. Never run beside a real
  Apollo: whether Windows lets an ordinary program read Apollo's folder,
  and what its firewall does with the new port, are not known.
- Done: while this PC is shared, the first screen has a card for each
  device Apollo is paired with, under the PCs, with an icon its owner picks
  (computer, laptop, phone, tablet, television, console). The card opens
  the device's page, with what it may do, the way Apollo's own page does: list the apps, watch, start apps,
  the clipboard, commands, gamepad, touch, pen, mouse, keyboard. Read from
  Apollo's folder, it is there to look at. Once the owner signs in with the
  name and the password of Apollo's page, a press gives or takes a right,
  and a device can be renamed, unpaired, have its stream ended, or be
  paired by its PIN: Apollo does each of these itself, asked through its
  own pages, and Leto still writes nothing in its folder. Apollo knows one
  sign-in at a time, so a browser on its page is signed out. Checked
  against stand-in pages written from Apollo's source. Never run against a
  real Apollo. A Sunshine keeps no rights for each device, and its pages
  are not spoken to.
- Changed since: with Leto's own host in daily use, the app no longer works
  beside an Apollo. It neither lists Apollo's devices nor takes their camera
  and microphone there; `leto-cli companion` still takes the camera. All that
  is set and shown about this PC is in the settings: Sharing, Apps, and Camera
  & mic received.
- Done: Leto's own host, in place of Apollo. "Share this PC", in the
  settings, makes this PC a host of its own on port 48089: a
  device pairs with a PIN typed there, or by scanning a QR code this PC
  shows (never tried with a real camera, nor with a real Apollo, whose
  devices can pair the same way), sees the main screen and hears what
  the PC plays. On Windows the screen is captured as the graphics card
  shows it and encoded by the card's own encoder (H.264, H.265): the one
  of an NVIDIA card is spoken to itself (NVENC), set as Apollo sets it for
  the least delay, and those of the other cards through Media Foundation,
  or Windows encodes on the processor. The keyboard and the
  mouse of the device are the PC's own, and its gamepads are plugged into
  the PC as Xbox 360 gamepads, where the PC has the ViGEmBus driver that
  Leto's installer puts in, as Apollo's and Sunshine's do. In the pipeline, the drawing of
  a screen as brightness and colours and Windows' own encoder run on a card
  made of software, and the host is paired with and restarted with a test
  card for a screen. On a real Windows PC with an NVIDIA card it has
  streamed for days, in AV1 too, with its sound, keyboard, mouse and a
  gamepad through the driver. The encoders of AMD and Intel cards were never
  run. See
  [architecture.md](architecture.md#a-pc-shared-by-leto-itself).
- Done: Leto's own host takes the camera and the microphone of a device, as
  the companion does and with the same code (`leto_host::received`): on
  Leto's API, thirteen ports above its own, from the paired devices that may.
  The camera goes to OBS's virtual camera and the microphone to a virtual
  cable, whether the host runs in the app or in Leto's service, and "This
  PC" shows both. The output chosen for the microphone is kept beside the
  host, for the service to use before the app is opened. Checked in the
  container from one Leto to another, both ways of running the host: never
  run on Windows, where the service hands them over as the system.
- Done: the apps of the PC, with their covers, in a list of Leto's own
  (`crates/leto-host/src/apps.rs`), kept beside its pairings as
  `apps.json` and one picture for each cover. The first start on a PC with
  an Apollo or a Sunshine takes over what its owner set up there, covers
  included; without one, Leto offers the desktop and Steam in Big Picture.
  From then on nothing of Apollo is read, so it can be uninstalled. The
  settings list the apps, and add, change and remove them. Starting
  one runs what it says as the person signed in to the PC, and closing it
  puts back what it changed. A change shows on the devices without starting
  Leto again. Checked in the container with a made-up Apollo folder, then
  with that folder gone: never run on Windows yet. Left out: Apollo's
  "Virtual Display" app, commands run as an administrator, and the stream
  ending by itself when an app's program ends.
- Done: Leto's own host tells the devices paired with it the address of the
  PC's network card, so that they can wake it with no Apollo there. A
  device learns it the first time it reaches that host. Never run on
  Windows yet.
- Done: what each device may do on Leto's own host, chosen on the device's
  page: list the apps, watch, start apps, write and read the clipboard, send
  files, share its microphone, share its camera, gamepad, mouse, keyboard.
  A new device lists the apps and watches, nothing more, as with Apollo; those
  paired before keep everything. What is taken away stops at once, during a
  stream too. Checked in the container: never run on Windows yet.
- Done: a PC with no screen gets one of the device's size for the stream,
  through the SudoVDA driver. Before, such a PC streamed
  black unless an Apollo had just made a screen there. Run with the real
  driver in the pipeline, and on a virtual machine with no screen.
- Done: several devices watch a PC shared by Leto itself at once, as with
  Apollo. Before, each one ended the stream of the one before, which came
  back by itself and ended that one in turn. They watch one screen, in the
  size of the first; each has its own codec and bitrate. Never yet run on a
  real PC, nor with two streams on the encoder of an NVIDIA card.
- Done: an installer for Windows with the service and the drivers of
  virtual screens and gamepads, so that a PC is streamed without Apollo ever
  installed. Intel and AMD PCs only.
- Next for it: a screen made for each device on a PC that has one, and telling the encoder of NVIDIA which pictures a device
  lost, as Apollo does, so that a lost picture does not cost a whole one.

The plan:

- Port Apollo to Rust, Windows first, in the order listed in the
  [inventory](inventory.md): pairing, session negotiation, streams, audio,
  video, input, apps, virtual display.
- The companion from step 2 becomes part of the host.
- The Leto app replaces Apollo's web configuration pages.
- Linux and macOS hosts once Windows works end to end.
