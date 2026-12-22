//! The month's balances drawn as water: flat across each day, moving only where one day meets the next.
//!
//! The level is data, not decoration. The scale always contains zero, so a comfortable low looks
//! comfortable, and the crest never passes the level of the days beside it.

use budget_core::numfmt::balance_display;
use eframe::egui::{Color32, CornerRadius, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, Ui, Vec2};
use egui_phosphor::regular as ph;

use crate::names::MONTHS;
use crate::theme::{self, font, Tokens, CAPTION, RADIUS, SEMI};
use crate::view::{money, BalKind, MonthView};

/// How far a change of level reaches into each of the two days it joins, as a part of a day.
const EASE: f32 = 0.24;
/// The lowest and highest the water stands in its zone, so the scale's ends stay visible.
const FLOOR: f32 = 0.08;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Day { pub date: i32, pub value: f64, pub kind: BalKind }

/// One month's levels: the opening balance, then each day's closing balance.
pub struct Month { opening: f64, days: Vec<Day>, today: Option<usize>, past: usize, scale: (f64, f64) }

impl Month {
    pub fn new(view: &MonthView, today: i32) -> Option<Month> {
        let days: Vec<Day> = view.cells.iter().filter(|c| c.in_month)
            .filter_map(|c| c.balance.as_ref().map(|b| Day { date: c.date, value: b.value, kind: b.kind })).collect();
        if days.is_empty() { return None; }
        let opening = view.quick.opening;
        let values = || days.iter().map(|d| d.value).chain([opening, 0.0]);
        let scale = (values().fold(f64::MAX, f64::min), values().fold(f64::MIN, f64::max));
        let (today_at, past) = (days.iter().position(|d| d.date == today), days.iter().filter(|d| d.date <= today).count());
        Some(Month { opening, today: today_at, past, days, scale })
    }

    /// Slot 0 is the opening balance; slot `n` is the `n`th day.
    fn value(&self, slot: usize) -> f64 { if slot == 0 { self.opening } else { self.days[slot - 1].value } }
    fn slots(&self) -> usize { self.days.len() + 1 }

    /// A balance's height, 0 to 1.
    fn height(&self, value: f64) -> f32 {
        let (low, high) = self.scale;
        let part = if high - low < 0.005 { 0.0 } else { ((value - low) / (high - low)).clamp(0.0, 1.0) as f32 };
        FLOOR + (1.0 - FLOOR) * part
    }

    /// The water's height at `x` slots from the left.
    fn level(&self, x: f32) -> f32 {
        let last = self.slots() - 1;
        let slot = (x.max(0.0) as usize).min(last);
        let within = (x - slot as f32).clamp(0.0, 1.0);
        let here = self.height(self.value(slot));
        // Each boundary is one smooth step shared by its two days.
        let step = |from: f32, to: f32, k: f32| from + (to - from) * k * k * (3.0 - 2.0 * k);
        if within < EASE && slot > 0 { step(self.height(self.value(slot - 1)), here, (within + EASE) / (2.0 * EASE)) }
        else if within > 1.0 - EASE && slot < last { step(here, self.height(self.value(slot + 1)), (within - 1.0 + EASE) / (2.0 * EASE)) }
        else { here }
    }

    /// The day with the lowest balance; the first, when several share it.
    fn lowest(&self) -> usize {
        (0..self.days.len()).fold(0, |low, i| if self.days[i].value < self.days[low].value { i } else { low })
    }

    /// What the picture shows, in words.
    pub fn describe(&self) -> String {
        let low = &self.days[self.lowest()];
        let high = self.days.iter().fold(&self.days[0], |high, d| if d.value > high.value { d } else { high });
        format!("Balance through the month. Lowest {} on {}, highest {} on {}", money(low.value, true), short_date(low.date), money(high.value, true), short_date(high.date))
    }
}

/// "Dec 10".
fn short_date(date: i32) -> String { format!("{} {}", MONTHS[(date / 100 % 100 - 1).clamp(0, 11) as usize], date % 100) }

/// The bottom of the panel at `x`, following its rounded corners.
fn floor_at(panel: Rect, x: f32) -> f32 {
    let r = RADIUS as f32;
    let into = (panel.min.x + r - x).max(x - (panel.max.x - r)).clamp(0.0, r);
    panel.max.y - (r - (r * r - into * into).sqrt())
}

