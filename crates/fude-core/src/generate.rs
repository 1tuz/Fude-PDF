//! Objects that are generated for many pages at once: page numbers and watermarks.
//! They become ordinary objects, so they can be edited and undone one by one.
use serde::{Deserialize, Serialize};

use crate::model::{Align, Font, Kind, Overlay, PageId, PageInfo, TextStyle};
use crate::ops::{valid_color, CoreError, CoreResult};
use crate::session::text_object;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Position {
    #[default]
    BottomCenter,
    BottomLeft,
    BottomRight,
    TopCenter,
    TopLeft,
    TopRight,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageNumberSpec {
    #[serde(default)]
    pub position: Position,
    #[serde(default = "one")]
    pub start: u32,
    /// `{n}` is replaced with the number, `{total}` with the number of numbered pages.
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default = "twelve")]
    pub size: f32,
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(default)]
    pub font: Font,
    #[serde(default = "margin")]
    pub margin: f32,
    #[serde(default = "hundred")]
    pub opacity: u8,
}

fn one() -> u32 {
    1
}
fn default_format() -> String {
    "{n}".into()
}
fn twelve() -> f32 {
    12.0
}
fn margin() -> f32 {
    36.0
}
fn hundred() -> u8 {
    100
}
fn default_color() -> String {
    "#636474".into()
}

impl Default for PageNumberSpec {
    fn default() -> Self {
        PageNumberSpec { position: Position::BottomCenter, start: 1, format: default_format(), size: 12.0, color: default_color(), font: Font::Manrope, margin: 36.0, opacity: 100 }
    }
}

