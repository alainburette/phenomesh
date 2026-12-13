use super::camera::{Axis, OrbitCamera};
use super::chain::Chain;
use super::colormap::ThicknessMode;
use super::look::{Look, NestedMode};
use super::names::SurfaceNames;
use super::spots::SpotList;
use super::{shortcut_keys, Command, CompareApp, PerRole, Role, ViewMode};
use crate::align::FitKind;
use crate::compare::Prepared;
use eframe::egui;
use egui::{Color32, Pos2, Rect};
use std::sync::Weak;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Command(Command),
    CameraMenu,
    ViewFrom(Axis),
    Smooth,
    OtherOpacity,
    ThicknessDifference,
    NestedStyle(NestedMode),
    Largest(usize),
    Summary,
    Saves,
}

impl From<Command> for Target {
    fn from(command: Command) -> Self {
        Target::Command(command)
    }
}

impl Target {
    fn in_menu(self) -> bool {
        matches!(self, Target::ViewFrom(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Do {
    Press(Target),
    Point(Target),
    Key(Command),
    Turn,
    Zoom,
    Slide(Target, f32),
}

#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub act: Do,
    pub caption: &'static str,
    pub hold_seconds: f64,
}

const fn press(target: Target, caption: &'static str, hold_seconds: f64) -> Step {
    Step {
        act: Do::Press(target),
        caption,
        hold_seconds,
    }
}

const fn show(mode: ViewMode, caption: &'static str, hold_seconds: f64) -> Step {
    press(Target::Command(Command::Show(mode)), caption, hold_seconds)
}

const fn fit(kind: FitKind, caption: &'static str, hold_seconds: f64) -> Step {
    press(Target::Command(Command::Fit(kind)), caption, hold_seconds)
}

const fn key(command: Command, caption: &'static str, hold_seconds: f64) -> Step {
    Step {
        act: Do::Key(command),
        caption,
        hold_seconds,
    }
}

pub const SCRIPT: [Step; 25] = [
    show(
        ViewMode::Overlay,
        "Overlay shows {1} and {2} together, each in its own colour.",
        2.5,
    ),
    Step {
        act: Do::Turn,
        caption: "Drag to turn the picture.",
        hold_seconds: 0.3,
    },
    Step {
        act: Do::Zoom,
        caption: "Scroll to zoom toward the pointer.",
        hold_seconds: 0.3,
    },
    press(
        Target::Smooth,
        "Smooth surfaces rounds off the steps of the scan. Only the look changes, never the numbers.",
        2.5,
    ),
    press(
        Target::CameraMenu,
        "Camera looks along any axis, or resets the view.",
        0.6,
    ),
    press(
        Target::ViewFrom(Axis::PosY),
        "Here it looks along the Y axis.",
        2.0,
    ),
    key(Command::ResetView, "R puts the camera back.", 1.2),
    show(
        ViewMode::Distance,
        "Distance colours {1} by how far it lies from {2}: red outside, blue inside.",
        3.0,
    ),
    Step {
        act: Do::Slide(Target::OtherOpacity, 0.35),
        caption: "Other surface opacity shows {2} faintly, for reference.",
        hold_seconds: 2.0,
    },
    fit(
        FitKind::ALL[1],
        "Scaled also resizes {2} to match {1}. What remains is a difference in shape.",
        2.5,
    ),
    fit(
        FitKind::ALL[2],
        "As exported moves nothing. Use it when your files are already lined up.",
        2.5,
    ),
    fit(
        FitKind::ALL[0],
        "Rigid turns and moves {2} onto {1} and keeps its size, so a difference in size stays visible.",
        3.0,
    ),
    press(
        Target::Largest(0),
        "Largest differences lists where the surfaces lie farthest apart. A click turns the view to the place.",
        3.0,
    ),
    key(
        Command::ResetView,
        "R again, and the whole pair is back in view.",
        1.0,
    ),
    show(
        ViewMode::Nested,
        "Nested shows which surface is on the outside at each place.",
        3.0,
    ),
    press(
        Target::NestedStyle(NestedMode::SeeThrough),
        "See-through makes the outside clear, so you can see where one surface lies inside the other.",
        3.5,
    ),
    show(
        ViewMode::Thickness,
        "Thickness colours a surface by how thick its wall is.",
        2.5,
    ),
    press(
        Target::ThicknessDifference,
        "Difference shows where the wall of {1} is thicker or thinner than that of {2}.",
        3.0,
    ),
    show(
        ViewMode::Distance,
        "Back to Distance, with the numbers beside it.",
        1.0,
    ),
    Step {
        act: Do::Point(Target::Summary),
        caption: "Numbers starts with a summary in plain words, then a table with a column for each fit.",
        hold_seconds: 3.5,
    },
    key(
        Command::ToggleControls,
        "C hides the controls, so the picture has more room.",
        2.0,
    ),
    key(Command::ToggleControls, "C again brings them back.", 0.8),
    press(
        Target::Command(Command::ToggleFrame),
        "Frame shows what a saved picture will include.",
        2.5,
    ),
    Step {
        act: Do::Point(Target::Saves),
        caption: "Save a picture, a figure panel, the numbers, the meshes, or a movie of the surfaces turning.",
        hold_seconds: 3.5,
    },
    Step {
        act: Do::Point(Target::Command(Command::Open(Role::Wt))),
        caption: "That is the tour. Open… loads your own two surfaces, and Help has the manual.",
        hold_seconds: 3.5,
    },
];

const TRAVEL_SECONDS: f64 = 0.9;
const TRAVEL_LEAST: f64 = 0.35;
const PRESS_SECONDS: f64 = 0.18;
const RIPPLE_SECONDS: f64 = 0.55;
const KEY_SECONDS: f64 = 0.35;
pub const TURN_SECONDS: f64 = 4.0;
pub const ZOOM_SECONDS: f64 = 2.5;
pub const SLIDE_SECONDS: f64 = 1.5;
const ZOOM_SCROLL: f32 = 380.0;
pub const PATIENCE_SECONDS: f64 = 30.0;
const LOADING_SECONDS: f64 = 180.0;

const MARK_COLOUR: Color32 = Color32::from_rgb(255, 214, 90);

struct Aside {
    chain: Chain,
    names: SurfaceNames,
    name_drafts: PerRole<String>,
    framed: PerRole<Option<Weak<Prepared>>>,
    spots: Option<SpotList>,
}

struct Saved {
    look: Look,
    fit: FitKind,
    frame: bool,
    numbers: bool,
    controls: bool,
    manual: bool,
    marked_spot: Option<usize>,
    camera: Option<OrbitCamera>,
    aside: Option<Aside>,
}

#[derive(Clone, Copy, Debug)]
struct Scene {
    look: Look,
    fit: FitKind,
    frame: bool,
    numbers: bool,
    controls: bool,
    marked_spot: Option<usize>,
    camera: OrbitCamera,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    Back,
    Pause,
    Next,
    Stop,
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Travel { since: f64, from: Pos2 },
    Ready { since: f64 },
    Pressing { since: f64, ran: bool },
    Settling { since: f64 },
    Holding { until: f64 },
    Turning { since: f64, yaw: f32 },
    Zooming { since: f64, start: OrbitCamera },
    Sliding { since: f64, from: f32 },
}

#[derive(Clone, Copy, Debug)]
struct Play {
    step: usize,
    stage: Stage,
    pointer: Pos2,
    pressed: Option<(Pos2, f64)>,
    key_down: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default)]
enum Phase {
    #[default]
    Off,
    Loading {
        since: f64,
    },
    Playing(Play),
}

pub struct Kept<'a> {
    pub look: Look,
    pub show_numbers: bool,
    pub aside_names: Option<&'a SurfaceNames>,
}

#[derive(Default)]
pub struct Demo {
    phase: Phase,
    saved: Option<Saved>,
    history: Vec<Scene>,
    caption: Option<Rect>,
    asked: Option<Control>,
    began_pass: u64,
    seconds_behind_window: f64,
    paused: Option<f64>,
    skip: bool,
    back: bool,
    menu: Option<egui::Id>,
}

impl Demo {
    pub fn running(&self) -> bool {
        matches!(self.phase, Phase::Loading { .. } | Phase::Playing(_))
    }

