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

use eframe::Renderer;

/// The variable of the environment that names the one way to draw:
/// `glow` (OpenGL) or `wgpu`. Unset, OpenGL is tried, then wgpu.
pub const VARIABLE: &str = "LETO_RENDERER";

/// The ways to draw to try, in order, given what [`VARIABLE`] holds.
pub fn order(asked: Option<&str>) -> Vec<Renderer> {
    match asked.map(|asked| asked.trim().to_ascii_lowercase()).as_deref() {
        Some("glow" | "gl" | "opengl") => vec![Renderer::Glow],
        Some("wgpu" | "direct3d" | "d3d") => vec![Renderer::Wgpu],
        _ => vec![Renderer::Glow, Renderer::Wgpu],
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

    #[test]
    fn opengl_first_then_wgpu_unless_one_is_named() {
        assert_eq!(order(None), [Renderer::Glow, Renderer::Wgpu]);
        assert_eq!(order(Some("")), [Renderer::Glow, Renderer::Wgpu]);
        assert_eq!(order(Some(" WGPU ")), [Renderer::Wgpu]);
        assert_eq!(order(Some("glow")), [Renderer::Glow]);
    }

    #[test]
    fn wgpu_opens_the_window_opengl_could_not() {
        let mut asked = Vec::new();
        let ended = run(&order(None), |renderer| {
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
        let ended = run(&order(None), |renderer| {
            asked.push(renderer);
            failed("the app's own error", true)
        });
        assert!(matches!(ended, Ended::Ran(Err(_))));
        assert_eq!(asked, [Renderer::Glow]);
    }

    #[test]
    fn what_each_way_said_is_kept_when_none_opens_it() {
        let ended = run(&order(None), |renderer| match renderer {
            Renderer::Glow => failed("no OpenGL 2", false),
            Renderer::Wgpu => failed("no adapter", false),
        });
        let Ended::Unopened(unopened) = ended else { panic!("no way opened the window") };
        let lines = unopened.lines();
        assert!(lines.contains("OpenGL: ") && lines.contains("no OpenGL 2"), "{lines}");
        assert!(lines.contains("(wgpu): ") && lines.contains("no adapter"), "{lines}");
    }
}
