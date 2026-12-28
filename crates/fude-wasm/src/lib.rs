//! wasm-bindgen boundary between the Fude PDF web interface and the Rust core.
//!
//! The boundary is deliberately thin: every method takes and returns JSON, so the
//! TypeScript side only serializes commands (`Operation` of `fude-core`) and reads
//! state. Files cross as bytes. Nothing here touches the DOM, storage or the network;
//! the module runs inside a Web Worker.
use fude_core::{Flow, Operation, Overlay, PageInfo, PageId};
use fude_pdf::session::{ExportOptions, Session};
use fude_pdf::{compare, export, fonts, inspect, images, Face};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;

/// Error for the interface: `{"code", "message"}` with a message that is safe to show
/// and never contains document content.
#[derive(Debug, Clone, Serialize)]
pub struct EngineError {
    pub code: String,
    pub message: String,
}

impl From<fude_pdf::PdfError> for EngineError {
    fn from(error: fude_pdf::PdfError) -> Self {
        EngineError { code: error.code, message: error.message }
    }
}

impl From<fude_core::CoreError> for EngineError {
    fn from(error: fude_core::CoreError) -> Self {
        EngineError { code: error.code.to_string(), message: error.message }
    }
}

impl From<serde_json::Error> for EngineError {
    fn from(error: serde_json::Error) -> Self {
        EngineError { code: "badJson".into(), message: format!("Не удалось разобрать данные: {error}") }
    }
}

type Result<T> = std::result::Result<T, EngineError>;

fn js<T: Serialize>(value: &T) -> Result<JsValue> {
    Ok(JsValue::from_str(&serde_json::to_string(value)?))
}

fn parse<T: DeserializeOwned>(text: &str) -> Result<T> {
    Ok(serde_json::from_str(text)?)
}

fn js_error(error: EngineError) -> JsValue {
    JsValue::from_str(&serde_json::to_string(&error).unwrap_or_else(|_| "{\"code\":\"internal\",\"message\":\"Ошибка\"}".into()))
}

/// Installs the panic hook that prints Rust panics to the console.
#[wasm_bindgen]
pub fn init() {
    console_error_panic_hook::set_once();
}

/// One open document. Created with `Engine.open`; every method returns the new state.
#[wasm_bindgen]
pub struct Engine {
    session: Session,
    last_export: Option<String>,
    /// The base copy the viewer shows, with its version.
    base: Option<(u32, Vec<u8>)>,
}

#[wasm_bindgen]
impl Engine {
    /// Opens a PDF file. The password stays in memory and never reaches the command log.
    #[wasm_bindgen(js_name = open)]
    pub fn open(bytes: &[u8], password: Option<String>) -> std::result::Result<Engine, JsValue> {
        match Session::open(bytes.to_vec(), password.as_deref()) {
            Ok(session) => Ok(Engine { session, last_export: None, base: None }),
            Err(error) => Err(js_error(error.into())),
        }
    }

