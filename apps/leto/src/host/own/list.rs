//! The apps devices start on this PC, when Leto streams it itself: their
//! card on the screen "This PC", and the page that adds or changes one.
//! The list is the host's (`leto_host::apps`), in the app or apart from it.

use std::{
    collections::HashMap,
    io::Cursor,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

use egui::{
    Align, Align2, CursorIcon, FontId, Image, Layout, Rect, RichText, Role, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo, vec2,
};
use leto_host::{
    apps::{self, Cover, Edit, Preparation, Runs, Sheet},
    link::Running,
};
use leto_system::choose::{self, Kind};

use super::{Hosting, problem, registered};
use crate::{
    backend::decode_cover,
    host::card,
    qr, theme,
    ui::{apps::centre_crop, widgets},
};

/// The size of a cover beside the name of its app.
const SMALL_COVER: Vec2 = vec2(36.0, 54.0);

/// The size of the cover on the page of an app.
const LARGE_COVER: Vec2 = vec2(120.0, 180.0);

/// The largest a cover is kept, in pixels: twice what a device shows of it.
const COVER_PIXELS: (u32, u32) = (600, 900);

/// The width of a field of the page, at most.
const FIELD: f32 = 460.0;

/// What was asked of the host and not answered yet.
type Awaited<T> = Receiver<T>;

/// The cover of an app, for as long as it is the same.
enum Picture {
    Asked(Awaited<Option<Vec<u8>>>),
    /// `None` for one that could not be read.
    Shown(Option<TextureHandle>),
}

/// The card and the page, from one frame to the next.
#[derive(Default)]
pub struct List {
    /// The covers, by the id of their app, with what tells each apart.
    pictures: HashMap<u32, (u32, Picture)>,
    editor: Option<Editor>,
    /// The apps of Apollo are being taken.
    taking: Option<Awaited<Result<usize, String>>>,
    /// How that went: whether it did, and in what words.
    took: Option<(bool, String)>,
}

/// What a file is chosen for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum For {
    Program,
    Cover,
}

/// The page of an app, as it is filled.
#[derive(Default)]
struct Editor {
    /// `None` for one that is added.
    id: Option<u32>,
    title: String,
    command: String,
    folder: String,
    /// One to a line.
    detached: String,
    /// What runs before the app starts, and once it closes.
    preparations: Vec<(String, String)>,
    /// `None` keeps the one it has.
    cover: Option<Cover>,
    /// The cover chosen, as it will look.
    preview: Option<TextureHandle>,
    own_cover: bool,
    /// What few apps need is shown too.
    more: bool,
    choosing: Option<(For, Receiver<Option<PathBuf>>)>,
    saving: Option<Awaited<Result<u32, String>>>,
    removing: Option<Awaited<Result<(), String>>>,
    /// The person is asked again before the app goes.
    sure: bool,
    refused: Option<String>,
}

impl Editor {
    fn of(sheet: &Sheet) -> Self {
        let line = |line: &Option<String>| line.clone().unwrap_or_default();
        let runs = &sheet.runs;
        Self {
            id: Some(sheet.id),
            title: sheet.title.clone(),
            command: line(&runs.command),
            folder: runs
                .folder
                .as_ref()
                .map(|folder| folder.display().to_string())
                .unwrap_or_default(),
            detached: runs.detached.join("\n"),
            preparations: runs
                .preparations
                .iter()
                .map(|preparation| (line(&preparation.run), line(&preparation.undo)))
                .collect(),
            own_cover: sheet.own_cover,
            // Nothing an app runs is out of sight.
            more: !runs.detached.is_empty() || !runs.preparations.is_empty(),
            ..Self::default()
        }
    }

