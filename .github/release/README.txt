Leto
====

Remote desktop and game streaming, unified: one app to share a PC and
to reach it.
https://leto.re

What is in this folder
----------------------

- leto (leto.exe on Windows): the app, to reach a PC and to share this
  one. See "Sharing a PC" below.
- leto-cli (leto-cli.exe on Windows): the command line, and the bridge that
  serves the web client to browsers.
- dist/web: the web client, which the bridge sends to browsers.
- LICENSE.txt: the licence, GPL-3.0. The source code of this version is
  published next to this file, as leto-<version>-source.tar.gz.

Getting started
---------------

1. Start leto. It looks for your PCs on the network.
2. Choose your PC, then type the PIN that Leto shows on the PC, in the window
   of Leto that asks for it. PCs that run Apollo or Sunshine work too.
3. Choose an app to stream.

Ctrl+Alt+Shift+Q gives the keyboard and mouse back during a stream.

From a browser: open a terminal in this folder and run "leto-cli bridge".
It prints the address to open and the code the browser has to be given. The
browser warns once that the certificate is the bridge's own: go on.

Sharing a PC
------------

On a Windows PC, open the settings of Leto, go to "Sharing" and turn "Share
this PC" on. Your devices then see its screen, hear it, and use its keyboard,
mouse and gamepads, each as far as you allow it. "Apps" lists what they can
start, and "Camera & mic received" says how the apps of the PC find the camera
and the microphone a device sends. Closing the window keeps Leto running while
the PC is shared: its icon beside the clock brings the window back, or quits.

Good to know
------------

- Leto looks for new versions on GitHub, when it starts and every six hours,
  and puts them in the place of these files while no stream runs. The new
  one is there from its next start. "Updates" in the settings turns it off.
- Leto is in development. What has been tried on a real PC is listed on
  https://leto.re, under "Where Leto stands".
- Windows SmartScreen may warn on the first start while the files are not
  signed, or are signed but still new to it: "More info", then "Run
  anyway". On macOS, when the files are not signed: right-click leto, then
  "Open".
- Each file of a release comes with a GitHub attestation that GitHub built
  it from Leto's source, at that version. With the GitHub command line:
  gh attestation verify <file> --repo armandleopold/leto
  SHA256SUMS.txt, next to the files, gives their fingerprints too.
- The macOS and Linux builds have never been tried by hand.
- On Linux, sound goes through ALSA and gamepads through udev (the libasound2
  and libudev1 packages, present on most systems).
