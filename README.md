<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/png/leto-logo.png" />
    <img src="assets/brand/png/leto-logo-on-light.png" alt="Leto" width="301" />
  </picture>
</p>

# Leto

Remote desktop and game streaming, unified. One app, written in Rust, for the
PC you share and for every device you reach it from: desktop, phone and
browser.

Leto is named after the mother of Apollo and Artemis. It starts from the
projects of the same names, [Apollo](https://github.com/ClassicOldSong/Apollo)
and [Artemis](https://github.com/ClassicOldSong/moonlight-android), and stays
compatible with [Moonlight](https://moonlight-stream.org) clients and
Sunshine hosts.

## Status

Version 1. Leto shares a Windows PC by itself, and reaches it from Windows,
Linux and macOS, from Android phones and TVs, and from a browser, through a
small bridge that runs on your network. You see the PC's picture, hear its
sound and play with the keyboard, the mouse and gamepads. The microphone and
the camera of your device reach the PC's apps, text is copied and pasted
both ways, files dropped on the stream land on its desktop, and a WireGuard
tunnel of Leto's own reaches it from outside.

A PC that runs Apollo or Sunshine works too: Leto pairs with it as Moonlight
does, and can run beside it to receive the camera and the microphone.

Tried on real devices: Leto's own host on a Windows PC with an NVIDIA card,
even with no screen, streamed to Windows laptops, one of them on Arm, and to
an Android phone, at home and through the tunnel over 5G; and Apollo from
Windows, Android and a Fire TV. Never tried by hand: the macOS and Linux
builds, surround sound on real speakers, HDR on a real screen, and the web
client outside Chromium. See [leto.re](https://leto.re) for the details.

| Step | State |
|---|---|
| 1. Foundations | Done |
| 2. One client for Windows and the web | Done |
| 3. The Android client | Done |
| 4. The host, ported from Apollo | Done on Windows; Linux and macOS later |

## Goals

- **One app** instead of a host program, a desktop client, a mobile client and
  a web client that each look and behave differently.
- **Simple first.** It should work without opening a settings page.
- **Microphone and camera to the host.** The microphone and the camera of the
  device in your hand appear on the PC as a normal microphone and webcam.
- **Compatible.** Existing Moonlight and Artemis clients work with a Leto
  host, and Leto works with existing Sunshine and Apollo hosts.

## Try it

You need [Rust](https://rustup.rs) and a C++ compiler (the Visual Studio
Build Tools on Windows). The right Rust version installs itself. Installing
[NASM](https://www.nasm.us) too makes video decoding several times faster.

```sh
cargo run -p leto                 # the app
cargo run -p leto-cli -- pcs      # the command line: the PCs on your network
cargo xtask web                   # the web client, into dist/web
```

The app looks for your PC on the network. Choose it, type the PIN the app
shows on the PC, in Leto, Apollo or Sunshine, then choose an app to stream it.

To use Leto from a browser, on this computer or another device of your
network, build the web client and start its bridge:

```sh
cargo xtask web                   # once, and after each change
cargo run -p leto-cli -- bridge   # prints the address to open, and a code
```

Open the address in the browser. It warns that the certificate is the
bridge's own: go on. Then type the code the bridge printed. The browser is
asked once.

Something went wrong? `leto-cli about` prints the folder of Leto's logs. Send
that folder, which holds no secret, and never the folder around it, which
holds this device's key.

## Documentation

- [Architecture](docs/architecture.md): how the code is organised.
- [Roadmap](docs/roadmap.md): the four steps.
- [Inventory](docs/inventory.md): the projects Leto builds on and what it
  takes from each.
- [Return channel](docs/return-channel.md): the design for microphone and
  camera forwarding.
- [AGENTS.md](AGENTS.md): how to work in this repository.

## Licence

GPL-3.0-only, like Apollo and Sunshine. See [LICENSE](LICENSE).
