use std::collections::{HashMap, HashSet};
use std::path::Path;

use kurbo::{Affine, BezPath, Circle, Ellipse, Line, Point, Rect, Shape, Vec2};
use roxmltree::{Document, Node};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shellmind_core::policy::{MAX_SVG_BYTES, read_regular_file_bounded};
use shellmind_core::{LogicalRect, Result, VisionError};

/// Maximum XML / `<use>` nesting depth allowed while parsing and walking an SVG tree.
/// Enforced pre-parse to protect both `roxmltree::Document::parse` and `<use>` expansion from
/// stack overflow on hostile deeply nested inputs.
pub const MAX_SVG_DEPTH: u32 = 128;

/// Maximum total visited/expanded SVG element evaluations allowed (blocks `<use>` DAG bombs).
pub const MAX_SVG_EXPANSIONS: usize = 100_000;

/// Parsed SVG `viewBox` rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SvgViewBox {
    pub min_x: f64,
    pub min_y: f64,
    pub width: f64,
    pub height: f64,
}

/// Extracted SVG `<text>` / `<tspan>` element with both user-space and viewport-mapped bounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SvgTextItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub text: String,
    pub user_bbox: LogicalRect,
    pub viewport_bbox: LogicalRect,
}

/// Extracted SVG geometric shape (`path`, `rect`, `circle`, `ellipse`, `line`, `polyline`, `polygon`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SvgShapeItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub tag: String,
    pub user_bbox: LogicalRect,
    pub viewport_bbox: LogicalRect,
}

/// Complete structural inspection output for an SVG document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SvgInspection {
    pub width: f64,
    pub height: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_box: Option<SvgViewBox>,
    pub preserve_aspect_ratio: String,
    pub texts: Vec<SvgTextItem>,
    pub shapes: Vec<SvgShapeItem>,
    pub total_elements: usize,
}

/// Loads an SVG file (via single-open `fstat` & bounded 32 MiB read) and parses it.
pub fn inspect_svg_file(path: &Path, include_shapes: bool) -> Result<SvgInspection> {
    let bytes = read_regular_file_bounded(path, MAX_SVG_BYTES)?;
    let raw = String::from_utf8(bytes)
        .map_err(|e| VisionError::InvalidInput(format!("SVG file is not valid UTF-8: {e}")))?;
    inspect_svg_str(&raw, include_shapes)
}

/// Parses an SVG XML string using `roxmltree` + `kurbo` with full affine transforms,
/// exact Bezier/arc extrema, `<defs>`/`<symbol>`/`<use>`, `<text>`/`<tspan>`, and `viewBox` mapping.
pub fn inspect_svg_str(svg_xml: &str, include_shapes: bool) -> Result<SvgInspection> {
    if svg_xml.len() as u64 > MAX_SVG_BYTES {
        return Err(VisionError::PayloadTooLarge(format!(
            "SVG content {} bytes exceeds {} byte limit",
            svg_xml.len(),
            MAX_SVG_BYTES
        )));
    }

    check_xml_nesting_depth(svg_xml, MAX_SVG_DEPTH)?;

    let doc = Document::parse(svg_xml)
        .map_err(|e| VisionError::InvalidInput(format!("invalid SVG XML: {e}")))?;

    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err(VisionError::InvalidInput(format!(
            "expected root <svg> element, found <{}>",
            root.tag_name().name()
        )));
    }

    let view_box = root.attribute("viewBox").and_then(parse_view_box);
    let attr_w = root.attribute("width").and_then(parse_length);
    let attr_h = root.attribute("height").and_then(parse_length);

    let width = attr_w
        .or_else(|| view_box.map(|vb| vb.width))
        .unwrap_or(300.0);
    let height = attr_h
        .or_else(|| view_box.map(|vb| vb.height))
        .unwrap_or(150.0);

    let preserve_aspect_ratio = root
        .attribute("preserveAspectRatio")
        .unwrap_or("xMidYMid meet")
        .trim()
        .to_string();

    let viewport_mapper = build_viewport_affine(view_box, width, height, &preserve_aspect_ratio);

    // Index all elements with an `id` attribute for `<use href="#id">` resolution.
    let mut id_map: HashMap<&str, Node<'_, '_>> = HashMap::new();
    for node in doc.descendants() {
        if node.is_element()
            && let Some(id) = node.attribute("id")
        {
            id_map.insert(id, node);
        }
    }

    // Parse simple `.class { prop: val; ... }` rules from `<style>` elements for
    // text-anchor / font-size resolution (bounded against hostile SVGs).
    let style_rules: HashMap<String, Vec<(String, String)>> = doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "style")
        .map(|n| collect_node_text(n))
        .map(|css| parse_css_class_rules(&css))
        .fold(HashMap::new(), |mut acc, rules| {
            for (class, declarations) in rules {
                acc.entry(class)
                    .or_insert_with(Vec::new)
                    .extend(declarations);
            }
            acc
        });

    let mut ctx = WalkContext {
        id_map: &id_map,
        viewport_mapper,
        include_shapes,
        texts: Vec::new(),
        shapes: Vec::new(),
        total_elements: 0,
        active_use_ids: HashSet::new(),
        style_rules,
    };

    let root_tf = root
        .attribute("transform")
        .map_or(Affine::IDENTITY, parse_transform_list);

    for child in root.children() {
        if child.is_element() {
            ctx.walk_iterative(child, root_tf)?;
        }
    }

    Ok(SvgInspection {
        width,
        height,
        view_box,
        preserve_aspect_ratio,
        texts: ctx.texts,
        shapes: ctx.shapes,
        total_elements: ctx.total_elements,
    })
}

