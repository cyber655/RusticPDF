//! The look of the interface: flat surfaces in black and white, red for what is
//! selected on a page, one font and one set of icons, in light and dark.

use eframe::egui::{
    self, Align2, Atom, Button, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak,
    Frame, IntoAtoms, Margin, Pos2, Rect, Response, RichText, Role, Sense, Shadow, Stroke, StrokeKind, Style, TextStyle,
    Theme, Ui, Vec2, WidgetInfo, epaint::text::VariationCoords, vec2,
};
use std::ops::RangeInclusive;
use std::sync::Arc;

/// For what is selected on a page, so that it differs from the black lines and
/// boxes there. Pages are white in the dark mode, too.
pub const ACCENT: Color32 = Color32::from_rgb(217, 45, 42);
/// Height of buttons and fields.
pub const HEIGHT: f32 = 28.0;
const RADIUS: u8 = 7;
const ICON: f32 = 17.0;

/// Places in `assets/fonts/Phosphor.ttf`, which only contains these icons.
pub mod icons {
    pub const OPEN: char = '\u{e256}';
    pub const SAVE: char = '\u{e248}';
    pub const PRINT: char = '\u{e3dc}';
    pub const PLUS: char = '\u{e3d4}';
    pub const MINUS: char = '\u{e32a}';
    pub const UNDO: char = '\u{e08a}';
    pub const REDO: char = '\u{e08c}';
    pub const HISTORY: char = '\u{e1a0}';
    pub const FIT: char = '\u{eb06}';
    pub const DOWN: char = '\u{e136}';
    pub const DELETE: char = '\u{e4a6}';
    pub const ADD_PDF: char = '\u{e702}';
    pub const ADD_PAGE: char = '\u{e236}';
    pub const TEXT: char = '\u{e48a}';
    pub const PICTURE: char = '\u{e2ca}';
    pub const WARNING: char = '\u{e4e2}';
    pub const INFO: char = '\u{e2ce}';
}

/// Colors that egui has no place for.
#[derive(Clone, Copy)]
pub struct Palette {
    /// Behind the pages.
    pub desk: Color32,
    /// Toolbar and panels.
    pub surface: Color32,
    /// Fields and buttons.
    pub field: Color32,
    pub field_hovered: Color32,
    pub field_pressed: Color32,
    /// Lines between surfaces, and around pages.
    pub line: Color32,
    pub page_border: Color32,
    text: Color32,
    pub strong: Color32,
    pub weak: Color32,
    /// The button that matters most, and what is chosen in the interface.
    pub primary: Color32,
    primary_hovered: Color32,
    primary_pressed: Color32,
    pub on_primary: Color32,
    /// Something that is switched on or selected.
    pub tint: Color32,
    pub on_tint: Color32,
    pub danger: Color32,
    /// Messages on top of everything else.
    pub toast: Color32,
}

const LIGHT: Palette = Palette {
    desk: Color32::from_rgb(235, 235, 237),
    surface: Color32::from_rgb(255, 255, 255),
    field: Color32::from_rgb(243, 243, 244),
    field_hovered: Color32::from_rgb(233, 233, 235),
    field_pressed: Color32::from_rgb(222, 222, 225),
    line: Color32::from_rgb(228, 228, 231),
    page_border: Color32::from_rgb(212, 212, 216),
    text: Color32::from_rgb(56, 56, 61),
    strong: Color32::from_rgb(20, 20, 22),
    weak: Color32::from_rgb(110, 110, 118),
    primary: Color32::from_rgb(24, 24, 27),
    primary_hovered: Color32::from_rgb(58, 58, 63),
    primary_pressed: Color32::from_rgb(82, 82, 89),
    on_primary: Color32::from_rgb(255, 255, 255),
    tint: Color32::from_rgb(228, 228, 231),
    on_tint: Color32::from_rgb(20, 20, 22),
    danger: Color32::from_rgb(200, 38, 42),
    toast: Color32::from_rgb(32, 32, 35),
};

