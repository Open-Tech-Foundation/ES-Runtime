//! `image.draw(steps, options)` (DECISIONS.md D283): shapes, text and images
//! drawn over an image.
//!
//! `images.js` checks each step's shape and records the call with its fonts
//! and image inputs already read to bytes, as `composite` does, so this op
//! reads nothing of its own. The steps become an `otf-2d-engine-draw`
//! [`Drawing`]; [`build`] turns it into a scene, which composites in sRGB as
//! Canvas 2D and CSS do (2D-Engine D-100), and Pixels renders that scene over
//! the image tile by tile.
//!
//! What only parsing can tell (a colour or font that does not parse, an
//! unknown kind) rejects the terminal with a `RangeError` naming the field,
//! before anything runs. What only the build can tell (path data, a font file
//! that is not one, an image that does not decode) fails the run as an
//! invalid argument, a `RangeError` from the terminal, also naming the field.

use std::sync::{Arc, OnceLock};

use es_runtime_engine::{OpError, Value};
use otf_2d_engine_draw::{
    Affine, Align, Cap, ClipShape, Collection, Dash, Direction, Drawing, Extend, Family, Fill, Fit,
    Generic, ImageRef, Ink, Join, Limits, PathData, Point, Radius, Resources, Stop, Stroke, Style,
    TextBox, VAlign, build, parse_color, parse_font,
};
use otf_fonts_core::Font;
use otf_pixels::draw::{Scene, SceneUnit};
use otf_pixels::{Cancel, DrawImages, DrawPlacement, DrawScene, Image, PixelsError};

use super::{Open, Step, parse_open, parse_step, pipeline};

/// One recorded `draw` call.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct DrawStep {
    drawing: Drawing,
    placement: Placement,
    /// Font files, in the order the call lent them.
    fonts: Vec<Vec<u8>>,
    /// Image inputs, each a pipeline of its own; an image step names one by
    /// its place here.
    images: Vec<(Vec<u8>, Open, Vec<Step>)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Placement {
    At(f64, f64),
    Scaled(f64, SceneUnit),
    Transform(Affine),
}

// ---- parsing ----------------------------------------------------------------

type Fields = [(String, Value)];

fn bad(path: &str, message: impl std::fmt::Display) -> OpError {
    OpError::range_error(format!("draw: {path}: {message}"))
}

fn fields<'a>(value: &'a Value, path: &str) -> std::result::Result<&'a Fields, OpError> {
    match value {
        Value::Object(fields) => Ok(fields),
        _ => Err(bad(path, "must be an object")),
    }
}

fn get<'a>(fields: &'a Fields, key: &str) -> Option<&'a Value> {
    fields
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
        .filter(|v| !matches!(v, Value::Undefined | Value::Null))
}

fn number(fields: &Fields, key: &str, path: &str) -> std::result::Result<f32, OpError> {
    opt_number(fields, key, path)?.ok_or_else(|| bad(&format!("{path}.{key}"), "is required"))
}

fn opt_number(fields: &Fields, key: &str, path: &str) -> std::result::Result<Option<f32>, OpError> {
    match get(fields, key) {
        None => Ok(None),
        Some(Value::Number(n)) if n.is_finite() => Ok(Some(*n as f32)),
        Some(_) => Err(bad(&format!("{path}.{key}"), "must be a finite number")),
    }
}

fn opt_str<'a>(
    fields: &'a Fields,
    key: &str,
    path: &str,
) -> std::result::Result<Option<&'a str>, OpError> {
    match get(fields, key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(bad(&format!("{path}.{key}"), "must be a string")),
    }
}

fn array<'a>(value: &'a Value, path: &str) -> std::result::Result<&'a [Value], OpError> {
    match value {
        Value::Array(items) => Ok(items),
        _ => Err(bad(path, "must be an array")),
    }
}

fn point(value: &Value, path: &str) -> std::result::Result<Point, OpError> {
    match array(value, path)? {
        [Value::Number(x), Value::Number(y)] if x.is_finite() && y.is_finite() => {
            Ok(Point::new(*x, *y))
        }
        _ => Err(bad(path, "must be [x, y] finite numbers")),
    }
}