/// Fills `zone`, the lower part of `panel`, with the month's water. With `detail` the lowest day and
/// today are named on it. Returns the day under the pointer.
pub fn paint(ui: &Ui, panel: Rect, zone: Rect, month: &Month, t: &Tokens, detail: bool, decimals: bool) -> Option<i32> {
    let p = ui.painter().with_clip_rect(panel.intersect(ui.clip_rect()));
    let c = &t.tide;
    let slots = month.slots() as f32;
    let slot_w = panel.width() / slots;
    let crest_at = |x: f32| zone.max.y - month.level((x - panel.min.x) / slot_w) * zone.height();
    // Behind the slim row's figures the water is held back, so every figure keeps its contrast.
    let fill = |colour: Color32| if detail { colour } else { theme::tint(c.ground, colour, 0.55) };
    let steps = (panel.width() / 2.0).ceil().max(1.0) as usize;
    let mut water = Mesh::default();
    let (mut settled, mut ahead) = (Vec::new(), Vec::new());
    let shore = panel.min.x + slot_w * (month.past + 1) as f32;
    for i in 0..=steps {
        let x = panel.min.x + panel.width() * i as f32 / steps as f32;
        let floor = floor_at(panel, x);
        let y = crest_at(x).min(floor);
        if i < steps {
            let next = panel.min.x + panel.width() * (i + 1) as f32 / steps as f32;
            let next_floor = floor_at(panel, next);
            let slot = (((x + next) / 2.0 - panel.min.x) / slot_w) as usize;
            let colour = fill(if month.value(slot.min(month.slots() - 1)) < 0.0 { c.aground } else if x < shore { c.water } else { c.ahead });
            let base = water.vertices.len() as u32;
            for (x, y) in [(x, y), (next, crest_at(next).min(next_floor)), (next, next_floor), (x, floor)] { water.colored_vertex(Pos2::new(x, y), colour); }
            water.add_triangle(base, base + 1, base + 2);
            water.add_triangle(base, base + 2, base + 3);
        }
        if x <= shore { settled.push(Pos2::new(x, y)); }
        if x >= shore - panel.width() / steps as f32 { ahead.push(Pos2::new(x, y)); }
    }
    p.add(Shape::mesh(water));
    let line = |points: Vec<Pos2>, k: f32| if points.len() > 1 { p.add(Shape::line(points, Stroke::new(if detail { 2.0_f32 } else { 1.5 }, theme::tint(c.ground, c.crest, if detail { k } else { k * 0.6 })))); };
    line(ahead, 0.6);
    line(settled, 1.0);
    if month.scale.0 < 0.0 {
        let y = zone.max.y - month.height(0.0) * zone.height();
        p.extend(Shape::dashed_line(&[Pos2::new(panel.min.x + 1.0, y), Pos2::new(panel.max.x - 1.0, y)], Stroke::new(1.0_f32, c.trouble), 4.0, 4.0));
    }
    let centre = |day: usize| panel.min.x + slot_w * (day as f32 + 1.5);
    let lamp = |x: f32| {
        let at = Pos2::new(x, crest_at(x));
        p.circle_filled(at, if detail { 7.0 } else { 5.0 }, c.ground);
        p.circle_filled(at, if detail { 5.0 } else { 3.5 }, t.today);
    };
    if !detail {
        if let Some(day) = month.today { lamp(centre(day)); }
        return None;
    }
    let pointed = ui.rect_contains_pointer(zone).then(|| ui.ctx().pointer_latest_pos()).flatten()
        .map(|pos| (((pos.x - panel.min.x) / slot_w) as usize).clamp(1, month.days.len()) - 1);
    let figure = |day: usize| money(balance_display(month.days[day].value, decimals), decimals);
    let mut taken: Vec<Rect> = Vec::new();
    // The day being pointed at speaks alone; otherwise the lowest day, then today where there is room.
    if let Some(day) = pointed {
        let x = centre(day);
        p.vline(x, zone.min.y..=floor_at(panel, x), Stroke::new(1.0_f32, theme::tint(c.ground, c.ink, 0.5)));
        p.circle_filled(Pos2::new(x, crest_at(x)), 4.0, c.ink);
        tag(ui, &p, panel, zone, Pos2::new(x, crest_at(x)), &short_date(month.days[day].date), &money(month.days[day].value, true), c.ink, t, &mut taken);
        return Some(month.days[day].date);
    }
    let low = month.lowest();
    let flat = month.days.iter().all(|d| (d.value - month.days[0].value).abs() < 0.005);
    if let Some(day) = month.today { lamp(centre(day)); }
    if !flat && month.today != Some(low) {
        let troubled = month.days[low].kind == BalKind::Low || month.days[low].value < 0.0;
        let label = if troubled { format!("{}  Lowest, {}", ph::WARNING, short_date(month.days[low].date)) } else { format!("Lowest, {}", short_date(month.days[low].date)) };
        let x = centre(low);
        p.circle_filled(Pos2::new(x, crest_at(x)), 3.0, if troubled { c.trouble } else { c.ink });
        tag(ui, &p, panel, zone, Pos2::new(x, crest_at(x)), &label, &figure(low), if troubled { c.trouble } else { c.ink }, t, &mut taken);
    }
    if let Some(day) = month.today {
        let label = if day == low && !flat { "Today, the lowest day" } else { "Today" };
        tag(ui, &p, panel, zone, Pos2::new(centre(day), crest_at(centre(day))), label, &figure(day), c.ink, t, &mut taken);
    }
    None
}