enum WalkFrame<'a, 'input> {
    Visit {
        node: Node<'a, 'input>,
        parent_tf: Affine,
        depth: u32,
    },
    ExitUse(String),
}

struct WalkContext<'a, 'input> {
    id_map: &'a HashMap<&'a str, Node<'a, 'input>>,
    viewport_mapper: Affine,
    include_shapes: bool,
    texts: Vec<SvgTextItem>,
    shapes: Vec<SvgShapeItem>,
    total_elements: usize,
    active_use_ids: HashSet<String>,
    style_rules: HashMap<String, Vec<(String, String)>>,
}

impl<'a, 'input> WalkContext<'a, 'input> {
    /// Explicit-stack iterative walker (zero call-stack recursion, immune to stack overflow even in
    /// debug builds on deeply nested `<g>` trees or deep `<use>` chains).
    fn walk_iterative(&mut self, root_child: Node<'a, 'input>, root_tf: Affine) -> Result<()> {
        let mut stack: Vec<WalkFrame<'a, 'input>> = vec![WalkFrame::Visit {
            node: root_child,
            parent_tf: root_tf,
            depth: 0,
        }];

        while let Some(frame) = stack.pop() {
            let (node, parent_tf, depth) = match frame {
                WalkFrame::ExitUse(id) => {
                    self.active_use_ids.remove(&id);
                    continue;
                }
                WalkFrame::Visit {
                    node,
                    parent_tf,
                    depth,
                } => (node, parent_tf, depth),
            };

            if depth > MAX_SVG_DEPTH {
                return Err(VisionError::PayloadTooLarge(format!(
                    "SVG nesting depth exceeded maximum limit ({MAX_SVG_DEPTH})"
                )));
            }

            let tag = node.tag_name().name();
            // Skip non-rendered definition and paint-server containers unless directly referenced via `<use>`.
            if matches!(
                tag,
                "defs"
                    | "symbol"
                    | "style"
                    | "metadata"
                    | "title"
                    | "desc"
                    | "clipPath"
                    | "mask"
                    | "marker"
                    | "pattern"
                    | "filter"
                    | "foreignObject"
            ) {
                continue;
            }

            self.total_elements += 1;
            if self.total_elements > MAX_SVG_EXPANSIONS {
                return Err(VisionError::PayloadTooLarge(format!(
                    "SVG element expansion count exceeded maximum limit ({MAX_SVG_EXPANSIONS})"
                )));
            }

            let local_tf = node
                .attribute("transform")
                .map_or(Affine::IDENTITY, parse_transform_list);
            let current_tf = parent_tf * local_tf;

            match tag {
                "svg" => {
                    let x = node.attribute("x").and_then(parse_length).unwrap_or(0.0);
                    let y = node.attribute("y").and_then(parse_length).unwrap_or(0.0);
                    let mut nested_tf = current_tf * Affine::translate((x, y));
                    if let Some(vb) = node.attribute("viewBox").and_then(parse_view_box) {
                        let nw = node
                            .attribute("width")
                            .and_then(parse_length)
                            .unwrap_or(vb.width);
                        let nh = node
                            .attribute("height")
                            .and_then(parse_length)
                            .unwrap_or(vb.height);
                        let par = node
                            .attribute("preserveAspectRatio")
                            .unwrap_or("xMidYMid meet");
                        nested_tf *= build_viewport_affine(Some(vb), nw, nh, par);
                    }
                    let children: Vec<_> = node.children().filter(Node::is_element).collect();
                    for child in children.into_iter().rev() {
                        stack.push(WalkFrame::Visit {
                            node: child,
                            parent_tf: nested_tf,
                            depth: depth + 1,
                        });
                    }
                }
                "use" => {
                    let href = node
                        .attribute("href")
                        .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")));
                    if let Some(target_id) = href.and_then(|h| h.strip_prefix('#'))
                        && !self.active_use_ids.contains(target_id)
                        && let Some(&target_node) = self.id_map.get(target_id)
                    {
                        let x = node.attribute("x").and_then(parse_length).unwrap_or(0.0);
                        let y = node.attribute("y").and_then(parse_length).unwrap_or(0.0);
                        let mut use_tf = current_tf * Affine::translate((x, y));

                        // If referencing a `<symbol>` with viewBox and `<use>` has width/height, map it.
                        if target_node.tag_name().name() == "symbol"
                            && let Some(sym_vb) =
                                target_node.attribute("viewBox").and_then(parse_view_box)
                        {
                            let uw = node
                                .attribute("width")
                                .and_then(parse_length)
                                .unwrap_or(sym_vb.width);
                            let uh = node
                                .attribute("height")
                                .and_then(parse_length)
                                .unwrap_or(sym_vb.height);
                            let par = target_node
                                .attribute("preserveAspectRatio")
                                .unwrap_or("xMidYMid meet");
                            use_tf *= build_viewport_affine(Some(sym_vb), uw, uh, par);
                        }

                        self.active_use_ids.insert(target_id.to_string());
                        stack.push(WalkFrame::ExitUse(target_id.to_string()));
                        if target_node.tag_name().name() == "symbol" {
                            let children: Vec<_> =
                                target_node.children().filter(Node::is_element).collect();
                            for child in children.into_iter().rev() {
                                stack.push(WalkFrame::Visit {
                                    node: child,
                                    parent_tf: use_tf,
                                    depth: depth + 1,
                                });
                            }
                        } else {
                            stack.push(WalkFrame::Visit {
                                node: target_node,
                                parent_tf: use_tf,
                                depth: depth + 1,
                            });
                        }
                    }
                }
                "text" => {
                    self.collect_text(node, current_tf);
                }
                "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" => {
                    if self.include_shapes
                        && let Some(bez) = element_to_bezpath(node)
                    {
                        let transformed = current_tf * bez;
                        let user_rect = transformed.bounding_box();
                        let vp_rect = (self.viewport_mapper * transformed).bounding_box();
                        self.shapes.push(SvgShapeItem {
                            id: node.attribute("id").map(String::from),
                            tag: tag.to_string(),
                            user_bbox: kurbo_to_logical(user_rect),
                            viewport_bbox: kurbo_to_logical(vp_rect),
                        });
                    }
                }
                _ => {
                    let children: Vec<_> = node.children().filter(Node::is_element).collect();
                    for child in children.into_iter().rev() {
                        stack.push(WalkFrame::Visit {
                            node: child,
                            parent_tf: current_tf,
                            depth: depth + 1,
                        });
                    }
                }
            }
        }

        Ok(())
    }

