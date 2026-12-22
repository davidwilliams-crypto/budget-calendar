//! Design tokens (colour roles, type scale, spacing) and egui style setup.
//!
//! The stock look is "Tideline" (docs/ux.md, "Visual system"): the balance is drawn as a water level. Its
//! colours come from the app's own icon: harbour navy for ink and actions, sea green for money in and the
//! water, and the one amber square for today. Red is kept for trouble, so ordinary bills are ink.
//!
//! Colours come from the user's `.budgetrc` palette. A colour that still has its stock value
//! (light or dark default) is replaced by the Tideline tone of the same role; a colour the user
//! changed is honoured as-is, with a readable foreground derived from its luminance.

use budget_core::config::{Colors, Theme};
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Shadow, Stroke, StrokeKind, TextStyle, Vec2};
use std::cell::RefCell;

/// Keep Tab on the actions inside a menu. A focusable popup background traps
/// keyboard users on a blank target and swallows Enter before it reaches an item.
pub fn menu(ui: &mut egui::Ui, label: impl Into<egui::WidgetText>, contents: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let button = quiet_button(ui, egui::Button::new(label.into()));
    egui::Popup::menu(&button).sense(egui::Sense::hover()).show(contents);
    button
}

/// A button that is only its label until the pointer or the keyboard reaches it: menus and the month controls.
pub fn quiet_button(ui: &mut egui::Ui, button: egui::Button) -> egui::Response {
    ui.scope(|ui| {
        let visuals = &mut ui.style_mut().visuals;
        let ink = visuals.widgets.inactive.fg_stroke.color;
        let page = visuals.panel_fill;
        let ring = visuals.selection.stroke;
        let w = &mut visuals.widgets;
        (w.inactive.weak_bg_fill, w.inactive.bg_stroke) = (Color32::TRANSPARENT, Stroke::NONE);
        for (state, k) in [(&mut w.hovered, 0.08), (&mut w.active, 0.14), (&mut w.open, 0.08)] {
            (state.weak_bg_fill, state.bg_stroke) = (tint(page, ink, k), Stroke::NONE);
        }
        let response = ui.add(button);
        if response.has_focus() { ui.painter().rect_stroke(response.rect, RADIUS_BUTTON, ring, StrokeKind::Inside); }
        response
    }).inner
}
use std::collections::HashMap;
use std::sync::Arc;

/// Height of every single-line field and the controls beside it.
pub const CONTROL: f32 = 34.0;

/// A form's text field: the same height and padding everywhere.
pub fn input(edit: egui::TextEdit<'_>) -> egui::TextEdit<'_> {
    edit.margin(egui::Margin::symmetric(10, 7)).min_size(Vec2::new(0.0, CONTROL)).vertical_align(egui::Align::Center)
}

/// A field's example text: quieter than what someone typed, still readable.
pub fn hint(t: &Tokens, text: &str) -> egui::RichText { egui::RichText::new(text).color(t.text_muted) }

/// A square check box. With the fields' corner radius egui draws a circle, which reads as one choice of several.
pub fn checkbox(ui: &mut egui::Ui, enabled: bool, checked: &mut bool, label: &str) -> egui::Response {
    ui.scope(|ui| {
        let visuals = &mut ui.style_mut().visuals;
        let ink = visuals.widgets.inactive.fg_stroke.color;
        // A menu takes the outline off its buttons, which would leave an empty box invisible.
        let edge = Stroke::new(1.0_f32, tint(visuals.panel_fill, ink, 0.6));
        let w = &mut visuals.widgets;
        for state in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active] {
            state.corner_radius = CornerRadius::same(4);
            state.bg_stroke = edge;
            if *checked { (state.bg_fill, state.bg_stroke, state.fg_stroke) = (ink, Stroke::new(1.0_f32, ink), Stroke::new(2.0_f32, on(ink))); }
        }
        ui.add_enabled(enabled, egui::Checkbox::new(checked, egui::RichText::new(label).color(ink)))
    }).inner
}

/// The groove a row of `segment`s sits in, on a page or card of colour `ground`.
pub fn segment_track(t: &Tokens, ground: Color32) -> egui::Frame {
    egui::Frame::new().fill(tint(ground, t.text, 0.07)).corner_radius(10).inner_margin(3)
}

/// One of a few choices that exclude each other, in a `segment_track`: the chosen one is a raised tile.
pub fn segment(ui: &mut egui::Ui, t: &Tokens, ground: Color32, size: Vec2, label: &str, name: &str, selected: bool, enabled: bool) -> egui::Response {
    let track = tint(ground, t.text, 0.07);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let response = if enabled { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response };
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, enabled, selected, name));
    let hovered = enabled && response.hovered();
    let raised = if t.dark { tint(t.surface, t.text, 0.12) } else { t.surface };
    let fill = if selected { raised } else if hovered { tint(track, t.text, 0.06) } else { track };
    if fill != track { ui.painter().rect_filled(rect, 7, fill); }
    if response.has_focus() { ui.painter().rect_stroke(rect.expand(1.0), 8, Stroke::new(2.0_f32, t.accent), StrokeKind::Outside); }
    let ink = if !enabled { t.text_muted.gamma_multiply(0.6) } else { legible(if selected || hovered { t.text } else { t.text_muted }, fill) };
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, ts(SEMI).resolve(ui.style()), ink);
    response
}

/// A day or month in a picker: plain until pointed at, filled when it is the chosen one, amber when it is now.
pub fn pick_cell(ui: &mut egui::Ui, t: &Tokens, size: Vec2, label: &str, name: &str, selected: bool, now: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, name));
    let fill = if selected { primary_fills(t).0 } else if now { t.today } else if response.hovered() { t.surface_hover } else { t.surface };
    if fill != t.surface { ui.painter().rect_filled(rect, RADIUS_BUTTON, fill); }
    focus_ring(ui, &response, t);
    let font = if selected || now { ts(SEMI) } else { egui::TextStyle::Body };
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, font.resolve(ui.style()), if selected { on(fill) } else { legible(t.text, fill) });
    response
}