    fn edit(&self) -> Edit {
        let line = |line: &str| Some(line.trim().to_owned()).filter(|line| !line.is_empty());
        Edit {
            id: self.id,
            title: self.title.clone(),
            runs: Runs {
                preparations: self
                    .preparations
                    .iter()
                    .map(|(run, undo)| Preparation { run: line(run), undo: line(undo) })
                    .collect(),
                detached: self.detached.lines().filter_map(line).collect(),
                command: line(&self.command),
                folder: line(&self.folder).map(PathBuf::from),
            },
            cover: self.cover.clone().unwrap_or(Cover::Kept),
        }
    }

    /// Takes the file the person chose.
    fn take(&mut self, what: For, file: &Path, ctx: &egui::Context) {
        self.refused = None;
        match what {
            For::Program => {
                let (title, runs) = apps::of_file(file);
                if self.title.trim().is_empty() {
                    self.title = title.chars().take(apps::LONGEST_TITLE).collect();
                }
                self.command = runs.command.unwrap_or_default();
                self.folder =
                    runs.folder.map(|folder| folder.display().to_string()).unwrap_or_default();
            }
            For::Cover => match cover_of(file) {
                Ok(cover) => {
                    self.preview = decode_cover(&cover).map(|image| {
                        ctx.load_texture("app-cover-chosen", image, TextureOptions::LINEAR)
                    });
                    self.cover = Some(Cover::Own(cover));
                }
                Err(why) => self.refused = Some(why),
            },
        }
    }

    /// Opens the system's window to choose a file, on a thread of its own.
    fn choose(&mut self, what: For, window: Option<isize>, ctx: &egui::Context) {
        let (tell, told) = mpsc::channel();
        let ctx = ctx.clone();
        let asking = move || {
            let every = Kind { name: "Every file", ends: &["*"] };
            let chosen = match what {
                For::Program => choose::file(
                    "Choose what the app starts",
                    &[Kind { name: "Programs", ends: &["exe", "lnk", "url", "bat", "cmd"] }, every],
                    window,
                ),
                For::Cover => choose::file(
                    "Choose a cover",
                    &[Kind { name: "Pictures", ends: &["png", "jpg", "jpeg"] }],
                    window,
                ),
            };
            let _ = tell.send(chosen);
            ctx.request_repaint();
        };
        match thread::Builder::new().name("leto-choose".to_owned()).spawn(asking) {
            Ok(_) => self.choosing = Some((what, told)),
            Err(error) => log::warn!("the window to choose a file does not open: {error}"),
        }
    }

    fn busy(&self) -> bool {
        self.saving.is_some() || self.removing.is_some()
    }
}

/// What came of `awaited`, once it did: `gone` if whoever was asked is no
/// longer there.
fn answer<T>(awaited: &mut Option<Awaited<T>>, gone: impl FnOnce() -> T) -> Option<T> {
    let answered = match awaited.as_ref()?.try_recv() {
        Ok(answered) => answered,
        Err(TryRecvError::Empty) => return None,
        Err(TryRecvError::Disconnected) => gone(),
    };
    *awaited = None;
    Some(answered)
}

/// What is said when the host of the service went away meanwhile.
fn silent() -> String {
    "The host of this PC did not answer.".to_owned()
}

/// The picture in `file` as a cover: a PNG no larger than devices need.
fn cover_of(file: &Path) -> Result<Vec<u8>, String> {
    let unread = || "Leto could not open this picture: it takes PNG and JPEG.".to_owned();
    let picture = image::ImageReader::open(file)
        .ok()
        .and_then(|reader| reader.with_guessed_format().ok())
        .and_then(|reader| reader.decode().ok())
        .ok_or_else(unread)?;
    let (width, height) = COVER_PIXELS;
    let picture = if picture.width() > width || picture.height() > height {
        picture.resize(width, height, image::imageops::FilterType::Triangle)
    } else {
        picture
    };
    let mut written = Cursor::new(Vec::new());
    picture.to_rgba8().write_to(&mut written, image::ImageFormat::Png).map_err(|_| unread())?;
    Ok(written.into_inner())
}

