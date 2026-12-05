//! Placing, selecting and moving drawings on the chart.

use super::Chart;
use super::draw::{self, Anchor, DrawStyle, Drawing, Geo, Part, Tool};
use super::paint::{XMap, YMap};
use egui::{Pos2, Rect, Response, Ui, vec2};

/// The drawing toolbar's state, as the chart needs it this frame.
pub struct Tools<'a> {
    pub tool: Tool,
    pub magnet: bool,
    pub lock_all: bool,
    pub hide_all: bool,
    /// The style a new drawing of this tool starts with.
    pub style: &'a dyn Fn(Tool) -> DrawStyle,
    /// Symbol logos for the legend.
    pub logos: Option<&'a crate::logos::Logos>,
}

#[derive(Default)]
pub struct DrawUi {
    pub selected: Option<u64>,
    pub multi_selected: Vec<u64>,
    pub box_select: Option<(Pos2, Pos2)>,
    pub hovered: Option<u64>,
    pub open_settings: Option<u64>,
    pub context_menu: Option<u64>,
    last_click: Option<(f64, Pos2, u64)>,
    placing: Option<Drawing>,
    clicks: usize,
    drag: Option<(u64, Part, Anchor)>,
    zoom_from: Option<Pos2>,
    /// The quick measure on screen (the Measure tool, or Shift+drag).
    measure: Option<Measure>,
    /// The tool finished its job (the Zoom tool then puts itself down).
    pub finished: bool,
}

/// A quick measure between two points; `done` once the second is set.
#[derive(Clone, Copy, Debug)]
pub struct Measure {
    pub a: Anchor,
    pub b: Anchor,
    pub done: bool,
}

impl DrawUi {
    /// A drawing is being placed or dragged, or a measure is under way.
    pub fn busy(&self) -> bool {
        self.placing.is_some() || self.drag.is_some() || self.measure.is_some_and(|m| !m.done)
    }

    pub fn measure(&self) -> Option<Measure> {
        self.measure
    }

    /// Shows a finished measure (for screenshots).
    pub fn set_measure(&mut self, a: Anchor, b: Anchor) {
        self.measure = Some(Measure { a, b, done: true });
    }

    /// Escape: stop measuring, stop placing, then deselect.
    pub fn cancel(&mut self) {
        if self.measure.take().is_some() {
            return;
        }
        if self.placing.take().is_none() {
            self.selected = None;
            self.multi_selected.clear();
            self.box_select = None;
        }
        self.zoom_from = None;
    }
}

fn geo<'a>(chart: &'a Chart, x: XMap, y: YMap, rect: Rect) -> Geo<'a> {
    Geo {
        tm: draw::TimeMap {
            bars: &chart.bars,
            step: chart.tf.millis().unwrap_or(30 * 86_400_000),
            x,
        },
        y,
        rect,
        decimals: chart.precision(),
    }
}

fn snap_trendline_point(chart: &Chart, x: XMap, y: YMap, rect: Rect, fixed: Anchor, pointer: Pos2) -> Anchor {
    let g = geo(chart, x, y, rect);
    let origin = g.pos(fixed);
    let delta = pointer - origin;
    let length = delta.length();
    if length <= f32::EPSILON {
        return g.anchor(pointer);
    }
    let step = std::f32::consts::FRAC_PI_4;
    let angle = (delta.y.atan2(delta.x) / step).round() * step;
    let snapped = origin + vec2(angle.cos(), angle.sin()) * length;
    Anchor {
        t: g.tm.time_at(snapped.x),
        p: g.y.value(snapped.y),
    }
}