/// 8-px spacing scale.
pub const SP1: f32 = 4.0;
pub const SP2: f32 = 8.0;
pub const SP3: f32 = 16.0;
pub const SP4: f32 = 24.0;
/// The large surfaces: the tide panel, the calendar, cards and dialogs.
pub const RADIUS: u8 = 14;
/// Buttons and fields.
pub const RADIUS_BUTTON: u8 = 8;
pub const RADIUS_INPUT: u8 = 8;

/// Named text styles beyond egui's built-ins (see `apply`).
pub const TITLE: &str = "title";
pub const SECTION: &str = "section";
pub const CAPTION: &str = "caption";
pub const DAY: &str = "day";
pub const SEMI: &str = "semi";
pub const ICON: &str = "icon";
/// The wide cut's font family: the month's name and the balances.
pub const WIDE: &str = "wide";

pub fn wide(size: f32) -> FontId { FontId::new(size, FontFamily::Name(WIDE.into())) }

pub fn ts(name: &'static str) -> TextStyle { TextStyle::Name(name.into()) }
pub fn font(ui: &egui::Ui, name: &'static str) -> FontId { ts(name).resolve(ui.style()) }
pub fn rgb(c: u32) -> Color32 { Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8) }
pub fn alpha(c: Color32, a: u8) -> Color32 { Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a) }
/// Opaque tint of `c` over `bg`. egui premultiplies translucent colours in linear space, so a
/// low-alpha fill renders far stronger than intended; blending in gamma space here is predictable.
pub fn tint(bg: Color32, c: Color32, k: f32) -> Color32 { bg.lerp_to_gamma(c, k) }

fn luminance(c: Color32) -> f32 {
    let f = |v: u8| { let v = v as f32 / 255.0; if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}
/// Readable text colour on an arbitrary background.
pub fn on(bg: Color32) -> Color32 {
    let dark = rgb(0x172033);
    let best = if contrast(dark, bg) > contrast(Color32::WHITE, bg) { dark } else { Color32::WHITE };
    if contrast(best, bg) >= AA_TEXT { return best; }
    // Mid-tone fills where neither the soft ink nor white reaches AA: take pure black or white.
    if contrast(Color32::BLACK, bg) > contrast(Color32::WHITE, bg) { Color32::BLACK } else { Color32::WHITE }
}

/// Darkens (light theme) or lightens (dark theme) a fill for hover feedback.
pub fn hover_shade(c: Color32, dark: bool) -> Color32 {
    if dark { c.lerp_to_gamma(Color32::WHITE, 0.12) } else { c.lerp_to_gamma(Color32::BLACK, 0.08) }
}

/// A keyboard-focus ring (2px accent) that every helper button paints, so focus is always visible.
pub fn focus_ring(ui: &egui::Ui, resp: &egui::Response, t: &Tokens) {
    if resp.has_focus() {
        ui.painter().rect_stroke(resp.rect.expand(2.0), 9, Stroke::new(2.0_f32, t.accent), StrokeKind::Outside);
    }
}

/// The same ring drawn inside the response's rectangle, for rows that fill their whole width.
pub fn focus_ring_inside(ui: &egui::Ui, resp: &egui::Response, t: &Tokens) {
    if resp.has_focus() {
        ui.painter().rect_stroke(resp.rect, 4, Stroke::new(2.0_f32, t.accent), StrokeKind::Inside);
    }
}

/// The primary button's (rest, hover, pressed) fills: ink, stepping toward the accent under the pointer.
/// It is never the money colour, so "click me" and "money in" stay apart. A user-chosen accent shades instead.
pub fn primary_fills(t: &Tokens) -> (Color32, Color32, Color32) {
    if t.stock_accent { (t.primary, tint(t.primary, t.accent, 0.45), tint(t.primary, t.accent, 0.7)) }
    else { (t.primary, hover_shade(t.primary, t.dark), hover_shade(hover_shade(t.primary, t.dark), t.dark)) }
}

/// A filled button whose fill changes on hover/press. The fills are set through the widget visuals
/// (not `Button::fill`, which would pin one colour for every state).
fn filled_button(ui: &mut egui::Ui, text: egui::RichText, fills: (Color32, Color32, Color32), t: &Tokens) -> egui::Response {
    let (fill, hover, pressed) = fills;
    let resp = ui.scope(|ui| {
        // `apply` sets an override text colour for every label, and an uncoloured `RichText` takes it
        // (egui bakes it into the galley), which would hide the per-state ink set below.
        ui.style_mut().visuals.override_text_color = None;
        let w = &mut ui.style_mut().visuals.widgets;
        w.inactive.weak_bg_fill = fill;
        w.hovered.weak_bg_fill = hover;
        w.active.weak_bg_fill = pressed;
        // The label takes the ink of the state's own fill: shading the fill toward (or away from) the
        // rest-state ink can drop a custom accent below 4.5:1 on hover, press or keyboard focus.
        w.inactive.fg_stroke.color = on(fill);
        w.hovered.fg_stroke.color = on(hover);
        w.active.fg_stroke.color = on(pressed);
        w.inactive.bg_stroke = Stroke::NONE;
        w.hovered.bg_stroke = Stroke::NONE;
        w.active.bg_stroke = Stroke::NONE;
        ui.add(egui::Button::new(text).corner_radius(RADIUS_BUTTON).min_size(Vec2::new(0.0, 36.0)))
    }).inner;
    focus_ring(ui, &resp, t);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn primary_button(ui: &mut egui::Ui, label: impl Into<String>, t: &Tokens) -> egui::Response {
    filled_button(ui, egui::RichText::new(label.into()).text_style(ts(SEMI)), primary_fills(t), t)
}

/// The way back to the current month, in the colour that marks today on the calendar.
pub fn today_button(ui: &mut egui::Ui, label: impl Into<String>, t: &Tokens) -> egui::Response {
    filled_button(ui, egui::RichText::new(label.into()).text_style(ts(SEMI)), (t.today, hover_shade(t.today, t.dark), hover_shade(hover_shade(t.today, t.dark), t.dark)), t)
}

/// The destructive button's (rest, hover, pressed) fills: a deep red with white text in the
/// stock palette, the user's negative colour otherwise.
pub fn danger_fills(t: &Tokens) -> (Color32, Color32, Color32) {
    let fill = if t.stock_accent { rgb(0xb3261e) } else { t.negative };
    (fill, hover_shade(fill, t.dark), hover_shade(hover_shade(fill, t.dark), t.dark))
}

pub fn secondary_button(ui: &mut egui::Ui, label: impl Into<String>, t: &Tokens) -> egui::Response {
    let enabled = ui.is_enabled();
    // Disabled keeps readable text (muted, not faint) so a greyed "Save changes" is still legible.
    let color = if enabled { t.text } else { t.text_muted };
    let resp = ui.scope(|ui| {
        // Per-state visuals (not `Button::fill`/`stroke`, which pin one look for every state): paper
        // with a hairline, both stepping toward the ink on hover and press.
        let w = &mut ui.style_mut().visuals.widgets;
        w.inactive.weak_bg_fill = t.surface;
        w.hovered.weak_bg_fill = tint(t.surface, t.text, 0.06);
        w.active.weak_bg_fill = tint(t.surface, t.text, 0.12);
        w.inactive.bg_stroke = Stroke::new(1.0_f32, t.border);
        w.hovered.bg_stroke = Stroke::new(1.0_f32, t.border_strong);
        w.active.bg_stroke = Stroke::new(1.0_f32, t.border_strong);
        ui.add(egui::Button::new(egui::RichText::new(label.into()).color(color)).corner_radius(RADIUS_BUTTON).min_size(Vec2::new(0.0, 36.0)))
    }).inner;
    focus_ring(ui, &resp, t);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A secondary button raised to the accent (1px accent stroke, accent SEMI text):
/// used for "Save changes" while there is something to save.
pub fn accent_outline_button(ui: &mut egui::Ui, label: impl Into<String>, t: &Tokens) -> egui::Response {
    let resp = ui.scope(|ui| {
        let w = &mut ui.style_mut().visuals.widgets;
        // Tints stay at 9% or below: the accent label is 4.5:1 on them (10% already fails in the light theme),
        // and a focused button keeps the pressed look.
        w.inactive.weak_bg_fill = tint(t.surface, t.accent, 0.06);
        w.hovered.weak_bg_fill = tint(t.surface, t.accent, 0.08);
        w.active.weak_bg_fill = tint(t.surface, t.accent, 0.09);
        w.inactive.bg_stroke = Stroke::new(1.0_f32, t.accent);
        w.hovered.bg_stroke = Stroke::new(1.0_f32, t.accent);
        w.active.bg_stroke = Stroke::new(1.0_f32, t.accent);
        ui.add(egui::Button::new(egui::RichText::new(label.into()).color(t.accent).text_style(ts(SEMI))).corner_radius(RADIUS_BUTTON).min_size(Vec2::new(0.0, 36.0)))
    }).inner;
    focus_ring(ui, &resp, t);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn danger_button(ui: &mut egui::Ui, label: impl Into<String>, t: &Tokens) -> egui::Response {
    filled_button(ui, egui::RichText::new(label.into()).text_style(ts(SEMI)), danger_fills(t), t)
}

/// A neutral pill (used for the version chip and similar small labels).
pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32, t: &Tokens) {
    egui::Frame::new().fill(tint(t.surface, color, if t.dark { 0.18 } else { 0.07 }))
        .corner_radius(5).inner_margin(egui::Margin::symmetric(8, 3)).show(ui, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(text).text_style(ts(CAPTION)).color(color)).selectable(false));
        });
}