const DARK: Palette = Palette {
    desk: Color32::from_rgb(17, 17, 18),
    surface: Color32::from_rgb(29, 29, 31),
    field: Color32::from_rgb(43, 43, 46),
    field_hovered: Color32::from_rgb(55, 55, 59),
    field_pressed: Color32::from_rgb(68, 68, 73),
    line: Color32::from_rgb(46, 46, 49),
    page_border: Color32::from_rgb(46, 46, 49),
    text: Color32::from_rgb(214, 214, 218),
    strong: Color32::from_rgb(255, 255, 255),
    weak: Color32::from_rgb(152, 152, 160),
    primary: Color32::from_rgb(242, 242, 244),
    primary_hovered: Color32::from_rgb(218, 218, 222),
    primary_pressed: Color32::from_rgb(192, 192, 198),
    on_primary: Color32::from_rgb(20, 20, 22),
    tint: Color32::from_rgb(66, 66, 71),
    on_tint: Color32::from_rgb(255, 255, 255),
    danger: Color32::from_rgb(255, 122, 122),
    toast: Color32::from_rgb(68, 68, 73),
};

pub fn palette(ui: &Ui) -> &'static Palette {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

pub fn install(ctx: &Context) {
    ctx.set_fonts(fonts());
    ctx.style_mut_of(Theme::Light, |s| apply(s, &LIGHT));
    ctx.style_mut_of(Theme::Dark, |s| apply(s, &DARK));
}

fn icon_family() -> FontFamily {
    FontFamily::Name("icons".into())
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

/// Figtree with letters that fit the pixels of the screen, which makes them
/// sharper. Its table "prep" does nothing, but egui takes it for instructions
/// how to do that, and then leaves it to them. Renamed, the table is ignored.
fn figtree() -> Vec<u8> {
    let mut font = include_bytes!("../../assets/fonts/Figtree.ttf").to_vec();
    let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
    for entry in font[12..].as_chunks_mut::<16>().0.iter_mut().take(tables) {
        if entry.starts_with(b"prep") {
            // Still in alphabetical order.
            entry[..4].copy_from_slice(b"prez");
        }
    }
    font
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    // Letters that are missing here still come from the fonts of egui.
    let others = fonts.families[&FontFamily::Proportional].clone();
    let weights = [
        (FontFamily::Proportional, 450.0),
        (FontFamily::Name("medium".into()), 530.0),
        (FontFamily::Name("semibold".into()), 640.0),
    ];
    for (family, weight) in weights {
        let name = format!("Figtree {weight}");
        let mut font = FontData::from_owned(figtree());
        font.tweak = FontTweak { coords: VariationCoords::new([(b"wght", weight)]), ..Default::default() };
        fonts.font_data.insert(name.clone(), Arc::new(font));
        fonts.families.insert(family, [vec![name], others.clone()].concat());
    }
    let icons = FontData::from_static(include_bytes!("../../assets/fonts/Phosphor.ttf"));
    fonts.font_data.insert("Phosphor".into(), Arc::new(icons));
    fonts.families.insert(icon_family(), vec!["Phosphor".into()]);
    fonts
}

fn apply(style: &mut Style, p: &Palette) {
    let radius = CornerRadius::same(RADIUS);
    style.text_styles.insert(TextStyle::Body, FontId::proportional(13.5));
    style.text_styles.insert(TextStyle::Button, medium(13.5));
    style.text_styles.insert(TextStyle::Heading, semibold(16.0));
    style.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));

    let s = &mut style.spacing;
    s.button_padding = vec2(10.0, 5.0);
    s.item_spacing = vec2(8.0, 7.0);
    s.interact_size.y = HEIGHT;
    s.icon_width = 16.0;
    s.icon_width_inner = 10.0;
    s.icon_spacing = 6.0;
    s.menu_margin = Margin::same(6);
    // The shadow at scroll edges would tint the page.
    s.scroll.fade.strength = 0.0;
    s.scroll.active_handle_opacity = 0.35;
    s.scroll.interact_handle_opacity = 0.6;

    let v = &mut style.visuals;
    v.panel_fill = p.surface;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(11);
    let shade = if v.dark_mode { 110 } else { 36 };
    v.popup_shadow = Shadow { offset: [0, 6], blur: 22, spread: 0, color: Color32::from_black_alpha(shade) };
    v.window_shadow = Shadow { offset: [0, 14], blur: 44, spread: 0, color: Color32::from_black_alpha(shade) };
    v.extreme_bg_color = p.field;
    v.faint_bg_color = p.field;
    v.weak_text_color = Some(p.weak);
    v.hyperlink_color = p.on_tint;
    v.error_fg_color = p.danger;
    v.selection.bg_fill = p.tint;
    v.selection.stroke = Stroke::new(1.0, p.on_tint);
    v.text_cursor.stroke.color = p.primary;
    v.disabled_alpha = 0.38;

    let w = &mut v.widgets;
    let states = [
        (&mut w.noninteractive, p.surface, p.text),
        (&mut w.inactive, p.field, p.text),
        (&mut w.hovered, p.field_hovered, p.strong),
        (&mut w.active, p.field_pressed, p.strong),
        (&mut w.open, p.field_hovered, p.strong),
    ];
    for (state, fill, text) in states {
        (state.bg_fill, state.weak_bg_fill) = (fill, fill);
        state.fg_stroke = Stroke::new(1.5, text);
        state.bg_stroke = Stroke::NONE;
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
}