/// What an app starts, in one line.
fn starts(runs: &Runs) -> String {
    let first = runs
        .command
        .as_ref()
        .or_else(|| runs.detached.first())
        .or_else(|| runs.preparations.iter().find_map(|preparation| preparation.run.as_ref()));
    first.map_or_else(|| "The screen of this PC, as it is".to_owned(), Clone::clone)
}

impl List {
    /// The host changed: what was asked of the one before is not answered.
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// Whether the page of an app is open.
    pub const fn editing(&self) -> bool {
        self.editor.is_some()
    }

    /// Closes the page of an app. Returns whether one was open.
    pub fn close(&mut self) -> bool {
        self.editor.take().is_some()
    }

    /// The cover of `sheet`, asked of the host the first time.
    fn picture(
        &mut self,
        ctx: &egui::Context,
        hosting: &Hosting<'_>,
        sheet: &Sheet,
    ) -> Option<&TextureHandle> {
        let known = self.pictures.get(&sheet.id).is_some_and(|(cover, _)| *cover == sheet.cover);
        if !known {
            let (tell, told) = mpsc::channel();
            hosting.app_cover(sheet.id, tell);
            self.pictures.insert(sheet.id, (sheet.cover, Picture::Asked(told)));
        }
        let (_, picture) = self.pictures.get_mut(&sheet.id)?;
        if let Picture::Asked(told) = picture {
            let bytes = match told.try_recv() {
                Ok(bytes) => bytes,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => None,
            };
            let texture = bytes.and_then(|bytes| decode_cover(&bytes)).map(|image| {
                let name = format!("app-cover-{}", sheet.id);
                ctx.load_texture(name, image, TextureOptions::LINEAR)
            });
            *picture = Picture::Shown(texture);
        }
        match picture {
            Picture::Shown(texture) => texture.as_ref(),
            Picture::Asked(_) => None,
        }
    }