/// A pill with a leading status dot (e.g. saved / unsaved).
pub fn status_pill(ui: &mut egui::Ui, text: &str, dot: Color32, filled: bool, t: &Tokens) -> egui::Response {
    let fill = if filled { tint(t.surface, dot, if t.dark { 0.22 } else { 0.14 }) } else { tint(t.surface, t.text_muted, 0.08) };
    egui::Frame::new().fill(fill).corner_radius(10).inner_margin(egui::Margin::symmetric(9, 3)).show(ui, |ui| {
        ui.spacing_mut().interact_size.y = 14.0; // keep the pill compact (default row is 34px)
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
            ui.painter().circle_filled(r.center(), 4.0, dot);
            ui.label(egui::RichText::new(text).text_style(ts(CAPTION)).color(t.text));
        });
    }).response
}

/// A small keycap chip ("Ctrl", "S") used for shortcut hints. Returns its response.
pub fn keycap(ui: &mut egui::Ui, key: &str, t: &Tokens) -> egui::Response {
    egui::Frame::new().fill(t.surface_hover).stroke(Stroke::new(1.0_f32, t.border_strong)).corner_radius(4)
        .inner_margin(egui::Margin::symmetric(5, 0)).show(ui, |ui| {
            ui.label(egui::RichText::new(key).text_style(ts(CAPTION)).color(t.text_muted));
        }).response
}


/// WCAG AA minimum contrast ratio for text.
pub const AA_TEXT: f32 = 4.5;

/// WCAG relative-luminance contrast ratio between two colours.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `fg` as text on `bg`: moved toward the readable ink of `bg` (dark ink on light fills, white on dark
/// ones) only as far as WCAG AA needs. A colour that already passes is returned unchanged, so a
/// user-chosen colour keeps its hue wherever it is legible.
///
/// Called many times per frame for the handful of colour pairs a theme produces, so the powf-based
/// contrast walk is memoized per `(fg, bg)` pair; repeated pairs are a map lookup.
pub fn legible(fg: Color32, bg: Color32) -> Color32 {
    thread_local! {
        static CACHE: RefCell<HashMap<[u8; 8], Color32>> = RefCell::new(HashMap::new());
    }
    let key = [fg.r(), fg.g(), fg.b(), fg.a(), bg.r(), bg.g(), bg.b(), bg.a()];
    if let Some(c) = CACHE.with(|m| m.borrow().get(&key).copied()) { return c; }
    let c = legible_uncached(fg, bg);
    CACHE.with(|m| m.borrow_mut().insert(key, c));
    c
}

fn legible_uncached(fg: Color32, bg: Color32) -> Color32 {
    if contrast(fg, bg) >= AA_TEXT { return fg; }
    let ink = on(bg);
    (1..=50).map(|i| fg.lerp_to_gamma(ink, i as f32 / 50.0)).find(|c| contrast(*c, bg) >= AA_TEXT).unwrap_or(ink)
}