/// A label and figure beside a point on the crest: above it where the panel has room, else in the water.
/// On its own plate, so the crest never runs through the text. Left out where it would cover another.
#[allow(clippy::too_many_arguments)]
fn tag(ui: &Ui, p: &Painter, panel: Rect, zone: Rect, at: Pos2, label: &str, value: &str, ink: Color32, t: &Tokens, taken: &mut Vec<Rect>) {
    let c = &t.tide;
    let name = p.layout_no_wrap(label.to_string(), font(ui, CAPTION), if ink == c.ink { c.muted } else { ink });
    let figure = p.layout_no_wrap(value.to_string(), FontId { size: 13.0, ..font(ui, SEMI) }, ink);
    let size = Vec2::new(name.size().x + 6.0 + figure.size().x + 14.0, 20.0);
    let left = (at.x - size.x / 2.0).clamp(panel.min.x + 8.0, (panel.max.x - 8.0 - size.x).max(panel.min.x + 8.0));
    let above = Rect::from_min_size(Pos2::new(left, at.y - 11.0 - size.y), size);
    let below = Rect::from_min_size(Pos2::new(left, at.y + 10.0), size);
    let fits = |r: &Rect| r.min.y >= zone.min.y - 2.0 && r.max.y <= panel.max.y - 5.0 && !taken.iter().any(|other| other.intersects(*r));
    let Some(plate) = [above, below].into_iter().find(fits) else { return };
    p.rect_filled(plate, 6, c.ground);
    p.galley(Pos2::new(plate.min.x + 7.0, plate.center().y - name.size().y / 2.0), name.clone(), c.muted);
    p.galley(Pos2::new(plate.min.x + 13.0 + name.size().x, plate.center().y - figure.size().y / 2.0), figure, ink);
    taken.push(plate.expand(4.0));
}

/// The panel's height in a page `room` tall whose calendar needs `needed` to list every payment: tall
/// with the water in view, or one slim row of figures. It never takes a line from a day's payments.
pub fn panel_height(room: f32, needed: f32) -> f32 {
    let tall = (room * 0.2).clamp(118.0, 176.0);
    [tall, 104.0].into_iter().find(|h| room - h >= needed).unwrap_or(SLIM)
}
pub const SLIM: f32 = 36.0;

pub fn ground(ui: &Ui, panel: Rect, t: &Tokens) {
    ui.painter().rect_filled(panel, RADIUS, t.tide.ground);
}