    pub fn kept(&self) -> Option<Kept<'_>> {
        self.saved.as_ref().map(|s| Kept {
            look: s.look,
            show_numbers: s.numbers,
            aside_names: s.aside.as_ref().map(|a| &a.names),
        })
    }

    #[cfg(test)]
    pub fn paused(&self) -> bool {
        self.paused.is_some()
    }

    #[cfg(test)]
    pub fn pointer(&self) -> Option<Pos2> {
        match self.phase {
            Phase::Playing(play) => Some(play.pointer),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn step(&self) -> Option<usize> {
        match self.phase {
            Phase::Playing(play) => Some(play.step + 1),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Spot {
    target: Target,
    rect: Rect,
    pass: u64,
    popup: egui::Id,
}

#[derive(Clone, Debug, Default)]
struct Spots(Vec<Spot>);

#[derive(Clone, Copy, Debug, Default)]
struct Wanted(Option<Target>);

fn spots_id() -> egui::Id {
    egui::Id::new("demo_spots")
}

fn wanted_id() -> egui::Id {
    egui::Id::new("demo_wanted")
}

pub fn mark(response: &egui::Response, target: impl Into<Target>) {
    mark_part(response, target, response.rect);
}

pub fn mark_part(response: &egui::Response, target: impl Into<Target>, part: Rect) {
    let target = target.into();
    let ctx = &response.ctx;
    if !response.interact_rect.expand(0.5).contains_rect(part) {
        let wanted = ctx
            .data(|d| d.get_temp::<Wanted>(wanted_id()))
            .unwrap_or_default();
        if wanted.0 == Some(target) {
            response.scroll_to_me(Some(egui::Align::Center));
        }
        return;
    }
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| {
        let spots = data.get_temp_mut_or_default::<Spots>(spots_id());
        spots.0.retain(|s| s.target != target);
        spots.0.push(Spot {
            target,
            rect: part,
            pass,
            popup: egui::Popup::default_response_id(response),
        });
    });
}

fn spot(ctx: &egui::Context, target: Target) -> Option<Spot> {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|data| {
        data.get_temp::<Spots>(spots_id())?
            .0
            .iter()
            .find(|s| s.target == target && pass.saturating_sub(s.pass) <= 1)
            .copied()
    })
}

fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn now(ctx: &egui::Context) -> f64 {
    ctx.input(|i| i.time)
}

/// Where a slider's handle sits for `value` from 0 to 1 on `rail`, as egui draws it.
fn handle_at(rail: Rect, value: f32) -> Pos2 {
    let radius = rail.height() / 2.5;
    let x = rail.left() + radius + value.clamp(0.0, 1.0) * (rail.width() - 2.0 * radius);
    Pos2::new(x, rail.center().y)
}

impl CompareApp {
    pub(super) fn start_demo(&mut self, ctx: &egui::Context) {
        if self.demo.running() {
            return;
        }
        let example_open = self.example_is_open();
        let aside = (self.started() && !example_open).then(|| self.set_pair_aside());
        self.demo.saved = Some(Saved {
            look: self.look,
            fit: aside
                .as_ref()
                .map_or(self.chain.active(), |a| a.chain.active()),
            frame: self.show_frame,
            numbers: self.show_numbers,
            controls: self.show_controls,
            manual: self.show_manual,
            marked_spot: self.marked_spot,
            camera: (example_open || aside.is_some()).then_some(self.camera),
            aside,
        });
        self.demo.began_pass = ctx.cumulative_pass_nr();
        self.demo.seconds_behind_window = 0.0;
        self.demo.paused = None;
        self.demo.skip = false;
        self.demo.back = false;
        self.demo.asked = None;
        self.demo.caption = None;
        self.demo.history.clear();
        self.demo.menu = None;
        self.drop_note = None;
        self.show_manual = false;
        self.look = Look {
            view: self.look.view,
            ..Look::default()
        };
        self.chain.select_fit(FitKind::ALL[0]);
        self.show_frame = false;
        self.show_numbers = true;
        self.show_controls = true;
        if !example_open {
            self.open_example();
        }
        self.demo.phase = Phase::Loading { since: now(ctx) };
        ctx.request_repaint();
    }

    fn set_pair_aside(&mut self) -> Aside {
        let fresh = self.chain.fresh();
        Aside {
            chain: std::mem::replace(&mut self.chain, fresh),
            names: self.names.clone(),
            name_drafts: self.name_drafts.clone(),
            framed: std::mem::take(&mut self.framed),
            spots: self.spots.take(),
        }
    }

    pub(super) fn example_is_open(&self) -> bool {
        let dir = self.example_folder();
        self.open_paths()
            .is_some_and(|open| open.iter().all(|p| p.starts_with(&dir)))
    }

    pub(super) fn leave_demo(&mut self) {
        self.demo.phase = Phase::Off;
        self.demo.paused = None;
        self.demo.history.clear();
        self.demo.caption = None;
        self.demo.asked = None;
        let Some(saved) = self.demo.saved.take() else {
            return;
        };
        if let Some(aside) = saved.aside {
            self.chain = aside.chain;
            self.names = aside.names;
            self.name_drafts = aside.name_drafts;
            self.framed = aside.framed;
            self.spots = aside.spots;
        }
        self.look = saved.look;
        self.chain.select_fit(saved.fit);
        self.show_frame = saved.frame;
        self.show_numbers = saved.numbers;
        self.show_controls = saved.controls;
        self.show_manual = saved.manual;
        self.marked_spot = saved.marked_spot;
        match saved.camera {
            Some(camera) => self.camera = camera,
            None => self.reset_view(),
        }
    }

    fn stop_demo(&mut self, ctx: &egui::Context) {
        self.leave_demo();
        self.clear_demo_marks(ctx);
        ctx.request_repaint();
    }

    fn clear_demo_marks(&mut self, ctx: &egui::Context) {
        if let Some(menu) = self.demo.menu.take() {
            egui::Popup::close_id(ctx, menu);
        }
        ctx.data_mut(|d| d.insert_temp(wanted_id(), Wanted(None)));
    }

    fn scene_now(&self) -> Scene {
        Scene {
            look: self.look,
            fit: self.chain.active(),
            frame: self.show_frame,
            numbers: self.show_numbers,
            controls: self.show_controls,
            marked_spot: self.marked_spot,
            camera: self.camera,
        }
    }

    fn step_back(&mut self, ctx: &egui::Context, play: &mut Play, t: f64) {
        let mut to = play.step.saturating_sub(1);
        while to > 0 && step_target(SCRIPT[to]).is_some_and(Target::in_menu) {
            to -= 1;
        }
        let Some(&scene) = self.demo.history.get(to) else {
            return;
        };
        self.demo.history.truncate(to + 1);
        self.look = scene.look;
        self.chain.select_fit(scene.fit);
        self.show_frame = scene.frame;
        self.show_numbers = scene.numbers;
        self.show_controls = scene.controls;
        self.marked_spot = scene.marked_spot;
        self.camera = scene.camera;
        if let Some(menu) = self.demo.menu.take() {
            egui::Popup::close_id(ctx, menu);
        }
        play.step = to;
        play.key_down = None;
        play.pressed = None;
        play.stage = Stage::Travel {
            since: t,
            from: play.pointer,
        };
    }

    fn toggle_demo_pause(&mut self, real: f64) {
        match self.demo.paused.take() {
            Some(at) => self.demo.seconds_behind_window += real - at,
            None => self.demo.paused = Some(real),
        }
    }

    pub(super) fn demo_keys(&mut self, ctx: &egui::Context) {
        if !matches!(self.demo.phase, Phase::Playing(_)) {
            return;
        }
        let take = |i: &mut egui::InputState, wanted: egui::Key| {
            let mut pressed = false;
            i.events.retain(|event| match event {
                egui::Event::Key {
                    key,
                    pressed: down,
                    repeat,
                    modifiers,
                    ..
                } if *key == wanted && modifiers.is_none() => {
                    pressed |= *down && !*repeat;
                    false
                }
                _ => true,
            });
            pressed
        };
        let (space, right, left) = ctx.input_mut(|i| {
            (
                take(i, egui::Key::Space),
                take(i, egui::Key::ArrowRight),
                take(i, egui::Key::ArrowLeft),
            )
        });
        if space {
            self.toggle_demo_pause(now(ctx));
        }
        self.demo.skip |= right;
        self.demo.back |= left;
        if space || right || left {
            ctx.request_repaint();
        }
    }

    fn demo_interrupted(&self, ctx: &egui::Context) -> bool {
        let on_caption = |at: &Pos2| self.demo.caption.is_some_and(|c| c.contains(*at));
        ctx.cumulative_pass_nr() > self.demo.began_pass
            && ctx.input(|i| {
                i.events.iter().any(|event| match event {
                    egui::Event::PointerButton {
                        pressed: true, pos, ..
                    } => !on_caption(pos),
                    egui::Event::Key { pressed: true, .. } | egui::Event::MouseWheel { .. } => true,
                    _ => false,
                })
            })
    }

    pub(super) fn demo_frame(&mut self, ctx: &egui::Context, frame: &eframe::Frame, view: Rect) {
        if !self.demo.running() {
            self.clear_demo_marks(ctx);
            return;
        }
        let asked = self.demo.asked.take();
        if self.demo_interrupted(ctx) || asked == Some(Control::Stop) {
            self.stop_demo(ctx);
            return;
        }
        ctx.request_repaint();
        let real = now(ctx);
        match asked {
            Some(Control::Pause) => self.toggle_demo_pause(real),
            Some(Control::Next) => self.demo.skip = true,
            Some(Control::Back) => self.demo.back = true,
            Some(Control::Stop) | None => {}
        }
        match self.demo.phase {
            Phase::Loading { since } => {
                let blocked = self.drop_note.is_some()
                    || self.chain.results().file_errors.iter().any(Option::is_some)
                    || self.chain.region_choices().iter().any(Option::is_some)
                    || self.chain.results().compare_error.is_some();
                if blocked || real - since > LOADING_SECONDS {
                    self.stop_demo(ctx);
                    self.drop_note
                        .get_or_insert_with(|| EXAMPLE_FAILED.to_string());
                    return;
                }
                if self.chain.compared_pair().is_some() && !self.results_stale() {
                    self.reset_view();
                    self.demo.seconds_behind_window = real;
                    self.demo.paused = None;
                    self.demo.history = vec![self.scene_now()];
                    self.demo.phase = Phase::Playing(Play {
                        step: 0,
                        stage: Stage::Travel {
                            since: 0.0,
                            from: view.center(),
                        },
                        pointer: view.center(),
                        pressed: None,
                        key_down: None,
                    });
                }
                let set_aside = self.demo.saved.as_ref().is_some_and(|s| s.aside.is_some());
                let foot = if set_aside {
                    "Your own surfaces come back when the tour ends."
                } else {
                    "The tour starts when it is open."
                };
                let text = "Opening the example pair…";
                let rect = paint_caption(ctx, view, text, foot, 1, None, None);
                self.caption_buttons(ctx, rect, &[Control::Stop]);
            }
            Phase::Playing(mut play) => {
                let t = self.demo.paused.unwrap_or(real) - self.demo.seconds_behind_window;
                if std::mem::take(&mut self.demo.back) {
                    self.step_back(ctx, &mut play, t);
                    self.demo.skip = false;
                } else if std::mem::take(&mut self.demo.skip) {
                    self.finish_step(ctx, frame, view, &mut play, t);
                } else if self.demo.paused.is_none() {
                    self.advance(ctx, frame, view, &mut play, t);
                }
                if matches!(self.demo.phase, Phase::Off) {
                    self.stop_demo(ctx);
                    return;
                }
                self.demo.phase = Phase::Playing(play);
                let step = SCRIPT[play.step];
                let wanted = match play.stage {
                    Stage::Travel { .. } | Stage::Ready { .. } => step_target(step),
                    _ => None,
                };
                ctx.data_mut(|d| d.insert_temp(wanted_id(), Wanted(wanted)));
                self.paint_play(ctx, view, &play, t);
            }
            Phase::Off => {}
        }
    }

    fn caption_buttons(&mut self, ctx: &egui::Context, caption: Rect, buttons: &[Control]) {
        self.demo.caption = Some(caption);
        let paused = self.demo.paused.is_some();
        let label = |control| match control {
            Control::Back => ("Back", "The step before, again. Key: ←"),
            Control::Pause if paused => ("Play", "Plays on. Key: Space"),
            Control::Pause => ("Pause", "Holds the tour here. Key: Space"),
            Control::Next => ("Next", "On to the next step. Key: →"),
            Control::Stop => (
                "Stop",
                "Ends the tour and puts back what it changed. Any other key, or a click \
                 outside this box, does the same.",
            ),
        };
        let row = Rect::from_min_max(
            Pos2::new(
                caption.right() - CAPTION_PAD - BUTTON_WIDTH * buttons.len() as f32,
                caption.bottom() - CAPTION_FOOT,
            ),
            Pos2::new(caption.right() - CAPTION_PAD, caption.bottom() - 9.0),
        );
        let mut asked = None;
        egui::Area::new(egui::Id::new(OVERLAY))
            .order(egui::Order::Tooltip)
            .fixed_pos(caption.min)
            .constrain(false)
            .show(ctx, |ui| {
                *ui.visuals_mut() = super::theme::view_visuals();
                block_presses_under(ui, caption);
                let builder = egui::UiBuilder::new()
                    .max_rect(row)
                    .layout(egui::Layout::right_to_left(egui::Align::Center));
                ui.scope_builder(builder, |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for &control in buttons.iter().rev() {
                        let (text, about) = label(control);
                        let button = egui::Button::new(egui::RichText::new(text).size(12.0));
                        if ui.add(button.small()).on_hover_text(about).clicked() {
                            asked = Some(control);
                        }
                    }
                });
            });
        if asked.is_some() {
            self.demo.asked = asked;
            ctx.request_repaint();
        }
    }

    fn paint_play(&mut self, ctx: &egui::Context, view: Rect, play: &Play, t: f64) {
        let step = SCRIPT[play.step];
        let progress = Progress {
            step: play.step + 1,
            of: SCRIPT.len(),
            paused: self.demo.paused.is_some(),
        };
        let command = match step.act {
            Do::Press(Target::Command(c)) | Do::Point(Target::Command(c)) => Some(c),
            _ => None,
        };
        let chip = command.map(|c| shortcut_keys(ctx, c));
        let caption = self.names.fill(step.caption);
        let foot = if progress.paused {
            format!("Paused at step {} of {}", progress.step, progress.of)
        } else {
            format!("Step {} of {}", progress.step, progress.of)
        };
        let last = play.step + 1 == SCRIPT.len();
        let buttons: &[Control] = if last {
            &[Control::Back, Control::Pause, Control::Stop]
        } else {
            &[Control::Back, Control::Pause, Control::Next, Control::Stop]
        };
        let rect = paint_caption(
            ctx,
            view,
            &caption,
            &foot,
            buttons.len(),
            Some(progress),
            chip.as_deref(),
        );
        self.caption_buttons(ctx, rect, buttons);
        if let Do::Key(command) = step.act {
            let down = play
                .key_down
                .is_some_and(|at| (0.0..KEY_SECONDS).contains(&(t - at)));
            paint_key(ctx, rect, &shortcut_keys(ctx, command), down);
        }
        let on_it = !matches!(step.act, Do::Turn | Do::Zoom | Do::Key(_))
            && !matches!(play.stage, Stage::Travel { .. });
        if on_it {
            if let Some(marked) = step_target(step).and_then(|t| spot(ctx, t)) {
                let ring = marked.rect.expand(3.0);
                let painter = layer(ctx);
                painter.rect_stroke(
                    ring,
                    5.0,
                    egui::Stroke::new(4.0, super::theme::TEXT_STRONG),
                    egui::StrokeKind::Outside,
                );
                painter.rect_stroke(
                    ring,
                    5.0,
                    egui::Stroke::new(2.0, MARK_COLOUR),
                    egui::StrokeKind::Outside,
                );
            }
        }
        paint_pointer(ctx, play, t);
        if let Stage::Zooming { since, .. } = play.stage {
            paint_wheel(ctx, play.pointer, ((t - since) / ZOOM_SECONDS) as f32);
        }
    }

    fn target(&self, ctx: &egui::Context, step: Step, view: Rect, pointer: Pos2) -> Option<Pos2> {
        match step.act {
            Do::Press(target) | Do::Point(target) => spot(ctx, target).map(|s| s.rect.center()),
            Do::Slide(target, _) => {
                let value = self.slider_value(target)?;
                spot(ctx, target).map(|s| handle_at(s.rect, value))
            }
            Do::Key(_) => Some(pointer),
            Do::Turn => Some(view.center() - egui::vec2(0.18 * view.width(), 0.0)),
            Do::Zoom => {
                Some(view.center() + egui::vec2(0.08 * view.width(), -0.04 * view.height()))
            }
        }
    }

    fn slider_value(&self, target: Target) -> Option<f32> {
        match (target, self.look.view) {
            (Target::OtherOpacity, ViewMode::Distance) => Some(self.look.distance.other_opacity),
            (Target::OtherOpacity, ViewMode::Thickness) => Some(self.look.thickness.other_opacity),
            _ => None,
        }
    }

    fn set_slider(&mut self, target: Target, value: f32) {
        match (target, self.look.view) {
            (Target::OtherOpacity, ViewMode::Distance) => self.look.distance.other_opacity = value,
            (Target::OtherOpacity, ViewMode::Thickness) => {
                self.look.thickness.other_opacity = value;
            }
            _ => {}
        }
    }

    fn can_press(&self, target: Target, frame: &eframe::Frame) -> bool {
        match target {
            Target::Command(command) => self.can_run(command, frame),
            _ => true,
        }
    }

    fn press_target(&mut self, ctx: &egui::Context, frame: &eframe::Frame, target: Target) {
        match target {
            Target::Command(command) => self.run(command, ctx, frame),
            Target::CameraMenu => {
                if let Some(marked) = spot(ctx, target) {
                    egui::Popup::open_id(ctx, marked.popup);
                    self.demo.menu = Some(marked.popup);
                }
            }
            Target::ViewFrom(axis) => {
                self.view_from(axis);
                if let Some(menu) = self.demo.menu.take() {
                    egui::Popup::close_id(ctx, menu);
                }
            }
            Target::Smooth => self.look.smooth_surfaces = true,
            Target::ThicknessDifference => self.look.thickness.mode = ThicknessMode::Difference,
            Target::NestedStyle(mode) => self.look.nested.mode = mode,
            Target::Largest(i) => self.show_spot(i),
            Target::OtherOpacity | Target::Summary | Target::Saves => {}
        }
        ctx.request_repaint();
    }

    fn next_step(&mut self, play: &mut Play, t: f64) {
        play.step += 1;
        play.key_down = None;
        if play.step >= SCRIPT.len() {
            self.demo.phase = Phase::Off;
            return;
        }
        play.stage = Stage::Travel {
            since: t,
            from: play.pointer,
        };
        self.demo.history.truncate(play.step);
        self.demo.history.push(self.scene_now());
    }

    fn finish_step(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        view: Rect,
        play: &mut Play,
        t: f64,
    ) {
        let step = SCRIPT[play.step];
        let ran = matches!(
            play.stage,
            Stage::Pressing { ran: true, .. } | Stage::Settling { .. } | Stage::Holding { .. }
        );
        match (step.act, play.stage) {
            (_, Stage::Turning { yaw, .. }) => self.camera.yaw = yaw,
            (_, Stage::Zooming { start, .. }) => self.camera = start,
            (Do::Slide(target, value), _) => self.set_slider(target, value),
            (Do::Press(target), _) if !ran => self.press_target(ctx, frame, target),
            (Do::Key(command), _) if !ran => self.run(command, ctx, frame),
            _ => {}
        }
        if let Some(to) = self.target(ctx, step, view, play.pointer) {
            play.pointer = to;
        }
        self.next_step(play, t);
    }

    fn advance(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        view: Rect,
        play: &mut Play,
        t: f64,
    ) {
        let step = SCRIPT[play.step];
        match play.stage {
            Stage::Travel { since, from } => {
                let Some(to) = self.target(ctx, step, view, play.pointer) else {
                    if t - since > PATIENCE_SECONDS {
                        self.next_step(play, t);
                    }
                    return;
                };
                let seconds = match step.act {
                    Do::Key(_) => 0.0,
                    _ => (TRAVEL_SECONDS * f64::from((to - from).length() / view.width().max(1.0)))
                        .max(TRAVEL_LEAST),
                };
                let k = if seconds > 0.0 {
                    ease((t - since) / seconds)
                } else {
                    1.0
                };
                play.pointer = from + (to - from) * k as f32;
                if t - since >= seconds {
                    play.pointer = to;
                    play.stage = match step.act {
                        Do::Press(_) | Do::Key(_) => Stage::Ready { since: t },
                        Do::Point(_) => Stage::Holding {
                            until: t + step.hold_seconds,
                        },
                        Do::Turn => Stage::Turning {
                            since: t,
                            yaw: self.camera.yaw,
                        },
                        Do::Zoom => Stage::Zooming {
                            since: t,
                            start: self.camera,
                        },
                        Do::Slide(target, _) => {
                            play.pressed = Some((play.pointer, t));
                            Stage::Sliding {
                                since: t,
                                from: self.slider_value(target).unwrap_or(0.0),
                            }
                        }
                    };
                }
            }
            Stage::Ready { since } => {
                let ready = match step.act {
                    Do::Press(target) => self.can_press(target, frame),
                    Do::Key(command) => self.can_run(command, frame),
                    _ => true,
                };
                if ready {
                    play.stage = Stage::Pressing {
                        since: t,
                        ran: false,
                    };
                    match step.act {
                        Do::Key(_) => play.key_down = Some(t),
                        _ => play.pressed = Some((play.pointer, t)),
                    }
                } else if t - since > PATIENCE_SECONDS {
                    self.next_step(play, t);
                }
            }
            Stage::Pressing { since, ran } => {
                if !ran && t - since >= PRESS_SECONDS {
                    match step.act {
                        Do::Press(target) => self.press_target(ctx, frame, target),
                        Do::Key(command) => self.run(command, ctx, frame),
                        _ => {}
                    }
                    play.stage = Stage::Pressing { since, ran: true };
                } else if ran {
                    play.stage = Stage::Settling { since: t };
                }
            }
            Stage::Settling { since } => {
                if !self.results_stale() || t - since > PATIENCE_SECONDS {
                    play.stage = Stage::Holding {
                        until: t + step.hold_seconds,
                    };
                }
            }
            Stage::Holding { until } => {
                if t >= until {
                    self.next_step(play, t);
                }
            }
            Stage::Turning { since, yaw } => {
                let k = ease((t - since) / TURN_SECONDS);
                self.camera.yaw = yaw + std::f32::consts::TAU * k as f32;
                let swing = 0.36 * view.width() * (k as f32 * std::f32::consts::PI).sin();
                play.pointer = self
                    .target(ctx, step, view, play.pointer)
                    .unwrap_or(play.pointer)
                    + egui::vec2(swing, 0.0);
                play.pressed = Some((play.pointer, t));
                if t - since >= TURN_SECONDS {
                    self.camera.yaw = yaw;
                    play.stage = Stage::Holding {
                        until: t + step.hold_seconds,
                    };
                }
            }
            Stage::Zooming { since, start } => {
                let k = ((t - since) / ZOOM_SECONDS).clamp(0.0, 1.0);
                let scroll = ZOOM_SCROLL * (ease(k * 2.0) - ease(k * 2.0 - 1.0)) as f32;
                let off = play.pointer - view.center();
                self.camera = start;
                self.camera
                    .zoom_at(scroll, off.x, off.y, view.width().min(view.height()));
                if k >= 1.0 {
                    self.camera = start;
                    play.stage = Stage::Holding {
                        until: t + step.hold_seconds,
                    };
                }
            }
            Stage::Sliding { since, from } => {
                let Do::Slide(target, to) = step.act else {
                    return;
                };
                let k = ease((t - since) / SLIDE_SECONDS) as f32;
                let value = from + (to - from) * k;
                self.set_slider(target, value);
                if let Some(marked) = spot(ctx, target) {
                    play.pointer = handle_at(marked.rect, value);
                }
                play.pressed = Some((play.pointer, t));
                if t - since >= SLIDE_SECONDS {
                    self.set_slider(target, to);
                    play.stage = Stage::Holding {
                        until: t + step.hold_seconds,
                    };
                }
            }
        }
    }
}

fn step_target(step: Step) -> Option<Target> {
    match step.act {
        Do::Press(target) | Do::Point(target) | Do::Slide(target, _) => Some(target),
        Do::Key(_) | Do::Turn | Do::Zoom => None,
    }
}

const OVERLAY: &str = "demo_overlay";

const EXAMPLE_FAILED: &str = "The example could not be opened, so the demo did not start.";

fn block_presses_under(ui: &mut egui::Ui, rect: Rect) {
    ui.allocate_rect(rect, egui::Sense::hover());
}

fn layer(ctx: &egui::Context) -> egui::Painter {
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new(OVERLAY),
    ))
}