#[derive(Clone)]
pub struct Tokens {
    pub dark: bool,
    pub bg: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub weekend: Color32,
    /// Day cells before today, and after it: the original's "BKG cell past" and "BKG cell future".
    pub past: Color32,
    pub future: Color32,
    /// Either day-cell colour comes from `.budgetrc`: the weekend tier steps aside so it shows.
    pub custom_cells: bool,
    pub other_month: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
    /// Links, focus rings, selection and accent text.
    pub accent: Color32,
    /// The primary button's resting fill: the ink of the theme.
    pub primary: Color32,
    /// The accent is the stock one, not a colour from `.budgetrc`.
    pub stock_accent: bool,
    /// Today's marker, the lamp: the only amber on screen unless the user chose a today colour.
    pub today: Color32,
    pub positive: Color32,
    /// Trouble: a balance below zero, an error, a deletion.
    pub negative: Color32,
    /// Money out. Ink, because a bill is not an alarm; the user's negative colour when they chose one.
    pub expense: Color32,
    pub disabled: Color32,
    pub paid: Color32,
    pub important: Color32,
    /// The "adjusted" transaction marker. Violet rather than the accent, so it never reads as today.
    pub adjusted: Color32,
    /// Balance strips: (background, foreground).
    pub bal: (Color32, Color32),
    /// The ordinary strip's colour comes from `.budgetrc`; the stock strip has no band of its own.
    pub custom_balance: bool,
    pub max: (Color32, Color32),
    pub min: (Color32, Color32),
    pub low: (Color32, Color32),
    pub tide: Tide,
}

/// The tide panel: a deep ground that carries the month's balances as water. Its colours are its own, so
/// a custom window or cell colour cannot make its figures unreadable.
#[derive(Clone)]
pub struct Tide {
    pub ground: Color32,
    pub ink: Color32,
    pub muted: Color32,
    /// Water up to today, and the water still ahead.
    pub water: Color32,
    pub ahead: Color32,
    pub crest: Color32,
    /// Money in, and trouble, as text on the ground.
    pub money_in: Color32,
    pub trouble: Color32,
    /// Water below zero.
    pub aground: Color32,
}

/// A `.budgetrc` palette entry.
type Key = fn(&Colors) -> u32;

impl Tokens {
    /// Each role is listed once with its modern light and dark tone. Roles tied to a `.budgetrc`
    /// colour use that colour instead when the user changed it (it matches neither stock palette).
    pub fn new(c: &Colors, dark: bool) -> Tokens {
        let stock = [Colors::theme(Theme::Light), Colors::theme(Theme::Dark)];
        let customised = |key: Key| stock.iter().all(|s| key(s) != key(c));
        let tone = |light: u32, night: u32| rgb(if dark { night } else { light });
        let user = |key: Key, light: u32, night: u32| if customised(key) { rgb(key(c)) } else { tone(light, night) };
        // Balance strips: (background, foreground); a custom background gets a readable foreground.
        let strip = |key: Key, light: (u32, u32), night: (u32, u32)| {
            if customised(key) { let bg = rgb(key(c)); (bg, on(bg)) } else { (tone(light.0, night.0), tone(light.1, night.1)) }
        };
        Tokens {
            dark,
            //                         .budgetrc colour                    light      dark
            // Mist: the page the month lies on.
            bg:            user(|c| c.bgColorWindow,                   0xe6eef1, 0x06151e),
            // Cards, dialogs and fields keep the paper steps whatever the day-cell colours are.
            surface:       tone(                                       0xffffff, 0x102e3c),
            surface_hover: tone(                                       0xeef4f6, 0x183c4c),
            weekend:       tone(                                       0xf8fafb, 0x0d2733),
            // The original's field names are swapped against its labels (analysis/05 §1.5): `bgColorCell`
            // ("BKG cell past") paints days before today, `bgColorCellPast` ("BKG cell future") the rest.
            // Days gone by sink toward the page; days ahead are bright.
            past:          user(|c| c.bgColorCell,                     0xeff4f6, 0x0a1f2a),
            future:        user(|c| c.bgColorCellPast,                 0xffffff, 0x102e3c),
            custom_cells:  customised(|c| c.bgColorCell) || customised(|c| c.bgColorCellPast),
            other_month:   user(|c| c.bgColorCellOtherMonths,          0xe9f0f3, 0x071822),
            border:        tone(                                       0xd3dfe4, 0x1f4354),
            // Outlines of fields and toggles, 3:1 on every ground.
            border_strong: tone(                                       0x698592, 0x7396a5),
            text:          user(|c| c.colorDescText,                   0x0b2f42, 0xe6f1f3),
            text_muted:    tone(                                       0x46616f, 0xa3bcc6),
            text_faint:    tone(                                       0x506a78, 0x95b0bb),
            accent:        user(|c| c.colorCurrentMonth,               0x0b5a7d, 0x7cc7e8),
            primary:       user(|c| c.colorCurrentMonth,               0x0b2f42, 0xe6f1f3),
            stock_accent:  !customised(|c| c.colorCurrentMonth),
            today:         user(|c| c.colorCalendarToday,              0xffb938, 0xffc45c),
            positive:      user(|c| c.colorPositiveAmount,             0x0a6457, 0x5ad6bd),
            negative:      user(|c| c.colorNegativeAmount,             0xb3261e, 0xff8c82),
            expense:       if customised(|c| c.colorNegativeAmount) { rgb(c.colorNegativeAmount) } else { user(|c| c.colorDescText, 0x0b2f42, 0xe6f1f3) },
            disabled:      user(|c| c.colorDisabledPayment,            0x506a78, 0x95b0bb),
            paid:          user(|c| c.bgColorPaid,                     0x2fb8a2, 0x4bcdb6),
            // Plum, not amber: amber is today.
            important:     user(|c| c.bgColorImportant,                0xa62d74, 0xf59acb),
            adjusted:      tone(                                       0x3b5fb5, 0xa9bdff),
            bal:           strip(|c| c.bgColorBalance,         (0xe3ecef, 0x2a3f4a), (0x163543, 0xd3e0e5)),
            custom_balance: customised(|c| c.bgColorBalance),
            max:           strip(|c| c.bgColorMaxBalance,      (0xd6f0ea, 0x0a564b), (0x0f4540, 0x8fe8d4)),
            // Neutral slate: the lowest day reads as information, not as the accent selection.
            min:           strip(|c| c.bgColorMinBalance,      (0xdbe6eb, 0x2a3f4a), (0x283f4a, 0xd3e0e5)),
            // Below the user's minimum is trouble, so it is red.
            low:           strip(|c| c.bgColorBelowMinBalance, (0xfbe1de, 0x8f1d16), (0x5a2320, 0xffc2bb)),
            tide: Tide {
                ground:   tone(0x0b2f42, 0x0f3547), ink:      tone(0xffffff, 0xf2f9fa), muted: tone(0xa9c6d0, 0xa9c6d0),
                water:    tone(0x1b7f7a, 0x1d7773), ahead:    tone(0x14555f, 0x165259), crest: tone(0x6fe3cc, 0x6fe3cc),
                money_in: tone(0x7fe3ce, 0x7fe3ce), trouble:  tone(0xff9c92, 0xff9c92), aground: tone(0x9c3a35, 0x9c3a35),
            },
        }
    }