    /// Applies one command (JSON of `Operation`) and returns `{change, view}`.
    #[wasm_bindgen(js_name = apply)]
    pub fn apply(&mut self, operation: &str) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let change = engine.session.apply(parse(operation)?)?;
            let pages = change.pages.clone();
            let layouts = engine.session.page_layouts(&pages)?;
            js(&json!({ "change": change, "layouts": layouts, "view": engine.view_json() }))
        })
    }

    #[wasm_bindgen(js_name = undo)]
    pub fn undo(&mut self) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let undone = engine.session.undo()?;
            let layouts = engine.all_layouts()?;
            js(&json!({ "undone": undone, "layouts": layouts, "view": engine.view_json() }))
        })
    }

    #[wasm_bindgen(js_name = redo)]
    pub fn redo(&mut self) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let redone = engine.session.redo()?;
            let layouts = engine.all_layouts()?;
            js(&json!({ "redone": redone, "layouts": layouts, "view": engine.view_json() }))
        })
    }

    /// Pages, objects, fields, history, metadata, bookmarks, protection, outline, warnings.
    #[wasm_bindgen(js_name = view)]
    pub fn view(&mut self) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let layouts = engine.all_layouts()?;
            let mut view = engine.view_json();
            view["layouts"] = serde_json::to_value(layouts)?;
            js(&view)
        })
    }

    /// Glyphs of a page in page space: what search, selection and copy use.
    #[wasm_bindgen(js_name = pageText)]
    pub fn page_text(&mut self, page_id: u32) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| js(&engine.session.page_text(page_id)?))
    }

    /// Plain text of every page.
    #[wasm_bindgen(js_name = text)]
    pub fn text(&mut self) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| js(&engine.session.text()?))
    }

    /// Writes the current document. `options` is JSON `{pdfa, now, skipVerify, entropy}`
    /// with 32+ random bytes in `entropy`; the report of the write is in `lastExport`.
    #[wasm_bindgen(js_name = export)]
    pub fn export(&mut self, options: &str) -> std::result::Result<Vec<u8>, JsValue> {
        self.run(|engine| {
            let options: ExportRequest = parse(options)?;
            let mut entropy = options.entropy;
            if entropy.len() < 32 {
                entropy.resize(32, 0);
            }
            let export_options = ExportOptions { pdfa: options.pdfa, now: options.now, skip_verify: options.skip_verify, entropy };
            let (bytes, result) = engine.session.export(&export_options)?;
            engine.last_export = Some(serde_json::to_string(&result)?);
            Ok(bytes)
        })
    }

    /// The command log as JSON, for recovering a document in a new engine instance.
    #[wasm_bindgen(js_name = log)]
    pub fn log(&self) -> std::result::Result<JsValue, JsValue> {
        js(&self.session.core().log()).map_err(js_error)
    }

    #[wasm_bindgen(js_name = lastExport)]
    pub fn last_export(&self) -> JsValue {
        JsValue::from_str(self.last_export.as_deref().unwrap_or("null"))
    }

    #[wasm_bindgen(js_name = original)]
    pub fn original(&self) -> Vec<u8> {
        self.session.original_bytes().to_vec()
    }

    /// Page content for the viewer (`Session::export_base`). The result is reused while
    /// `view.base.dirty` is false; after that the next call writes a new copy.
    #[wasm_bindgen(js_name = baseBytes)]
    pub fn base_bytes(&mut self) -> std::result::Result<Vec<u8>, JsValue> {
        self.run(|engine| {
            let version = engine.session.base_version();
            if let Some((cached, bytes)) = &engine.base {
                if !engine.session.base_dirty() && *cached == version {
                    return Ok(bytes.clone());
                }
            }
            let bytes = engine.session.export_base()?;
            engine.base = Some((engine.session.base_version(), bytes.clone()));
            Ok(bytes)
        })
    }

    /// A file added with `addSource`, as the viewer loads it.
    #[wasm_bindgen(js_name = sourceBytes)]
    pub fn source_bytes(&mut self, source: u32) -> std::result::Result<Vec<u8>, JsValue> {
        self.run(|engine| Ok(engine.session.source_bytes(source)?.to_vec()))
    }

    /// Images the page draws itself: `[{xobject, occurrence, x, y, w, h}]` in page space.
    #[wasm_bindgen(js_name = pageImages)]
    pub fn page_images(&mut self, page_id: u32) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            engine.session.flush_for_viewer()?;
            js(&engine.session.page_images(page_id)?)
        })
    }

    /// Replaces a placed image (`xobject`, `occurrence` from `pageImages`) with the
    /// registered image `src`. Returns `{change, view}`.
    #[wasm_bindgen(js_name = replaceImage)]
    pub fn replace_image(&mut self, page_id: u32, xobject: f64, occurrence: u32, src: u32) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let change = engine.session.apply(Operation::ReplaceImage { page_id, xobject: x64_max(xobject), occurrence, src })?;
            js(&engine.change_answer(change)?)
        })
    }

    /// Opens another file to merge pages from: `{source, pages: [{width, height, rotation}]}`.
    #[wasm_bindgen(js_name = addSource)]
    pub fn add_source(&mut self, bytes: &[u8], password: Option<String>) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let (source, count) = engine.session.add_source(bytes.to_vec(), password.as_deref())?;
            let mut pages = Vec::new();
            for index in 0..count {
                let (width, height, rotation) = engine.session.source_page_size(source, index as u32)?;
                pages.push(json!({ "width": width, "height": height, "rotation": rotation }));
            }
            js(&json!({ "source": source, "pages": pages }))
        })
    }

    #[wasm_bindgen(js_name = insertPages)]
    pub fn insert_pages(&mut self, source: u32, before: Option<u32>, indices: Vec<u32>) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let change = engine.session.insert_pages(source, before, indices)?;
            js(&engine.change_answer(change)?)
        })
    }

    /// Registers a PNG or JPEG for `image` objects and returns its index.
    #[wasm_bindgen(js_name = addImage)]
    pub fn add_image(&mut self, bytes: &[u8]) -> std::result::Result<u32, JsValue> {
        self.run(|engine| Ok(engine.session.add_image(bytes.to_vec())?))
    }

    /// Images drawn on a page: `{images: [{name, width, height, mime, converted}], skipped}`.
    #[wasm_bindgen(js_name = listImages)]
    pub fn list_images(&mut self, page_id: u32) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let (list, skipped) = engine.session.images_of(page_id)?;
            let summary: Vec<Value> = list.iter().map(|image| json!({ "name": image.name, "width": image.width, "height": image.height, "mime": image.mime, "converted": image.converted })).collect();
            js(&json!({ "images": summary, "skipped": skipped }))
        })
    }

    /// Bytes of an image listed by `listImages` (JPEG as stored, everything else PNG).
    #[wasm_bindgen(js_name = imageBytes)]
    pub fn image_bytes(&mut self, page_id: u32, index: u32) -> std::result::Result<Vec<u8>, JsValue> {
        self.run(|engine| {
            let (list, _) = engine.session.images_of(page_id)?;
            list.get(index as usize).map(|image| image.data.clone()).ok_or_else(|| EngineError { code: "badArgument".into(), message: "Изображение не найдено".into() })
        })
    }

    /// Compares the document with another file.
    #[wasm_bindgen(js_name = compareWith)]
    pub fn compare_with(&mut self, other: &[u8], password: Option<String>) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let other = Session::open(other.to_vec(), password.as_deref())?;
            js(&compare::compare(engine.session.document(), other.document())?)
        })
    }

    /// Runs a chain of steps (`fude_core::flows`). Stops at the first failing step; the
    /// document then reflects the steps that succeeded. A step named `ocr` is refused
    /// with `browserStep`: the interface runs recognition itself between engine calls.
    #[wasm_bindgen(js_name = runFlow)]
    pub fn run_flow(&mut self, flow: &str) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let flow: Flow = parse(flow)?;
            flow.validate()?;
            let mut done = 0usize;
            let mut error = None;
            for (index, step) in flow.steps.iter().enumerate() {
                let outcome = fude_core::flows::resolve_steps(engine.session.core(), step)
                    .map_err(EngineError::from)
                    .and_then(|operations| {
                        for operation in operations {
                            match &operation {
                                Operation::InsertPages { source, before, pages } => {
                                    engine.session.insert_pages(*source, *before, pages.iter().map(|page| page.source_index).collect())?;
                                }
                                _ => {
                                    engine.session.apply(operation)?;
                                }
                            }
                        }
                        Ok(())
                    });
                match outcome {
                    Ok(()) => done += 1,
                    Err(e) => {
                        error = Some(json!({ "step": index + 1, "op": step.op, "code": e.code, "message": e.message }));
                        break;
                    }
                }
            }
            let layouts = serde_json::to_value(engine.all_layouts()?)?;
            js(&json!({ "done": done, "total": flow.steps.len(), "error": error, "layouts": layouts, "view": engine.view_json() }))
        })
    }

    /// Adds page numbers or a watermark and returns `{applied, view}`. `pages` lists the
    /// page ids to use; an empty list means every page.
    #[wasm_bindgen(js_name = generate)]
    pub fn generate(&mut self, kind: &str, spec: &str, pages: Vec<u32>) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let selected: Vec<PageId> = if pages.is_empty() { engine.session.core().pages().iter().map(|page| page.id).collect() } else { pages };
            let all: Vec<(PageId, PageInfo)> = engine.session.core().pages().iter().map(|page| (page.id, page.clone())).collect();
            // Document order decides the numbering, whatever order the ids arrived in.
            let chosen: Vec<(PageId, PageInfo)> = all.into_iter().filter(|(id, _)| selected.contains(id)).collect();
            let made: Vec<(PageId, Overlay)> = match kind {
                "pageNumbers" => fude_core::generate::page_numbers(&chosen, &parse(spec)?)?,
                "watermark" => fude_core::generate::watermark(&chosen, &parse(spec)?)?,
                _ => return Err(EngineError { code: "badArgument".into(), message: "Неизвестный генератор".into() }),
            };
            let mut groups: std::collections::BTreeMap<PageId, Vec<Overlay>> = std::collections::BTreeMap::new();
            for (page_id, object) in made {
                groups.entry(page_id).or_default().push(object);
            }
            let mut applied = 0usize;
            for (page_id, objects) in groups {
                if objects.is_empty() {
                    continue;
                }
                let ids = engine.session.core_mut().allocate_ids(objects.len());
                let objects: Vec<Overlay> = objects.into_iter().zip(ids).map(|(mut object, id)| {
                    object.id = id;
                    object
                }).collect();
                engine.session.apply(Operation::AddObjects { page_id, objects })?;
                applied += 1;
            }
            let layouts = serde_json::to_value(engine.all_layouts()?)?;
            js(&json!({ "applied": applied, "layouts": layouts, "view": engine.view_json() }))
        })
    }

    /// Layout of a text box exactly as the writer draws it.
    #[wasm_bindgen(js_name = layoutText)]
    pub fn layout_text(&mut self, style: &str, box_width: f32) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| js(&engine.session.layout_text(&parse(style)?, box_width)?))
    }

    /// Word file with the text of every page.
    #[wasm_bindgen(js_name = toDocx)]
    pub fn to_docx(&mut self, title: Option<String>) -> std::result::Result<Vec<u8>, JsValue> {
        self.run(|engine| Ok(engine.session.to_docx(title.as_deref())?))
    }

    /// Excel file with one sheet per page.
    #[wasm_bindgen(js_name = toXlsx)]
    pub fn to_xlsx(&mut self) -> std::result::Result<Vec<u8>, JsValue> {
        self.run(|engine| Ok(engine.session.to_xlsx()?))
    }

    /// `{source, name}` of every external file link of a page, for the link list.
    #[wasm_bindgen(js_name = links)]
    pub fn links(&mut self, page_id: u32) -> std::result::Result<JsValue, JsValue> {
        self.run(|engine| {
            let page = engine.session.page_object(page_id)?;
            let order = engine.session.order();
            let geom = fude_pdf::geom::page_geom(engine.session.document(), page)?;
            let mut links = Vec::new();
            for annot in fude_pdf::layers::page_annotation_ids(engine.session.document(), page) {
                if let Some(object) = inspect::annotation_object(engine.session.document(), annot, &geom, &order) {
                    if let fude_core::Kind::Link(target) = object.kind {
                        links.push(json!({ "id": object.id, "x": object.x, "y": object.y, "w": object.w, "h": object.h, "url": target.url, "page": target.page }));
                    }
                }
            }
            js(&json!({ "links": links }))
        })
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportRequest {
    #[serde(default)]
    pdfa: bool,
    #[serde(default)]
    now: Option<String>,
    #[serde(default)]
    skip_verify: bool,
    #[serde(default)]
    entropy: Vec<u8>,
}

impl Engine {
    fn run<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> std::result::Result<T, JsValue> {
        f(self).map_err(js_error)
    }

    fn all_layouts(&mut self) -> Result<Value> {
        let pages: Vec<PageId> = self.session.core().pages().iter().map(|page| page.id).collect();
        Ok(serde_json::to_value(self.session.page_layouts(&pages)?)?)
    }

    /// `change` of a command followed by the layouts of the pages it touched.
    fn change_answer(&mut self, change: fude_core::Change) -> Result<Value> {
        let layouts = serde_json::to_value(self.session.page_layouts(&change.pages)?)?;
        Ok(json!({ "change": change, "layouts": layouts, "view": self.view_json() }))
    }

    fn view_json(&self) -> Value {
        let core = self.session.core();
        let ocr: Vec<PageId> = core.pages().iter().filter(|page| core.ocr(page.id).is_some()).map(|page| page.id).collect();
        json!({
            "view": core.view(),
            "flags": self.session.flags(),
            "outline": self.session.outline(),
            "ocrPages": ocr,
            "warnings": self.session.warnings(),
            "base": { "version": self.session.base_version(), "dirty": self.session.base_dirty() },
            "render": self.session.renders().into_iter().map(|(id, render)| json!({ "id": id, "doc": render.doc, "index": render.index, "unit": render.unit, "crop": render.crop })).collect::<Vec<Value>>(),
        })
    }
}

/// A non-negative integer that arrived as a JS number.
fn x64_max(value: f64) -> u64 {
    if value.is_finite() && value >= 0.0 { value as u64 } else { 0 }
}

/// Metrics of the embedded fonts, for the interface to place baselines.
#[wasm_bindgen(js_name = fontMetrics)]
pub fn font_metrics() -> std::result::Result<JsValue, JsValue> {
    let mut map = serde_json::Map::new();
    for face in [Face::Manrope, Face::ManropeBold, Face::Prata] {
        let font = match fonts::Font::load(face) {
            Ok(font) => font,
            Err(error) => return Err(js_error(error.into())),
        };
        map.insert(face.postscript_name().into(), json!({ "ascent": font.ascent, "descent": font.descent, "unitsPerEm": font.units_per_em }));
    }
    Ok(JsValue::from_str(&Value::Object(map).to_string()))
}

/// A new PDF with one image per page, built image by image so large files cross the
/// boundary as bytes and not as JSON. `size` is `fit`, `a4` or `letter`.
#[wasm_bindgen(js_name = ImagePdf)]
pub struct ImagePdf {
    images: Vec<images::ImageSource>,
}

#[wasm_bindgen]
impl ImagePdf {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self { images: Vec::new() }
    }

    /// Adds a PNG or JPEG; returns the number of images so far.
    pub fn push(&mut self, bytes: &[u8]) -> std::result::Result<u32, JsValue> {
        match images::load(bytes.to_vec()) {
            Ok(image) => {
                self.images.push(image);
                Ok(self.images.len() as u32)
            }
            Err(error) => Err(js_error(error.into())),
        }
    }

    pub fn len(&self) -> u32 {
        self.images.len() as u32
    }

    /// Writes the document with `margin` points around every image.
    pub fn build(&self, size: &str, margin: f32) -> std::result::Result<Vec<u8>, JsValue> {
        let size = match size {
            "a4" => export::PageSize::A4,
            "letter" => export::PageSize::Letter,
            _ => export::PageSize::Fit,
        };
        export::images_to_pdf(&self.images, size, margin).map_err(|error| js_error(error.into()))
    }
}