#[derive(Clone, Copy, Debug)]
struct Progress {
    step: usize,
    of: usize,
    paused: bool,
}

const CAPTION_LIFT: f32 = 84.0;
const CAPTION_WIDTH: f32 = 540.0;
const CAPTION_PAD: f32 = 12.0;
const CAPTION_FOOT: f32 = 31.0;
const BUTTON_WIDTH: f32 = 49.0;

fn paint_caption(
    ctx: &egui::Context,
    view: Rect,
    text: &str,
    foot: &str,
    buttons: usize,
    progress: Option<Progress>,
    chip: Option<&str>,
) -> Rect {
    let painter = layer(ctx);
    let width = (view.width() - 24.0).clamp(160.0, CAPTION_WIDTH);
    let font = egui::FontId::proportional(15.0);
    let small = egui::FontId::proportional(12.0);
    let chip = chip.map(|keys| {
        painter.layout_no_wrap(
            format!("Key {keys}"),
            small.clone(),
            Color32::from_gray(225),
        )
    });
    let chip_width = chip.as_ref().map_or(0.0, |c| c.size().x + 18.0);
    let body = painter.layout(
        text.to_string(),
        font,
        Color32::WHITE,
        width - 2.0 * CAPTION_PAD - chip_width,
    );
    let paused = progress.is_some_and(|p| p.paused);
    let foot_colour = if paused {
        MARK_COLOUR
    } else {
        Color32::from_gray(190)
    };
    let bars = if paused { 14.0 } else { 0.0 };
    let foot = painter.layout(
        foot.to_string(),
        small,
        foot_colour,
        (width - 2.0 * CAPTION_PAD - BUTTON_WIDTH * buttons as f32 - bars).max(60.0),
    );
    let foot_height = foot.size().y.max(CAPTION_FOOT - 9.0);
    let height = 10.0 + body.size().y + 8.0 + foot_height + 9.0;
    let rect = Rect::from_min_size(
        Pos2::new(
            view.center().x - width / 2.0,
            (view.bottom() - CAPTION_LIFT - height).max(view.top() + 4.0),
        ),
        egui::vec2(width, height),
    );
    painter.rect(
        rect,
        8.0,
        Color32::from_rgba_unmultiplied(20, 22, 26, 235),
        egui::Stroke::new(1.0, Color32::from_gray(90)),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        rect.min + egui::vec2(CAPTION_PAD, 10.0),
        body.clone(),
        Color32::WHITE,
    );
    if let Some(chip) = chip {
        let at = Rect::from_min_size(
            Pos2::new(
                rect.right() - CAPTION_PAD - chip.size().x - 12.0,
                rect.top() + 9.0,
            ),
            chip.size() + egui::vec2(12.0, 6.0),
        );
        painter.rect(
            at,
            4.0,
            Color32::from_gray(55),
            egui::Stroke::new(1.0, Color32::from_gray(120)),
            egui::StrokeKind::Inside,
        );
        painter.galley(at.min + egui::vec2(6.0, 3.0), chip, Color32::from_gray(225));
    }
    let row = Rect::from_min_max(
        Pos2::new(rect.left() + CAPTION_PAD, rect.bottom() - 9.0 - foot_height),
        Pos2::new(rect.right() - CAPTION_PAD, rect.bottom() - 9.0),
    );
    let foot_at = Pos2::new(row.left() + bars, row.center().y - foot.size().y / 2.0);
    if paused {
        for x in [0.0, 5.0] {
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(row.left() + x, row.center().y - 5.0),
                    egui::vec2(3.0, 10.0),
                ),
                0.5,
                MARK_COLOUR,
            );
        }
    }
    painter.galley(foot_at, foot, foot_colour);
    if let Some(p) = progress {
        let track = Rect::from_min_max(
            Pos2::new(rect.left() + 8.0, rect.bottom() - 5.0),
            Pos2::new(rect.right() - 8.0, rect.bottom() - 3.0),
        );
        painter.rect_filled(track, 1.0, Color32::from_gray(60));
        let done = p.step as f32 / p.of.max(1) as f32;
        let mut filled = track;
        filled.set_right(track.left() + track.width() * done);
        let colour = if p.paused {
            Color32::from_gray(130)
        } else {
            MARK_COLOUR.gamma_multiply(0.85)
        };
        painter.rect_filled(filled, 1.0, colour);
    }
    rect
}