    /// The card of the apps, on the screen of this PC.
    pub fn show(&mut self, ui: &mut Ui, hosting: &Hosting<'_>, now: &Running) {
        // A host of an earlier version has no list to change.
        let Some(apps) = &now.apps else { return };
        let sheets = &apps.list;
        self.pictures.retain(|id, _| sheets.iter().any(|sheet| sheet.id == *id));
        if let Some(took) = answer(&mut self.taking, || Err(silent())) {
            self.took = Some(match took {
                Ok(0) => (true, "Every app of Apollo is in the list already.".to_owned()),
                Ok(1) => (true, "1 app joined the list.".to_owned()),
                Ok(count) => (true, format!("{count} apps joined the list.")),
                Err(why) => (false, why),
            });
        }
        card(ui, "Apps", |ui| {
            ui.add(
                egui::Label::new(widgets::dim(
                    "What your devices can start on this PC. The list is Leto's own.",
                ))
                .wrap(),
            );
            ui.add_space(6.0);
            for sheet in sheets {
                let picture = self.picture(ui.ctx(), hosting, sheet).cloned();
                if row(ui, sheet, picture.as_ref()) {
                    self.editor = Some(Editor::of(sheet));
                }
            }
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if widgets::quiet_button(ui, "Add an app").clicked() {
                    self.editor = Some(Editor::default());
                }
                if apps.beside_apollo {
                    let free = self.taking.is_none();
                    let take = ui.add_enabled_ui(free, |ui| {
                        widgets::quiet_button(ui, "Take the apps of Apollo")
                    });
                    if take.inner.clicked() {
                        let (tell, told) = mpsc::channel();
                        hosting.take_apps(tell);
                        self.taking = Some(told);
                        self.took = None;
                    }
                }
            });
            match &self.took {
                Some((true, said)) => {
                    ui.label(widgets::dim(said).size(theme::SMALL));
                }
                Some((false, why)) => problem(ui, why),
                None => {}
            }
        });
    }

    /// The page that adds an app or changes one, while it is open.
    /// `window` is the handle of Leto's window.
    pub fn page(
        &mut self,
        ui: &mut Ui,
        hosting: &Hosting<'_>,
        now: &Running,
        window: Option<isize>,
    ) {
        let Some(mut editor) = self.editor.take() else { return };
        if let Some(saved) = answer(&mut editor.saving, || Err(silent())) {
            match saved {
                Ok(_) => return,
                Err(why) => editor.refused = Some(why),
            }
        }
        if let Some(removed) = answer(&mut editor.removing, || Err(silent())) {
            match removed {
                Ok(()) => return,
                Err(why) => (editor.refused, editor.sure) = (Some(why), false),
            }
        }
        if let Some((what, told)) = &editor.choosing {
            let what = *what;
            match told.try_recv() {
                Ok(chosen) => {
                    editor.choosing = None;
                    if let Some(file) = chosen {
                        editor.take(what, &file, ui.ctx());
                    }
                }
                Err(TryRecvError::Disconnected) => editor.choosing = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        // A file dropped on the window is chosen as well.
        let dropped =
            ui.input(|input| input.raw.dropped_files.first().map(|file| file.path().to_path_buf()));
        if let Some(file) = dropped {
            let what = if qr::is_picture(&file) { For::Cover } else { For::Program };
            editor.take(what, &file, ui.ctx());
        }

        let sheets = now.apps.as_ref().map_or(&[][..], |apps| &apps.list);
        let sheet = editor.id.and_then(|id| sheets.iter().find(|sheet| sheet.id == id));
        let current = sheet.and_then(|sheet| self.picture(ui.ctx(), hosting, sheet).cloned());

        widgets::title(ui, if editor.id.is_some() { "Change an app" } else { "Add an app" });
        ui.add_space(8.0);
        what_it_is(ui, &mut editor, current.as_ref(), window);
        more(ui, &mut editor);
        if let Some(why) = &editor.refused {
            problem(ui, why);
            ui.add_space(6.0);
        }
        let mut cancelled = false;
        ui.horizontal(|ui| {
            let ready = !editor.busy() && !editor.title.trim().is_empty();
            let save = ui.add_enabled_ui(ready, |ui| widgets::primary_button(ui, "Save"));
            if save.inner.clicked() {
                let (tell, told) = mpsc::channel();
                hosting.put_app(editor.edit(), tell);
                (editor.saving, editor.refused) = (Some(told), None);
            }
            cancelled = widgets::quiet_button(ui, "Cancel").clicked();
            let Some(id) = editor.id else { return };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !editor.sure {
                    editor.sure = widgets::quiet_button(ui, "Remove").clicked();
                    return;
                }
                if widgets::quiet_button(ui, "Keep").clicked() {
                    editor.sure = false;
                }
                let free = !editor.busy();
                let remove = ui.add_enabled_ui(free, |ui| widgets::primary_button(ui, "Remove it"));
                if remove.inner.clicked() {
                    let (tell, told) = mpsc::channel();
                    hosting.remove_app(id, tell);
                    (editor.removing, editor.refused) = (Some(told), None);
                }
            });
        });
        if editor.busy() {
            ui.ctx().request_repaint_after(super::GLANCE);
        }
        if !cancelled {
            self.editor = Some(editor);
        }
    }
}