/// A PDF with one image per page: `{"images": [[bytes]], "size": "fit"|"a4"|"letter", "margin": 0}`.
#[wasm_bindgen(js_name = imagesToPdf)]
pub fn images_to_pdf(request: &str) -> std::result::Result<Vec<u8>, JsValue> {
    (|| -> Result<Vec<u8>> {
        let request: ImagesRequest = parse(request)?;
        let sources: Vec<images::ImageSource> = request.images.iter().map(|bytes| images::load(bytes.clone()).map_err(EngineError::from)).collect::<Result<_>>()?;
        let size = match request.size.as_deref() {
            Some("a4") => export::PageSize::A4,
            Some("letter") => export::PageSize::Letter,
            _ => export::PageSize::Fit,
        };
        Ok(export::images_to_pdf(&sources, size, request.margin)?)
    })()
    .map_err(js_error)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImagesRequest {
    images: Vec<Vec<u8>>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    margin: f32,
}

/// Layout of text without an open document (for the signature and text tools).
#[wasm_bindgen(js_name = layout)]
pub fn layout(style: &str, box_width: f32) -> std::result::Result<JsValue, JsValue> {
    (|| -> Result<JsValue> {
        let style: fude_core::TextStyle = parse(style)?;
        let face = Face::for_style(style.font, style.bold);
        let font = fonts::Font::load(face)?;
        let fallback = if face == Face::Manrope { None } else { Some(fonts::Font::load(Face::Manrope)?) };
        js(&fonts::layout(&font, fallback.as_ref(), &style, box_width))
    })()
    .map_err(js_error)
}

#[wasm_bindgen(js_name = documentToPdf)]
pub fn document_to_pdf(bytes: &[u8], format: &str) -> std::result::Result<Vec<u8>, JsValue> {
    fude_pdf::import::document_to_pdf(bytes, format).map_err(|error| js_error(error.into()))
}
