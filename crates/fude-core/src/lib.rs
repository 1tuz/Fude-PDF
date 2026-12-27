//! `fude-core`: the document model, command validation and history of Fude PDF.
//! Pure Rust without I/O; the PDF adapter in `fude-pdf` replays the same commands.

pub mod flows;
pub mod generate;
pub mod model;
pub mod ops;
pub mod session;

pub use flows::{Flow, FlowStep};
pub use generate::{page_numbers, watermark, PageNumberSpec, Position, WatermarkKind, WatermarkSpec};
pub use model::{Align, Drawing, Field, FieldType, Font, ImageRef, Ink, Kind, LinkTarget, Metadata, OcrLayer, OcrWord, Overlay, PageId, PageInfo, Rect, ShapeStyle, TextStyle};
pub use ops::{Axis, Bookmark, CoreError, CoreResult, ImportedPage, Operation, PageRegions, Security, TextEdit};
pub use session::{Change, Session, ViewState};