    fn collect_text(&mut self, node: Node<'a, 'input>, tf: Affine) {
        let base_x = node
            .attribute("x")
            .and_then(parse_first_number)
            .unwrap_or(0.0);
        let base_y = node
            .attribute("y")
            .and_then(parse_first_number)
            .unwrap_or(0.0);
        let font_size = extract_style_prop(node, "font-size", &self.style_rules)
            .and_then(|raw| parse_length(&raw))
            .unwrap_or(16.0);
        // text-anchor inherits down the tree; resolve self first then ancestors.
        let anchor = std::iter::once(node)
            .chain(node.ancestors())
            .find_map(|el| {
                extract_style_prop(el, "text-anchor", &self.style_rules)
                    .map(|raw| TextAnchor::from_str(&raw))
            })
            .unwrap_or(TextAnchor::Start);

        let mut cursor_x = base_x;
        let mut cursor_y = base_y;

        // Collect direct text and `<tspan>` children cleanly.
        let has_tspan = node
            .children()
            .any(|c| c.is_element() && c.tag_name().name() == "tspan");

        if !has_tspan {
            let text = collect_node_text(node);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let est_w = (trimmed.chars().count() as f64) * font_size * 0.6;
                let rect =
                    Self::anchor_rect(anchor, cursor_x, cursor_y - font_size, est_w, font_size);
                self.push_text(node.attribute("id"), trimmed, rect, tf);
            }
            return;
        }