fn paint_key(ctx: &egui::Context, caption: Rect, keys: &str, down: bool) {
    let painter = layer(ctx);
    let text = painter.layout_no_wrap(
        keys.to_string(),
        egui::FontId::proportional(20.0),
        Color32::WHITE,
    );
    let size = egui::vec2((text.size().x + 28.0).max(48.0), 44.0);
    let sink = if down { 3.0 } else { 0.0 };
    let base = Rect::from_center_size(
        Pos2::new(caption.center().x, caption.top() - 14.0 - size.y / 2.0),
        size,
    );
    painter.rect_filled(
        base.translate(egui::vec2(0.0, 4.0)),
        7.0,
        Color32::from_gray(25),
    );
    let top = base.translate(egui::vec2(0.0, sink));
    let stroke = if down {
        egui::Stroke::new(2.0, MARK_COLOUR)
    } else {
        egui::Stroke::new(1.0, Color32::from_gray(140))
    };
    painter.rect(
        top,
        7.0,
        Color32::from_gray(if down { 70 } else { 55 }),
        stroke,
        egui::StrokeKind::Inside,
    );
    painter.galley(top.center() - text.size() / 2.0, text, Color32::WHITE);
}

fn paint_wheel(ctx: &egui::Context, pointer: Pos2, k: f32) {
    let painter = layer(ctx);
    let body = Rect::from_min_size(pointer + egui::vec2(18.0, 6.0), egui::vec2(16.0, 24.0));
    painter.rect(
        body,
        8.0,
        Color32::from_rgba_unmultiplied(20, 22, 26, 220),
        egui::Stroke::new(1.5, Color32::WHITE),
        egui::StrokeKind::Inside,
    );
    let phase = (k * 6.0).fract();
    let y = if k < 0.5 { 1.0 - phase } else { phase };
    let at = Pos2::new(body.center().x, body.top() + 5.0 + y * 8.0);
    painter.line_segment(
        [at, at + egui::vec2(0.0, 4.0)],
        egui::Stroke::new(2.0, MARK_COLOUR),
    );
}

