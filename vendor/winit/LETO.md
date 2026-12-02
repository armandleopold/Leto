# winit, copied for Leto

winit 0.30.13 from crates.io, unchanged but for an input hook on Android
and one fix on Windows, marked with comments that start with `Leto:`:

- `src/platform_impl/windows/event_loop.rs`: `WM_NCCALCSIZE`. A window
  without the system's frame that was maximized, then made to fill the
  screen, kept the work area as its client area: with a taskbar that does
  not hide itself, a stream showed a black band of the taskbar's height
  under its pictures, and black on the sides as the pictures shrank to fit.
  A window that fills its screen now keeps the whole of it.

- `src/platform/android.rs`: `InputHook` and `set_input_hook`.
- `src/platform_impl/android/mod.rs`: `INPUT_HOOK`, asked first in
  `handle_input_event`; an event it takes goes no further.
- `src/platform_impl/android/mod.rs`: `is_mouse` and `mouse_events`. A
  mouse or a touchpad (a phone's desktop on a monitor has both) makes
  `CursorMoved`, `MouseInput` and `MouseWheel`, as on a desktop, rather
  than touches: winit made a finger of it, so the pointer only moved while
  a button was down, every button was the left one and the wheel did
  nothing.
- `src/platform_impl/android/mod.rs`: `key_at`. A key's `physical_key`
  comes from its scan code (the Linux input code of where it sits) for the
  keys whose letter changes with the layout, rather than from Android's key
  code, which is the letter of the layout Android was told the keyboard
  has. A PC typed Q for an AZERTY keyboard's A once Android knew it was
  French.

winit makes touches of a gamepad's sticks (any motion event with a
pointer) and unknown keys of its buttons, and gives the app no way to see
them as a gamepad's. Leto's hook, `leto_system::gamepad::hear`, takes the
events whose source is a gamepad or a joystick.

Leto can go back to winit from crates.io once it tells of gamepads on
Android, or lets an app see the input events first, and tells of a mouse
as a mouse, and gives a window without a frame the whole screen when it
fills it after being maximized.
- `src/platform_impl/android/mod.rs`: `mouse_moved`. A mouse the window
  keeps for itself (Android's pointer capture, source `MouseRelative`)
  gives `DeviceEvent::MouseMotion` and its buttons and wheel, and no
  `CursorMoved`: a game on the PC turns its view with it. Needs the copy of
  android-activity in `vendor/android-activity` for the moves Android
  batched in one event.
- `src/platform_impl/android/mod.rs`: `set_ime_allowed`. The keyboard on
  the screen is asked for outright, and hidden outright, rather than
  "implicitly": Android's input method turns an implicit ask down when its
  keyboard fills the screen, as a Fire TV's does, so a text field chosen
  with the remote showed no keyboard.