        for child in node.children() {
            if child.is_text() {
                let txt = child.text().unwrap_or("").trim();
                if !txt.is_empty() {
                    let est_w = (txt.chars().count() as f64) * font_size * 0.6;
                    let rect =
                        Self::anchor_rect(anchor, cursor_x, cursor_y - font_size, est_w, font_size);
                    self.push_text(node.attribute("id"), txt, rect, tf);
                    cursor_x += est_w;
                }
            } else if child.is_element() && child.tag_name().name() == "tspan" {
                if let Some(x) = child.attribute("x").and_then(parse_first_number) {
                    cursor_x = x;
                }
                if let Some(y) = child.attribute("y").and_then(parse_first_number) {
                    cursor_y = y;
                }
                cursor_x += child
                    .attribute("dx")
                    .and_then(parse_first_number)
                    .unwrap_or(0.0);
                cursor_y += child
                    .attribute("dy")
                    .and_then(parse_first_number)
                    .unwrap_or(0.0);
                let span_fs = extract_style_prop(child, "font-size", &self.style_rules)
                    .and_then(|raw| parse_length(&raw))
                    .unwrap_or(font_size);
                // tspan may override the inherited text-anchor.
                let span_anchor = extract_style_prop(child, "text-anchor", &self.style_rules)
                    .map_or(anchor, |raw| TextAnchor::from_str(&raw));
                let txt = collect_node_text(child);
                let trimmed = txt.trim();
                if !trimmed.is_empty() {
                    let est_w = (trimmed.chars().count() as f64) * span_fs * 0.6;
                    let rect = Self::anchor_rect(
                        span_anchor,
                        cursor_x,
                        cursor_y - span_fs,
                        est_w,
                        span_fs,
                    );
                    self.push_text(
                        child.attribute("id").or_else(|| node.attribute("id")),
                        trimmed,
                        rect,
                        tf,
                    );
                    cursor_x += est_w;
                }
            }
        }
    }

    /// Applies `text-anchor` alignment to a locally computed text rectangle:
    /// `middle` centers the estimated width on `cursor_x`, `end` right-aligns it.
    fn anchor_rect(anchor: TextAnchor, cursor_x: f64, top: f64, est_w: f64, font: f64) -> Rect {
        let x0 = match anchor {
            TextAnchor::Start => cursor_x,
            TextAnchor::Middle => cursor_x - est_w / 2.0,
            TextAnchor::End => cursor_x - est_w,
        };
        Rect::new(x0, top, x0 + est_w, top + font)
    }

    fn push_text(&mut self, id: Option<&str>, text: &str, local_rect: Rect, tf: Affine) {
        let path = local_rect.to_path(0.1);
        let user_rect = (tf * &path).bounding_box();
        let vp_rect = (self.viewport_mapper * (tf * path)).bounding_box();
        self.texts.push(SvgTextItem {
            id: id.map(String::from),
            text: text.to_string(),
            user_bbox: kurbo_to_logical(user_rect),
            viewport_bbox: kurbo_to_logical(vp_rect),
        });
    }
}

/// O(N) non-recursive XML element depth pre-check run BEFORE `roxmltree::Document::parse`,
/// guaranteeing hostile deeply-nested XML (`<g>` x 10,000) returns `PayloadTooLarge` instead of
/// overflowing the thread stack inside `roxmltree`'s parser.
fn check_xml_nesting_depth(xml: &str, max_depth: u32) -> Result<()> {
    let bytes = xml.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut depth: u32 = 0;

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // Handle XML comments `<!-- ... -->`
        if bytes[i..].starts_with(b"<!--") {
            if let Some(rel) = xml[i + 4..].find("-->") {
                i = i + 4 + rel + 3;
                continue;
            }
            break;
        }
        // Handle CDATA `<![CDATA[ ... ]]>`
        if bytes[i..].starts_with(b"<![CDATA[") {
            if let Some(rel) = xml[i + 9..].find("]]>") {
                i = i + 9 + rel + 3;
                continue;
            }
            break;
        }
        // Handle processing instructions `<? ... ?>`
        if bytes[i..].starts_with(b"<?") {
            if let Some(rel) = xml[i + 2..].find("?>") {
                i = i + 2 + rel + 2;
                continue;
            }
            break;
        }
        // Handle declarations `<!DOCTYPE ...>` / `<!ENTITY ...>`
        if bytes[i..].starts_with(b"<!") {
            let mut quote: Option<u8> = None;
            let mut j = i + 2;
            while j < len {
                let b = bytes[j];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    j += 1;
                    break;
                }
                j += 1;
            }
            i = j;
            continue;
        }

        let is_closing = i + 1 < len && bytes[i + 1] == b'/';
        let mut quote: Option<u8> = None;
        let mut j = i + 1;
        let mut last_non_ws = b'<';
        while j < len {
            let b = bytes[j];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                j += 1;
                break;
            } else if !b.is_ascii_whitespace() {
                last_non_ws = b;
            }
            j += 1;
        }

        if is_closing {
            depth = depth.saturating_sub(1);
        } else if last_non_ws != b'/' {
            depth += 1;
            if depth > max_depth {
                return Err(VisionError::PayloadTooLarge(format!(
                    "SVG XML nesting depth exceeded maximum limit ({max_depth})"
                )));
            }
        }
        i = j;
    }

    Ok(())
}

fn collect_node_text(node: Node<'_, '_>) -> String {
    let mut out = String::new();
    for desc in node.descendants() {
        if desc.is_text()
            && let Some(t) = desc.text()
        {
            out.push_str(t);
        }
    }
    out
}