fn ink(value: &Value, path: &str) -> std::result::Result<Ink, OpError> {
    let Value::String(text) = value else {
        return Err(bad(path, "a colour must be a CSS colour string"));
    };
    match parse_color(text) {
        Ok(ink @ Ink::Rgb(_)) => Ok(ink),
        Ok(_) => Err(bad(path, "CMYK and spot inks are not supported")),
        Err(e) => Err(bad(path, e)),
    }
}

fn fill(value: &Value, path: &str) -> std::result::Result<Fill, OpError> {
    if let Value::String(_) = value {
        return Ok(Fill::Color(ink(value, path)?));
    }
    let outer = fields(value, path)?;
    let stops = |o: &Fields, p: &str| -> std::result::Result<Vec<Stop>, OpError> {
        let list = array(
            get(o, "stops").ok_or_else(|| bad(&format!("{p}.stops"), "is required"))?,
            &format!("{p}.stops"),
        )?;
        list.iter()
            .enumerate()
            .map(|(i, stop)| {
                let at = format!("{p}.stops[{i}]");
                match array(stop, &at)? {
                    [Value::Number(offset), color] if offset.is_finite() => {
                        Ok(Stop::new(*offset as f32, ink(color, &at)?))
                    }
                    _ => Err(bad(&at, "must be [offset, colour]")),
                }
            })
            .collect()
    };
    let extend = |o: &Fields, p: &str| -> std::result::Result<Extend, OpError> {
        Ok(match opt_str(o, "extend", p)? {
            None | Some("pad") => Extend::Pad,
            Some("repeat") => Extend::Repeat,
            Some("reflect") => Extend::Reflect,
            Some(other) => {
                return Err(bad(
                    &format!("{p}.extend"),
                    format!("unknown extend {other:?}"),
                ));
            }
        })
    };
    if let Some(linear) = get(outer, "linear") {
        let p = format!("{path}.linear");
        let o = fields(linear, &p)?;
        return Ok(Fill::Linear {
            from: point(
                get(o, "from").unwrap_or(&Value::Undefined),
                &format!("{p}.from"),
            )?,
            to: point(
                get(o, "to").unwrap_or(&Value::Undefined),
                &format!("{p}.to"),
            )?,
            stops: stops(o, &p)?,
            extend: extend(o, &p)?,
        });
    }
    if let Some(radial) = get(outer, "radial") {
        let p = format!("{path}.radial");
        let o = fields(radial, &p)?;
        return Ok(Fill::Radial {
            center: point(
                get(o, "center").unwrap_or(&Value::Undefined),
                &format!("{p}.center"),
            )?,
            radius: number(o, "radius", &p)?,
            stops: stops(o, &p)?,
            extend: extend(o, &p)?,
        });
    }
    Err(bad(
        path,
        "a fill is a colour string, { linear } or { radial }",
    ))
}

fn transform(value: &Value, path: &str) -> std::result::Result<Affine, OpError> {
    let items = array(value, path)?;
    let mut m = [0.0; 6];
    if items.len() != 6 {
        return Err(bad(path, "must be [a, b, c, d, e, f]"));
    }
    for (slot, item) in m.iter_mut().zip(items) {
        match item {
            Value::Number(n) if n.is_finite() => *slot = *n,
            _ => return Err(bad(path, "must be six finite numbers")),
        }
    }
    Ok(Affine::new(m))
}

fn radius(fields: &Fields, path: &str) -> std::result::Result<Radius, OpError> {
    match get(fields, "radius") {
        None => Ok(Radius::None),
        Some(Value::Number(r)) if r.is_finite() => Ok(Radius::All(*r as f32)),
        Some(Value::Array(items)) => match items.as_slice() {
            [
                Value::Number(tl),
                Value::Number(tr),
                Value::Number(br),
                Value::Number(bl),
            ] => Ok(Radius::Each {
                tl: *tl as f32,
                tr: *tr as f32,
                br: *br as f32,
                bl: *bl as f32,
            }),
            _ => Err(bad(
                &format!("{path}.radius"),
                "must be a number or [tl, tr, br, bl]",
            )),
        },
        Some(_) => Err(bad(
            &format!("{path}.radius"),
            "must be a number or [tl, tr, br, bl]",
        )),
    }
}

