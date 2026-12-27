//! Commands accepted by the core. Every variant is validated in `Session::apply`
//! before it changes the model; the PDF adapter replays the same commands.
use serde::{Deserialize, Serialize};

use crate::model::{Field, Metadata, OcrLayer, Overlay, PageId, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Axis {
    #[default]
    Vertical,
    Horizontal,
}

/// A page copied from another file opened in the same session. The adapter reads the
/// geometry and the existing annotations; the core only records them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedPage {
    /// 0-based page number in the source document.
    pub source_index: u32,
    pub width: f32,
    pub height: f32,
    pub rotation: i32,
    #[serde(default)]
    pub objects: Vec<Overlay>,
    #[serde(default)]
    pub fields: Vec<Field>,
}

/// One bookmark: title, target page and nesting level (0 = top level).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bookmark {
    pub title: String,
    pub page_id: PageId,
    pub level: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRegions {
    pub page_id: PageId,
    pub rects: Vec<Rect>,
}

/// Removal of the text drawn inside `region`, optionally replaced by new objects.
/// `continuation` carries text that did not fit and is placed on following pages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextEdit {
    pub region: Rect,
    #[serde(default)]
    pub replacement: Option<Overlay>,
    #[serde(default)]
    pub continuation: Vec<Continuation>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Continuation {
    pub page_id: PageId,
    pub object: Overlay,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Security {
    /// `None` for both passwords saves an unencrypted copy.
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    /// PDF permission bits (print, copy, modify…).
    #[serde(default)]
    pub permissions: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", content = "args", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Operation {
    RotatePages { page_ids: Vec<PageId>, degrees: i32 },
    /// Moves the pages, keeping their relative order, in front of `before` (or to the end).
    MovePages { page_ids: Vec<PageId>, #[serde(default)] before: Option<PageId> },
    DeletePages { page_ids: Vec<PageId> },
    DuplicatePages { page_ids: Vec<PageId> },
    InsertPages { source: u32, #[serde(default)] before: Option<PageId>, pages: Vec<ImportedPage> },
    /// Cuts one page in two along `at` (0–1 of the width or height); the parts replace it.
    SplitPage { page_id: PageId, axis: Axis, at: f32 },
    AddObjects { page_id: PageId, objects: Vec<Overlay> },
    UpdateObject { page_id: PageId, object: Overlay },
    RemoveObjects { page_id: PageId, ids: Vec<u32> },
    /// Removes objects of the given kinds (all kinds when `None`) from the pages.
    ClearObjects { page_ids: Vec<PageId>, kinds: Option<Vec<String>> },
    SetMetadata { metadata: Metadata },
    SetOcr { page_id: PageId, layer: OcrLayer },
    RemoveOcr { page_ids: Vec<PageId> },
    /// Adds form fields; names must be new.
    AddFields { page_id: PageId, fields: Vec<Field> },
    SetFieldValue { name: String, value: String, #[serde(default)] export: Option<String> },
    RemoveFields { names: Vec<String> },
    /// Replaces the bookmark tree.
    SetBookmarks { items: Vec<Bookmark> },
    /// Permanently removes text, vectors and images inside the regions.
    Redact { regions: Vec<PageRegions> },
    /// Removes existing text inside regions and writes the replacements.
    ReplaceText { page_id: PageId, edits: Vec<TextEdit> },
    Flatten { page_ids: Vec<PageId>, fields: bool, annotations: bool },
    Compress { quality: u8, max_dpi: u32 },
    SetSecurity { security: Security },
    /// Replaces the image drawn by one `Do` of the page with a registered image. The
    /// new image fills the place of the old one; everything else on the page stays.
    ReplaceImage { page_id: PageId, xobject: u64, occurrence: u32, src: u32 },
}

impl Operation {
    pub fn name(&self) -> &'static str {
        match self {
            Operation::RotatePages { .. } => "rotatePages",
            Operation::MovePages { .. } => "movePages",
            Operation::DeletePages { .. } => "deletePages",
            Operation::DuplicatePages { .. } => "duplicatePages",
            Operation::InsertPages { .. } => "insertPages",
            Operation::SplitPage { .. } => "splitPage",
            Operation::AddObjects { .. } => "addObjects",
            Operation::UpdateObject { .. } => "updateObject",
            Operation::RemoveObjects { .. } => "removeObjects",
            Operation::ClearObjects { .. } => "clearObjects",
            Operation::SetBookmarks { .. } => "setBookmarks",
            Operation::SetMetadata { .. } => "setMetadata",
            Operation::SetOcr { .. } => "setOcr",
            Operation::RemoveOcr { .. } => "removeOcr",
            Operation::AddFields { .. } => "addFields",
            Operation::SetFieldValue { .. } => "setFieldValue",
            Operation::RemoveFields { .. } => "removeFields",
            Operation::Redact { .. } => "redact",
            Operation::ReplaceText { .. } => "replaceText",
            Operation::Flatten { .. } => "flatten",
            Operation::Compress { .. } => "compress",
            Operation::SetSecurity { .. } => "setSecurity",
            Operation::ReplaceImage { .. } => "replaceImage",
        }
    }

    /// Operations that may be part of a saved chain. Chains never touch credentials.
    pub fn allowed_in_flow(&self) -> bool {
        !matches!(self, Operation::SetSecurity { .. } | Operation::InsertPages { .. } | Operation::ReplaceImage { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreError {
    pub code: &'static str,
    pub message: String,
}

impl CoreError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

pub type CoreResult<T> = Result<T, CoreError>;

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

/// Upper bounds for values that arrive from the interface.
pub mod limits {
    pub const OBJECTS_PER_COMMAND: usize = 20_000;
    pub const PAGES: usize = 10_000;
    pub const TEXT_LENGTH: usize = 100_000;
    pub const OCR_WORDS: usize = 50_000;
    pub const FIELDS_PER_COMMAND: usize = 5_000;
}

pub fn valid_color(value: &str) -> bool {
    value.len() == 7
        && value.starts_with('#')
        && value.as_bytes()[1..].iter().all(|b| b.is_ascii_hexdigit())
}

pub fn valid_text(value: &str) -> bool {
    value.chars().count() <= limits::TEXT_LENGTH && !value.contains('\0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_json_round_trip() {
        let json = r#"{"op":"rotatePages","args":{"pageIds":[3,4],"degrees":90}}"#;
        let op: Operation = serde_json::from_str(json).unwrap();
        assert_eq!(op, Operation::RotatePages { page_ids: vec![3, 4], degrees: 90 });
        assert_eq!(serde_json::to_string(&op).unwrap(), json);
        assert_eq!(op.name(), "rotatePages");
    }

    #[test]
    fn unknown_command_is_rejected() {
        assert!(serde_json::from_str::<Operation>(r#"{"op":"formatDisk","args":{}}"#).is_err());
    }

    #[test]
    fn color_validation() {
        assert!(valid_color("#142947"));
        assert!(!valid_color("red") && !valid_color("#14294g") && !valid_color("#1429477"));
    }
}