fn element_to_bezpath(node: Node<'_, '_>) -> Option<BezPath> {
    match node.tag_name().name() {
        "path" => {
            let d = node.attribute("d")?;
            BezPath::from_svg(d).ok()
        }
        "rect" => {
            let x = node.attribute("x").and_then(parse_length).unwrap_or(0.0);
            let y = node.attribute("y").and_then(parse_length).unwrap_or(0.0);
            let w = node
                .attribute("width")
                .and_then(parse_length)
                .unwrap_or(0.0);
            let h = node
                .attribute("height")
                .and_then(parse_length)
                .unwrap_or(0.0);
            Some(Rect::new(x, y, x + w, y + h).to_path(0.1))
        }
        "circle" => {
            let cx = node.attribute("cx").and_then(parse_length).unwrap_or(0.0);
            let cy = node.attribute("cy").and_then(parse_length).unwrap_or(0.0);
            let r = node.attribute("r").and_then(parse_length).unwrap_or(0.0);
            Some(Circle::new((cx, cy), r).to_path(0.1))
        }
        "ellipse" => {
            let cx = node.attribute("cx").and_then(parse_length).unwrap_or(0.0);
            let cy = node.attribute("cy").and_then(parse_length).unwrap_or(0.0);
            let rx = node.attribute("rx").and_then(parse_length).unwrap_or(0.0);
            let ry = node.attribute("ry").and_then(parse_length).unwrap_or(0.0);
            Some(Ellipse::new((cx, cy), (rx, ry), 0.0).to_path(0.1))
        }
        "line" => {
            let x1 = node.attribute("x1").and_then(parse_length).unwrap_or(0.0);
            let y1 = node.attribute("y1").and_then(parse_length).unwrap_or(0.0);
            let x2 = node.attribute("x2").and_then(parse_length).unwrap_or(0.0);
            let y2 = node.attribute("y2").and_then(parse_length).unwrap_or(0.0);
            Some(Line::new((x1, y1), (x2, y2)).to_path(0.1))
        }
        "polyline" | "polygon" => {
            let pts_attr = node.attribute("points")?;
            let nums = parse_number_list(pts_attr);
            if nums.len() < 2 {
                return None;
            }
            let mut path = BezPath::new();
            path.move_to(Point::new(nums[0], nums[1]));
            for chunk in nums[2..].as_chunks::<2>().0 {
                path.line_to(Point::new(chunk[0], chunk[1]));
            }
            if node.tag_name().name() == "polygon" {
                path.close_path();
            }
            Some(path)
        }
        _ => None,
    }
}

fn kurbo_to_logical(r: Rect) -> LogicalRect {
    if !r.x0.is_finite()
        || !r.y0.is_finite()
        || !r.x1.is_finite()
        || !r.y1.is_finite()
        || (r.is_zero_area() && r.x0 == 0.0 && r.y0 == 0.0 && r.x1 == 0.0 && r.y1 == 0.0)
    {
        return LogicalRect::new(0.0, 0.0, 0.0, 0.0);
    }
    LogicalRect::new(r.x0, r.y0, (r.x1 - r.x0).max(0.0), (r.y1 - r.y0).max(0.0))
}

/// Maximum `.class { ... }` rules parsed from `<style>` elements (DoS bound).
const MAX_SVG_STYLE_RULES: usize = 256;
/// Maximum characters of CSS text parsed from a single `<style>` element.
const MAX_SVG_STYLE_BYTES: usize = 64 * 1024;

/// SVG `text-anchor` alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextAnchor {
    Start,
    Middle,
    End,
}

impl TextAnchor {
    fn from_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "middle" | "center" => Self::Middle,
            "end" | "right" => Self::End,
            _ => Self::Start,
        }
    }
}

/// Parses `style="key: val; key2: val2"` declarations into lowercase key/value pairs.
fn parse_style_declarations(style_attr: &str) -> Vec<(String, String)> {
    style_attr
        .split(';')
        .filter_map(|decl| decl.split_once(':'))
        .map(|(key, val)| (key.trim().to_ascii_lowercase(), val.trim().to_string()))
        .filter(|(key, _)| !key.is_empty())
        .collect()
}

/// Parses simple `.classname { key: val; ... }` rules out of `<style>` element text.
/// Bounded by [`MAX_SVG_STYLE_RULES`] / [`MAX_SVG_STYLE_BYTES`] to keep hostile SVGs cheap.
fn parse_css_class_rules(css_text: &str) -> HashMap<String, Vec<(String, String)>> {
    let mut rules = HashMap::new();
    if css_text.len() > MAX_SVG_STYLE_BYTES {
        return rules;
    }
    // Bounded scanner over explicit `.class { ... }` spans (robust against malformed CSS).
    let mut rest = css_text;
    while rules.len() < MAX_SVG_STYLE_RULES {
        let Some(dot) = rest.find('.') else {
            break;
        };
        let Some(open_rel) = rest[dot..].find('{') else {
            break;
        };
        let selector = rest[dot + 1..dot + open_rel].trim().to_string();
        let Some(close_rel) = rest[dot + open_rel..].find('}') else {
            break;
        };
        let body = &rest[dot + open_rel + 1..dot + open_rel + close_rel];
        let declarations = parse_style_declarations(body);
        if !selector.is_empty() && !declarations.is_empty() {
            // Only the first class token of compound selectors (e.g. `.a.b`) is keyed.
            let class = selector
                .split(['.', ' ', ',', ':'])
                .find(|token| !token.is_empty())
                .unwrap_or(selector.as_str())
                .to_string();
            rules
                .entry(class)
                .or_insert_with(Vec::new)
                .extend(declarations);
        }
        rest = &rest[dot + open_rel + close_rel + 1..];
    }
    rules
}