/// Entries of a menu as large as buttons, and without a background of their own.
pub fn menu_style(style: &mut Style) {
    egui::menu::menu_style(style);
    style.spacing.button_padding = vec2(9.0, 5.0);
    style.spacing.item_spacing.y = 2.0;
}

/// A menu that opens below a button.
pub fn menu(button: &Response) -> egui::Popup<'_> {
    egui::Popup::menu(button).style(menu_style).gap(6.0)
}

/// A menu under the pointer after a right-click.
pub fn context_menu(r: &Response) -> egui::Popup<'_> {
    egui::Popup::context_menu(r).style(menu_style)
}

pub fn title(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(semibold(size))
}

/// An icon in the color of the text beside it.
pub fn icon<'a>(icon: char) -> Atom<'a> {
    Atom::paint(Vec2::splat(ICON), move |ui, args| paint_icon(ui, args.rect, icon, ICON, args.fallback_text_color))
}

pub fn paint_icon(ui: &Ui, rect: Rect, icon: char, size: f32, color: Color32) {
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, FontId::new(size, icon_family()), color);
}

/// The icon for handwriting: a line with loops. The font has nothing like it.
pub fn scribble<'a>() -> Atom<'a> {
    Atom::paint(Vec2::splat(ICON), |ui, args| {
        let point = |i: usize| {
            let turn = i as f32 * 0.3;
            args.rect.center() + vec2(-5.5 + 0.7 * turn - 1.8 * turn.sin(), -3.5 * turn.cos())
        };
        ui.painter().line((0..=52).map(point).collect(), Stroke::new(1.3, args.fallback_text_color));
    })
}

/// Icons that the font does not have, as lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sketch {
    Search,
    Up,
    Down,
    Close,
    Line,
    Arrow,
    Frame,
    Link,
    BlackOut,
    Scan,
    Page,
    Book,
}