/// Handles pointer input for drawings. Returns true when it used the drag
/// (so the chart doesn't pan).
#[allow(clippy::too_many_arguments)]
pub fn handle(
    ui: &Ui,
    chart: &mut Chart,
    du: &mut DrawUi,
    tools: &Tools,
    resp: &Response,
    x: XMap,
    y: YMap,
    rect: Rect,
) -> bool {
    du.finished = false;
    let pointer = ui.ctx().pointer_hover_pos().filter(|p| rect.contains(*p));
    let press = resp.interact_pointer_pos();
    // A drag is recognised a few pixels after the button went down; aim it
    // where the button went down (a thin line may be out of reach by then).
    let origin = ui.input(|i| i.pointer.press_origin()).or(press);
    let magnet = tools.magnet && !ui.input(|i| i.modifiers.alt || i.modifiers.command || i.modifiers.ctrl);
    let anchor_at = |chart: &Chart, p: Pos2| {
        let g = geo(chart, x, y, rect);
        let mut a = g.anchor(p);
        if magnet {
            let bar = g.tm.bar(p.x).map(|i| &chart.bars[i]);
            a.p = draw::magnet(bar, a.p, &y, p.y);
        }
        a
    };
    let span = (y.hi - y.lo).abs();
    if tools.tool != Tool::Cross {
        du.last_click = None;
    }

    // ---- the quick measure: the Measure tool, or Shift with the cross.
    // Click, then click (or drag); the next click clears it.
    let tool_measure = tools.tool == Tool::Measure;
    let shift = ui.input(|i| i.modifiers.shift);
    let active = du.measure.is_some_and(|m| !m.done);
    if tool_measure || (tools.tool == Tool::Cross && (shift || active)) {
        if let (Some(m), Some(p)) = (du.measure.as_mut(), pointer)
            && !m.done
        {
            m.b = anchor_at(chart, p);
        }
        if resp.drag_started()
            && let Some(p) = origin
        {
            let a = anchor_at(chart, p);
            du.measure = Some(Measure { a, b: a, done: false });
        }
        if resp.drag_stopped()
            && let Some(m) = du.measure.as_mut()
        {
            m.done = true;
        }
        if resp.clicked()
            && let Some(p) = press
        {
            let at = anchor_at(chart, p);
            match du.measure.as_mut() {
                Some(m) if !m.done => {
                    m.b = at;
                    m.done = true;
                }
                Some(_) => {
                    du.measure = None;
                    du.finished = tool_measure;
                }
                None => {
                    du.measure = Some(Measure {
                        a: at,
                        b: at,
                        done: false,
                    })
                }
            }
        }
        return true;
    }
    // A finished measure goes on the next press.
    if du.measure.is_some() && (resp.clicked() || resp.drag_started()) {
        du.measure = None;
    }

    // ---- zoom: drag a range
    if tools.tool == Tool::Zoom {
        if resp.drag_started() {
            du.zoom_from = origin;
        }
        if resp.drag_stopped()
            && let (Some(a), Some(b)) = (du.zoom_from.take(), resp.interact_pointer_pos())
        {
            let (i0, i1) = (x.index(a.x.min(b.x)), x.index(a.x.max(b.x)));
            if i1 - i0 >= 2.0 {
                chart.view.bar_w = (rect.width() / (i1 - i0) as f32).clamp(0.4, 80.0);
                chart.view.right = i1;
            }
            du.finished = true;
        }
        return resp.dragged() || resp.drag_stopped();
    }

    // ---- placing a new drawing
    if tools.tool.is_drawing() {
        if tools.tool == Tool::Brush {
            if resp.drag_started()
                && let Some(p) = origin
            {
                let a = anchor_at(chart, p);
                let mut d = draw::start(
                    chart.next_drawing_id(),
                    Tool::Brush,
                    a,
                    (tools.style)(Tool::Brush),
                    &geo(chart, x, y, rect).tm,
                    span,
                );
                d.pts.truncate(1);
                du.placing = Some(d);
            }
            if resp.dragged()
                && let (Some(p), Some(d)) = (press, du.placing.as_mut())
            {
                let a = geo(chart, x, y, rect).anchor(p);
                let last = d.pts.last().copied();
                if last.is_none_or(|l| l.t != a.t || (l.p - a.p).abs() > span * 0.002) {
                    d.pts.push(a);
                }
            }
            if resp.drag_stopped() {
                finish(chart, du);
            }
            return true;
        }
        // Follow the pointer with the point being placed.
        if let (Some(p), Some(d)) = (pointer, du.placing.as_mut()) {
            let a = if shift
                && tools.tool == Tool::TrendLine
                && let Some(fixed) = d.pts.first().copied()
            {
                snap_trendline_point(chart, x, y, rect, fixed, p)
            } else {
                anchor_at_raw(chart, x, y, rect, p, magnet)
            };
            if let Some(last) = d.pts.last_mut() {
                *last = a;
            }
        }
        if resp.drag_stopped() && du.placing.is_some() {
            du.clicks += 1;
            if du.clicks >= tools.tool.points() {
                finish(chart, du);
            }
            return true;
        }
        // A click (or the start of a drag) places a point.
        let place = resp.clicked() || resp.drag_started();
        let at = if resp.drag_started() { origin } else { press.or(pointer) };
        if place && let Some(p) = at {
            let a = if shift
                && tools.tool == Tool::TrendLine
                && let Some(fixed) = du.placing.as_ref().and_then(|d| d.pts.first()).copied()
            {
                snap_trendline_point(chart, x, y, rect, fixed, p)
            } else {
                anchor_at(chart, p)
            };
            match du.placing.as_mut() {
                None => {
                    let d = draw::start(
                        chart.next_drawing_id(),
                        tools.tool,
                        a,
                        (tools.style)(tools.tool),
                        &geo(chart, x, y, rect).tm,
                        span,
                    );
                    du.clicks = 1;
                    if tools.tool.points() == 1 {
                        du.placing = Some(d);
                        finish(chart, du);
                    } else {
                        du.placing = Some(d);
                    }
                }
                Some(d) => {
                    // A drag that ends where it started is just a click.
                    let same = d.pts.len() >= 2 && d.pts[d.pts.len() - 2] == a;
                    if !(resp.drag_stopped() && same) {
                        if let Some(last) = d.pts.last_mut() {
                            *last = a;
                        }
                        du.clicks += 1;
                        if du.clicks >= tools.tool.points() {
                            finish(chart, du);
                        } else {
                            d.pts.push(a);
                        }
                    }
                }
            }
        }
        if tools.tool == Tool::Path && resp.double_clicked() && du.placing.is_some() {
            if let Some(d) = du.placing.as_mut() {
                // The double-click placed two extra points.
                d.pts.truncate(d.pts.len().saturating_sub(2).max(2));
            }
            finish(chart, du);
        }
        return true;
    }

    // ---- the cross: hover, select, move
    let g = geo(chart, x, y, rect);
    let hit_at = |p: Pos2| {
        if tools.hide_all {
            return None;
        }
        chart.drawings.iter().rev().find_map(|d| {
            (d.style.visibility.visible_on(chart.tf))
                .then(|| draw::hit(d, &g, p).map(|part| (d.id, part, d.locked)))
                .flatten()
        })
    };
    if tools.tool == Tool::Cross
        && resp.clicked()
        && let Some(pointer) = press.or(pointer)
    {
        let hit = hit_at(pointer);
        if let Some((id, _, _)) = hit {
            let now = ui.input(|input| input.time);
            let (delay, distance) = ui.ctx().options(|options| {
                (
                    options.input_options.max_double_click_delay,
                    options.input_options.max_click_dist,
                )
            });
            let double_click = du.last_click.is_some_and(|(time, pos, prior_id)| {
                prior_id == id && now - time <= delay && pos.distance(pointer) <= distance
            });
            if double_click {
                du.selected = Some(id);
                du.multi_selected.clear();
                du.open_settings = Some(id);
                du.last_click = None;
                return true;
            }
            du.last_click = Some((now, pointer, id));
        } else {
            du.last_click = None;
        }
    }
    let hover = pointer.and_then(hit_at);
    du.hovered = hover.map(|h| h.0);
    if let Some((id, part, locked)) = hover {
        let icon = match (part, locked || tools.lock_all) {
            (_, true) => egui::CursorIcon::Default,
            (Part::Point(_), _) => {
                let tool = chart.drawings.iter().find(|d| d.id == id).map(|d| d.tool);
                match tool {
                    Some(Tool::HorizontalLine | Tool::HorizontalRay) => egui::CursorIcon::ResizeVertical,
                    Some(Tool::VerticalLine) => egui::CursorIcon::ResizeHorizontal,
                    _ => egui::CursorIcon::ResizeNwSe,
                }
            }
            (Part::Body, _) => egui::CursorIcon::PointingHand,
        };
        ui.ctx().set_cursor_icon(icon);
    }
    if resp.secondary_clicked()
        && let Some(p) = press.or(pointer)
        && let Some((id, _, _)) = hit_at(p)
    {
        du.selected = Some(id);
        du.multi_selected.clear();
        du.context_menu = Some(id);
    }
    if tools.tool == Tool::Eraser {
        if resp.clicked()
            && let Some((id, _, _)) = press.and_then(hit_at)
        {
            chart.push_undo();
            chart.drawings.retain(|d| d.id != id);
            chart.drawings_changed += 1;
        }
        return resp.dragged();
    }
    let ctrl = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
    if resp.clicked() {
        if let Some((id, _, _)) = press.and_then(hit_at) {
            if ctrl {
                if let Some(pos) = du.multi_selected.iter().position(|&x| x == id) {
                    du.multi_selected.remove(pos);
                    if du.selected == Some(id) {
                        du.selected = du.multi_selected.last().copied();
                    }
                } else {
                    if let Some(prev) = du.selected
                        && !du.multi_selected.contains(&prev)
                    {
                        du.multi_selected.push(prev);
                    }
                    du.multi_selected.push(id);
                    du.selected = Some(id);
                }
            } else {
                du.selected = Some(id);
                du.multi_selected.clear();
            }
        } else if !ctrl {
            du.selected = None;
            du.multi_selected.clear();
        }
    }
    // Ctrl + drag starts marquee box multi-selection (Image #35).
    if ctrl
        && resp.drag_started()
        && let Some(p) = origin
    {
        du.box_select = Some((p, press.unwrap_or(p)));
    }
    if let Some((from, ref mut to)) = du.box_select {
        if let Some(p) = press {
            *to = p;
        }
        if resp.drag_stopped() {
            let sel_rect = Rect::from_two_pos(from, *to);
            if sel_rect.width() > 3.0 || sel_rect.height() > 3.0 {
                for d in &chart.drawings {
                    let pts: Vec<Pos2> = d.pts.iter().map(|a| g.pos(*a)).collect();
                    let hit = match d.tool {
                        Tool::Rectangle if pts.len() >= 2 => sel_rect.intersects(Rect::from_two_pos(pts[0], pts[1])),
                        _ => pts.iter().any(|pt| sel_rect.contains(*pt)),
                    };
                    if hit && !du.multi_selected.contains(&d.id) {
                        du.multi_selected.push(d.id);
                    }
                }
                if !du.multi_selected.is_empty() && du.selected.is_none() {
                    du.selected = du.multi_selected.last().copied();
                }
            }
            du.box_select = None;
        }
        return true;
    }
    if resp.drag_started()
        && let Some(p) = origin
        && let Some((id, part, locked)) = hit_at(p)
        && !locked
        && !tools.lock_all
    {
        let from = g.anchor(p);
        chart.push_undo();
        du.selected = Some(id);
        du.drag = Some((id, part, from));
    }
    if let Some((id, part, from)) = du.drag {
        if resp.dragged()
            && let Some(p) = press
        {
            // Whole drawings move freely; points snap with the magnet.
            let to = if shift
                && let Part::Point(i) = part
                && let Some(d) = chart.drawings.iter().find(|d| d.id == id)
                && d.tool == Tool::TrendLine
                && let Some(fixed) = d.pts.get(if i == 0 { 1 } else { 0 }).copied()
            {
                snap_trendline_point(chart, x, y, rect, fixed, p)
            } else {
                anchor_at_raw(chart, x, y, rect, p, magnet && part != Part::Body)
            };
            let tm = draw::TimeMap {
                bars: &chart.bars,
                step: chart.tf.millis().unwrap_or(30 * 86_400_000),
                x,
            };
            let mut list = std::mem::take(&mut chart.drawings);
            if let Some(d) = list.iter_mut().find(|d| d.id == id) {
                draw::drag(d, part, from, to, &tm);
            }
            chart.drawings = list;
            chart.drawings_changed += 1;
            du.drag = Some((id, part, to));
        }
        if resp.drag_stopped() {
            du.drag = None;
        }
        return true;
    }
    false
}