/// Resolves a presentation property for `node` with correct CSS precedence:
/// inline `style` attribute > `.class` rule from `<style>` > direct attribute.
/// Returns the raw property value string.
fn extract_style_prop<'a>(
    node: Node<'a, 'a>,
    prop: &str,
    rules: &HashMap<String, Vec<(String, String)>>,
) -> Option<String> {
    // 1. Inline style attribute wins.
    if let Some(style_attr) = node.attribute("style")
        && let Some((_, val)) = parse_style_declarations(style_attr)
            .into_iter()
            .find(|(key, _)| key == prop)
    {
        return Some(val);
    }
    // 2. Class rules from `<style>` (self, then ancestors for inherited semantics).
    for element in std::iter::once(node).chain(node.ancestors()) {
        if let Some(class) = element.attribute("class")
            && let Some(declarations) = class
                .split_whitespace()
                .find_map(|token| rules.get(token.trim_start_matches('.')))
            && let Some((_, val)) = declarations.iter().rev().find(|(key, _)| key == prop)
        {
            return Some(val.clone());
        }
    }
    // 3. Direct presentation attribute on the element itself.
    node.attribute(prop).map(str::to_owned)
}

fn build_viewport_affine(
    view_box: Option<SvgViewBox>,
    width: f64,
    height: f64,
    preserve_aspect_ratio: &str,
) -> Affine {
    let Some(vb) = view_box else {
        return Affine::IDENTITY;
    };
    if !vb.min_x.is_finite()
        || !vb.min_y.is_finite()
        || !vb.width.is_finite()
        || !vb.height.is_finite()
        || !width.is_finite()
        || !height.is_finite()
        || vb.width <= 0.0
        || vb.height <= 0.0
        || width <= 0.0
        || height <= 0.0
    {
        return Affine::IDENTITY;
    }

    let parts: Vec<&str> = preserve_aspect_ratio.split_whitespace().collect();
    let align = parts.first().copied().unwrap_or("xMidYMid");
    let meet_or_slice = parts.get(1).copied().unwrap_or("meet");

    let sx = width / vb.width;
    let sy = height / vb.height;

    if align == "none" {
        return Affine::scale_non_uniform(sx, sy) * Affine::translate((-vb.min_x, -vb.min_y));
    }

    let scale = if meet_or_slice == "slice" {
        sx.max(sy)
    } else {
        sx.min(sy)
    };

    let extra_x = width - vb.width * scale;
    let extra_y = height - vb.height * scale;

    let tx = if align.starts_with("xMin") {
        0.0
    } else if align.starts_with("xMax") {
        extra_x
    } else {
        extra_x / 2.0
    };

    let ty = if align.ends_with("YMin") {
        0.0
    } else if align.ends_with("YMax") {
        extra_y
    } else {
        extra_y / 2.0
    };

    Affine::translate((tx, ty)) * Affine::scale(scale) * Affine::translate((-vb.min_x, -vb.min_y))
}

fn parse_view_box(s: &str) -> Option<SvgViewBox> {
    let nums = parse_number_list(s);
    if nums.len() == 4 {
        Some(SvgViewBox {
            min_x: nums[0],
            min_y: nums[1],
            width: nums[2],
            height: nums[3],
        })
    } else {
        None
    }
}

fn parse_length(s: &str) -> Option<f64> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unit_start = trimmed
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E')))
        .unwrap_or(trimmed.len());
    let (num_part, unit_part) = trimmed.split_at(unit_start);
    let val = num_part.parse::<f64>().ok().filter(|v| v.is_finite())?;
    let unit = unit_part.trim().to_ascii_lowercase();
    let factor = match unit.as_str() {
        "pt" => 96.0 / 72.0,
        "pc" | "em" | "rem" => 16.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "ex" => 8.0,
        _ => 1.0,
    };
    let scaled = val * factor;
    scaled.is_finite().then_some(scaled)
}

fn parse_first_number(s: &str) -> Option<f64> {
    parse_number_list(s).into_iter().next()
}

fn parse_number_list(s: &str) -> Vec<f64> {
    s.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|tok| !tok.is_empty())
        .filter_map(|tok| tok.parse::<f64>().ok().filter(|v| v.is_finite()))
        .collect()
}