/// Numbers the pages in the given order and returns the text object for each.
pub fn page_numbers(pages: &[(PageId, PageInfo)], spec: &PageNumberSpec) -> CoreResult<Vec<(PageId, Overlay)>> {
    if !spec.format.contains("{n}") || spec.format.chars().count() > 200 {
        return Err(CoreError::new("badArgument", "Формат номера должен содержать {n}"));
    }
    if !valid_color(&spec.color) || !(4.0..=200.0).contains(&spec.size) || spec.opacity > 100 {
        return Err(CoreError::new("badArgument", "Некорректные настройки номера страницы"));
    }
    let total = pages.len();
    let mut out = Vec::with_capacity(total);
    for (offset, (page_id, page)) in pages.iter().enumerate() {
        let text = spec.format.replace("{n}", &(spec.start + offset as u32).to_string()).replace("{total}", &total.to_string());
        let margin = spec.margin.clamp(0.0, page.width.min(page.height) / 4.0);
        let w = page.width - 2.0 * margin;
        let y = match spec.position {
            Position::BottomCenter | Position::BottomLeft | Position::BottomRight => page.height - margin - spec.size * 1.3,
            Position::TopCenter | Position::TopLeft | Position::TopRight => margin,
        };
        let align = match spec.position {
            Position::BottomLeft | Position::TopLeft => Align::Left,
            Position::BottomRight | Position::TopRight => Align::Right,
            _ => Align::Center,
        };
        let mut object = text_object(0, &text, margin, y, w, spec.size);
        if let Kind::Text(style) = &mut object.kind {
            style.align = align;
            style.font = spec.font;
        }
        object.color = spec.color.clone();
        object.opacity = spec.opacity;
        out.push((*page_id, object));
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WatermarkKind {
    Text { text: String },
    /// Index in the session image registry.
    Image { src: u32, width: f32, height: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatermarkSpec {
    #[serde(flatten)]
    pub kind: WatermarkKind,
    #[serde(default = "thirty")]
    pub angle: f32,
    /// 0–100.
    #[serde(default = "fifteen")]
    pub opacity: u8,
    #[serde(default = "default_color")]
    pub color: String,
    /// Text size as a fraction of the short side; image width as a fraction of the page width.
    #[serde(default = "scale")]
    pub scale: f32,
}

fn thirty() -> f32 {
    30.0
}
fn fifteen() -> u8 {
    15
}
fn scale() -> f32 {
    0.1
}

impl Default for WatermarkSpec {
    fn default() -> Self {
        WatermarkSpec { kind: WatermarkKind::Text { text: String::new() }, angle: 30.0, opacity: 15, color: default_color(), scale: 0.1 }
    }
}

/// Places one watermark object on each page, centred and rotated.
pub fn watermark(pages: &[(PageId, PageInfo)], spec: &WatermarkSpec) -> CoreResult<Vec<(PageId, Overlay)>> {
    if !spec.angle.is_finite() || spec.opacity > 100 || !valid_color(&spec.color) || !(0.01..=4.0).contains(&spec.scale) {
        return Err(CoreError::new("badArgument", "Некорректные настройки водяного знака"));
    }
    let mut out = Vec::with_capacity(pages.len());
    for (page_id, page) in pages {
        let diagonal = (page.width * page.width + page.height * page.height).sqrt();
        let object = match &spec.kind {
            WatermarkKind::Text { text } => {
                if text.trim().is_empty() || text.chars().count() > 500 {
                    return Err(CoreError::new("badArgument", "Введите текст водяного знака"));
                }
                let size = page.width.min(page.height) * spec.scale;
                let w = diagonal * 1.2;
                let mut object = text_object(0, text, (page.width - w) / 2.0, (page.height - size * 1.3) / 2.0, w, size);
                if let Kind::Text(style) = &mut object.kind {
                    style.align = Align::Center;
                }
                object
            }
            WatermarkKind::Image { src, width, height } => {
                let (src, width, height) = (*src, *width, *height);
                let w = page.width * spec.scale;
                let h = if width > 0.0 && height > 0.0 { w * height / width } else { w };
                Overlay {
                    id: 0,
                    kind: Kind::Image(crate::model::ImageRef { src }),
                    x: (page.width - w) / 2.0,
                    y: (page.height - h) / 2.0,
                    w,
                    h,
                    color: String::new(),
                    opacity: 100,
                    angle: 0.0,
                    label: None,
                }
            }
        };
        // The text object starts with the ink colour; the mark takes the colour chosen for it.
        out.push((*page_id, Overlay { color: spec.color.clone(), opacity: spec.opacity, angle: spec.angle, ..object }));
    }
    Ok(out)
}

/// Extra style kept for callers that build text objects themselves.
pub fn style(text: &str, size: f32, font: Font, align: Align) -> TextStyle {
    TextStyle { text: text.to_string(), font, size, bold: false, italic: false, underline: false, strike: false, align, tracking: 0.0, line_height: 1.3 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages() -> Vec<(PageId, PageInfo)> {
        vec![(1, PageInfo { id: 1, width: 595.0, height: 842.0, rotation: 0 }), (2, PageInfo { id: 2, width: 842.0, height: 595.0, rotation: 0 })]
    }

    #[test]
    fn numbers_follow_order_and_format() {
        let spec = PageNumberSpec { start: 3, format: "{n} / {total}".into(), ..PageNumberSpec::default() };
        let out = page_numbers(&pages(), &spec).unwrap();
        assert_eq!(out.len(), 2);
        let Kind::Text(a) = &out[0].1.kind else { panic!() };
        let Kind::Text(b) = &out[1].1.kind else { panic!() };
        assert_eq!(a.text, "3 / 2");
        assert_eq!(b.text, "4 / 2");
        assert!((out[1].1.y - (595.0 - 36.0 - 12.0 * 1.3)).abs() < 0.01);
        assert!(page_numbers(&pages(), &PageNumberSpec { format: "n".into(), ..Default::default() }).is_err());
    }

    #[test]
    fn watermark_takes_the_chosen_colour_and_opacity() {
        let spec = WatermarkSpec { kind: WatermarkKind::Text { text: "Копия".into() }, opacity: 25, color: "#aa3355".into(), ..Default::default() };
        let out = watermark(&pages(), &spec).unwrap();
        assert!(out.iter().all(|(_, object)| object.color == "#aa3355" && object.opacity == 25), "{out:?}");
    }

    #[test]
    fn text_watermark_is_centred() {
        let spec = WatermarkSpec { kind: WatermarkKind::Text { text: "Копия".into() }, opacity: 20, ..WatermarkSpec::default() };
        let out = watermark(&pages(), &spec).unwrap();
        let (page, o) = &out[0];
        assert_eq!(*page, 1);
        assert!((o.x + o.w / 2.0 - 297.5).abs() < 0.01);
        assert_eq!(o.opacity, 20);
        assert!(watermark(&pages(), &WatermarkSpec { kind: WatermarkKind::Text { text: " ".into() }, ..Default::default() }).is_err());
    }
}