impl Sketch {
    /// Lines in a square from -1 to 1, y down.
    fn lines(self) -> Vec<Vec<(f32, f32)>> {
        let circle = |x: f32, y: f32, radius: f32| {
            let point = |i: usize| (i as f32 / 24.0 * std::f32::consts::TAU).sin_cos();
            (0..=24).map(point).map(|(sin, cos)| (x + radius * cos, y + radius * sin)).collect()
        };
        match self {
            Sketch::Search => vec![circle(-0.18, -0.18, 0.55), vec![(0.22, 0.22), (0.75, 0.75)]],
            Sketch::Up => vec![vec![(-0.6, 0.3), (0.0, -0.3), (0.6, 0.3)]],
            Sketch::Down => vec![vec![(-0.6, -0.3), (0.0, 0.3), (0.6, -0.3)]],
            Sketch::Line => vec![vec![(-0.65, 0.65), (0.65, -0.65)]],
            Sketch::Arrow => vec![vec![(-0.65, 0.65), (0.65, -0.65)], vec![(-0.1, -0.65), (0.65, -0.65), (0.65, 0.1)]],
            Sketch::Frame => vec![vec![(-0.7, -0.55), (0.7, -0.55), (0.7, 0.55), (-0.7, 0.55), (-0.7, -0.55)]],
            // Two links of a chain, from the lower left to the upper right.
            Sketch::Link => {
                let turn = |(x, y): (f32, f32)| {
                    ((x + y) * std::f32::consts::FRAC_1_SQRT_2, (y - x) * std::f32::consts::FRAC_1_SQRT_2)
                };
                let half = |side: f32| {
                    let round = |i: usize| {
                        let (sin, cos) = (i as f32 / 12.0 * std::f32::consts::PI).sin_cos();
                        (side * (0.45 + 0.32 * sin), -0.32 * cos)
                    };
                    let (start, end) = ((side * 0.15, -0.32), (side * 0.15, 0.32));
                    std::iter::once(start).chain((0..=12).map(round)).chain([end]).map(turn).collect()
                };
                vec![half(-1.0), half(1.0), vec![turn((-0.3, 0.0)), turn((0.3, 0.0))]]
            }
            // Lines so close that they are an area.
            Sketch::BlackOut => (-3..=3).map(|i| vec![(-0.75, i as f32 * 0.13), (0.75, i as f32 * 0.13)]).collect(),
            // The corners of a page with lines of text.
            Sketch::Scan => {
                let corner = |x: f32, y: f32| vec![(0.4 * x, 0.75 * y), (0.75 * x, 0.75 * y), (0.75 * x, 0.4 * y)];
                let line = |y: f32, to: f32| vec![(-0.4, y), (to, y)];
                vec![corner(-1.0, -1.0), corner(1.0, -1.0), corner(-1.0, 1.0), corner(1.0, 1.0), line(-0.2, 0.4), line(0.2, 0.15)]
            }
            // The upper right corner is folded.
            Sketch::Page => {
                let outline = vec![(0.15, -0.8), (0.55, -0.4), (0.55, 0.8), (-0.55, 0.8), (-0.55, -0.8), (0.15, -0.8)];
                vec![outline, vec![(0.15, -0.8), (0.15, -0.4), (0.55, -0.4)]]
            }
            // Open, with the fold in the middle.
            Sketch::Book => {
                let side = |x: f32| {
                    vec![(0.0, -0.45), (0.35 * x, -0.65), (0.85 * x, -0.65), (0.85 * x, 0.5), (0.35 * x, 0.5), (0.0, 0.7)]
                };
                vec![side(-1.0), side(1.0), vec![(0.0, -0.45), (0.0, 0.7)]]
            }
            Sketch::Close => vec![vec![(-0.5, -0.5), (0.5, 0.5)], vec![(-0.5, 0.5), (0.5, -0.5)]],
        }
    }
}

pub fn sketch<'a>(sketch: Sketch) -> Atom<'a> {
    Atom::paint(Vec2::splat(ICON), move |ui, args| {
        paint_sketch(ui, args.rect.center(), sketch, ICON, args.fallback_text_color);
    })
}

pub fn paint_sketch(ui: &Ui, center: Pos2, sketch: Sketch, size: f32, color: Color32) {
    let place = |(x, y): (f32, f32)| center + vec2(x, y) * (size / 2.0);
    for line in sketch.lines() {
        let points = line.into_iter().map(place).collect();
        ui.painter().line(points, Stroke::new(1.4, color));
    }
}

/// A quiet button with only a sketch. Screen readers get the name.
pub fn sketch_button(ui: &mut Ui, enabled: bool, symbol: Sketch, name: &str) -> Response {
    icon_only(ui, enabled, quiet(sketch(symbol)), name)
}

/// A check mark in a filled circle: something is as it should be.
pub fn check_mark(ui: &mut Ui, circle: Color32, mark: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 8.0, circle);
    let points = [vec2(-3.5, 0.3), vec2(-1.1, 2.7), vec2(3.6, -2.4)].map(|v| rect.center() + v);
    ui.painter().line(points.to_vec(), Stroke::new(1.7, mark));
}

/// A button that is flat until the pointer is over it.
pub fn quiet<'a>(atoms: impl IntoAtoms<'a>) -> Button<'a> {
    Button::new(atoms).frame_when_inactive(false)
}

