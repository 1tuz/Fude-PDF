//! Document model shared by the command core and the PDF adapter.
//!
//! Coordinates of overlay objects are stored in *page space*: units are PDF user units
//! of the page (points multiplied by `/UserUnit`), the origin is the top-left corner of
//! the CropBox, `x` grows to the right and `y` grows downwards. Screen rotation and zoom
//! are applied only when the interface draws a page.
use serde::{Deserialize, Serialize};

pub type PageId = u32;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    pub id: PageId,
    /// CropBox size in user units, before `/Rotate`.
    pub width: f32,
    pub height: f32,
    /// Normalised `/Rotate`: one of 0, 90, 180, 270. The page is shown turned clockwise.
    pub rotation: i32,
}

impl PageInfo {
    /// Size of the page as displayed, after rotation.
    pub fn view_size(&self) -> (f32, f32) {
        if self.rotation % 180 == 0 {
            (self.width, self.height)
        } else {
            (self.height, self.width)
        }
    }

    /// View space (origin top-left of the displayed page, y down) → page space.
    pub fn view_to_page(&self, x: f32, y: f32) -> (f32, f32) {
        match self.rotation.rem_euclid(360) {
            90 => (y, self.height - x),
            180 => (self.width - x, self.height - y),
            270 => (self.width - y, x),
            _ => (x, y),
        }
    }

    /// Page space → view space.
    pub fn page_to_view(&self, x: f32, y: f32) -> (f32, f32) {
        match self.rotation.rem_euclid(360) {
            90 => (self.height - y, x),
            180 => (self.width - x, self.height - y),
            270 => (y, self.width - x),
            _ => (x, y),
        }
    }