/// Still water at `level` (0 to 1) of the panel, with the lamp on it: the welcome screen, before there is a budget.
pub fn calm(ui: &Ui, panel: Rect, level: f32, t: &Tokens) {
    ground(ui, panel, t);
    let p = ui.painter();
    let top = panel.max.y - panel.height() * level;
    p.rect_filled(panel.with_min_y(top), CornerRadius { nw: 0, ne: 0, sw: RADIUS, se: RADIUS }, t.tide.water);
    p.hline(panel.x_range(), top, Stroke::new(2.0_f32, t.tide.crest));
    let at = Pos2::new(panel.max.x - panel.width() * 0.2, top);
    p.circle_filled(at, 9.0, t.tide.ground);
    p.circle_filled(at, 7.0, t.today);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn month(opening: f64, values: &[f64]) -> Month {
        let days = values.iter().enumerate().map(|(i, v)| Day { date: 20261201 + i as i32, value: *v, kind: BalKind::Normal }).collect::<Vec<_>>();
        let all = || values.iter().copied().chain([opening, 0.0]);
        Month { opening, days, today: None, past: 0, scale: (all().fold(f64::MAX, f64::min), all().fold(f64::MIN, f64::max)) }
    }

    #[test]
    fn the_crest_stands_at_each_days_balance_and_never_passes_its_neighbours() {
        let m = month(500.0, &[500.0, 120.0, 900.0, 900.0, 40.0, 640.0]);
        for slot in 0..m.slots() { assert_eq!(m.level(slot as f32 + 0.5), m.height(m.value(slot)), "the middle of day {slot} is its own level"); }
        for i in 0..m.slots() * 100 {
            let x = i as f32 / 100.0;
            let slot = x as usize;
            let near: Vec<f32> = (slot.saturating_sub(1)..=(slot + 1).min(m.slots() - 1)).map(|s| m.height(m.value(s))).collect();
            let (low, high) = (near.iter().copied().fold(f32::MAX, f32::min), near.iter().copied().fold(f32::MIN, f32::max));
            assert!((low - 1e-4..=high + 1e-4).contains(&m.level(x)), "at {x} the crest is {}, outside {low} to {high}", m.level(x));
        }
        // Continuous across every boundary: no cliff where two days meet.
        for slot in 1..m.slots() { assert!((m.level(slot as f32 - 1e-4) - m.level(slot as f32 + 1e-4)).abs() < 1e-2); }
    }

    #[test]
    fn the_scale_keeps_zero_so_a_comfortable_low_does_not_look_aground() {
        let calm = month(8000.0, &[8100.0, 8000.0, 8200.0]);
        assert!(calm.height(8000.0) > 0.9, "a low of 8,000 beside 8,200 is nearly full: {}", calm.height(8000.0));
        let below = month(100.0, &[-100.0, 300.0]);
        assert_eq!(below.height(-100.0), FLOOR);
        assert!(below.height(0.0) > FLOOR && below.height(0.0) < below.height(100.0));
        let empty = month(0.0, &[0.0, 0.0]);
        assert_eq!(empty.level(1.0), FLOOR, "an empty budget is a flat floor, not a division by zero");
    }

    #[test]
    fn the_panel_folds_before_it_hides_a_payment() {
        for room in [420.0, 560.0, 700.0, 900.0, 1300.0_f32] {
            for needed in [200.0, 400.0, 600.0, 1100.0_f32] {
                let height = panel_height(room, needed);
                assert!(height == SLIM || room - height >= needed, "{height} of {room} leaves too little for {needed}");
            }
        }
        assert!(panel_height(700.0, 400.0) > 110.0);
        assert_eq!(panel_height(470.0, 420.0), SLIM);
    }

    #[test]
    fn figures_on_the_panel_meet_aa_on_the_ground_and_on_the_water_behind_them() {
        let cfg = budget_core::config::BudgetConfig::default();
        for dark in [false, true] {
            let t = Tokens::new(&cfg.colors, dark);
            let c = &t.tide;
            let slim = |colour| theme::tint(c.ground, colour, 0.55);
            for (place, bg) in [("ground", c.ground), ("slim water", slim(c.water)), ("slim water ahead", slim(c.ahead))] {
                for (name, ink) in [("ink", c.ink), ("muted", c.muted), ("money in", c.money_in), ("trouble", c.trouble)] {
                    let ratio = theme::contrast(theme::legible(ink, bg), bg);
                    assert!(ratio >= 4.5, "{name} on the {place}, dark {dark}: {ratio:.2}:1");
                }
            }
        }
    }
}
