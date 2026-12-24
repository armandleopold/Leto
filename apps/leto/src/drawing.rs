//! How the desktop window draws, and what is tried when it cannot.
//!
//! The window draws with OpenGL, where the stream's pictures can stay on the
//! graphics card (`ui::card`). A computer whose graphics card gives no
//! OpenGL 2, such as a virtual machine with Windows' basic display adapter,
//! where Windows' own OpenGL stops at 1.1, then has it draw through wgpu:
//! on Direct3D 12, which Windows always has thanks to its card made of
//! software (WARP), or on Vulkan elsewhere. The pictures then come through
//! memory, as they do in a browser. Only when neither opens the window is
//! the person told, by the caller, with what each said.
//!
//! On Windows, wgpu comes first where no graphics card declares an OpenGL
//! driver, as on a PC with a Qualcomm Adreno. OpenGL is then either Windows'
//! own, which stops at 1.1 and opens nothing, or the one Microsoft makes out
//! of Direct3D 12, with which streams showed black on such a PC. Both ways
//! end on the same card there, and wgpu reaches it with one layer less. That
//! holds without any card too, as in a virtual machine: whatever wgpu then
//! draws with is made of software, and so is all that OpenGL could reach.

use eframe::Renderer;
use leto_system::opengl::Card;

/// The variable of the environment that names the one way to draw:
/// `glow` (OpenGL) or `wgpu`. Unset, both are tried, as [`choose`] says.
pub const VARIABLE: &str = "LETO_RENDERER";

/// The ways to draw to try, in order, and why in that one, for the log.
#[derive(Debug)]
pub struct Choice {
    pub order: Vec<Renderer>,
    pub why: String,
}

/// Chooses how to draw, given what [`VARIABLE`] holds and what `cards` reads
/// of the graphics cards (`leto_system::opengl::cards`), which is only asked
/// when the variable names no way.
pub fn choose(
    asked: Option<&str>,
    cards: impl FnOnce() -> Option<Result<Vec<Card>, String>>,
) -> Choice {
    match asked.map(|asked| asked.trim().to_ascii_lowercase()).as_deref() {
        Some("glow" | "gl" | "opengl") => {
            return Choice { order: vec![Renderer::Glow], why: format!("{VARIABLE} asks for it") };
        }
        Some("wgpu" | "direct3d" | "d3d") => {
            return Choice { order: vec![Renderer::Wgpu], why: format!("{VARIABLE} asks for it") };
        }
        _ => {}
    }
    let usual = |why| Choice { order: vec![Renderer::Glow, Renderer::Wgpu], why };
    let cards = match cards() {
        None => return usual("the default".to_owned()),
        Some(Err(error)) => {
            return usual(format!("the default, as Windows does not list its cards: {error}"));
        }
        Some(Ok(cards)) => cards,
    };
    // One is enough: a virtual screen beside a real card declares none.
    for card in &cards {
        if let Ok(Some(driver)) = &card.driver {
            return usual(format!("the default, as {} has an OpenGL driver, {driver}", card.name));
        }
    }
    // One that cannot be read may well have a driver.
    for card in &cards {
        if let Err(error) = &card.driver {
            return usual(format!(
                "the default, as what {} declares cannot be read: {error}",
                card.name
            ));
        }
    }
    let names: Vec<_> = cards.iter().map(|card| card.name.as_str()).collect();
    let found = if names.is_empty() { "none found".to_owned() } else { names.join(", ") };
    Choice {
        order: vec![Renderer::Wgpu, Renderer::Glow],
        why: format!("no graphics card here has an OpenGL driver ({found})"),
    }
}

/// A way to draw as a person reads it.
pub const fn name(renderer: Renderer) -> &'static str {
    match renderer {
        Renderer::Glow => "OpenGL",
        Renderer::Wgpu => "Direct3D or Vulkan (wgpu)",
    }
}

/// What opening the window one way came to: how it ended, and whether the
/// app was made in it, which means that the window had opened and drawn.
pub struct Opened {
    pub result: eframe::Result,
    pub app_made: bool,
}

/// Why the window never opened: each way tried, with what it said.
#[derive(Debug)]
pub struct Unopened {
    pub tried: Vec<(Renderer, String)>,
}