fn anchor_at_raw(chart: &Chart, x: XMap, y: YMap, rect: Rect, p: Pos2, magnet: bool) -> Anchor {
    let g = geo(chart, x, y, rect);
    let mut a = g.anchor(p);
    if magnet {
        let bar = g.tm.bar(p.x).map(|i| &chart.bars[i]);
        a.p = draw::magnet(bar, a.p, &y, p.y);
    }
    a
}

fn finish(chart: &mut Chart, du: &mut DrawUi) {
    if let Some(d) = du.placing.take() {
        chart.push_undo();
        du.selected = Some(d.id);
        if d.tool == Tool::Text {
            du.open_settings = Some(d.id);
        }
        chart.drawings.push(d);
        chart.drawings_changed += 1;
        du.finished = true;
    }
    du.clicks = 0;
}

/// Paints the drawings (and the one being placed) on the main pane.
#[allow(clippy::too_many_arguments)]
pub fn paint(
    painter: &egui::Painter,
    chart: &Chart,
    du: &DrawUi,
    tools: &Tools,
    x: XMap,
    y: YMap,
    rect: Rect,
    bg: egui::Color32,
) {
    let g = geo(chart, x, y, rect);
    let p = painter.with_clip_rect(rect);
    if !tools.hide_all {
        for d in &chart.drawings {
            if !d.style.visibility.visible_on(chart.tf) || d.above_price || is_active(d.id, du) {
                continue;
            }
            draw::paint(&p, d, &g, false, bg);
        }
    }
    if let (Some(a), Some(b)) = (du.zoom_from, painter.ctx().pointer_hover_pos()) {
        let r = Rect::from_two_pos(egui::pos2(a.x, rect.top()), egui::pos2(b.x, rect.bottom()));
        p.rect_filled(
            r,
            egui::CornerRadius::ZERO,
            egui::Color32::from_rgba_unmultiplied(41, 98, 255, 30),
        );
    }
    // Marquee / box multi-selection (Image #35).
    if let Some((a, b)) = du.box_select {
        let r = Rect::from_two_pos(a, b);
        p.rect_filled(
            r,
            egui::CornerRadius::ZERO,
            egui::Color32::from_rgba_unmultiplied(41, 98, 255, 35),
        );
        p.rect_stroke(
            r,
            egui::CornerRadius::ZERO,
            egui::Stroke::new(1.0, egui::Color32::from_rgb(41, 98, 255)),
            egui::StrokeKind::Inside,
        );
    }
}

