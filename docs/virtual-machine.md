# A PC in a virtual machine

Windows can run in a virtual machine, for example under Proxmox VE, with
the graphics card passed through to it and no screen of its own. Leto
streams from it as from any PC, through Apollo, Sunshine or Leto's own
host. This page lists what differs, from a first report of such a setup
(Proxmox VE 9.3, Windows 11, an NVIDIA RTX 5060 Ti passed through, Apollo's
virtual display, December 2026).

## The PC comes back with another address

The virtual machine has a network card of its own, with another address
than the one of the PC before it, so the router hands it another IP
address. Leto knows a PC by the identifier and the certificate that
Sunshine and Apollo keep in their settings, not by its address, so a
Windows that keeps its Apollo or Sunshine settings stays the same PC, with
its pairing. A search, when Leto starts or on Refresh, looks for a paired PC
that no longer answers on the local networks it was known on, and keeps its
new address; the address of its network card follows at its next answer.
Typing the new address also lands on the PC's own card.

## Waking it

A stopped virtual machine has no network card listening for Wake-on-LAN.
Proxmox does not start one when the packet arrives, but a small service on
the Proxmox host can: listen on UDP port 9, read the card's address in the
packet (six bytes of `0xFF`, then the address sixteen times), and run
`qm start <vmid>` for the virtual machine that has that address. Leto sends
the packet to the local network as a broadcast, which such a service hears
on the same network. From elsewhere, name the Proxmox host in the PC's menu,
"Wake through another device…", and the packet goes there too, through
Leto's tunnel when it leads there.

## The graphics card's encoder gives up

With Apollo, the stream can fall back from NVENC to encoding on the
processor with nothing on screen to say so: `sunshine.log` shows `NvEnc:
frame 1 encode wait timeout`, then `Trying encoder [software]`. The PC then
takes 20 ms or more to make a picture instead of one to five, and Leto's
statistics say "Slow PC". NVIDIA has an open report of NVENC hanging when
the process asks for real-time priority on the graphics card with hardware
accelerated GPU scheduling on, which is what Apollo does by default
([NVIDIA's forum](https://forums.developer.nvidia.com/t/bug-report-nvenc-encoder-hangs-on-windows-when-using-d3d11-in-real-time-mode/357466)).
What to try, one at a time, in Apollo's configuration unless said:

- `nvenc_realtime_hags = disabled`, which leaves that priority alone when
  that scheduling is on;
- hardware accelerated GPU scheduling off in Windows (Settings, System,
  Display, Graphics, default settings), then a restart;
- `nvenc_twopass = disabled`;
- restarting the Apollo service once Windows is signed in, in case its first
  test of the encoders ran too early in the start of Windows.

`nvidia-smi dmon` shows the encoder at work in its `enc` column while a
stream runs. Leto's own host never asks for that priority, chooses its
encoder again for each stream, and writes the one it uses in its log.

## No screen to rescue it

With the graphics card passed through and no screen of the virtual
machine's own (`vga: none`), the card is the only way to see Windows: if
the stream does not start, nothing shows what went wrong. Keep one way in
that needs no screen:

- Proxmox's QEMU guest agent (installed with the VirtIO drivers for Windows,
  and turned on in the virtual machine's options) runs commands in Windows
  from the Proxmox host, such as `qm guest exec <vmid> -- powershell -c
  "Get-Service *Apollo* | Restart-Service"`.
- Remote Desktop, turned on in Windows. A Remote Desktop session takes the
  screen from the card while it lasts: to give it back before streaming,
  end it with `tscon <session id> /dest:console` rather than signing out.
- A plug that makes the card see a screen (a "dummy" HDMI or DisplayPort
  plug) gives Windows a real screen, even when a virtual display driver
  does not start.

None of these was tried on that setup yet.
