//! What the window shows over pictures the graphics card shows itself.
//!
//! Those pictures are on a pane over the window (see `straight.rs`), which
//! hides whatever the window draws there. So the card is given what goes
//! over them too, as the triangles the window would draw, and draws them
//! after each picture: what is see-through lets the picture through, as it
//! does where the window draws both.
//!
//! The window's thread says what goes over the pictures ([`Front::put`])
//! and the decoder's thread draws it with the next one. A PC whose screen
//! stands still sends few pictures, and none once its connection is lost,
//! so the window has the last one drawn again when something changed over
//! it.

use std::sync::{Arc, Mutex, PoisonError};

/// A corner of a triangle, as the card reads it.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Corner {
    /// Where it is, in pixels from the top left of the pane.
    pub at: [f32; 2],
    /// Where in the glyphs it takes its colour from, from 0 to 1.
    pub place: [f32; 2],
    /// Red, green and blue, already multiplied by the fourth: how much of
    /// what is under it is hidden.
    pub colour: [u8; 4],
}

/// Triangles drawn together, within a rectangle.
#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    /// Left, top, right and bottom, in pixels of the pane: nothing is drawn
    /// outside.
    pub within: [i32; 4],
    pub corners: Vec<Corner>,
    /// The corners of each triangle, three by three.
    pub triangles: Vec<u32>,
}

/// The picture triangles take their colours from: the letters of the
/// window's fonts, and a white pixel for all that has one colour. Four
/// bytes a pixel, multiplied as those of [`Corner`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glyphs {
    pub size: [usize; 2],
    pub pixels: Vec<u8>,
}

/// All that goes over the pictures, from the bottom to the top.
#[derive(Debug, Clone, PartialEq)]
pub struct Overlay {
    pub meshes: Vec<Mesh>,
    pub glyphs: Arc<Glyphs>,
}

/// What became of what goes over the pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Put {
    /// It shows over the last picture.
    Shown,
    /// A picture is being drawn at this moment, with it or just before it
    /// was given: ask again soon.
    Busy,
    /// The card shows no pictures itself, or fails to draw over them.
    Refused,
}

/// Shared between the window, which says what goes over the pictures, and
/// what shows them.
#[derive(Default)]
pub struct Front {
    over: Mutex<Option<Arc<Overlay>>>,
    /// What shows the pictures, while the decoder it belongs to lives.
    #[cfg(windows)]
    by: Mutex<std::sync::Weak<Mutex<crate::straight::Straight>>>,
}

impl std::fmt::Debug for Front {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Front").finish_non_exhaustive()
    }
}

impl Front {
    /// Has `over` drawn over the pictures from now on, or nothing. Called on
    /// the window's thread, which never waits here for a picture being
    /// drawn. Asking again with the same one costs nothing once it shows.
    pub fn put(&self, over: Option<&Arc<Overlay>>) -> Put {
        *self.over.lock().unwrap_or_else(PoisonError::into_inner) = over.cloned();
        #[cfg(windows)]
        {
            use std::sync::TryLockError;

            let by = self.by.lock().unwrap_or_else(PoisonError::into_inner).upgrade();
            let Some(by) = by else { return Put::Refused };
            let mut straight = match by.try_lock() {
                Ok(straight) => straight,
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                Err(TryLockError::WouldBlock) => return Put::Busy,
            };
            match straight.show_again(over) {
                Ok(true) => Put::Shown,
                Ok(false) => Put::Refused,
                Err(error) => {
                    log::debug!("nothing drawn over the pictures: {}", error.message());
                    Put::Refused
                }
            }
        }
        #[cfg(not(windows))]
        Put::Refused
    }

    /// What goes over the pictures now.
    #[cfg(windows)]
    pub(crate) fn over(&self) -> Option<Arc<Overlay>> {
        self.over.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The pictures are shown by `straight` from now on.
    #[cfg(windows)]
    pub(crate) fn shown_by(&self, straight: &Arc<Mutex<crate::straight::Straight>>) {
        *self.by.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(straight);
    }
}