impl Unopened {
    /// What was tried, one line each, for the log and the person.
    pub fn lines(&self) -> String {
        self.tried
            .iter()
            .map(|(renderer, error)| format!("- {}: {error}", name(*renderer)))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// How [`run`] ended.
#[derive(Debug)]
pub enum Ended {
    /// The window opened and was closed, or the app ended it on an error
    /// of its own, which the next way would not mend.
    Ran(eframe::Result),
    /// No way opened it.
    Unopened(Unopened),
}

/// Opens the window with `open`, each way of `order` in turn, until one
/// opens it.
pub fn run(order: &[Renderer], mut open: impl FnMut(Renderer) -> Opened) -> Ended {
    let mut tried = Vec::new();
    for &renderer in order {
        let Opened { result, app_made } = open(renderer);
        match result {
            Ok(()) => return Ended::Ran(Ok(())),
            Err(error) if app_made => return Ended::Ran(Err(error)),
            Err(error) => {
                log::warn!("{} cannot draw the window: {error}", name(renderer));
                tried.push((renderer, error.to_string()));
            }
        }
    }
    Ended::Unopened(Unopened { tried })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(text: &str, app_made: bool) -> Opened {
        Opened { result: Err(eframe::Error::AppCreation(text.into())), app_made }
    }

    const OPENGL_FIRST: [Renderer; 2] = [Renderer::Glow, Renderer::Wgpu];
    const WGPU_FIRST: [Renderer; 2] = [Renderer::Wgpu, Renderer::Glow];

    fn card(name: &str, driver: Result<Option<&str>, &str>) -> Card {
        Card {
            name: name.to_owned(),
            driver: driver.map(|driver| driver.map(str::to_owned)).map_err(str::to_owned),
        }
    }

    fn with(cards: &[Card]) -> Choice {
        choose(None, || Some(Ok(cards.to_vec())))
    }

    #[test]
    fn the_variable_wins_whatever_the_cards_are() {
        let never = || panic!("the cards are not asked for");
        for (asked, renderer) in [
            ("glow", Renderer::Glow),
            ("OpenGL", Renderer::Glow),
            (" WGPU ", Renderer::Wgpu),
            ("d3d", Renderer::Wgpu),
        ] {
            let choice = choose(Some(asked), never);
            assert_eq!(choice.order, [renderer], "{asked}");
            assert!(choice.why.contains(VARIABLE), "{}", choice.why);
        }
    }

    #[test]
    fn a_variable_that_names_no_way_changes_nothing() {
        for asked in ["", "vulkan 2"] {
            assert_eq!(choose(Some(asked), || None).order, OPENGL_FIRST);
            let adreno = || Some(Ok(vec![card("Adreno", Ok(None))]));
            assert_eq!(choose(Some(asked), adreno).order, WGPU_FIRST);
        }
    }

    #[test]
    fn other_systems_draw_with_opengl_first() {
        let choice = choose(None, || None);
        assert_eq!(choice.order, OPENGL_FIRST);
        assert_eq!(choice.why, "the default");
    }

    #[test]
    fn a_card_with_an_opengl_driver_draws_with_it() {
        let choice = with(&[card("GeForce", Ok(Some("nvoglv64.dll")))]);
        assert_eq!(choice.order, OPENGL_FIRST);
        assert!(choice.why.contains("GeForce") && choice.why.contains("nvoglv64.dll"));
    }

    #[test]
    fn wgpu_comes_first_when_no_card_has_an_opengl_driver() {
        let choice = with(&[card("Adreno", Ok(None))]);
        assert_eq!(choice.order, WGPU_FIRST);
        assert!(choice.why.contains("no graphics card") && choice.why.contains("Adreno"));
        // With a virtual screen beside it, or with no card at all.
        assert_eq!(with(&[card("Adreno", Ok(None)), card("SudoVDA", Ok(None))]).order, WGPU_FIRST);
        assert_eq!(with(&[]).order, WGPU_FIRST);
    }

    #[test]
    fn a_virtual_screen_beside_a_real_card_changes_nothing() {
        let real = card("Radeon", Ok(Some("atio6axx.dll")));
        let screen = card("SudoVDA", Ok(None));
        assert_eq!(with(&[screen.clone(), real.clone()]).order, OPENGL_FIRST);
        assert_eq!(with(&[real, screen]).order, OPENGL_FIRST);
    }

    #[test]
    fn what_cannot_be_read_changes_nothing() {
        let choice = choose(None, || Some(Err("access denied".to_owned())));
        assert_eq!(choice.order, OPENGL_FIRST);
        assert!(choice.why.contains("access denied"), "{}", choice.why);

        let choice = with(&[card("SudoVDA", Ok(None)), card("Unknown", Err("access denied"))]);
        assert_eq!(choice.order, OPENGL_FIRST);
        assert!(choice.why.contains("Unknown") && choice.why.contains("access denied"));
    }

    #[test]
    fn opengl_opens_the_window_wgpu_could_not() {
        let mut asked = Vec::new();
        let ended = run(&WGPU_FIRST, |renderer| {
            asked.push(renderer);
            match renderer {
                Renderer::Wgpu => failed("no adapter", false),
                Renderer::Glow => Opened { result: Ok(()), app_made: true },
            }
        });
        assert!(matches!(ended, Ended::Ran(Ok(()))));
        assert_eq!(asked, WGPU_FIRST);
    }

    #[test]
    fn wgpu_opens_the_window_opengl_could_not() {
        let mut asked = Vec::new();
        let ended = run(&OPENGL_FIRST, |renderer| {
            asked.push(renderer);
            match renderer {
                Renderer::Glow => failed("egui_glow requires opengl 2.0+", false),
                Renderer::Wgpu => Opened { result: Ok(()), app_made: true },
            }
        });
        assert!(matches!(ended, Ended::Ran(Ok(()))));
        assert_eq!(asked, [Renderer::Glow, Renderer::Wgpu]);
    }

    #[test]
    fn a_window_that_opened_is_not_opened_again() {
        let mut asked = Vec::new();
        let ended = run(&OPENGL_FIRST, |renderer| {
            asked.push(renderer);
            failed("the app's own error", true)
        });
        assert!(matches!(ended, Ended::Ran(Err(_))));
        assert_eq!(asked, [Renderer::Glow]);
    }

    #[test]
    fn what_each_way_said_is_kept_when_none_opens_it() {
        let ended = run(&OPENGL_FIRST, |renderer| match renderer {
            Renderer::Glow => failed("no OpenGL 2", false),
            Renderer::Wgpu => failed("no adapter", false),
        });
        let Ended::Unopened(unopened) = ended else { panic!("no way opened the window") };
        let lines = unopened.lines();
        assert!(lines.contains("OpenGL: ") && lines.contains("no OpenGL 2"), "{lines}");
        assert!(lines.contains("(wgpu): ") && lines.contains("no adapter"), "{lines}");
    }
}
