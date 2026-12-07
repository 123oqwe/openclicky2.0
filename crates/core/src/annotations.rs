//! On-screen pointing and drawing.
//!
//! The model speaks plain text with inline tags. We parse the tags, convert
//! screenshot-pixel coordinates into global logical desktop coordinates, and
//! produce a render plan. Rendering itself happens in the UI shell; this module
//! only produces numbers, which is what makes "does it point at the right
//! place" testable.
//!
//! Grammar (see `assets/annotation_grammar.txt`):
//! ```text
//! [POINT:x,y:label:screenN]      [POINT:none]
//! [DRAW:screenN:circle(cx,cy,r)] [DRAW:screenN:rect(x,y,w,h)]
//! [DRAW:screenN:arrow(x1,y1,x2,y2)] [DRAW:screenN:line(x1,y1,x2,y2)]
//! [DRAW:screenN:poly(x1,y1;x2,y2;...)] [DRAW:screenN:text(x,y,body)]
//! [STEP:n:label:rect(x,y,w,h)]
//! ```

use crate::ports::DisplayInfo;

pub const MAX_LABEL_CHARS: usize = 40;
pub const MAX_ANNOTATIONS: usize = 40;

pub use crate::geom::{Point, PointerItem, PointerPlan, Rect, Stroke, StrokeKind};

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Circle { cx: f64, cy: f64, r: f64 },
    Rect { x: f64, y: f64, w: f64, h: f64 },
    Arrow { x1: f64, y1: f64, x2: f64, y2: f64 },
    Line { x1: f64, y1: f64, x2: f64, y2: f64 },
    Poly { points: Vec<(f64, f64)> },
    Text { x: f64, y: f64, body: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationKind {
    Point { x_px: f64, y_px: f64, label: String },
    Draw(Shape),
    Step { n: u8, label: String, shape: Shape },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Annotation {
    pub screen: usize,
    pub kind: AnnotationKind,
    /// Filled for Point/Step after conversion.
    pub global: Option<Point>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DroppedTag {
    pub raw: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedReply {
    pub plain_text: String,
    pub annotations: Vec<Annotation>,
    pub dropped: Vec<DroppedTag>,
    pub points_to_none: bool,
}

/// Map a screenshot pixel coordinate to the global logical desktop.
/// Model pictures are downscaled before they are sent (ADR-0003 / TR-12): the
/// long edge is at most 1280 px. Coordinates in a reply are pixels of *that*
/// image, so the conversion has to undo both the screen scale and the shrink.
pub const PICTURE_MAX_EDGE: f64 = 1280.0;

/// How much a display's physical pixels were shrunk for the model.
pub fn picture_shrink(display: &DisplayInfo) -> f64 {
    let longest = display.width_px().max(display.height_px()) as f64;
    if longest <= PICTURE_MAX_EDGE || longest <= 0.0 {
        1.0
    } else {
        PICTURE_MAX_EDGE / longest
    }
}

/// Inverse of `to_global`: global logical point -> picture pixels.
pub fn to_picture(display: &DisplayInfo, p: Point) -> Point {
    let scale = if display.scale > 0.0 {
        display.scale
    } else {
        1.0
    };
    let factor = scale * picture_shrink(display);
    Point::new(
        (p.x - display.origin_x) * factor,
        (p.y - display.origin_y) * factor,
    )
}

/// Picture pixels -> logical points: undo the screen scale and the picture shrink.
///
/// A length and a coordinate need the same factor, and the radius used to compute its own
/// (`r / scale`), which is why a circle came out `1 / picture_shrink` too big — about 2.4x
/// on a Retina display.
pub fn to_logical(display: &DisplayInfo, v_picture: f64) -> f64 {
    let scale = if display.scale > 0.0 {
        display.scale
    } else {
        1.0
    };
    v_picture / (scale * picture_shrink(display))
}

pub fn to_global(display: &DisplayInfo, x_picture: f64, y_picture: f64) -> Point {
    Point::new(
        display.origin_x + to_logical(display, x_picture),
        display.origin_y + to_logical(display, y_picture),
    )
}

fn clamp_px(v: f64, max: f64) -> f64 {
    if v.is_nan() {
        return 0.0;
    }
    v.clamp(0.0, max.max(0.0))
}

fn sanitize_label(label: &str) -> String {
    let cleaned: String = label
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string();
    cleaned.chars().take(MAX_LABEL_CHARS).collect()
}

fn parse_f64(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn split_shape(body: &str) -> Option<(&str, &str)> {
    let open = body.find('(')?;
    if !body.ends_with(')') {
        return None;
    }
    Some((body[..open].trim(), body[open + 1..body.len() - 1].trim()))
}

fn parse_shape(name: &str, args: &str) -> Option<Shape> {
    let nums: Vec<&str> = args.split(',').map(|s| s.trim()).collect();
    let n = |i: usize| -> Option<f64> { nums.get(i).and_then(|s| parse_f64(s)) };
    match name.to_ascii_lowercase().as_str() {
        "circle" => Some(Shape::Circle {
            cx: n(0)?,
            cy: n(1)?,
            r: n(2)?.abs(),
        }),
        "rect" => Some(Shape::Rect {
            x: n(0)?,
            y: n(1)?,
            w: n(2)?.abs(),
            h: n(3)?.abs(),
        }),
        "arrow" => Some(Shape::Arrow {
            x1: n(0)?,
            y1: n(1)?,
            x2: n(2)?,
            y2: n(3)?,
        }),
        "line" => Some(Shape::Line {
            x1: n(0)?,
            y1: n(1)?,
            x2: n(2)?,
            y2: n(3)?,
        }),
        "poly" => {
            let mut points = Vec::new();
            for pair in args.split(';') {
                let mut it = pair.split(',');
                let x = parse_f64(it.next()?)?;
                let y = parse_f64(it.next()?)?;
                points.push((x, y));
            }
            if points.len() < 2 {
                None
            } else {
                Some(Shape::Poly { points })
            }
        }
        "text" => {
            let open = args.find(',')?;
            let rest = &args[open + 1..];
            let comma = rest.find(',')?;
            let x = parse_f64(&args[..open])?;
            let y = parse_f64(&rest[..comma])?;
            Some(Shape::Text {
                x,
                y,
                body: sanitize_label(&rest[comma + 1..]),
            })
        }
        _ => None,
    }
}

/// Split a raw model reply into speakable text and annotation tags.
pub fn parse_reply(raw: &str, displays: &[DisplayInfo], cursor_display: usize) -> ParsedReply {
    let mut out = ParsedReply::default();
    let mut plain = String::with_capacity(raw.len());
    let mut rest = raw;

    while let Some(start) = rest.find('[') {
        plain.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find(']') else {
            plain.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let tag = &after[..end];
        let consumed = &rest[start..start + 1 + end + 1];
        // Multi-line tags are never valid; drop the bracket to keep text.
        if tag.contains('\n') || tag.len() > 400 {
            plain.push_str(consumed);
            rest = &after[end + 1..];
            continue;
        }

        match parse_tag(tag, displays, cursor_display) {
            TagResult::Point(None) => {
                out.points_to_none = true;
            }
            TagResult::Point(Some(ann)) => {
                // Steps had their own cap of fifteen; routing them through the shared list
                // raised it to `MAX_ANNOTATIONS`, which is a rendering budget, not a
                // teaching one.
                let steps = out
                    .annotations
                    .iter()
                    .filter(|a| matches!(a.kind, AnnotationKind::Step { .. }))
                    .count();
                let over_steps = matches!(ann.kind, AnnotationKind::Step { .. }) && steps >= 15;
                if out.annotations.len() < MAX_ANNOTATIONS && !over_steps {
                    out.annotations.push(ann);
                }
            }
            TagResult::Unknown => plain.push_str(consumed),
            TagResult::Invalid(reason) => out.dropped.push(DroppedTag {
                raw: sanitize_label(tag),
                reason,
            }),
        }
        rest = &after[end + 1..];
    }
    plain.push_str(rest);

    out.plain_text = normalize_whitespace(&plain);
    out
}

enum TagResult {
    Point(Option<Annotation>),
    Unknown,
    Invalid(String),
}

fn resolve_screen(token: Option<&str>, displays: &[DisplayInfo], cursor: usize) -> (usize, bool) {
    let Some(token) = token else {
        return (cursor, true);
    };
    let idx: Option<usize> = token
        .strip_prefix("screen")
        .and_then(|n| n.trim().parse::<usize>().ok())
        .or_else(|| token.parse::<usize>().ok());
    match idx {
        Some(i) if i < displays.len() => (i, false),
        _ => (cursor.min(displays.len().saturating_sub(1)), true),
    }
}

fn parse_tag(tag: &str, displays: &[DisplayInfo], cursor: usize) -> TagResult {
    let tag = tag.trim();
    let upper = tag.to_ascii_uppercase();

    if upper.starts_with("POINT:") {
        let body = &tag[6..];
        if body.trim().eq_ignore_ascii_case("none") {
            return TagResult::Point(None);
        }
        let parts: Vec<&str> = body.split(':').collect();
        let Some(coords) = parts.first() else {
            return TagResult::Invalid("missing coordinates".into());
        };
        let mut xy = coords.split(',');
        let (Some(x), Some(y)) = (xy.next().and_then(parse_f64), xy.next().and_then(parse_f64))
        else {
            return TagResult::Invalid("bad coordinates".into());
        };
        let label = parts.get(1).map(|s| sanitize_label(s)).unwrap_or_default();
        let (screen, _fell_back) = resolve_screen(parts.get(2).copied(), displays, cursor);
        if let Some(d) = displays.get(screen) {
            let shrink = picture_shrink(d);
            let x = clamp_px(x, d.width_px() as f64 * shrink);
            let y = clamp_px(y, d.height_px() as f64 * shrink);
            let ann = Annotation {
                screen,
                kind: AnnotationKind::Point {
                    x_px: x,
                    y_px: y,
                    label,
                },
                global: Some(to_global(d, x, y)),
            };
            return TagResult::Point(Some(ann));
        }
        return TagResult::Invalid("no display".into());
    }

    if upper.starts_with("DRAW:") {
        let body = &tag[5..];
        let parts: Vec<&str> = body.splitn(2, ':').collect();
        if parts.len() != 2 {
            return TagResult::Invalid("draw needs screen and shape".into());
        }
        let (screen, _) = resolve_screen(Some(parts[0]), displays, cursor);
        let Some((name, args)) = split_shape(parts[1]) else {
            return TagResult::Invalid("bad shape".into());
        };
        let Some(shape) = parse_shape(name, args) else {
            return TagResult::Invalid("unknown shape".into());
        };
        return TagResult::Point(Some(Annotation {
            screen,
            kind: AnnotationKind::Draw(shape),
            global: None,
        }));
    }

    if upper.starts_with("STEP:") {
        let body = &tag[5..];
        let parts: Vec<&str> = body.splitn(3, ':').collect();
        if parts.len() != 3 {
            return TagResult::Invalid("step needs n, label, shape".into());
        }
        let Ok(n) = parts[0].trim().parse::<u8>() else {
            return TagResult::Invalid("bad step number".into());
        };
        let label = sanitize_label(parts[1]);
        let Some((name, args)) = split_shape(parts[2]) else {
            return TagResult::Invalid("bad step shape".into());
        };
        let Some(shape) = parse_shape(name, args) else {
            return TagResult::Invalid("unknown step shape".into());
        };
        let (screen, _) = resolve_screen(None, displays, cursor);
        let Some(display) = displays.get(screen) else {
            return TagResult::Invalid("no display".into());
        };
        // Clamp to the picture before anything is drawn: the target rect used to be
        // clamped and the shape was not, so a step with a coordinate outside the image
        // drew off-screen.
        let shape = clamp_shape_to_picture(shape, display);
        // A step is an annotation: the renderer already knows how to draw one with a
        // label and a target, and a second list nothing reads is how STEP tags ended up
        // parsed and never drawn.
        return TagResult::Point(Some(Annotation {
            screen,
            kind: AnnotationKind::Step { n, label, shape },
            global: None,
        }));
    }

    TagResult::Unknown
}

fn normalize_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out.trim().to_string()
}

/// Plain speakable text: every known tag removed, whitespace normalised.
pub fn strip_tags(raw: &str) -> String {
    let mut plain = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('[') {
        plain.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find(']') else {
            plain.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let tag = &after[..end];
        let up = tag.trim().to_ascii_uppercase();
        let known = up.starts_with("POINT:") || up.starts_with("DRAW:") || up.starts_with("STEP:");
        if !known {
            plain.push('[');
            plain.push_str(tag);
            plain.push(']');
        }
        rest = &after[end + 1..];
    }
    plain.push_str(rest);
    normalize_whitespace(&plain)
}

// ------------------------------------------------------------- render plan

struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }
    fn next_f(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) as f64) / ((1u64 << 31) as f64)
    }
    fn jitter(&mut self, amount: f64) -> f64 {
        (self.next_f() - 0.5) * 2.0 * amount
    }
}

fn hash_seed(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn arc_points(
    center: Point,
    radius: f64,
    seed: &mut Lcg,
    steps: usize,
    overshoot: f64,
) -> Vec<Point> {
    let start = seed.next_f() * std::f64::consts::TAU;
    let sweep = std::f64::consts::TAU + overshoot;
    (0..=steps)
        .map(|i| {
            let t = i as f64 / steps as f64;
            let a = start + sweep * t;
            let r = radius + seed.jitter(radius * 0.06);
            Point::new(center.x + r * a.cos(), center.y + r * a.sin())
        })
        .collect()
}

fn rect_loop(r: Rect, jitter: f64, seed: &mut Lcg) -> Vec<Point> {
    let corners = [
        Point::new(r.x, r.y),
        Point::new(r.x + r.w, r.y),
        Point::new(r.x + r.w, r.y + r.h),
        Point::new(r.x, r.y + r.h),
        Point::new(r.x, r.y),
    ];
    let mut pts = Vec::new();
    for w in corners.windows(2) {
        let (a, b) = (w[0], w[1]);
        for i in 0..=6 {
            let t = i as f64 / 6.0;
            pts.push(Point::new(
                a.x + (b.x - a.x) * t + seed.jitter(jitter),
                a.y + (b.y - a.y) * t + seed.jitter(jitter),
            ));
        }
    }
    pts
}

fn arrow_points(from: Point, to: Point, seed: &mut Lcg) -> Vec<Point> {
    let mut pts = Vec::new();
    let ctrl = Point::new(
        (from.x + to.x) / 2.0 + seed.jitter(24.0),
        (from.y + to.y) / 2.0 + seed.jitter(24.0),
    );
    for i in 0..=16 {
        let t = i as f64 / 16.0;
        let it = 1.0 - t;
        pts.push(Point::new(
            it * it * from.x + 2.0 * it * t * ctrl.x + t * t * to.x,
            it * it * from.y + 2.0 * it * t * ctrl.y + t * t * to.y,
        ));
    }
    let ang = (to.y - pts[pts.len() - 2].y).atan2(to.x - pts[pts.len() - 2].x);
    for side in [-1.0f64, 1.0] {
        let a = ang + side * 0.5;
        pts.push(Point::new(to.x - 12.0 * a.cos(), to.y - 12.0 * a.sin()));
        pts.push(to);
    }
    pts
}

/// Convert parsed annotations into a render plan in global logical coordinates.
pub fn plan_from(
    parsed: &ParsedReply,
    displays: &[DisplayInfo],
    plan_id: &str,
) -> Option<PointerPlan> {
    if parsed.annotations.is_empty() {
        return None;
    }
    let mut seed = Lcg::new(hash_seed(plan_id));
    let mut items = Vec::new();

    for ann in &parsed.annotations {
        let Some(d) = displays.get(ann.screen) else {
            continue;
        };
        match &ann.kind {
            AnnotationKind::Point { x_px, y_px, label } => {
                let target = to_global(d, *x_px, *y_px);
                let r = 18.0;
                let strokes = vec![Stroke {
                    kind: StrokeKind::Circle,
                    points: arc_points(target, r, &mut seed, 18, 0.35),
                    closed: false,
                }];
                items.push(PointerItem {
                    screen: ann.screen,
                    label: if label.is_empty() {
                        None
                    } else {
                        Some(label.clone())
                    },
                    target: Some(target),
                    strokes,
                    text: None,
                });
            }
            AnnotationKind::Draw(shape) => {
                let (strokes, text) = shape_to_strokes(shape, d, &mut seed);
                if strokes.is_empty() && text.is_none() {
                    continue;
                }
                items.push(PointerItem {
                    screen: ann.screen,
                    label: None,
                    target: None,
                    strokes,
                    text,
                });
            }
            AnnotationKind::Step { n: _, label, shape } => {
                let (strokes, text) = shape_to_strokes(shape, d, &mut seed);
                items.push(PointerItem {
                    screen: ann.screen,
                    label: Some(label.clone()),
                    target: Some(shape_focus(shape, d)),
                    strokes,
                    text,
                });
            }
        }
    }

    if items.is_empty() {
        None
    } else if items.len() > MAX_ANNOTATIONS {
        items.truncate(MAX_ANNOTATIONS);
        Some(PointerPlan {
            plan_id: plan_id.to_string(),
            items,
        })
    } else {
        Some(PointerPlan {
            plan_id: plan_id.to_string(),
            items,
        })
    }
}

fn shape_focus(shape: &Shape, d: &DisplayInfo) -> Point {
    match shape {
        Shape::Rect { x, y, w, h } => to_global(d, x + w / 2.0, y + h / 2.0),
        Shape::Circle { cx, cy, .. } => to_global(d, *cx, *cy),
        Shape::Arrow { x2, y2, .. } | Shape::Line { x2, y2, .. } => to_global(d, *x2, *y2),
        Shape::Poly { points } => {
            let p = points.first().copied().unwrap_or((0.0, 0.0));
            to_global(d, p.0, p.1)
        }
        Shape::Text { x, y, .. } => to_global(d, *x, *y),
    }
}

/// Keep a shape's coordinates inside the picture the model was shown.
fn clamp_shape_to_picture(shape: Shape, d: &DisplayInfo) -> Shape {
    let shrink = picture_shrink(d);
    let max_x = d.width_px() as f64 * shrink;
    let max_y = d.height_px() as f64 * shrink;
    let cx = |v: f64| clamp_px(v, max_x);
    let cy = |v: f64| clamp_px(v, max_y);
    match shape {
        Shape::Rect { x, y, w, h } => Shape::Rect {
            x: cx(x),
            y: cy(y),
            w: clamp_px(w, max_x),
            h: clamp_px(h, max_y),
        },
        Shape::Circle { cx: x, cy: y, r } => Shape::Circle {
            cx: cx(x),
            cy: cy(y),
            r,
        },
        Shape::Arrow { x1, y1, x2, y2 } => Shape::Arrow {
            x1: cx(x1),
            y1: cy(y1),
            x2: cx(x2),
            y2: cy(y2),
        },
        Shape::Line { x1, y1, x2, y2 } => Shape::Line {
            x1: cx(x1),
            y1: cy(y1),
            x2: cx(x2),
            y2: cy(y2),
        },
        Shape::Poly { points } => Shape::Poly {
            points: points.into_iter().map(|(x, y)| (cx(x), cy(y))).collect(),
        },
        other => other,
    }
}

fn shape_to_strokes(
    shape: &Shape,
    d: &DisplayInfo,
    seed: &mut Lcg,
) -> (Vec<Stroke>, Option<String>) {
    match shape {
        Shape::Circle { cx, cy, r } => {
            let c = to_global(d, *cx, *cy);
            // The same factor the centre uses: a radius is a length on the same picture.
            let rr = to_logical(d, *r);
            (
                vec![Stroke {
                    kind: StrokeKind::Circle,
                    points: arc_points(c, rr, seed, 22, 0.2),
                    closed: false,
                }],
                None,
            )
        }
        Shape::Rect { x, y, w, h } => {
            let tl = to_global(d, *x, *y);
            let br = to_global(d, x + w, y + h);
            let rect = Rect::new(tl.x, tl.y, (br.x - tl.x).abs(), (br.y - tl.y).abs());
            (
                vec![Stroke {
                    kind: StrokeKind::Highlight,
                    points: rect_loop(rect, 2.0, seed),
                    closed: true,
                }],
                None,
            )
        }
        Shape::Arrow { x1, y1, x2, y2 } => {
            let a = to_global(d, *x1, *y1);
            let b = to_global(d, *x2, *y2);
            (
                vec![Stroke {
                    kind: StrokeKind::Arrow,
                    points: arrow_points(a, b, seed),
                    closed: false,
                }],
                None,
            )
        }
        Shape::Line { x1, y1, x2, y2 } => {
            let a = to_global(d, *x1, *y1);
            let b = to_global(d, *x2, *y2);
            let mut pts = Vec::new();
            for i in 0..=10 {
                let t = i as f64 / 10.0;
                pts.push(Point::new(
                    a.x + (b.x - a.x) * t + seed.jitter(1.5),
                    a.y + (b.y - a.y) * t + seed.jitter(1.5),
                ));
            }
            (
                vec![Stroke {
                    kind: StrokeKind::Line,
                    points: pts,
                    closed: false,
                }],
                None,
            )
        }
        Shape::Poly { points } => {
            let pts: Vec<Point> = points.iter().map(|(x, y)| to_global(d, *x, *y)).collect();
            (
                vec![Stroke {
                    kind: StrokeKind::Poly,
                    points: pts,
                    closed: true,
                }],
                None,
            )
        }
        Shape::Text { x, y, body } => {
            let _anchor = to_global(d, *x, *y);
            (Vec::new(), Some(body.clone()))
        }
    }
}

/// Reposition already-drawn strokes after a page scroll.
/// `anchors` maps stroke index -> anchored shape; only strokes tied to page
/// content move, floating cards and text do not (SRC-PRD D4).
pub fn reproject(strokes: &mut [Stroke], delta: Point, anchored: &[bool]) {
    for (i, stroke) in strokes.iter_mut().enumerate() {
        if anchored.get(i).copied().unwrap_or(false) {
            for p in &mut stroke.points {
                p.x += delta.x;
                p.y += delta.y;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::DisplayInfo;

    fn displays() -> Vec<DisplayInfo> {
        vec![
            DisplayInfo {
                index: 0,
                id: 1,
                name: "built-in".into(),
                origin_x: 0.0,
                origin_y: 0.0,
                width: 1440.0,
                height: 900.0,
                scale: 2.0,
                is_primary: true,
                is_cursor_display: true,
            },
            DisplayInfo {
                index: 1,
                id: 2,
                name: "external".into(),
                origin_x: -1920.0,
                origin_y: 0.0,
                width: 1920.0,
                height: 1080.0,
                scale: 1.0,
                is_primary: false,
                is_cursor_display: false,
            },
        ]
    }

    /// Distance of the farthest stroke point from the circle's centre, in logical points.
    fn drawn_radius(plan: &PointerPlan, d: &DisplayInfo, cx: f64, cy: f64) -> f64 {
        let c = to_global(d, cx, cy);
        plan.items[0]
            .strokes
            .iter()
            .flat_map(|s| s.points.iter())
            .map(|p| ((p.x - c.x).powi(2) + (p.y - c.y).powi(2)).sqrt())
            .fold(0.0_f64, f64::max)
    }

    #[test]
    fn a_circle_and_the_box_around_it_measure_the_same() {
        // The radius used to divide only by `scale`, while every other shape went through
        // `to_global`, which divides by `scale * picture_shrink`. A circle therefore came
        // out 1/picture_shrink too big - 2.4x on this Retina display.
        let d = displays();
        let retina = &d[0];
        assert!(
            picture_shrink(retina) < 0.6,
            "the fixture is a shrunken picture"
        );

        let circle = parse_reply("[DRAW:0:circle(500,500,40)]", &d, 0);
        let plan = plan_from(&circle, &d, "t").expect("a plan");
        let drawn = drawn_radius(&plan, retina, 500.0, 500.0);

        // The box that spans the same picture pixels: its width is the circle's diameter.
        let box_ = parse_reply("[DRAW:0:rect(460,460,80,80)]", &d, 0);
        // The plan is not needed for the measurement, but building it proves the box
        // parses the same way the circle does.
        plan_from(&box_, &d, "t").expect("a plan");
        let tl = to_global(retina, 460.0, 460.0);
        let br = to_global(retina, 540.0, 540.0);
        let diameter = (br.x - tl.x).abs();

        // `arc_points` overshoots a little on purpose, so compare with that headroom and
        // not with equality.
        let expected = diameter / 2.0;
        assert!(
            (drawn - expected).abs() <= expected * 0.35,
            "the circle was drawn at {drawn:.1} points, the box says {expected:.1}"
        );
        // And the old factor is far outside that: it is the bug this pins.
        let old = 40.0 / retina.scale;
        assert!(
            (drawn - old).abs() > old * 0.5,
            "the drawn radius still matches the unscaled factor ({old:.1})"
        );
    }

    #[test]
    fn parses_point_with_label_and_screen() {
        let d = displays();
        let p = parse_reply("看这里 [POINT:200,100:save:1]", &d, 0);
        assert_eq!(p.plain_text, "看这里");
        match &p.annotations[0].kind {
            AnnotationKind::Point { x_px, y_px, label } => {
                assert_eq!(*x_px, 200.0);
                assert_eq!(*y_px, 100.0);
                assert_eq!(label, "save");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(p.annotations[0].screen, 1);
    }

    #[test]
    fn point_none_is_recorded_and_silent() {
        let d = displays();
        let p = parse_reply("不确定 [POINT:none]", &d, 0);
        assert!(p.points_to_none);
        assert!(p.annotations.is_empty());
        assert_eq!(p.plain_text, "不确定");
    }

    #[test]
    fn malformed_tags_are_dropped_not_spoken() {
        let d = displays();
        let p = parse_reply("bad [POINT:abc,def:label:0] end", &d, 0);
        assert!(p.annotations.is_empty());
        assert_eq!(p.dropped.len(), 1);
        assert!(!p.plain_text.contains("POINT"));
    }

    #[test]
    fn out_of_range_coordinates_are_clipped() {
        let d = displays();
        let p = parse_reply("[POINT:99999,99999:edge:0]", &d, 0);
        let AnnotationKind::Point { x_px, y_px, .. } = &p.annotations[0].kind else {
            panic!("expected point");
        };
        // Picture pixels, not physical: 2880x1800 shrinks to 1280x800.
        assert_eq!(*x_px, 1280.0);
        assert_eq!(*y_px, 800.0);
    }

    #[test]
    fn unknown_screen_falls_back_to_cursor_display() {
        let d = displays();
        let p = parse_reply("[POINT:100,100:here:9]", &d, 1);
        assert_eq!(p.annotations[0].screen, 1);
    }

    #[test]
    fn parses_every_draw_shape() {
        let d = displays();
        let raw = "[DRAW:0:circle(100,100,50)] [DRAW:0:rect(10,20,30,40)] [DRAW:0:arrow(1,2,3,4)] [DRAW:0:line(5,6,7,8)] [DRAW:0:poly(0,0;10,0;10,10)] [DRAW:0:text(20,30,note)]";
        let p = parse_reply(raw, &d, 0);
        assert_eq!(p.annotations.len(), 6);
        assert!(p
            .annotations
            .iter()
            .all(|a| matches!(a.kind, AnnotationKind::Draw(_))));
        assert_eq!(p.plain_text, "");
    }

    #[test]
    fn a_step_reaches_the_plan_with_its_label_and_target() {
        // STEP tags were parsed into a list nothing rendered: the user asked "how do I",
        // the model answered with five steps, and the screen stayed empty.
        let d = displays();
        let p = parse_reply("first [STEP:1:open menu:rect(100,200,80,40)]", &d, 0);
        assert_eq!(p.annotations.len(), 1, "a step is an annotation");
        match &p.annotations[0].kind {
            AnnotationKind::Step { n, label, .. } => {
                assert_eq!(*n, 1);
                assert_eq!(label, "open menu");
            }
            other => panic!("expected a step, got {other:?}"),
        }

        let plan = plan_from(&p, &d, "t").expect("a plan is produced for a step");
        let item = &plan.items[0];
        assert_eq!(item.label.as_deref(), Some("open menu"));
        // The target is the centre of the rect, in logical points: 2880x1800 -> 1280x800
        // (shrink .4444) at scale 2 gives 1.125 per picture pixel, and the rect centre is
        // (140, 220) in picture pixels.
        let target = item.target.expect("the step carries its target");
        assert!((target.x - 157.5).abs() < 0.6, "x {}", target.x);
        assert!((target.y - 247.5).abs() < 0.6, "y {}", target.y);
        assert!(!item.strokes.is_empty(), "and it draws something");
    }

    #[test]
    fn a_step_stays_inside_the_picture() {
        // The target rect used to be clamped; the shape never was, so a coordinate the
        // model invented outside the image drew somewhere off the display.
        let d = displays();
        let p = parse_reply("[STEP:1:far away:rect(99999,99999,80,40)]", &d, 0);
        match &p.annotations[0].kind {
            AnnotationKind::Step { shape, .. } => match shape {
                Shape::Rect { x, y, .. } => {
                    let max_x = d[0].width_px() as f64 * picture_shrink(&d[0]);
                    let max_y = d[0].height_px() as f64 * picture_shrink(&d[0]);
                    assert!(*x <= max_x + 0.001, "x {x} beyond {max_x}");
                    assert!(*y <= max_y + 0.001, "y {y} beyond {max_y}");
                }
                other => panic!("expected a rect, got {other:?}"),
            },
            other => panic!("expected a step, got {other:?}"),
        }
    }

    #[test]
    fn a_reply_carries_fifteen_steps_at_most() {
        // The shared annotation list allows more, and it is a rendering budget rather than
        // a teaching one: twelve steps in a row teach nothing.
        let d = displays();
        let tags: String = (1..=20)
            .map(|i| format!("[STEP:{i}:step {i}:rect({},{},40,20)]", i * 10, i * 10))
            .collect();
        let p = parse_reply(&tags, &d, 0);
        let steps = p
            .annotations
            .iter()
            .filter(|a| matches!(a.kind, AnnotationKind::Step { .. }))
            .count();
        assert_eq!(steps, 15, "the step ceiling is fifteen");
    }

    #[test]
    fn strip_tags_keeps_unknown_brackets() {
        let out = strip_tags("see [note] and [POINT:1,2:x:0]");
        assert!(out.contains("[note]"), "{out}");
        assert!(!out.contains("POINT"), "{out}");
    }

    #[test]
    fn plan_from_builds_strokes_and_respects_cap() {
        let d = displays();
        let mut raw = String::with_capacity(0);
        for i in 0..MAX_ANNOTATIONS + 5 {
            raw.push_str(&format!("[POINT:{},{i}:p:0]", 10 + i));
        }
        let p = parse_reply(&raw, &d, 0);
        let plan = plan_from(&p, &d, "plan-1").unwrap();
        assert!(plan.items.len() <= MAX_ANNOTATIONS);
        assert!(!plan.items[0].strokes.is_empty());
    }

    #[test]
    fn picture_shrink_matches_the_capture_rule() {
        let d = displays();
        assert!((picture_shrink(&d[0]) - 1280.0 / 2880.0).abs() < 1e-9);
        assert!((picture_shrink(&d[1]) - 1280.0 / 1920.0).abs() < 1e-9);
        let small = DisplayInfo {
            width: 1280.0,
            height: 720.0,
            scale: 1.0,
            ..d[1].clone()
        };
        assert_eq!(picture_shrink(&small), 1.0, "no shrink below the limit");
    }

    #[test]
    fn reproject_only_moves_anchored_strokes() {
        let mut strokes = vec![
            Stroke {
                kind: StrokeKind::Rect,
                points: vec![Point { x: 0.0, y: 0.0 }],
                closed: true,
            },
            Stroke {
                kind: StrokeKind::Rect,
                points: vec![Point { x: 10.0, y: 10.0 }],
                closed: true,
            },
        ];
        reproject(&mut strokes, Point { x: 5.0, y: 7.0 }, &[true, false]);
        assert_eq!(strokes[0].points[0], Point { x: 5.0, y: 7.0 });
        assert_eq!(strokes[1].points[0], Point { x: 10.0, y: 10.0 });
    }
}