/// A quiet button with only an icon. Screen readers get the name.
pub fn icon_button(ui: &mut Ui, enabled: bool, symbol: char, name: &str) -> Response {
    icon_only(ui, enabled, quiet(icon(symbol)), name)
}

/// Adds a button without text as a square. Screen readers get the name.
pub fn icon_only(ui: &mut Ui, enabled: bool, button: Button<'_>, name: &str) -> Response {
    let r = ui.add_enabled_ui(enabled, |ui| {
        ui.spacing_mut().button_padding.x = (HEIGHT - ICON) / 2.0;
        ui.add(button)
    });
    named(r.inner, name)
}

fn named(r: Response, name: &str) -> Response {
    r.widget_info(|| WidgetInfo::labeled(Role::Button, r.enabled(), name));
    r
}

/// The button that most people want next.
pub fn primary(ui: &mut Ui, text: &str) -> Response {
    let p = palette(ui);
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for (state, fill) in [
            (&mut widgets.inactive, p.primary),
            (&mut widgets.hovered, p.primary_hovered),
            (&mut widgets.active, p.primary_pressed),
        ] {
            state.weak_bg_fill = fill;
            state.fg_stroke.color = p.on_primary;
        }
        ui.spacing_mut().button_padding.x = 14.0;
        ui.button(text)
    })
    .inner
}

/// A button for something that takes away what is selected.
pub fn danger(ui: &mut Ui, text: &str) -> Response {
    let color = palette(ui).danger;
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active] {
            state.fg_stroke.color = color;
        }
        let size = vec2(ui.available_width(), HEIGHT);
        ui.add_sized(size, Button::new((icon(icons::DELETE), text)))
    })
    .inner
}

/// A checkbox that is filled with the main color while it is on.
pub fn checkbox(ui: &mut Ui, on: &mut bool, text: &str) -> Response {
    let p = palette(ui);
    let label = RichText::new(text).color(p.text);
    ui.scope(|ui| {
        if *on {
            let widgets = &mut ui.visuals_mut().widgets;
            for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active] {
                state.bg_fill = p.primary;
                state.fg_stroke.color = p.on_primary;
            }
        }
        ui.checkbox(on, label)
    })
    .inner
}

/// Several small buttons that share one background. Returns the one clicked.
pub fn segments(ui: &mut Ui, names: &[&str], selected: Option<usize>) -> Option<usize> {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
    let p = palette(ui);
    ui.painter().rect_filled(rect, RADIUS, p.field);
    let width = rect.width() / names.len() as f32;
    let mut clicked = None;
    for (i, name) in names.iter().enumerate() {
        let left = rect.left() + i as f32 * width;
        let part = Rect::from_min_size(egui::pos2(left, rect.top()), vec2(width, HEIGHT));
        if i > 0 && selected != Some(i) && selected != Some(i - 1) {
            ui.painter().vline(left, part.shrink(8.0).y_range(), (1.0, p.field_pressed));
        }
        let mut button = quiet(*name).corner_radius(RADIUS - 2);
        if selected == Some(i) {
            button = button.selected(true).frame_when_inactive(true);
        }
        let mut inside = ui.new_child(egui::UiBuilder::new().id_salt(("segment", i)).max_rect(part.shrink(2.0)));
        inside.spacing_mut().button_padding.x = 0.0;
        inside.spacing_mut().interact_size.y = HEIGHT - 4.0;
        if inside.add_sized(part.shrink(2.0).size(), button).clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// A slider right below some [`segments`], for what is between them. Its handle is below the
/// first one at 0, and below the next one after so many `steps`.
pub fn slider_below(ui: &mut Ui, segments: u8, steps: u8, value: &mut u8) -> Response {
    const THICKNESS: f32 = 18.0;
    // The middle of the handle stops this far from the ends, see `SliderGeometry::handle_radius`.
    const END: f32 = THICKNESS / 2.5;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), THICKNESS), Sense::hover());
    let segment = rect.width() / f32::from(segments);
    let rail = rect.shrink2(vec2(segment / 2.0 - END, 0.0));
    let mut inside = ui.new_child(egui::UiBuilder::new().id_salt("slider").max_rect(rail));
    let spacing = inside.spacing_mut();
    spacing.interact_size.y = THICKNESS;
    spacing.slider_width = rail.width();
    spacing.slider_rail_height = 4.0;
    // The rail has the same color as the handle.
    inside.visuals_mut().widgets.inactive.bg_fill = palette(ui).field_pressed;
    let slider = egui::Slider::new(value, 0..=(segments - 1) * steps);
    inside.add(slider.show_value(false).handle_shape(egui::style::HandleShape::Circle))
}