    pub fn card(&self) -> egui::Frame {
        egui::Frame::new().fill(self.surface).stroke(Stroke::new(1.0_f32, self.border)).corner_radius(RADIUS).inner_margin(SP3)
    }
}

/// The Windows fonts behind the app's own, in priority order: Segoe UI for Greek, Cyrillic and other scripts
/// Archivo lacks, then CJK, symbols and emoji, so user-entered names never render as empty boxes. Each is optional.
const SYSTEM_FONTS: [(&str, &str); 6] = [
    ("fallback-segoe", "segoeui.ttf"),
    ("fallback-0", "msyh.ttc"), ("fallback-1", "YuGothR.ttc"), ("fallback-2", "malgun.ttf"),
    ("fallback-3", "seguisym.ttf"), ("fallback-4", "seguiemj.ttf"),
];

/// The font files that exist, read once per process and kept for its lifetime. egui copies owned font
/// bytes again for every display scale it lays text out at, while borrowed bytes are shared: the CJK
/// and emoji fallbacks are tens of megabytes, so they are held once instead of twice or more.
fn system_fonts() -> &'static [(&'static str, &'static [u8])] {
    static FONTS: std::sync::OnceLock<Vec<(&'static str, &'static [u8])>> = std::sync::OnceLock::new();
    FONTS.get_or_init(|| {
        let win = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into()).join("Fonts");
        SYSTEM_FONTS.iter().filter_map(|(key, file)| {
            let bytes: &'static [u8] = Box::leak(std::fs::read(win.join(file)).ok()?.into_boxed_slice());
            Some((*key, bytes))
        }).collect()
    })
}

/// The app's own typeface: Archivo at three fixed cuts (see `assets/fonts/NOTICE.txt`). The two text cuts are
/// slightly narrow, so names and amounts share a calendar cell; the wide one sets the month and the balances.
/// All figures have one width, so columns of money line up. Names in other scripts fall back to Windows fonts.
const APP_FONTS: [(&str, &[u8]); 3] = [
    ("ui", include_bytes!("../assets/fonts/Archivo-Text.ttf")),
    ("ui-semi", include_bytes!("../assets/fonts/Archivo-TextSemi.ttf")),
    ("ui-wide", include_bytes!("../assets/fonts/Archivo-Wide.ttf")),
];

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    let mut base: Vec<String> = fonts.families[&FontFamily::Proportional].clone();
    for (key, bytes) in system_fonts() {
        fonts.font_data.insert((*key).into(), Arc::new(FontData::from_static(bytes)));
        base.push((*key).into());
    }
    for (key, bytes) in APP_FONTS { fonts.font_data.insert(key.into(), Arc::new(FontData::from_static(bytes))); }
    let family = |first: &str| -> Vec<String> { std::iter::once(first.to_string()).chain(base.iter().cloned()).collect() };
    fonts.families.insert(FontFamily::Proportional, family("ui"));
    fonts.families.insert(FontFamily::Name("semi".into()), family("ui-semi"));
    fonts.families.insert(FontFamily::Name(WIDE.into()), family("ui-wide"));
    ctx.set_fonts(fonts);
}