fn stroke(value: &Value, path: &str) -> std::result::Result<Stroke, OpError> {
    let o = fields(value, path)?;
    let color = get(o, "color").ok_or_else(|| bad(&format!("{path}.color"), "is required"))?;
    let mut stroke = Stroke::new(
        fill(color, &format!("{path}.color"))?,
        number(o, "width", path)?,
    );
    stroke.cap = match opt_str(o, "cap", path)? {
        None | Some("butt") => Cap::Butt,
        Some("round") => Cap::Round,
        Some("square") => Cap::Square,
        Some(other) => {
            return Err(bad(
                &format!("{path}.cap"),
                format!("unknown cap {other:?}"),
            ));
        }
    };
    stroke.join = match opt_str(o, "join", path)? {
        None | Some("miter") => Join::DEFAULT_MITER,
        Some("round") => Join::Round,
        Some("bevel") => Join::Bevel,
        Some(other) => {
            return Err(bad(
                &format!("{path}.join"),
                format!("unknown join {other:?}"),
            ));
        }
    };
    if let Some(dash) = get(o, "dash") {
        let at = format!("{path}.dash");
        let lengths = array(dash, &at)?
            .iter()
            .map(|v| match v {
                Value::Number(n) if n.is_finite() => Ok(*n as f32),
                _ => Err(bad(&at, "must be finite numbers")),
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        stroke.dash = Some(Dash::new(
            &lengths,
            opt_number(o, "dashOffset", path)?.unwrap_or(0.0),
        ));
    }
    Ok(stroke)
}

/// The style fields every step may carry: `fill`, `stroke`, `opacity`,
/// `transform`.
fn style(
    o: &Fields,
    path: &str,
    default_fill: Option<Fill>,
) -> std::result::Result<Style, OpError> {
    Ok(Style {
        fill: match get(o, "fill") {
            Some(v) => Some(fill(v, &format!("{path}.fill"))?),
            None => default_fill,
        },
        stroke: get(o, "stroke")
            .map(|v| stroke(v, &format!("{path}.stroke")))
            .transpose()?,
        opacity: opt_number(o, "opacity", path)?.unwrap_or(1.0),
        transform: get(o, "transform")
            .map(|v| transform(v, &format!("{path}.transform")))
            .transpose()?
            .unwrap_or(Affine::IDENTITY),
        ..Style::default()
    })
}

fn step(
    value: &Value,
    path: &str,
    images: usize,
) -> std::result::Result<otf_2d_engine_draw::Step, OpError> {
    use otf_2d_engine_draw::Step as D;
    let o = fields(value, path)?;
    let kind = opt_str(o, "kind", path)?.unwrap_or("");
    // Fields are named as the call wrote them: `steps[0].rect.width`.
    let named = format!("{path}.{kind}");
    let path = named.as_str();
    Ok(match kind {
        "rect" => D::Rect {
            x: number(o, "x", path)?,
            y: number(o, "y", path)?,
            width: number(o, "width", path)?,
            height: number(o, "height", path)?,
            radius: radius(o, path)?,
            style: style(o, path, None)?,
        },
        "ellipse" => D::Ellipse {
            cx: number(o, "cx", path)?,
            cy: number(o, "cy", path)?,
            rx: number(o, "rx", path)?,
            ry: number(o, "ry", path)?,
            style: style(o, path, None)?,
        },
        "line" => {
            let at = format!("{path}.points");
            let points = array(get(o, "points").unwrap_or(&Value::Undefined), &at)?
                .iter()
                .enumerate()
                .map(|(i, p)| point(p, &format!("{at}[{i}]")))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            D::Line {
                points,
                style: style(o, path, None)?,
            }
        }
        "path" => D::Path {
            data: PathData::Svg(
                opt_str(o, "d", path)?
                    .ok_or_else(|| bad(&format!("{path}.d"), "is required"))?
                    .to_owned(),
            ),
            style: style(o, path, None)?,
        },
        "image" => {
            let index = opt_number(o, "image", path)?.unwrap_or(-1.0);
            if index < 0.0 || index as usize >= images {
                return Err(bad(&format!("{path}.input"), "names no image input"));
            }
            D::Image {
                image: ImageRef::new(index as u32),
                x: number(o, "x", path)?,
                y: number(o, "y", path)?,
                width: number(o, "width", path)?,
                height: number(o, "height", path)?,
                fit: match opt_str(o, "fit", path)? {
                    None | Some("fill") => Fit::Fill,
                    Some("contain") => Fit::Contain,
                    Some("cover") => Fit::Cover,
                    Some("none") => Fit::None,
                    Some(other) => {
                        return Err(bad(
                            &format!("{path}.fit"),
                            format!("unknown fit {other:?}"),
                        ));
                    }
                },
                radius: radius(o, path)?,
                opacity: opt_number(o, "opacity", path)?.unwrap_or(1.0),
                sampling: Default::default(),
                tag: None,
            }
        }
        "text" => {
            let font = opt_str(o, "font", path)?
                .ok_or_else(|| bad(&format!("{path}.font"), "is required"))?;
            let mut css = parse_font(font).map_err(|e| bad(&format!("{path}.font"), e))?;
            // CSS ends every family list in the user agent's default; here
            // that is the bundled Noto Sans, so text always has a face.
            let last = Family::Named(BUNDLED_FAMILY.to_owned());
            if !css.font.families.contains(&last) {
                css.font.families.push(last);
            }
            let text = opt_str(o, "text", path)?
                .ok_or_else(|| bad(&format!("{path}.text"), "is required"))?;
            let mut text_box = TextBox::new(
                text,
                number(o, "x", path)?,
                number(o, "y", path)?,
                css.font,
                otf_2d_engine_draw::Color::BLACK,
            );
            text_box.width = opt_number(o, "width", path)?;
            text_box.height = opt_number(o, "height", path)?;
            text_box.line_height = opt_number(o, "lineHeight", path)?.or(css.line_height);
            text_box.max_lines = opt_number(o, "maxLines", path)?.map(|n| n.max(0.0) as u32);
            text_box.ellipsis = matches!(get(o, "ellipsis"), Some(Value::Bool(true)));
            text_box.padding = opt_number(o, "padding", path)?.unwrap_or(0.0);
            text_box.background = get(o, "background")
                .map(|v| fill(v, &format!("{path}.background")))
                .transpose()?;
            text_box.align = match opt_str(o, "align", path)? {
                None | Some("start") => Align::Start,
                Some("end") => Align::End,
                Some("left") => Align::Left,
                Some("right") => Align::Right,
                Some("center") => Align::Center,
                Some(other) => {
                    return Err(bad(
                        &format!("{path}.align"),
                        format!("unknown align {other:?}"),
                    ));
                }
            };
            text_box.valign = match opt_str(o, "valign", path)? {
                None | Some("top") => VAlign::Top,
                Some("middle") => VAlign::Middle,
                Some("bottom") => VAlign::Bottom,
                Some(other) => {
                    return Err(bad(
                        &format!("{path}.valign"),
                        format!("unknown valign {other:?}"),
                    ));
                }
            };
            text_box.direction = match opt_str(o, "direction", path)? {
                None | Some("auto") => Direction::Auto,
                Some("ltr") => Direction::Ltr,
                Some("rtl") => Direction::Rtl,
                Some(other) => {
                    return Err(bad(
                        &format!("{path}.direction"),
                        format!("unknown direction {other:?}"),
                    ));
                }
            };
            text_box.style = style(o, path, Some(Fill::from(otf_2d_engine_draw::Color::BLACK)))?;
            D::Text(text_box)
        }
        "group" => {
            let at = format!("{path}.steps");
            let steps = array(get(o, "steps").unwrap_or(&Value::Undefined), &at)?
                .iter()
                .enumerate()
                .map(|(i, s)| step(s, &format!("{at}[{i}]"), images))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let clip = get(o, "clip")
                .map(|c| clip(c, &format!("{path}.clip")))
                .transpose()?;
            D::Group {
                steps,
                transform: get(o, "transform")
                    .map(|v| transform(v, &format!("{path}.transform")))
                    .transpose()?
                    .unwrap_or(Affine::IDENTITY),
                opacity: opt_number(o, "opacity", path)?.unwrap_or(1.0),
                blend: otf_2d_engine_draw::BlendMode::SrcOver,
                isolated: false,
                knockout: false,
                shadows: Vec::new(),
                clip,
                tag: None,
            }
        }
        other => return Err(bad(path, format!("unknown step kind {other:?}"))),
    })
}

fn clip(value: &Value, path: &str) -> std::result::Result<ClipShape, OpError> {
    let o = fields(value, path)?;
    if let Some(rect) = get(o, "rect") {
        let p = format!("{path}.rect");
        let r = fields(rect, &p)?;
        return Ok(ClipShape::Rect {
            x: number(r, "x", &p)?,
            y: number(r, "y", &p)?,
            width: number(r, "width", &p)?,
            height: number(r, "height", &p)?,
            radius: radius(r, &p)?,
        });
    }
    if let Some(ellipse) = get(o, "ellipse") {
        let p = format!("{path}.ellipse");
        let e = fields(ellipse, &p)?;
        return Ok(ClipShape::Ellipse {
            cx: number(e, "cx", &p)?,
            cy: number(e, "cy", &p)?,
            rx: number(e, "rx", &p)?,
            ry: number(e, "ry", &p)?,
        });
    }
    if let Some(path_value) = get(o, "path") {
        let p = format!("{path}.path");
        let d = opt_str(fields(path_value, &p)?, "d", &p)?
            .ok_or_else(|| bad(&format!("{p}.d"), "is required"))?;
        return Ok(ClipShape::Path(PathData::Svg(d.to_owned())));
    }
    Err(bad(path, "a clip is { rect }, { ellipse } or { path }"))
}

fn placement(value: Option<&Value>) -> std::result::Result<Placement, OpError> {
    let Some(value) = value.filter(|v| !matches!(v, Value::Undefined | Value::Null)) else {
        return Ok(Placement::At(0.0, 0.0));
    };
    let o = fields(value, "placement")?;
    if let Some(t) = get(o, "transform") {
        return Ok(Placement::Transform(transform(t, "placement.transform")?));
    }
    if let Some(dpi) = opt_number(o, "dpi", "placement")? {
        let unit = match opt_str(o, "unit", "placement")? {
            Some("pt") => SceneUnit::Point,
            Some("mm") => SceneUnit::Millimeter,
            Some("px") => SceneUnit::Pixel,
            _ => return Err(bad("placement.unit", "must be \"pt\", \"mm\" or \"px\"")),
        };
        return Ok(Placement::Scaled(f64::from(dpi), unit));
    }
    Ok(Placement::At(
        f64::from(opt_number(o, "left", "placement")?.unwrap_or(0.0)),
        f64::from(opt_number(o, "top", "placement")?.unwrap_or(0.0)),
    ))
}

/// Parses `["draw", { steps, fonts, images, placement }]`'s payload.
pub(super) fn parse(value: Option<&Value>) -> std::result::Result<DrawStep, OpError> {
    let o = fields(value.unwrap_or(&Value::Undefined), "draw")?;
    let images = match get(o, "images") {
        Some(v) => array(v, "images")?
            .iter()
            .map(|image| {
                let i = fields(image, "images[]")?;
                let bytes = get(i, "bytes")
                    .and_then(Value::as_bytes)
                    .ok_or_else(|| bad("images[]", "must be bytes"))?
                    .to_vec();
                let steps = match get(i, "steps") {
                    Some(Value::Array(steps)) => steps
                        .iter()
                        .map(parse_step)
                        .collect::<std::result::Result<_, _>>()?,
                    _ => Vec::new(),
                };
                Ok((bytes, parse_open(get(i, "open"))?, steps))
            })
            .collect::<std::result::Result<Vec<_>, OpError>>()?,
        None => Vec::new(),
    };
    let fonts = match get(o, "fonts") {
        Some(v) => array(v, "fonts")?
            .iter()
            .enumerate()
            .map(|(i, f)| {
                f.as_bytes()
                    .map(<[u8]>::to_vec)
                    .ok_or_else(|| bad(&format!("fonts[{i}]"), "must be bytes"))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?,
        None => Vec::new(),
    };
    let mut drawing = Drawing::new(1.0, 1.0);
    drawing.steps = array(get(o, "steps").unwrap_or(&Value::Undefined), "steps")?
        .iter()
        .enumerate()
        .map(|(i, s)| step(s, &format!("steps[{i}]"), images.len()))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(DrawStep {
        drawing,
        placement: placement(get(o, "placement"))?,
        fonts,
        images,
    })
}

// ---- running ----------------------------------------------------------------

/// The bundled family every text falls back to.
const BUNDLED_FAMILY: &str = "Noto Sans";

/// The bundled fonts, parsed once per process; every call's collection
/// shares their fingerprints (otf-fonts D37), and the bytes are read in
/// place from the program rather than copied.
fn bundled() -> &'static [Font] {
    static FONTS: OnceLock<Vec<Font>> = OnceLock::new();
    FONTS.get_or_init(|| {
        otf_fonts_bundled::FONTS
            .iter()
            .filter_map(|f| Font::from_static(f.data, 0).ok())
            .collect()
    })
}

/// The build's field path as the call wrote it: each step named by its
/// kind (`steps[0].rect.width`), style fields flat on the step, path data
/// `d` and an image step's source `input`.
fn js_field(field: &str, drawing: &Drawing) -> String {
    use otf_2d_engine_draw::Step as D;
    let mut out = Vec::new();
    let mut level: Option<&[D]> = Some(&drawing.steps);
    for segment in field.split('.') {
        match segment {
            "style" => continue,
            "data" => out.push("d".to_owned()),
            "image" => out.push("input".to_owned()),
            _ => out.push(segment.to_owned()),
        }
        let index = segment
            .strip_prefix("steps[")
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(|n| n.parse::<usize>().ok());
        if let (Some(index), Some(steps)) = (index, level) {
            let step = steps.get(index);
            let kind = match step {
                Some(D::Rect { .. }) => "rect",
                Some(D::Ellipse { .. }) => "ellipse",
                Some(D::Line { .. }) => "line",
                Some(D::Path { .. }) => "path",
                Some(D::Image { .. }) => "image",
                Some(D::Text(_)) => "text",
                Some(D::Group { .. }) => "group",
                _ => "",
            };
            if !kind.is_empty() {
                out.push(kind.to_owned());
            }
            level = match step {
                Some(D::Group { steps, .. }) => Some(steps),
                _ => None,
            };
        }
    }
    out.join(".")
}

/// Draws `step` over `image`; failures surface at the terminal as an
/// invalid argument naming the field.
pub(super) fn apply(
    image: Image,
    step: DrawStep,
    cancel: &Cancel,
) -> std::result::Result<Image, PixelsError> {
    let mut fonts = Collection::new();
    for (i, bytes) in step.fonts.into_iter().enumerate() {
        fonts.add_data(Arc::from(bytes)).map_err(|e| {
            PixelsError::invalid_argument("draw", format!("fonts[{i}] is not a font file: {e}"))
        })?;
    }
    for font in bundled() {
        fonts.add(font.clone());
    }
    // Generic families resolve to the bundled faces, after any the call lent
    // under those names: a call that lends "Inter" and asks for sans-serif
    // gets Noto Sans unless it names Inter.
    for generic in [
        Generic::Serif,
        Generic::SansSerif,
        Generic::Monospace,
        Generic::Cursive,
        Generic::Fantasy,
        Generic::SystemUi,
    ] {
        fonts.set_generic(generic, &[BUNDLED_FAMILY]);
    }
    fonts.set_generic(Generic::Math, &["Noto Sans Math", BUNDLED_FAMILY]);

    let mut images = DrawImages::new();
    let mut sizes = Vec::with_capacity(step.images.len());
    for (i, (bytes, open, steps)) in step.images.into_iter().enumerate() {
        let input = pipeline(bytes, open, steps, cancel)?;
        let descriptor = input.descriptor()?;
        sizes.push((descriptor.width, descriptor.height));
        images.add(&input).map_err(|e| {
            PixelsError::invalid_argument("draw", format!("image input {i} failed: {e}"))
        })?;
    }

    let mut scene = match step.placement {
        Placement::Scaled(_, unit) => Scene::with_unit(unit),
        _ => Scene::new(),
    };
    let resources = Resources::fonts(&fonts).with_images(&sizes);
    build(&step.drawing, &mut scene, &resources, &Limits::default()).map_err(|e| {
        PixelsError::invalid_argument(
            "draw",
            format!("{}: {}", js_field(&e.field, &step.drawing), e.problem),
        )
    })?;
    let placement = match step.placement {
        Placement::At(x, y) => DrawPlacement::at(x, y),
        Placement::Scaled(dpi, unit) => DrawPlacement::scaled(dpi, unit),
        Placement::Transform(m) => DrawPlacement::transform(m),
    };
    Ok(image.draw(
        DrawScene::new(scene).with_fonts(fonts).with_images(images),
        placement,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Value {
        Value::String(text.to_owned())
    }
    fn n(value: f64) -> Value {
        Value::Number(value)
    }
    fn obj(fields: Vec<(&str, Value)>) -> Value {
        Value::Object(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }
    fn rect(fields: Vec<(&str, Value)>) -> Value {
        // The first field of a name wins, so overrides go first.
        let mut all = fields;
        all.extend([
            ("kind", s("rect")),
            ("x", n(0.0)),
            ("y", n(0.0)),
            ("width", n(4.0)),
            ("height", n(4.0)),
        ]);
        obj(all)
    }
    fn payload(steps: Vec<Value>, placement: Option<Value>) -> Value {
        let mut fields = vec![("steps", Value::Array(steps))];
        if let Some(p) = placement {
            fields.push(("placement", p));
        }
        obj(fields)
    }
    fn canvas() -> Image {
        Image::from_raw(
            otf_pixels::ImageDescriptor::with_limits(
                8,
                8,
                otf_pixels::PixelFormat::Rgb8,
                &otf_pixels::Limits::default(),
            )
            .unwrap(),
            vec![0; 8 * 8 * 3],
        )
        .unwrap()
    }
    fn pixels(image: Image) -> Vec<u8> {
        image
            .output(
                otf_pixels::Format::Raw,
                otf_pixels::EncodeOptions::default(),
            )
            .bytes()
            .unwrap()
    }

    #[test]
    fn steps_parse_to_the_drawing_with_defaults() {
        let step = parse(Some(&payload(
            vec![rect(vec![("fill", s("#ff0000"))])],
            None,
        )))
        .unwrap();
        assert_eq!(step.placement, Placement::At(0.0, 0.0));
        let otf_2d_engine_draw::Step::Rect { style, radius, .. } = &step.drawing.steps[0] else {
            panic!("not a rect");
        };
        assert_eq!(*radius, Radius::None);
        assert_eq!(style.opacity, 1.0);
        assert!(matches!(style.fill, Some(Fill::Color(Ink::Rgb(_)))));
    }

    #[test]
    fn parse_errors_name_the_field_as_written() {
        let err = |steps| parse(Some(&payload(steps, None))).unwrap_err().to_string();
        assert!(err(vec![rect(vec![("fill", s("nope"))])]).contains("steps[0].rect.fill"));
        assert!(
            err(vec![rect(vec![("fill", s("device-cmyk(0 0 0 1)"))])])
                .contains("steps[0].rect.fill")
        );
        assert!(err(vec![obj(vec![("kind", s("star"))])]).contains("unknown step kind"));
        let group = obj(vec![
            ("kind", s("group")),
            ("steps", Value::Array(vec![rect(vec![("x", s("1"))])])),
        ]);
        assert!(err(vec![group]).contains("steps[0].group.steps[0].rect.x"));
        let text = obj(vec![
            ("kind", s("text")),
            ("text", s("a")),
            ("x", n(0.0)),
            ("y", n(0.0)),
            ("font", s("12px")),
        ]);
        assert!(err(vec![text]).contains("steps[0].text.font"));
    }

    #[test]
    fn text_always_ends_in_the_bundled_family() {
        let text = obj(vec![
            ("kind", s("text")),
            ("text", s("a")),
            ("x", n(0.0)),
            ("y", n(0.0)),
            ("font", s("12px Inter")),
        ]);
        let step = parse(Some(&payload(vec![text], None))).unwrap();
        let otf_2d_engine_draw::Step::Text(text) = &step.drawing.steps[0] else {
            panic!("not text");
        };
        assert_eq!(
            text.font.families,
            [
                Family::Named("Inter".into()),
                Family::Named(BUNDLED_FAMILY.into())
            ]
        );
    }

    #[test]
    fn placements_parse() {
        let place = |p| parse(Some(&payload(vec![], Some(p)))).unwrap().placement;
        assert_eq!(
            place(obj(vec![("left", n(3.0)), ("top", n(4.0))])),
            Placement::At(3.0, 4.0)
        );
        assert_eq!(
            place(obj(vec![("dpi", n(300.0)), ("unit", s("mm"))])),
            Placement::Scaled(300.0, SceneUnit::Millimeter)
        );
        assert!(matches!(
            place(obj(vec![(
                "transform",
                Value::Array(vec![n(2.0), n(0.0), n(0.0), n(2.0), n(1.0), n(1.0)])
            )])),
            Placement::Transform(_)
        ));
        assert!(
            parse(Some(&payload(
                vec![],
                Some(obj(vec![("dpi", n(300.0)), ("unit", s("in"))]))
            )))
            .is_err()
        );
    }

    #[test]
    fn build_errors_name_the_field_as_written() {
        let group = obj(vec![
            ("kind", s("group")),
            ("steps", Value::Array(vec![rect(vec![("width", n(-1.0))])])),
        ]);
        let step = parse(Some(&payload(vec![group], None))).unwrap();
        let err = pixels_err(step);
        assert!(err.contains("steps[0].group.steps[0].rect.width"), "{err}");
    }

    fn pixels_err(step: DrawStep) -> String {
        match apply(canvas(), step, &Cancel::never()) {
            Err(e) => e.to_string(),
            Ok(image) => image
                .output(
                    otf_pixels::Format::Raw,
                    otf_pixels::EncodeOptions::default(),
                )
                .bytes()
                .unwrap_err()
                .to_string(),
        }
    }

    #[test]
    fn a_rect_lands_on_the_image() {
        let step = parse(Some(&payload(
            vec![rect(vec![
                ("width", n(2.0)),
                ("height", n(2.0)),
                ("fill", s("#fff")),
            ])],
            Some(obj(vec![("left", n(4.0)), ("top", n(4.0))])),
        )))
        .unwrap();
        let out = pixels(apply(canvas(), step, &Cancel::never()).unwrap());
        let at = |x: usize, y: usize| out[(y * 8 + x) * 3];
        assert_eq!((at(4, 4), at(5, 5), at(3, 3), at(6, 6)), (255, 255, 0, 0));
    }

    #[test]
    fn a_font_that_is_not_one_is_named() {
        let mut step = parse(Some(&payload(vec![], None))).unwrap();
        step.fonts.push(vec![1, 2, 3]);
        assert!(pixels_err(step).contains("fonts[0]"));
    }

    #[test]
    fn js_field_maps_build_paths() {
        let step = parse(Some(&payload(
            vec![obj(vec![
                ("kind", s("group")),
                (
                    "steps",
                    Value::Array(vec![obj(vec![("kind", s("path")), ("d", s("M0 0"))])]),
                ),
            ])],
            None,
        )))
        .unwrap();
        assert_eq!(
            js_field("steps[0].steps[0].data", &step.drawing),
            "steps[0].group.steps[0].path.d"
        );
        assert_eq!(
            js_field("steps[0].style.opacity", &step.drawing),
            "steps[0].group.opacity"
        );
    }
}
