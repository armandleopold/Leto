//! The screens, and the pieces they share.

pub mod apps;
mod arrival;
pub mod card;
pub mod devices;
pub mod frame;
pub mod gate;
pub mod icons;
#[cfg(not(target_arch = "wasm32"))]
pub mod over;
pub mod pairing;
pub mod pcs;
pub mod scan;
pub mod settings;
pub mod stream;
pub mod tunnel;
#[cfg(not(target_arch = "wasm32"))]
pub mod updates;
pub mod widgets;