/// Parses an SVG `transform="..."` attribute supporting `translate`, `scale`, `rotate`,
/// `skewX`, `skewY`, and `matrix`.
pub fn parse_transform_list(attr: &str) -> Affine {
    let mut acc = Affine::IDENTITY;
    let mut rest = attr.trim();

    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().trim_start_matches(',').trim();
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(')') else {
            break;
        };
        let args = parse_number_list(&after_open[..close]);
        let next = match name {
            "translate" => {
                let tx = args.first().copied().unwrap_or(0.0);
                let ty = args.get(1).copied().unwrap_or(0.0);
                Affine::translate(Vec2::new(tx, ty))
            }
            "scale" => {
                let sx = args.first().copied().unwrap_or(1.0);
                let sy = args.get(1).copied().unwrap_or(sx);
                Affine::scale_non_uniform(sx, sy)
            }
            "rotate" => {
                let deg = args.first().copied().unwrap_or(0.0);
                let rad = deg.to_radians();
                if args.len() >= 3 {
                    let cx = args[1];
                    let cy = args[2];
                    Affine::translate((cx, cy))
                        * Affine::rotate(rad)
                        * Affine::translate((-cx, -cy))
                } else {
                    Affine::rotate(rad)
                }
            }
            "skewX" => {
                let deg = args.first().copied().unwrap_or(0.0);
                Affine::new([1.0, 0.0, deg.to_radians().tan(), 1.0, 0.0, 0.0])
            }
            "skewY" => {
                let deg = args.first().copied().unwrap_or(0.0);
                Affine::new([1.0, deg.to_radians().tan(), 0.0, 1.0, 0.0, 0.0])
            }
            "matrix" if args.len() == 6 => {
                Affine::new([args[0], args[1], args[2], args[3], args[4], args[5]])
            }
            _ => Affine::IDENTITY,
        };
        acc *= next;
        rest = after_open[close + 1..].trim();
    }

    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_viewbox_transforms_use_tspan_and_exact_bezier_extrema() {
        let svg = r##"
        <svg xmlns="http://www.w3.org/2000/svg" width="400" height="200" viewBox="0 0 200 100">
          <defs>
            <rect id="btn" x="0" y="0" width="40" height="20"/>
          </defs>
          <g transform="translate(10, 20)">
            <use href="#btn" x="5" y="5"/>
            <path id="curve" d="M 0 50 C 0 0, 100 0, 100 50 Z"/>
            <text id="lbl" x="10" y="40" font-size="10">
              <tspan>Hello</tspan>
              <tspan dx="4" dy="12">World &amp; &lt;Rust&gt;</tspan>
            </text>
          </g>
        </svg>
        "##;

        let res = inspect_svg_str(svg, true).unwrap();
        assert_eq!(res.width, 400.0);
        assert_eq!(res.height, 200.0);
        assert_eq!(res.texts.len(), 2);
        assert_eq!(res.texts[0].text, "Hello");
        assert_eq!(res.texts[1].text, "World & <Rust>");

        // `<use href="#btn">` at (10+5, 20+5) = (15, 25), size 40x20 -> viewport 2x = (30, 50, 80, 40)
        let btn = res
            .shapes
            .iter()
            .find(|s| s.id.as_deref() == Some("btn"))
            .unwrap();
        assert!((btn.user_bbox.x - 15.0).abs() < 1e-6);
        assert!((btn.user_bbox.y - 25.0).abs() < 1e-6);
        assert!((btn.viewport_bbox.x - 30.0).abs() < 1e-6);
        assert!((btn.viewport_bbox.width - 80.0).abs() < 1e-6);

        // Cubic Bezier `M 0 50 C 0 0, 100 0, 100 50`: exact y extrema is 12.5 (NOT control-point 0.0!)
        // After translate(10, 20): y_min = 32.5, y_max = 70.0 -> height = 37.5
        let curve = res
            .shapes
            .iter()
            .find(|s| s.id.as_deref() == Some("curve"))
            .unwrap();
        assert!((curve.user_bbox.y - 32.5).abs() < 1e-3);
        assert!((curve.user_bbox.height - 37.5).abs() < 1e-3);
    }

    #[test]
    fn self_referential_use_does_not_infinite_loop() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg"><g id="loop"><use href="#loop"/></g></svg>"##;
        let res = inspect_svg_str(svg, true).unwrap();
        assert!(res.total_elements >= 1);
    }

    #[test]
    fn deep_nesting_returns_payload_too_large_without_stack_overflow() {
        let mut svg = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg">"#);
        for _ in 0..500 {
            svg.push_str("<g>");
        }
        svg.push_str(r#"<rect width="10" height="10"/>"#);
        for _ in 0..500 {
            svg.push_str("</g>");
        }
        svg.push_str("</svg>");

        let err = inspect_svg_str(&svg, true).unwrap_err();
        assert!(matches!(err, VisionError::PayloadTooLarge(_)));
    }

    #[test]
    fn exponential_use_dag_bomb_returns_payload_too_large() {
        let mut svg = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg"><defs>"#);
        svg.push_str(r#"<g id="g0"><rect width="1" height="1"/></g>"#);
        for i in 1..=25 {
            use std::fmt::Write;
            let _ = write!(
                svg,
                r##"<g id="g{i}"><use href="#g{prev}"/><use href="#g{prev}"/></g>"##,
                prev = i - 1
            );
        }
        svg.push_str(r##"</defs><use href="#g25"/></svg>"##);

        let err = inspect_svg_str(&svg, false).unwrap_err();
        assert!(matches!(err, VisionError::PayloadTooLarge(_)));
    }

    #[test]
    fn non_finite_numbers_and_clip_paths_are_handled_safely() {
        let svg = r#"
        <svg xmlns="http://www.w3.org/2000/svg" width="100" height="100" viewBox="0 0 NaN 100">
          <clipPath id="c"><rect x="0" y="0" width="50" height="50"/></clipPath>
          <mask id="m"><rect x="0" y="0" width="50" height="50"/></mask>
          <rect id="visible" x="10" y="10" width="20" height="20"/>
        </svg>
        "#;
        let res = inspect_svg_str(svg, true).unwrap();
        assert!(res.view_box.is_none());
        assert_eq!(res.shapes.len(), 1);
        assert_eq!(res.shapes[0].id.as_deref(), Some("visible"));
        assert!(res.shapes[0].viewport_bbox.x.is_finite());
    }

    #[test]
    fn svg_text_anchor_middle_end_and_inline_style_font_size_compute_exact_bounds() {
        // text-anchor="middle" centers the estimated width on x=100; text-anchor="end"
        // right-aligns it; inline style="font-size" overrides the attribute default.
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="200" viewBox="0 0 400 200">
            <text x="100" y="50" text-anchor="middle">AB</text>
            <text x="200" y="100" text-anchor="end">AB</text>
            <text x="50" y="150" style="font-size: 20px; text-anchor: end">AB</text>
            <text x="300" y="180" font-size="40">AB</text>
        </svg>"#;
        let result = inspect_svg_str(svg, false).expect("valid svg");
        assert_eq!(result.texts.len(), 4);

        // Each glyph pair estimates at 2 chars * font * 0.6 wide, height = font.
        // Default font-size is 16 => est_w = 19.2. All checks run on viewport_bbox with
        // width=400/height=200 and viewBox 0 0 400 200, so the mapping is identity-scale 2x!
        // viewBox 400x200 maps to width 400x200 => scale 1.0 exactly.
        let [mid, end, styled, attr40] = &result.texts[..] else {
            panic!("expected 4 text items");
        };

        // middle: x0 = 100 - 19.2/2 = 90.4
        assert!(
            (mid.viewport_bbox.x - 90.4).abs() < 1e-6,
            "middle x0 = {}",
            mid.viewport_bbox.x
        );
        assert!((mid.viewport_bbox.width - 19.2).abs() < 1e-6);
        // end: x0 = 200 - 19.2 = 180.8
        assert!(
            (end.viewport_bbox.x - 180.8).abs() < 1e-6,
            "end x0 = {}",
            end.viewport_bbox.x
        );

        // Inline style font-size 20 => est_w = 24, anchor end => x0 = 50 - 24 = 26.
        assert!(
            (styled.viewport_bbox.x - 26.0).abs() < 1e-6,
            "styled x0 = {}",
            styled.viewport_bbox.x
        );
        assert!((styled.viewport_bbox.width - 24.0).abs() < 1e-6);
        assert!((styled.viewport_bbox.height - 20.0).abs() < 1e-6);

        // Presentation attribute font-size 40 => est_w = 48, start anchor.
        assert!((attr40.viewport_bbox.x - 300.0).abs() < 1e-6);
        assert!((attr40.viewport_bbox.width - 48.0).abs() < 1e-6);
        assert!((attr40.viewport_bbox.height - 40.0).abs() < 1e-6);

        // CSS class rules from <style> also resolve.
        let css_svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="120" viewBox="0 0 300 120">
            <style>.hdr { font-size: 10px; text-anchor: middle; }</style>
            <text x="80" y="60" class="hdr">ABC</text>
        </svg>"#;
        let css_result = inspect_svg_str(css_svg, false).expect("valid svg");
        assert_eq!(css_result.texts.len(), 1);
        let item = &css_result.texts[0];
        // est_w = 3 * 10 * 0.6 = 18; middle => x0 = 80 - 9 = 71 (identity viewBox map).
        assert!(
            (item.viewport_bbox.x - 71.0).abs() < 1e-6,
            "css x0 = {}",
            item.viewport_bbox.x
        );
        assert!((item.viewport_bbox.width - 18.0).abs() < 1e-6);
        assert!((item.viewport_bbox.height - 10.0).abs() < 1e-6);
    }
}