/// Visuals + type scale for the current tokens.
pub fn apply(ctx: &egui::Context, t: &Tokens) {
    let semi = FontFamily::Name("semi".into());
    let prop = FontFamily::Proportional;
    ctx.style_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::new(12.0, prop.clone())),
            (TextStyle::Body, FontId::new(14.0, prop.clone())),
            (TextStyle::Button, FontId::new(14.0, prop.clone())),
            (TextStyle::Heading, wide(20.0)),
            (TextStyle::Monospace, FontId::new(12.0, FontFamily::Monospace)),
            (ts(TITLE), wide(20.0)),
            (ts(SECTION), FontId::new(15.0, semi.clone())),
            (ts(CAPTION), FontId::new(12.0, prop.clone())),
            (ts(DAY), FontId::new(14.0, semi.clone())),
            (ts(SEMI), FontId::new(14.0, semi.clone())),
            (ts(ICON), FontId::new(17.0, prop.clone())),
        ].into();
        s.animation_time = 0.12;
        s.spacing.item_spacing = Vec2::new(SP2, SP2);
        s.spacing.button_padding = Vec2::new(12.0, 7.0);
        s.spacing.interact_size = Vec2::new(40.0, 34.0);
        s.spacing.menu_margin = SP2.into();
        s.spacing.window_margin = SP3.into();
        let mut v = if t.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.override_text_color = Some(t.text);
        v.panel_fill = t.bg;
        v.window_fill = t.surface;
        v.window_stroke = Stroke::new(1.0_f32, t.border);
        v.window_corner_radius = RADIUS.into();
        v.window_shadow = Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(if t.dark { 120 } else { 40 }) };
        v.popup_shadow = Shadow { offset: [0, 4], blur: 12, spread: 0, color: Color32::from_black_alpha(if t.dark { 120 } else { 30 }) };
        v.menu_corner_radius = RADIUS_INPUT.into();
        v.extreme_bg_color = t.surface;
        v.faint_bg_color = t.surface_hover;
        v.hyperlink_color = t.accent;
        v.warn_fg_color = t.important;
        v.error_fg_color = t.negative;
        v.selection.bg_fill = tint(t.surface, t.accent, 0.3);
        v.selection.stroke = Stroke::new(2.0_f32, t.accent);
        let w = &mut v.widgets;
        let cr: CornerRadius = RADIUS_INPUT.into();
        w.noninteractive.bg_fill = t.surface;
        w.noninteractive.weak_bg_fill = t.surface;
        w.noninteractive.bg_stroke = Stroke::new(1.0_f32, t.border);
        w.noninteractive.fg_stroke = Stroke::new(1.0_f32, t.text);
        w.noninteractive.corner_radius = cr;
        w.inactive.bg_fill = t.surface;
        w.inactive.weak_bg_fill = t.surface;
        // Fields, checkboxes and toggles are outlined in `control-border` (3:1 on every ground).
        w.inactive.bg_stroke = Stroke::new(1.0_f32, t.border_strong);
        w.inactive.fg_stroke = Stroke::new(1.0_f32, t.text);
        w.inactive.corner_radius = cr;
        w.hovered.bg_fill = t.surface_hover;
        w.hovered.weak_bg_fill = t.surface_hover;
        w.hovered.bg_stroke = Stroke::new(1.0_f32, tint(t.surface, t.accent, 0.6));
        w.hovered.fg_stroke = Stroke::new(1.0_f32, t.text);
        w.hovered.corner_radius = cr;
        w.hovered.expansion = 0.0;
        w.active.bg_fill = tint(t.surface, t.accent, 0.2);
        w.active.weak_bg_fill = tint(t.surface, t.accent, 0.2);
        w.active.bg_stroke = Stroke::new(1.0_f32, t.accent);
        w.active.fg_stroke = Stroke::new(1.0_f32, t.text);
        w.active.corner_radius = cr;
        w.active.expansion = 0.0;
        w.open = w.hovered;
        s.visuals = v;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_roles_meet_wcag_aa_on_the_surface_in_both_themes() {
        let cfg = budget_core::config::BudgetConfig::default();
        for dark in [false, true] {
            let t = Tokens::new(&cfg.colors, dark);
            for (name, c) in [("text", t.text), ("muted", t.text_muted), ("faint", t.text_faint),
                ("positive", t.positive), ("negative", t.negative), ("disabled", t.disabled),
                ("bal fg", t.bal.1), ("min fg", t.min.1), ("max fg", t.max.1), ("low fg", t.low.1)] {
                let against = if name.ends_with("fg") {
                    match name { "bal fg" => t.bal.0, "min fg" => t.min.0, "max fg" => t.max.0, _ => t.low.0 }
                } else { t.surface };
                let ratio = contrast(c, against);
                assert!(ratio >= 4.5, "{name} on its background in {} theme is {ratio:.2}:1", if dark { "dark" } else { "light" });
            }
            // Repeated (unchanged) day balances use faint text on the ordinary balance strip tint.
            let ratio = contrast(t.text_faint, tint(t.surface, t.bal.0, 0.5));
            assert!(ratio >= 4.5, "faint on the ordinary balance strip in {} theme is {ratio:.2}:1", if dark { "dark" } else { "light" });
        }
    }

    fn dump(t: &Tokens) -> String {
        let h = |c: Color32| format!("{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
        let pair = |p: (Color32, Color32)| format!("{}/{}", h(p.0), h(p.1));
        [h(t.bg), h(t.surface), h(t.surface_hover), h(t.weekend), h(t.past), h(t.future), h(t.other_month), h(t.border), h(t.border_strong),
            h(t.text), h(t.text_muted), h(t.text_faint), h(t.accent), h(t.today), h(t.positive), h(t.negative), h(t.disabled),
            h(t.paid), h(t.important), h(t.adjusted), pair(t.bal), pair(t.max), pair(t.min), pair(t.low), h(t.expense)].join(" ")
    }

    /// Every role keeps its exact value: the stock palettes map to the modern tones, and customised
    /// `.budgetrc` colours are honoured with a derived readable foreground.
    #[test]
    fn every_colour_role_keeps_its_value_in_both_themes() {
        let stock = budget_core::config::BudgetConfig::default().colors;
        let custom = Colors {
            bgColorWindow: 0x101112, bgColorCell: 0x202122, bgColorCellPast: 0x303132, bgColorCellOtherMonths: 0x404142,
            colorDescText: 0x505152, colorCurrentMonth: 0x606162, colorCalendarToday: 0x707172, colorPositiveAmount: 0x808182,
            colorNegativeAmount: 0x909192, colorDisabledPayment: 0xa0a1a2, bgColorPaid: 0xb0b1b2, bgColorImportant: 0xc0c1c2,
            bgColorBalance: 0xd0d1d2, bgColorMaxBalance: 0xe0e1e2, bgColorMinBalance: 0xf0f1f2, bgColorBelowMinBalance: 0x0a0b0c,
            ..Colors::theme(Theme::Light)
        };
        let dark_stock = Colors::theme(Theme::Dark);
        // Tideline tones for the stock palettes.
        let light = "e6eef1 ffffff eef4f6 f8fafb eff4f6 ffffff e9f0f3 d3dfe4 698592 0b2f42 46616f 506a78 0b5a7d ffb938 0a6457 b3261e \
            506a78 2fb8a2 a62d74 3b5fb5 e3ecef/2a3f4a d6f0ea/0a564b dbe6eb/2a3f4a fbe1de/8f1d16 0b2f42";
        let cases = [
            (&stock, false, light),
            (&stock, true, "06151e 102e3c 183c4c 0d2733 0a1f2a 102e3c 071822 1f4354 7396a5 e6f1f3 a3bcc6 95b0bb 7cc7e8 ffc45c 5ad6bd \
                ff8c82 95b0bb 4bcdb6 f59acb a9bdff 163543/d3e0e5 0f4540/8fe8d4 283f4a/d3e0e5 5a2320/ffc2bb e6f1f3"),
            // The stock dark palette counts as stock in the light theme too.
            (&dark_stock, false, light),
            (&custom, false, "101112 ffffff eef4f6 f8fafb 202122 303132 404142 d3dfe4 698592 505152 46616f 506a78 606162 707172 808182 \
                909192 a0a1a2 b0b1b2 c0c1c2 3b5fb5 d0d1d2/172033 e0e1e2/172033 f0f1f2/172033 0a0b0c/ffffff 909192"),
            (&custom, true, "101112 102e3c 183c4c 0d2733 202122 303132 404142 1f4354 7396a5 505152 a3bcc6 95b0bb 606162 707172 808182 \
                909192 a0a1a2 b0b1b2 c0c1c2 a9bdff d0d1d2/172033 e0e1e2/172033 f0f1f2/172033 0a0b0c/ffffff 909192"),
        ];
        for (colors, dark, expected) in cases {
            assert_eq!(dump(&Tokens::new(colors, dark)), expected, "dark={dark}");
        }
        // The primary button: the ink of the theme, or the accent the user chose.
        for dark in [false, true] {
            let t = Tokens::new(&stock, dark);
            assert_eq!((t.primary, t.stock_accent), (t.text, true));
            let c = Tokens::new(&custom, dark);
            assert_eq!((c.primary, c.stock_accent), (rgb(0x606162), false));
        }
    }

    /// The three meanings the look rests on: amber is today and nothing else, red is trouble and never an
    /// ordinary bill, and the money colour is never a button.
    #[test]
    fn amber_red_and_green_each_keep_one_meaning() {
        // Hue in degrees and saturation, from the sRGB channels a reader sees.
        let hue = |c: Color32| {
            let [r, g, b] = [c.r(), c.g(), c.b()].map(f32::from);
            let (high, low) = (r.max(g).max(b), r.min(g).min(b));
            let spread = (high - low).max(1.0);
            let sixth = if high == r { ((g - b) / spread).rem_euclid(6.0) } else if high == g { (b - r) / spread + 2.0 } else { (r - g) / spread + 4.0 };
            (sixth * 60.0, (high - low) / high.max(1.0))
        };
        let amber = |c: Color32| { let (h, s) = hue(c); s > 0.35 && (28.0..60.0).contains(&h) };
        let red = |c: Color32| { let (h, s) = hue(c); s > 0.35 && !(15.0..345.0).contains(&h) };
        for dark in [false, true] {
            let t = Tokens::new(&budget_core::config::BudgetConfig::default().colors, dark);
            assert!(amber(t.today) && red(t.negative) && !(15.0..345.0).contains(&hue(t.low.1).0));
            for (name, c) in [("text", t.text), ("accent", t.accent), ("primary", t.primary), ("positive", t.positive), ("expense", t.expense), ("paid", t.paid),
                ("important", t.important), ("adjusted", t.adjusted), ("highest", t.max.0), ("lowest", t.min.0), ("low", t.low.0), ("water", t.tide.water)] {
                assert!(!amber(c), "{name} is amber in the {} theme", if dark { "dark" } else { "light" });
                assert!(name == "low" || !red(c), "{name} is red in the {} theme", if dark { "dark" } else { "light" });
            }
            assert_ne!(t.primary, t.positive);
        }
        // A negative colour the user chose colours their bills, as it always has.
        let custom = Colors { colorNegativeAmount: 0x8844aa, ..Colors::theme(Theme::Light) };
        assert_eq!(Tokens::new(&custom, false).expense, rgb(0x8844aa));
    }

    /// Round 5: the day-cell colours colour the cells only. "BKG cell past" paints days before today,
    /// "BKG cell future" the rest, and either one replaces the weekend tier.
    #[test]
    fn custom_day_cell_colours_follow_the_originals_meaning_and_leave_the_surface_alone() {
        let stock = budget_core::config::BudgetConfig::default().colors;
        let plain = Tokens::new(&stock, false);
        assert!(!plain.custom_cells);
        let past = Tokens::new(&Colors { bgColorCell: 0x202122, ..stock.clone() }, false);
        assert!(past.custom_cells);
        assert_eq!((past.past, past.future, past.surface), (rgb(0x202122), plain.future, plain.surface));
        let future = Tokens::new(&Colors { bgColorCellPast: 0x303132, ..stock.clone() }, true);
        assert!(future.custom_cells);
        assert_eq!((future.future, future.surface), (rgb(0x303132), Tokens::new(&stock, true).surface));
        assert_eq!(future.past, Tokens::new(&stock, true).past);
    }

    /// Round 5: where neither the soft ink nor white reaches AA (grey levels 119 to 134) `on` takes black.
    #[test]
    fn on_always_reaches_aa_even_on_mid_tones() {
        for g in 0..=255u8 {
            let bg = Color32::from_rgb(g, g, g);
            assert!(contrast(on(bg), bg) >= AA_TEXT, "grey {g}: {:.2}:1", contrast(on(bg), bg));
        }
        // stock behaviour is unchanged: soft ink on light fills, white on dark ones
        assert_eq!(on(rgb(0xf3f4f6)), rgb(0x172033));
        assert_eq!(on(rgb(0x2563eb)), Color32::WHITE);
    }

    /// egui's menu style takes the outline off every button, and an empty box with it.
    #[test]
    fn an_empty_checkbox_keeps_a_visible_outline_in_a_menu_and_picker_days_stay_readable() {
        for dark in [false, true] {
            let t = Tokens::new(&budget_core::config::BudgetConfig::default().colors, dark);
            let ctx = egui::Context::default();
            install_fonts(&ctx);
            apply(&ctx, &t);
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::containers::menu::menu_style(ui.style_mut());
                    checkbox(ui, true, &mut false, "Empty");
                    for (day, selected, now) in [("11", false, false), ("12", true, false), ("13", false, true), ("14", true, true)] {
                        pick_cell(ui, &t, Vec2::new(36.0, 32.0), day, day, selected, now);
                    }
                });
            });
            let outlined = output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r)
                if r.rect.width() < 24.0 && r.stroke.width > 0.0 && contrast(r.stroke.color, t.surface) >= 3.0));
            assert!(outlined, "the empty box shows, dark {dark}");
            for (day, fill) in [("11", t.surface), ("12", primary_fills(&t).0), ("13", t.today), ("14", primary_fills(&t).0)] {
                let ink = output.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.job.text == day => Some(text.galley.job.sections[0].format.color),
                    _ => None,
                }).expect("the day is painted");
                assert!(contrast(ink, fill) >= AA_TEXT, "day {day}, dark {dark}: {ink:?} on {fill:?}");
            }
        }
    }

    /// Round 9: the primary and danger buttons must PAINT their label in the ink of their fill, at rest and
    /// under the pointer. An uncoloured `RichText` takes `Visuals::override_text_color` (set for every
    /// label), which silently ignores the per-state `fg_stroke`: white-on-blue became dark-on-blue.
    #[test]
    fn primary_and_danger_labels_are_painted_in_the_ink_of_their_fill() {
        for dark in [false, true] {
            let t = Tokens::new(&budget_core::config::BudgetConfig::default().colors, dark);
            let ctx = egui::Context::default();
            install_fonts(&ctx);
            apply(&ctx, &t);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 300.0));
            let run = |events: Vec<egui::Event>| ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    primary_button(ui, "PrimaryLabel", &t);
                    danger_button(ui, "DangerLabel", &t);
                });
            });
            // The colour the label is actually painted in: its own section colour, or the fallback for a placeholder.
            let painted = |output: &egui::FullOutput, label: &str| -> (egui::Pos2, Color32) {
                for clipped in &output.shapes {
                    if let egui::Shape::Text(text) = &clipped.shape {
                        if text.galley.job.text == label {
                            let section = text.galley.job.sections[0].format.color;
                            return (text.pos, if section == Color32::PLACEHOLDER { text.fallback_color } else { section });
                        }
                    }
                }
                panic!("{label} must be painted");
            };
            run(Vec::new());
            let rest = run(Vec::new());
            for (label, (fill, shaded, _)) in [("PrimaryLabel", primary_fills(&t)), ("DangerLabel", danger_fills(&t))] {
                let (pos, colour) = painted(&rest, label);
                let ratio = contrast(colour, fill);
                assert!(ratio >= AA_TEXT, "{label} at rest in the {} theme is {ratio:.2}:1 ({colour:?} on {fill:?})", if dark { "dark" } else { "light" });
                // under the pointer the fill shades; the ink follows it
                let over = pos + egui::vec2(8.0, 6.0);
                run(vec![egui::Event::PointerMoved(over)]);
                let hovered = run(vec![egui::Event::PointerMoved(over)]);
                let (_, colour) = painted(&hovered, label);
                let ratio = contrast(colour, shaded);
                assert!(ratio >= AA_TEXT, "{label} hovered in the {} theme is {ratio:.2}:1", if dark { "dark" } else { "light" });
            }
        }
    }

    /// The largest per-channel difference between two colours, 0 to 255.
    fn channel_gap(a: Color32, b: Color32) -> u8 {
        a.r().abs_diff(b.r()).max(a.g().abs_diff(b.g())).max(a.b().abs_diff(b.b()))
    }

    #[test]
    fn past_weekend_and_weekday_cells_are_visibly_distinct() {
        // Future weekdays are the surface. The old light past and weekend differed by 2 units and read as one tier,
        // so every pair here needs a gap of 6.
        let cfg = budget_core::config::BudgetConfig::default();
        for dark in [false, true] {
            let t = Tokens::new(&cfg.colors, dark);
            let mode = if dark { "dark" } else { "light" };
            for (pair, a, b) in [("past/weekday", t.past, t.surface), ("weekend/weekday", t.weekend, t.surface),
                ("past/weekend", t.past, t.weekend), ("other month/past", t.other_month, t.past)] {
                let gap = channel_gap(a, b);
                assert!(gap >= 6, "{pair} differ by only {gap} channel units in the {mode} theme");
            }
            assert_ne!(t.other_month, t.bg, "{mode}: leading/trailing days must not vanish into the window");
        }
    }

    #[test]
    fn adjusted_marker_and_lowest_day_band_avoid_the_accent_and_pass_contrast() {
        let cfg = budget_core::config::BudgetConfig::default();
        for dark in [false, true] {
            let t = Tokens::new(&cfg.colors, dark);
            let mode = if dark { "dark" } else { "light" };
            // The adjusted marker is a dot on the row and a pill in the hover card, on the surface or its hover tint.
            let pill = tint(t.surface, t.adjusted, 0.16);
            for (place, bg) in [("surface", t.surface), ("hover", t.surface_hover), ("pill", pill)] {
                let ratio = contrast(t.adjusted, bg);
                assert!(ratio >= 4.5, "adjusted on the {place} in the {mode} theme is {ratio:.2}:1");
            }
            assert_ne!(t.adjusted, t.accent, "adjusted must not read as today");
            // The lowest-day band is neutral: a slate with no hue of its own, not the accent selection.
            let spread = |c: Color32| c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b());
            assert!(spread(t.min.0) <= 40 && spread(t.min.1) <= 40, "min band is not neutral in the {mode} theme");
            assert_ne!(t.min.0, t.accent);
            assert!(contrast(t.min.1, t.min.0) >= 4.5);
        }
    }

    #[test]
    fn legible_moves_text_only_as_far_as_aa_needs() {
        let white = Color32::WHITE;
        let dark = Color32::from_rgb(0x1b, 0x1f, 0x27);
        // A colour that already passes is kept exactly, so user colours keep their hue.
        assert_eq!(legible(rgb(0x15803d), white), rgb(0x15803d));
        for (fg, bg) in [(rgb(0x16a34a), rgb(0xf0f9f3)), (rgb(0x7d8799), rgb(0x2a2f3a)), (rgb(0xf87171), rgb(0x1e3a5f)), (rgb(0xf87171), rgb(0x4a3410))] {
            let out = legible(fg, bg);
            assert!(contrast(out, bg) >= 4.5, "{fg:?} on {bg:?} is {:.2}:1 after legible", contrast(out, bg));
        }
        assert!(contrast(legible(rgb(0xfbbf24), dark), dark) >= 4.5);
    }
}