/// An app of the list: its cover, its name and what it starts. Returns
/// whether it was pressed.
fn row(ui: &mut Ui, sheet: &Sheet, picture: Option<&TextureHandle>) -> bool {
    let size = vec2(ui.available_width(), SMALL_COVER.y + 12.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response
        .widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Change {}", sheet.title)));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, theme::CONTROL_RADIUS, theme::surface_hover());
    }
    let at = Rect::from_min_size(rect.min + vec2(6.0, 6.0), SMALL_COVER);
    cover(ui, at, picture, &sheet.title);
    let painter = ui.painter();
    let left = at.right_top() + vec2(14.0, 6.0);
    let width = rect.right() - left.x - 12.0;
    widgets::line(painter, left, &sheet.title, theme::BODY, theme::text(), width);
    let under = left + vec2(0.0, 23.0);
    widgets::line(painter, under, &starts(&sheet.runs), theme::SMALL, theme::dim(), width);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// A cover, or the first letter of the app in its place.
fn cover(ui: &Ui, at: Rect, picture: Option<&TextureHandle>, title: &str) {
    let painter = ui.painter();
    if let Some(texture) = picture {
        Image::new((texture.id(), at.size()))
            .uv(centre_crop(texture.size_vec2(), at.size()))
            .corner_radius(theme::CONTROL_RADIUS)
            .paint_at(ui, at);
    } else {
        painter.rect_filled(at, theme::CONTROL_RADIUS, theme::ground());
        let letter: String = title.trim().chars().take(1).flat_map(char::to_uppercase).collect();
        let font = FontId::proportional(at.width() * 0.42);
        painter.text(at.center(), Align2::CENTER_CENTER, letter, font, theme::dim());
    }
    let line = Stroke::new(1.0, theme::line());
    painter.rect_stroke(at, theme::CONTROL_RADIUS, line, StrokeKind::Inside);
}

/// The width of a field with room beside it for a button.
fn width(ui: &Ui, beside: f32) -> f32 {
    (ui.available_width() - beside).clamp(80.0, FIELD)
}

/// The name of an app, what it starts and its cover.
fn what_it_is(
    ui: &mut Ui,
    editor: &mut Editor,
    current: Option<&TextureHandle>,
    window: Option<isize>,
) {
    let mut asked = None;
    // One window at a time.
    let free = editor.choosing.is_none();
    card(ui, "Name", |ui| {
        let field =
            registered::field(&mut editor.title, "As your devices show it", width(ui, 24.0));
        ui.add(field.char_limit(apps::LONGEST_TITLE));
    });
    card(ui, "What it starts", |ui| {
        ui.horizontal(|ui| {
            let beside = if choose::possible() { 120.0 } else { 24.0 };
            let field =
                registered::field(&mut editor.command, "Nothing: the desktop", width(ui, beside));
            ui.add(field);
            if choose::possible()
                && ui.add_enabled(free, registered::small_button("Choose…", false)).clicked()
            {
                asked = Some(For::Program);
            }
        });
        ui.add(
            egui::Label::new(
                widgets::dim(
                    "A program, a command, or an address such as steam://rungameid/1145360. A \
                     program or a shortcut dropped on this window fills it. It ends when a \
                     device closes the app.",
                )
                .size(theme::SMALL),
            )
            .wrap(),
        );
    });
    card(ui, "Cover", |ui| {
        ui.horizontal(|ui| {
            let (at, _) = ui.allocate_exact_size(LARGE_COVER, Sense::hover());
            let picture = match &editor.cover {
                None => current,
                Some(Cover::Own(_)) => editor.preview.as_ref(),
                Some(_) => None,
            };
            cover(ui, at, picture, &editor.title);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                if choose::possible()
                    && ui
                        .add_enabled(free, registered::small_button("Choose a picture…", false))
                        .clicked()
                {
                    asked = Some(For::Cover);
                }
                let own = match &editor.cover {
                    None => editor.own_cover,
                    Some(cover) => matches!(cover, Cover::Own(_)),
                };
                if own && ui.add(registered::small_button("Use the usual one", false)).clicked() {
                    (editor.cover, editor.preview) = (Some(Cover::Usual), None);
                }
                ui.add(
                    egui::Label::new(
                        widgets::dim(
                            "PNG or JPEG, upright, two thirds as wide as it is high. A picture \
                             dropped on this window is taken too.",
                        )
                        .size(theme::SMALL),
                    )
                    .wrap(),
                );
            });
        });
    });
    if let Some(what) = asked {
        editor.choose(what, window, ui.ctx());
    }
}

