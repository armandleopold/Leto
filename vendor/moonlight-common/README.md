# moonlight-common, as Leto builds it

This is the protocol crate of
[moonlight-common-rust](https://github.com/MrCreativ3001/moonlight-common-rust)
at commit `23bbe19d3bb760a5c659bfc9e0db16747beac878` (2026-11-19), under its
own licence, the GPL 3.0 or later (`LICENSE`). Leto used to take it with git;
it is copied here because Leto needs changes upstream does not have. It was
first copied at `5a3aa1f`; the move to `23bbe19` brought upstream's new HTTPS
clients (its own, on rustls, in place of ureq and hyper) and changes to its
tokio driver, neither of which Leto uses.

Only the crate itself is here: its source and licence. The C bindings, the
examples and what its tests and examples need were left out of `Cargo.toml`.
It is not a member of Leto's workspace, so Leto's lints and tests leave it
alone, as they did when it came from git.

## Leto's changes

Each is marked with a comment that starts with `Leto:`.

- `src/stream/proto/mod.rs`: AV1 is chosen when the host offers it in its
  DESCRIBE and the client says it decodes it, before H.265 and H.264, as
  moonlight-common-c does. The upstream commit never chose AV1. The rest of
  the crate already carried AV1 pictures.
- `src/stream/proto/sdp/server.rs`: a host offers AV1 with the line
  `a=rtpmap:98 AV1/90000`, which the commit read as an attribute named
  `rtpmap` and so never recognised. It is recognised now, as
  moonlight-common-c does: `AV1/90000` anywhere in that attribute.
- `src/stream/proto/mod.rs` (`HIGH_QUALITY_AUDIO_KBPS`),
  `src/stream/proto/sdp/server.rs` and `src/stream/audio.rs`: surround sound
  in high quality, a stream for each speaker, is asked for from 15 Mbit/s up
  when the host offers it, as moonlight-common-c does. The commit asked for
  it at any bit rate and then decoded the ordinary streams. A host that offers no surround sound is asked for stereo. The
  mapping `85301245367` that Sunshine and Apollo write for 7.1 is read as the
  one they encode with.
- `src/stream/std/driver.rs`: a UDP socket reads on when the system reports
  that a packet it sent met a closed port (a reset connection on Windows, a
  refused one elsewhere), as moonlight-common-c does. The commit stopped the
  whole stream on it.
- `src/stream/std/driver.rs` (`receive`): on Windows a UDP socket is asked
  whether something came before it is read. The commit read it with a limit
  (`set_read_timeout`), and Windows loses a packet that arrives just as such
  a wait ends.
- `src/stream/proto/audio/payloader.rs`: the recovery packets of encrypted
  sound are as long as its data packets, as Sunshine and Apollo send them.
  The commit made them longer and panicked. Only Leto's stand-in host sends
  sound with this crate.
- `src/stream/proto/control/packet.rs`: the state of a gamepad is sent
  reliably, as moonlight-common-c sends it. The commit sent it unreliable
  and sequenced, so a state lost on the way was never sent again, and a
  button let go stayed held on the PC until the gamepad moved again.
- `src/stream/std/mod.rs`, `src/stream/std/driver.rs` (`last_words`),
  `src/stream/proto/control/stream.rs` (`disconnect_now`): a stream that is
  stopped tells the host that the client leaves, in one packet sent before
  the threads stop, as moonlight-common-c does (`enet_peer_disconnect_now`).
  The commit said nothing, so the host went on streaming to nobody until it
  gave up on the silence, seconds to a minute later.
- `src/stream/proto/video/stream.rs`, `src/stream/proto/audio/stream.rs`,
  `src/stream/proto/control/stream.rs` (`is_encrypted`) and
  `src/stream/std/mod.rs` (`encrypted`): each stream says whether the host
  and the client agreed to encrypt it. The commit kept that to itself, and
  a host that does not offer to encrypt its video gets it asked in clear
  without a word.
- `src/stream/proto/video/stream.rs` (`VideoArrivals`, `arrivals`) and
  `src/stream/std/mod.rs` (`video_arrivals`): the video stream counts the
  packets that came from the host, the whole pictures it handed on, and the
  times it asked for a keyframe because none came. Leto reads them to say
  why a stream has no picture, and to ask for it again. The commit kept no
  such count.
- `src/stream/proto/control/peer.rs` (`connect`): a client waits ten
  seconds at least for a host that went silent before it gives the control
  connection up, as moonlight-common-c does (`enet_peer_timeout`). The
  commit kept ENet's five seconds, which a network that comes and goes
  reaches with a stream that would have come back by itself.
- `src/stream/std/driver.rs` and `src/stream/std/mod.rs`: the control
  connection is told the time before the application sends over it
  (`stream_mut_now`). The commit only told it when a packet arrived or a
  timeout fired, so a message sent in between was stamped with a time up to
  50 ms old, and the way to the host and back, which is measured from that
  stamp, came out longer whenever something was sent: 9 ms on the loopback
  interface with the mouse moving, where it is under 1 ms.
- `src/stream/proto/enet.rs` (`RoundTrip`, `acknowledged_sent_times`) and
  `src/stream/proto/control/peer.rs`: the way to a peer and back is a mean
  that keeps its fractions, made from the acknowledgements as they arrive.
  ENet's own, which the commit reported, is in whole milliseconds and moves
  by an eighth of each difference, rounded down: once raised, it comes down
  to 7 ms above the truth and stays, so a host 1 ms away read 8 ms. Its
  tests are at the end of `enet.rs`; like the rest of this crate's, they
  do not build here (the crate's test helper needs what Leto leaves out).
- `src/stream/std/mod.rs` (`put_sound_first`) and `Cargo.toml` (`libc` on
  Android): on Android, the thread that receives the sound and the one that
  hands it on to the application run at Android's priority for sound
  (`THREAD_PRIORITY_AUDIO`). On a busy Fire TV the sound otherwise arrived
  late, a packet at a time, and the speakers ran dry several times a second
  while the picture played on (2026-11-22). The commit left them at the
  default priority.
- `src/stream/proto/audio/depayloader.rs` (`is_before`): sound packets
  are put in order across the wrap of their sixteen-bit numbers, which
  comes after five and a half minutes of sound, as moonlight-common-c's
  `isBefore16` does. The commit compared them as plain numbers: after the
  first wrap the last packets before it stayed queued as if still to come
  and played again every time the sound paused, a crackle while the PC
  played nothing until the stream was started again (Armand, 2026-12-13);
  a packet lost just before the wrap stopped the sound for good. Tests at
  the end of `depayloader_tests.rs`, which do not build here either: they
  were run with `src/test.rs` and `enet.rs`'s tests patched to build.
- `src/high/std.rs` (`pair`): before pairing, one step out of order makes
  the host drop an attempt that never got its PIN. Sunshine and Apollo keep
  one such attempt under the unique id every Moonlight client shares, and
  a later pairing went on with the earlier attempt's certificate, so its
  last step was refused ("The PC refused the pairing."). Tested against the
  stand-in host, which keeps attempts the same way.
- `src/http/pair/mod.rs` (`Invited`, `apollo_proof`, `leto_proof`),
  `src/http/pair/phase1.rs` (`InvitedProof`), `src/http/pair/client.rs`
  (`be_invited`) and `src/high/std.rs` (`pair`): a pairing by the QR code a
  host shows. The first request carries the proof that the device read the
  code, as `otpauth` for Apollo's one-time PIN and as `letoinvite` for
  Leto's own host, and the pairing stops when the host shows another
  certificate than the one the code names. The step out of order above is
  left out then toward Leto's own host.
- `src/http/server_info.rs` (`leto_clipboard`) and `src/high/std.rs`
  (`shares_clipboard`): Leto's own host says with
  `<LetoClipboard>1</LetoClipboard>` in its `serverinfo` that it shares its
  clipboard on Apollo's `/actions/clipboard`, as `<LetoPairing>` says that
  it is Leto's own (`leto_pairing`, `is_leto`).
- `src/http/server_info.rs` (`leto_idle`) and `src/high/std.rs`
  (`ended_idle`): Leto's own host says with `<LetoIdle>1</LetoIdle>` that it
  has just ended the stream of the client that asks, which did nothing for
  too long.
- `src/high/std.rs` (`start_stream_as_known`): a stream can be started
  without asking the host again what it runs, for a caller that has just
  asked. The commit always asked, so Leto, which checks what the PC runs
  before it starts a stream, asked twice: three requests more between the
  click and the first picture.

- `src/stream/proto/control/packet.rs` (`LetoPace`),
  `src/http/server_info.rs` (`leto_bitrate`) and `src/high/std.rs`
  (`changes_bitrate`): a client tells Leto's own host how fast the video is
  to travel from now on. Nothing in the protocol does that, and Sunshine and
  Apollo keep the bit rate a stream started with. Sent only to a host whose
  `serverinfo` says `<LetoBitrate>1</LetoBitrate>`.
- `src/stream/proto/video/payloader.rs`: the recovery packets of a picture
  carry its timestamp, as those of Sunshine do, and not 0. A client that lost
  every packet of a picture but those took 0 for its time, and a debug build
  of it stopped there.
- `src/stream/proto/video/payloader.rs` (`push_frame`): a large picture is
  cut in larger blocks, never in more than four, and one too large for that
  is refused (`Error::FrameTooLarge`). The packets count the blocks with two
  bits. The commit made as many as it took, so that a picture of more than
  about 500 kB was put together in the wrong order, was taken for a good one,
  and spoiled every picture made from it (Armand, 2026-12-22). Tested in
  `crates/leto-host/src/server/stream.rs`.
- `src/stream/proto/video/depayloader.rs` (`Numbered`) and
  `src/stream/proto/video/stream.rs` (`missing`, `bytes`): the packets of
  the video that never came are counted, by the numbers of those that did,
  and the bytes that did. The commit only saw a loss once a whole picture
  was gone for it.
- `src/stream/std/mod.rs` (`urgent_sockets`): the sockets that carry the
  input and the microphone, which Leto marks as the ones that go first.
- `src/stream/proto/video/stream.rs` (`late_since`): a picture is late, and
  a keyframe asked for in its place, a tenth of a second after some of its
  packets, or those of a later one, came. The commit counted from the last
  picture, lost or not: a still screen, which Leto's own host sends ten
  times a second and Apollo down to six, had good pictures thrown away and
  keyframes asked for over and over, each blurred until the next pictures
  made up for it (Armand, 2026-12-22). After a second with nothing at all a
  keyframe is still asked for, and the next picture is taken all the same.
  Tested in `crates/leto-client/tests/stream.rs`.
- `src/stream/proto/control/numbers.rs`, used by `peer.rs`: a packet of the
  control stream is taken once, by its number, and only a packet that opened
  counts. The numbers go with the key and not with the connection, in both
  directions. The last 65,536 numbers are remembered. The commit took every
  packet that opened. Tested in `crates/leto-host/tests/control.rs`.
- `src/crypto/rustcrypto.rs` and `Cargo.toml`: `rsa` 0.10 in place of 0.9,
  whose timing could tell of the key (RUSTSEC-2023-0071), and the versions of
  `der`, `spki`, `pkcs8`, `signature`, `x509-cert`, `sha1` and `sha2` that go
  with it. Random numbers come straight from the system (`getrandom`).
  `SelfSigned` keeps the certificates as they were. Keys and certificates
  made with 0.9 are read as before, and a key signs the same bytes: tested
  against the crate as it was before this change (2026-12-23).

## Updating

Copy `src/` from a newer commit, apply the changes above again, and compare
its `Cargo.toml` with this one. Once a commit upstream chooses AV1 itself,
sends the state of a gamepad reliably and stamps what is sent with the time
it is sent at, Leto can go back to taking the crate with git.