/// Paints foreground, hovered, and selected drawings over the price series.
#[allow(clippy::too_many_arguments)]
pub fn paint_foreground(
    painter: &egui::Painter,
    chart: &Chart,
    du: &DrawUi,
    tools: &Tools,
    x: XMap,
    y: YMap,
    rect: Rect,
    bg: egui::Color32,
) {
    if tools.hide_all {
        return;
    }
    let g = geo(chart, x, y, rect);
    let p = painter.with_clip_rect(rect);
    for d in &chart.drawings {
        if d.style.visibility.visible_on(chart.tf) && d.above_price && !is_active(d.id, du) {
            draw::paint(&p, d, &g, false, bg);
        }
    }
    for d in &chart.drawings {
        if d.style.visibility.visible_on(chart.tf) && is_active(d.id, du) {
            draw::paint(&p, d, &g, true, bg);
        }
    }
    if let Some(d) = &du.placing {
        draw::paint(&p, d, &g, true, bg);
    }
}

fn is_active(id: u64, du: &DrawUi) -> bool {
    du.selected == Some(id) || du.multi_selected.contains(&id) || du.hovered == Some(id)
}

/// Paints the quick measure, if any (after the legend, so it's on top).
pub fn paint_measure(painter: &egui::Painter, chart: &Chart, du: &DrawUi, x: XMap, y: YMap, rect: Rect) {
    if let Some(m) = du.measure {
        let g = geo(chart, x, y, rect);
        let p = painter.with_clip_rect(rect);
        draw::paint_measure(&p, &chart.symbol, &chart.bars, &g, m.a, m.b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentern_core::{Bar, Timeframe};

    #[test]
    fn shift_snap_keeps_trendline_at_a_45_degree_increment() {
        let symbol = opentern_core::starter_watchlist().remove(0);
        let mut chart = Chart::new(1, symbol, Timeframe::parse("1h").unwrap());
        chart.bars = (0..20)
            .map(|i| Bar {
                time: i * 1_000,
                open: 100.0,
                high: 110.0,
                low: 90.0,
                close: 100.0,
                volume: 1.0,
            })
            .collect();
        let x = XMap {
            right: 1_000.0,
            right_index: 19.0,
            bar_w: 10.0,
        };
        let y = YMap {
            top: 0.0,
            bottom: 400.0,
            lo: 0.0,
            hi: 400.0,
            log: false,
        };
        let rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1_000.0, 400.0));
        let fixed = Anchor { t: 10_000, p: 200.0 };
        let origin = geo(&chart, x, y, rect).pos(fixed);
        let snapped = snap_trendline_point(&chart, x, y, rect, fixed, origin + vec2(20.0, -23.0));
        let delta = geo(&chart, x, y, rect).pos(snapped) - origin;

        assert!((delta.x.abs() - delta.y.abs()).abs() < 0.01);
    }
}