fn paint_pointer(ctx: &egui::Context, play: &Play, t: f64) {
    let painter = layer(ctx);
    if let Some((at, since)) = play.pressed {
        let k = ((t - since) / RIPPLE_SECONDS) as f32;
        if (0.0..1.0).contains(&k) {
            let alpha = ((1.0 - k) * 180.0) as u8;
            painter.circle_stroke(
                at,
                8.0 + 22.0 * k,
                egui::Stroke::new(
                    2.5,
                    Color32::from_rgba_unmultiplied(
                        MARK_COLOUR.r(),
                        MARK_COLOUR.g(),
                        MARK_COLOUR.b(),
                        alpha,
                    ),
                ),
            );
        }
    }
    let tip = play.pointer;
    let at = |x: f32, y: f32| tip + egui::vec2(x, y);
    painter.line_segment(
        [at(4.5, 11.0), at(8.5, 19.0)],
        egui::Stroke::new(4.0, Color32::BLACK),
    );
    painter.add(egui::Shape::convex_polygon(
        vec![at(0.0, 0.0), at(0.0, 17.0), at(12.4, 12.3)],
        Color32::BLACK,
        egui::Stroke::new(2.0, Color32::BLACK),
    ));
    painter.line_segment(
        [at(5.0, 12.0), at(8.5, 18.2)],
        egui::Stroke::new(2.0, Color32::WHITE),
    );
    painter.add(egui::Shape::convex_polygon(
        vec![at(1.6, 3.6), at(1.6, 13.4), at(8.8, 10.8)],
        Color32::WHITE,
        egui::Stroke::NONE,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera_menu(ctx: &egui::Context) -> (egui::Id, bool) {
        let mut drawn = (egui::Id::NULL, false);
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let menu = ui.menu_button("Camera", |_| {});
            mark(&menu.response, Target::CameraMenu);
            drawn = (menu.response.id, menu.inner.is_some());
        });
        drawn
    }

    #[test]
    fn captions_name_the_surfaces_only_as_1_and_2() {
        for step in SCRIPT {
            let rest = step.caption.replace("{1}", "").replace("{2}", "");
            assert!(!rest.contains(['{', '}']), "{}", step.caption);
        }
    }

    #[test]
    fn the_tour_opens_the_menu_of_the_camera_button() {
        let ctx = egui::Context::default();
        let (button, open) = camera_menu(&ctx);
        assert!(!open);
        let popup = spot(&ctx, Target::CameraMenu).expect("marked").popup;
        assert_eq!(popup, button.with("popup"));
        egui::Popup::open_id(&ctx, popup);
        let (_, open) = camera_menu(&ctx);
        assert!(open);
    }
}
