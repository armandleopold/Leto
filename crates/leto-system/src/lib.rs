//! What Leto asks of the system itself, beyond what a window gets: every key
//! for the PC being watched, Windows' own shortcuts too, what the screen a
//! stream fills is like, one window over several screens, a clock fine
//! enough for a stream, and a pane inside
//! the window for pictures drawn straight on the screen, and to stay awake
//! while a stream is watched. How this device is connected to its network,
//! and which packets go first there, and waiting for
//! one that comes. On a PC that is shared, its keyboard and its
//! mouse moved for a device, and the service of Windows that shares it
//! before anyone signs in, and a screen made for it when it has none.
//! Whether apps are to be light or dark, and the private keys kept so that
//! only the person signed in opens them. Which graphics cards come with an
//! OpenGL driver. On Android, the clipboard.
//!
//! Only Windows is asked for the rest for now. Elsewhere these find nothing, and a stream
//! gets the keys its window gets.
//!
//! Talking to Windows, or to Android's Java side, takes `unsafe`: only the
//! modules for them have any.

#![allow(unsafe_code)]

pub mod alert;
pub mod awake;
pub mod bars;
#[cfg(target_os = "android")]
pub mod camera;
pub mod choose;
pub mod clipboard;
pub mod clock;
pub mod datagram;
#[cfg(target_os = "android")]
pub mod decoder;
pub mod desktop_mode;
pub mod display;
#[cfg(windows)]
mod driver;
#[cfg(target_os = "android")]
pub mod egl;
pub mod elevate;
pub mod folders;
#[cfg(target_os = "android")]
pub mod gamepad;
pub mod hands;
pub mod hdr;
pub mod input_desktop;
pub mod instance;
pub mod keyboard;
pub mod link;
pub mod look;
pub mod networks;
pub mod opengl;
#[cfg(target_os = "android")]
pub mod opus;
pub mod orientation;
pub mod pads;
pub mod pane;
pub mod permission;
pub mod pipe;
pub mod priority;
pub mod programs;
pub mod run;
pub mod safe;
pub mod screen_driver;
pub mod secret;
pub mod service;
pub mod shown;
pub mod span;
pub mod task;
pub mod television;
pub mod touchpad;
pub mod typing;
pub mod vcam;
pub mod virtual_screen;

#[cfg(target_os = "android")]
mod java;