    /// Angle (degrees, clockwise on screen) at which an object drawn in page space
    /// with `angle` appears in view space.
    pub fn view_angle(&self, angle: f32) -> f32 {
        (angle + self.rotation as f32).rem_euclid(360.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Font {
    #[default]
    Manrope,
    Prata,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextStyle {
    pub text: String,
    #[serde(default)]
    pub font: Font,
    /// Font size in user units.
    pub size: f32,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub underline: bool,
    #[serde(default)]
    pub strike: bool,
    #[serde(default)]
    pub align: Align,
    /// Extra tracking in user units.
    #[serde(default)]
    pub tracking: f32,
    /// Line height as a fraction of the font size.
    #[serde(default = "line_height")]
    pub line_height: f32,
}

fn line_height() -> f32 {
    1.3
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle { text: String::new(), font: Font::Manrope, size: 12.0, bold: false, italic: false, underline: false, strike: false, align: Align::Left, tracking: 0.0, line_height: 1.3 }
    }
}

/// Handwritten or typed signature, stored without page coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Ink {
    /// Strokes in pad units; `width` is the pen width in the same units.
    Drawn { lines: Vec<Vec<[f32; 2]>>, width: f32 },
    Typed { name: String },
}

/// Freehand drawing: strokes in frame units relative to the object box.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Drawing {
    pub lines: Vec<Vec<[f32; 2]>>,
    pub width: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShapeStyle {
    /// Fill colour as `#rrggbb`, or `none`.
    #[serde(default = "fill_default")]
    pub fill: String,
    #[serde(default = "fill_default")]
    pub stroke: String,
    #[serde(default = "stroke_default")]
    pub stroke_width: f32,
}

fn fill_default() -> String {
    "none".into()
}
fn stroke_default() -> f32 {
    2.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRef {
    /// Index in the session image registry.
    pub src: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkTarget {
    /// `http(s)` URL, `mailto:` or an internal destination expressed as page index.
    #[serde(default)]
    pub url: Option<String>,
    /// 1-based page number inside this document.
    #[serde(default)]
    pub page: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Kind {
    Text(TextStyle),
    Signature(Ink),
    Image(ImageRef),
    Square(ShapeStyle),
    Circle(ShapeStyle),
    Highlight,
    Underline,
    StrikeOut,
    Ink(Drawing),
    Note { text: String },
    Link(LinkTarget),
}

impl Kind {
    pub fn name(&self) -> &'static str {
        match self {
            Kind::Text(_) => "text",
            Kind::Signature(_) => "signature",
            Kind::Image(_) => "image",
            Kind::Square(_) => "square",
            Kind::Circle(_) => "circle",
            Kind::Highlight => "highlight",
            Kind::Underline => "underline",
            Kind::StrikeOut => "strikeOut",
            Kind::Ink(_) => "ink",
            Kind::Note { .. } => "note",
            Kind::Link(_) => "link",
        }
    }

    /// Objects that become part of the page content when annotations are flattened.
    /// Links and notes keep their annotation semantics and stay as they are.
    pub fn flattenable(&self) -> bool {
        matches!(self, Kind::Highlight | Kind::Underline | Kind::StrikeOut | Kind::Square(_) | Kind::Circle(_) | Kind::Ink(_))
    }

    /// Objects the interface shows as a filled or stroked box in `Overlay::color`.
    pub fn uses_color(&self) -> bool {
        matches!(
            self,
            Kind::Text(_)
                | Kind::Signature(_)
                | Kind::Square(_)
                | Kind::Circle(_)
                | Kind::Highlight
                | Kind::Underline
                | Kind::StrikeOut
                | Kind::Ink(_)
        )
    }
}

/// An object placed on a page. Objects are kept in the model until export, where the
/// adapter writes them into the PDF (page content or annotations).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Overlay {
    pub id: u32,
    #[serde(flatten)]
    pub kind: Kind,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default = "default_color")]
    pub color: String,
    /// 0–100.
    #[serde(default = "default_opacity")]
    pub opacity: u8,
    /// Degrees, clockwise around the centre of the box.
    #[serde(default)]
    pub angle: f32,
    /// Accessible name for the interface; not written to the PDF.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

pub fn default_color() -> String {
    "#142947".into()
}
fn default_opacity() -> u8 {
    100
}

impl Overlay {
    pub fn opacity_fraction(&self) -> f32 {
        self.opacity.min(100) as f32 / 100.0
    }

    /// Whether width and height are independent (signatures, images, text) or locked.
    pub fn free_aspect(&self) -> bool {
        matches!(self.kind, Kind::Signature(_) | Kind::Image(_) | Kind::Text(_))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub keywords: Option<String>,
    /// Creation and modification dates as ISO 8601 strings.
    #[serde(default)]
    pub created: Option<String>,
    #[serde(default)]
    pub modified: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum FieldType {
    #[default]
    Text,
    Checkbox,
    Radio,
    Combobox,
    List,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    /// Fully qualified field name; radio buttons of one group share it.
    pub name: String,
    #[serde(rename = "type")]
    pub field_type: FieldType,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub options: Vec<String>,
    /// Export value of a checkbox or of one radio widget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<String>,
    #[serde(default)]
    pub multiline: bool,
}

/// One recognised word with its box in page space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrWord {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// 0–100 estimate; not a guarantee of correctness.
    pub confidence: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrLayer {
    pub language: String,
    pub words: Vec<OcrWord>,
    /// Mean word confidence 0–100.
    pub confidence: f32,
}

/// Rectangle in page space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn is_valid(&self) -> bool {
        [self.x, self.y, self.w, self.h].iter().all(|v| v.is_finite()) && self.w >= 0.0 && self.h >= 0.0
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.right() && other.x < self.right() && self.y < other.bottom() && other.y < self.bottom()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(rotation: i32) -> PageInfo {
        PageInfo { id: 1, width: 200.0, height: 100.0, rotation }
    }

    #[test]
    fn rotation_round_trips() {
        for r in [0, 90, 180, 270] {
            let p = page(r);
            for (x, y) in [(0.0, 0.0), (200.0, 0.0), (12.5, 77.25), (0.0, 100.0)] {
                let (vx, vy) = p.page_to_view(x, y);
                let (px, py) = p.view_to_page(vx, vy);
                assert!((px - x).abs() < 0.01 && (py - y).abs() < 0.01, "{r}: {x},{y} → {px},{py}");
            }
        }
    }

    #[test]
    fn clockwise_rotation_moves_top_left_to_top_right() {
        let p = page(90);
        assert_eq!(p.view_size(), (100.0, 200.0));
        assert_eq!(p.page_to_view(0.0, 0.0), (100.0, 0.0));
        assert_eq!(p.page_to_view(0.0, 100.0), (0.0, 0.0));
        assert_eq!(p.view_angle(-90.0), 0.0);
    }

    #[test]
    fn overlay_json_matches_prototype_shape() {
        let o: Overlay = serde_json::from_str(
            r#"{"id":1,"kind":"text","text":"Япония","size":40,"x":1,"y":2,"w":3,"h":4,"align":"center"}"#,
        )
        .unwrap();
        assert_eq!(o.font_name(), "Manrope");
        assert_eq!(o.opacity, 100);
        let s = serde_json::to_string(&o).unwrap();
        assert!(s.contains("\"kind\":\"text\"") && s.contains("\"align\":\"center\""), "{s}");
    }

    impl Overlay {
        fn font_name(&self) -> &'static str {
            match &self.kind {
                Kind::Text(t) => match t.font {
                    Font::Manrope => "Manrope",
                    Font::Prata => "Prata",
                },
                _ => "",
            }
        }
    }
}