/// A slider for percents, with the number beside it. That can also be typed.
pub fn percent_slider(ui: &mut Ui, name: &str, value: &mut u8, range: RangeInclusive<u8>) -> Response {
    // Enough for "100 %". If the number got wider or narrower, a window in the middle of the
    // screen would, too, and the slider would move away from the pointer that drags it.
    const NUMBER: f32 = 60.0;
    let rail = palette(ui).field_pressed;
    ui.scope(|ui| {
        // The rail has the same color as the handle.
        ui.visuals_mut().widgets.inactive.bg_fill = rail;
        ui.spacing_mut().slider_rail_height = 4.0;
        ui.spacing_mut().slider_width = 170.0;
        ui.spacing_mut().interact_size.x = NUMBER;
        let slider = egui::Slider::new(value, range).suffix(" %").text(name).update_while_editing(false);
        ui.add(slider.handle_shape(egui::style::HandleShape::Circle))
    })
    .inner
}

/// Background of a field, and its outline while it has the keyboard focus.
pub fn paint_field(ui: &Ui, rect: Rect) {
    let p = palette(ui);
    let fill = if ui.rect_contains_pointer(rect) { p.field_hovered } else { p.field };
    ui.painter().rect_filled(rect, RADIUS, fill);
}

pub fn paint_focus(ui: &Ui, rect: Rect) {
    ui.painter().rect_stroke(rect, RADIUS, (1.5, palette(ui).primary), StrokeKind::Inside);
}

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Left,
    Right,
}

/// Folds the panel at one side of the window away or back. The icon shows the
/// window, with that side filled while the panel is open.
pub fn fold_button(ui: &mut Ui, side: Side, is_open: bool, tip: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(HEIGHT), Sense::click());
    let state = *ui.style().interact(&r);
    if r.hovered() || r.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect, RADIUS, state.weak_bg_fill);
    }
    let color = if r.hovered() { state.fg_stroke.color } else { palette(ui).weak };
    let window = Rect::from_center_size(rect.center(), vec2(16.0, 13.0));
    let mut bar = window;
    match side {
        Side::Left => bar.max.x = window.left() + 6.0,
        Side::Right => bar.min.x = window.right() - 6.0,
    }
    if is_open {
        ui.painter().rect_filled(bar, 3, color.gamma_multiply(0.35));
    }
    let edge = if side == Side::Left { bar.right() } else { bar.left() };
    ui.painter().vline(edge, window.y_range(), (1.3, color));
    ui.painter().rect_stroke(window, 3, (1.3, color), StrokeKind::Inside);
    named(r.on_hover_text(tip), tip)
}

/// Around the contents of a dialog.
pub fn dialog(ctx: &Context) -> Frame {
    let style = ctx.global_style();
    Frame::window(&style).inner_margin(Margin::same(22))
}

/// Around a message at the bottom of the window. What is in it is white.
pub fn toast(fill: Color32) -> Frame {
    Frame::new().fill(fill).corner_radius(10).inner_margin(Margin::symmetric(14, 10))
}

/// A row in the middle of the available width. Its width is only known after it
/// has been drawn once.
pub fn centered_row(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) {
    let id = ui.scope_id().with(name);
    let known: Option<f32> = ui.data(|d| d.get_temp(id));
    let left = (ui.available_width() - known.unwrap_or(0.0)) / 2.0;
    let r = ui.allocate_ui_with_layout(
        vec2(ui.available_width(), HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add_space(left.max(0.0));
            ui.scope(add).response.rect.width()
        },
    );
    if known != Some(r.inner) {
        ui.data_mut(|d| d.insert_temp(id, r.inner));
        ui.ctx().request_discard("the width of a row is known now");
    }
}
