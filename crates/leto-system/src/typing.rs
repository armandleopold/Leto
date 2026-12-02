//! Android's keyboard on the screen, for the app's own text fields.
//!
//! The app draws its fields itself and Android does not know of them: the
//! window's own view says it takes no text, and a Fire TV's keyboard never
//! showed for it. The app's Java class puts a view of a pixel that takes
//! text in the window while a field is chosen, the keyboard types into it,
//! and what was typed is read here. Nothing elsewhere: a computer has its
//! keyboard, and the web has the browser's.

use std::sync::atomic::{AtomicBool, Ordering};

/// What the keyboard on the screen did, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    /// Text to put where the field's cursor is.
    Text(String),
    /// One character before the cursor rubbed out.
    RubOut,
    /// The keyboard's own Enter: Done, Go or Next.
    Enter,
}

/// Whether the keyboard on the screen was last asked for.
static SHOWN: AtomicBool = AtomicBool::new(false);

/// Shows the keyboard on the screen while `typing`, and puts it away when
/// not. Only a change is told: cheap to call every frame.
pub fn show(typing: bool) {
    let changed = SHOWN.swap(typing, Ordering::Relaxed) != typing;
    #[cfg(target_os = "android")]
    if changed && let Err(error) = crate::java::screen("typing", typing) {
        log::warn!("Android was not asked for its keyboard on the screen: {error}");
    }
    #[cfg(not(target_os = "android"))]
    let _ = changed;
}

/// What the keyboard on the screen did since the last call. Java is only
/// asked while the keyboard is: nothing is typed otherwise.
pub fn typed() -> Vec<Typed> {
    if !SHOWN.load(Ordering::Relaxed) {
        return Vec::new();
    }
    #[cfg(target_os = "android")]
    return match crate::java::typed() {
        Ok(typed) => read(&typed),
        Err(error) => {
            log::warn!("what the keyboard on the screen typed is lost: {error}");
            Vec::new()
        }
    };
    #[cfg(not(target_os = "android"))]
    Vec::new()
}

/// Reads what the Java class keeps: characters, `'\u{8}'` for one rubbed
/// out and `'\n'` for Enter.
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
fn read(typed: &str) -> Vec<Typed> {
    let mut read = Vec::new();
    let mut text = String::new();
    for character in typed.chars() {
        let done = match character {
            '\u{8}' => Typed::RubOut,
            '\n' => Typed::Enter,
            _ => {
                text.push(character);
                continue;
            }
        };
        if !text.is_empty() {
            read.push(Typed::Text(std::mem::take(&mut text)));
        }
        read.push(done);
    }
    if !text.is_empty() {
        read.push(Typed::Text(text));
    }
    read
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_rubbings_out_and_enter_come_in_order() {
        assert_eq!(read(""), []);
        assert_eq!(
            read("192.168\u{8}\u{8}1.15\n"),
            [
                Typed::Text("192.168".to_owned()),
                Typed::RubOut,
                Typed::RubOut,
                Typed::Text("1.15".to_owned()),
                Typed::Enter,
            ]
        );
    }
}