/// What few apps need: the folder, what is started beside the app, and what
/// is run before and after it.
fn more(ui: &mut Ui, editor: &mut Editor) {
    if !editor.more {
        editor.more = widgets::quiet_button(ui, "More choices").clicked();
        ui.add_space(12.0);
        return;
    }
    let small = |text: &str| widgets::dim(text).size(theme::SMALL);
    card(ui, "More choices", |ui| {
        ui.label(small("The folder it starts in"));
        ui.add(registered::field(&mut editor.folder, "None", width(ui, 24.0)));
        ui.add_space(8.0);
        ui.label(small("Also started, and left running: one command to a line"));
        ui.add(
            egui::TextEdit::multiline(&mut editor.detached)
                .desired_rows(2)
                .desired_width(width(ui, 24.0))
                .margin(egui::Margin::symmetric(10, 7)),
        );
        ui.add_space(8.0);
        ui.label(small("Run before it starts, and what puts it back once it closes"));
        let mut gone = None;
        for (at, (run, undo)) in editor.preparations.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let each = ((width(ui, 110.0) + 80.0) / 2.0 - 14.0).max(60.0);
                ui.add(registered::field(run, "Before", each).id_salt(("before", at)));
                ui.add(registered::field(undo, "After", each).id_salt(("after", at)));
                if ui.add(registered::small_button("Remove", false)).clicked() {
                    gone = Some(at);
                }
            });
        }
        if let Some(at) = gone {
            editor.preparations.remove(at);
        }
        if ui.add(registered::small_button("Add a command", false)).clicked() {
            editor.preparations.push((String::new(), String::new()));
        }
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new("Everything runs as the person signed in to this PC.")
                    .color(theme::dim())
                    .size(theme::SMALL),
            )
            .wrap(),
        );
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sheet() -> Sheet {
        Sheet {
            id: 7,
            title: "GTA VI".to_owned(),
            runs: Runs {
                preparations: vec![Preparation { run: Some("a".into()), undo: None }],
                detached: vec!["b".into(), "c".into()],
                command: Some("gta.exe".into()),
                folder: Some(PathBuf::from("games")),
            },
            cover: 1,
            own_cover: true,
        }
    }

    #[test]
    fn an_app_opened_and_saved_as_it_is_does_not_change() {
        let sheet = sheet();
        let editor = Editor::of(&sheet);
        assert!(editor.more, "all it runs is in sight");
        let edit = editor.edit();
        assert_eq!((edit.id, edit.title, edit.runs), (Some(7), sheet.title, sheet.runs));
        assert_eq!(edit.cover, Cover::Kept);
    }

    #[test]
    fn a_program_chosen_names_an_app_that_has_no_name() {
        let ctx = egui::Context::default();
        let mut editor = Editor::default();
        editor.take(For::Program, Path::new("games/Doom.exe"), &ctx);
        assert_eq!((editor.title.as_str(), editor.folder.as_str()), ("Doom", "games"));
        assert_eq!(editor.command, "\"games/Doom.exe\"");
        editor.take(For::Program, Path::new("games/Other.exe"), &ctx);
        assert_eq!(editor.title, "Doom");
    }

    #[test]
    fn a_picture_chosen_becomes_a_cover_no_larger_than_needed() {
        let file = std::env::temp_dir().join(format!("leto-cover-{}.png", std::process::id()));
        image::RgbImage::from_pixel(1200, 2400, image::Rgb([9, 9, 9])).save(&file).unwrap();
        let cover = image::load_from_memory(&cover_of(&file).unwrap()).unwrap();
        assert_eq!((cover.width(), cover.height()), (450, 900));
        std::fs::write(&file, "no picture").unwrap();
        assert!(cover_of(&file).is_err());
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn an_app_says_what_it_starts() {
        assert_eq!(starts(&sheet().runs), "gta.exe");
        assert_eq!(starts(&Runs { command: None, ..sheet().runs }), "b");
        assert_eq!(starts(&Runs::default()), "The screen of this PC, as it is");
    }
}
