//! Page geometry: boxes, rotation and conversion between *page space* (used by the
//! core model) and PDF user space.
use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::PdfResult;

/// Geometry of one page as read from the file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageGeom {
    /// MediaBox `[x0 y0 x1 y1]` in user space.
    pub media: [f32; 4],
    /// CropBox `[x0 y0 x1 y1]` in user space.
    pub crop: [f32; 4],
    /// `/UserUnit`: one page-space unit is `unit` points.
    pub unit: f32,
    /// Normalised `/Rotate` (0, 90, 180, 270).
    pub rotation: i32,
}

const MAX_TREE_DEPTH: usize = 64;

/// Value of `key` in the page dictionary or in its nearest ancestor that has it.
pub fn inherited<'a>(doc: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut current = doc.get_dictionary(page).ok()?;
    for _ in 0..MAX_TREE_DEPTH {
        if let Ok(value) = current.get(key) {
            return Some(value);
        }
        let parent = match current.get(b"Parent") {
            Ok(Object::Reference(id)) => *id,
            _ => return None,
        };
        current = doc.get_dictionary(parent).ok()?;
    }
    None
}

/// The `/Resources` dictionary of a page or form, following indirect references.
pub fn resources_dict<'a>(doc: &'a Document, owner: ObjectId) -> Option<&'a Dictionary> {
    let mut object = inherited(doc, owner, b"Resources")?;
    for _ in 0..8 {
        match object {
            Object::Reference(id) => object = doc.get_object(*id).ok()?,
            Object::Dictionary(dict) => return Some(dict),
            _ => return None,
        }
    }
    None
}

/// Reads the effective boxes of a page, following inheritance through the page tree.
pub fn page_geom(doc: &Document, page: ObjectId) -> PdfResult<PageGeom> {
    let media = inherited(doc, page, b"MediaBox").and_then(crate::pdf_rect).unwrap_or([0.0, 0.0, 612.0, 792.0]);
    let crop = inherited(doc, page, b"CropBox").and_then(crate::pdf_rect).unwrap_or(media);
    // The crop box is the intersection with the media box; an empty result falls back to the media box.
    let crop = [crop[0].max(media[0]), crop[1].max(media[1]), crop[2].min(media[2]), crop[3].min(media[3])];
    let crop = if crop[2] - crop[0] >= 1.0 && crop[3] - crop[1] >= 1.0 { crop } else { media };
    if media[2] - media[0] < 1.0 || media[3] - media[1] < 1.0 {
        return Err(crate::PdfError::new("badPage", "Страница имеет некорректный размер"));
    }
    let unit = inherited(doc, page, b"UserUnit").and_then(crate::number).filter(|u| (1.0..=75000.0).contains(u)).unwrap_or(1.0);
    let rotation = inherited(doc, page, b"Rotate").and_then(|o| o.as_i64().ok()).unwrap_or(0);
    Ok(PageGeom { media, crop, unit, rotation: normalize_rotation(rotation as i32) })
}

pub fn normalize_rotation(degrees: i32) -> i32 {
    let rounded = (degrees as f32 / 90.0).round() as i32 * 90;
    rounded.rem_euclid(360)
}

impl PageGeom {
    /// Size of the visible area in page-space units.
    pub fn size(&self) -> (f32, f32) {
        ((self.crop[2] - self.crop[0]) / self.unit, (self.crop[3] - self.crop[1]) / self.unit)
    }

    pub fn is_landscape(&self) -> bool {
        self.rotation % 180 != 0
    }

    /// Page space point → user space point.
    pub fn to_pdf_point(&self, x: f32, y: f32) -> (f32, f32) {
        (self.crop[0] + x * self.unit, self.crop[3] - y * self.unit)
    }

    /// User space point → page space point.
    pub fn to_page_point(&self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.crop[0]) / self.unit, (self.crop[3] - y) / self.unit)
    }

    /// Page-space rectangle → PDF rectangle `[x0 y0 x1 y1]`.
    pub fn to_pdf_rect(&self, rect: &fude_core::Rect) -> [f32; 4] {
        let (x0, y0) = self.to_pdf_point(rect.x, rect.y + rect.h);
        let (x1, y1) = self.to_pdf_point(rect.x + rect.w, rect.y);
        [x0, y0, x1, y1]
    }

    /// PDF rectangle → page-space rectangle.
    pub fn to_page_rect(&self, rect: [f32; 4]) -> fude_core::Rect {
        let (x, y) = self.to_page_point(rect[0], rect[3]);
        let (x1, y1) = self.to_page_point(rect[2], rect[1]);
        fude_core::Rect { x, y, w: x1 - x, h: y1 - y }
    }

    /// Matrix that maps page space onto user space: `unit 0 0 -unit crop.x0 crop.y1`.
    pub fn base_matrix(&self) -> [f32; 6] {
        [self.unit, 0.0, 0.0, -self.unit, self.crop[0], self.crop[3]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_space_has_origin_at_the_top_left_of_the_crop_box() {
        let geom = PageGeom { media: [10.0, 20.0, 310.0, 420.0], crop: [10.0, 20.0, 310.0, 420.0], unit: 1.0, rotation: 0 };
        assert_eq!(geom.size(), (300.0, 400.0));
        assert_eq!(geom.to_pdf_point(0.0, 0.0), (10.0, 420.0));
        assert_eq!(geom.to_pdf_point(300.0, 400.0), (310.0, 20.0));
        assert_eq!(geom.to_page_point(10.0, 420.0), (0.0, 0.0));
        let rect = geom.to_pdf_rect(&fude_core::Rect { x: 10.0, y: 10.0, w: 100.0, h: 50.0 });
        assert_eq!(rect, [20.0, 360.0, 120.0, 410.0]);
        assert_eq!(geom.to_page_rect(rect), fude_core::Rect { x: 10.0, y: 10.0, w: 100.0, h: 50.0 });
    }

    #[test]
    fn user_unit_scales_page_units() {
        let geom = PageGeom { media: [0.0, 0.0, 1200.0, 1600.0], crop: [0.0, 0.0, 1200.0, 1600.0], unit: 2.0, rotation: 90 };
        assert_eq!(geom.size(), (600.0, 800.0));
        assert_eq!(geom.to_pdf_point(10.0, 20.0), (20.0, 1560.0));
        assert!(geom.is_landscape());
    }

    #[test]
    fn boxes_follow_inheritance_and_crop() {
        use lopdf::{dictionary, Object};
        let mut doc = lopdf::Document::with_version("1.5");
        let root = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Pages", "MediaBox" => Object::Array(vec![0.into(), 0.into(), 200.into(), 300.into()]), "Rotate" => -90 }));
        let page = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Page", "Parent" => root, "CropBox" => Object::Array(vec![20.into(), 30.into(), 220.into(), 330.into()]) }));
        let geom = page_geom(&doc, page).unwrap();
        assert_eq!(geom.media, [0.0, 0.0, 200.0, 300.0]);
        assert_eq!(geom.crop, [20.0, 30.0, 200.0, 300.0]);
        assert_eq!(geom.rotation, 270);
    }

    #[test]
    fn rotation_is_normalised() {
        assert_eq!(normalize_rotation(-90), 270);
        assert_eq!(normalize_rotation(450), 90);
        assert_eq!(normalize_rotation(719), 0);
    }
}
