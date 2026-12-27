//! The adapter session: one open document, its command log and the PDF writer.
//!
//! The original bytes are kept untouched. Structural commands change the in-memory
//! `lopdf` document right away; objects are written lazily into page layers when a
//! snapshot or an export is requested. `undo` and `redo` replay the log from the
//! original file, so the document can never drift from the model.
use std::collections::{BTreeMap, BTreeSet};

use fude_core::{Field, ImportedPage, Operation, Overlay, PageId, PageInfo, Security};
use lopdf::{dictionary, Dictionary, Document, LoadOptions, Object, ObjectId, Stream, StringFormat};

use crate::layers::Resources;
use crate::forms;
use crate::geom::{page_geom, PageGeom};
use crate::images::ImageSource;
use crate::inspect::{self, Flags, OutlineItem};
use crate::layers;
use crate::redact;
use crate::security;
use crate::{export, PdfError, PdfResult};

pub const MAX_PDF_BYTES: usize = 300 * 1024 * 1024;

/// A second document opened in the same session to merge pages from.
pub struct SourceDoc {
    doc: Document,
    pages: Vec<ObjectId>,
    /// Normalised copy for the viewer, written on first request.
    bytes: Option<Vec<u8>>,
}

/// Where the viewer finds the pixels of a model page: page `index` (0-based) of the
/// base copy (`doc` 0) or of the source file number `doc - 1`, showing the rectangle
/// `crop` counted from the top-left corner of that page in page units. One page unit is
/// `unit` points.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Render {
    pub doc: u32,
    pub index: u32,
    pub unit: f32,
    pub crop: [f32; 4],
}

/// Commands that rewrite page content: the viewer needs a new base copy after them.
fn is_content(op: &Operation) -> bool {
    matches!(op, Operation::Redact { .. } | Operation::ReplaceText { .. } | Operation::Flatten { .. } | Operation::ReplaceImage { .. })
}

/// One verification made on an exported copy.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub pages: usize,
    pub original_len: usize,
    pub exported_len: usize,
    pub checks: Vec<Check>,
    pub warnings: Vec<String>,
    pub compressed: Option<export::CompressReport>,
}

#[derive(Clone, Debug, Default)]
pub struct ExportOptions {
    pub pdfa: bool,
    /// ISO date used for `/ModDate`; the interface provides the clock.
    pub now: Option<String>,
    /// Skip reopening the result (not recommended).
    pub skip_verify: bool,
    /// 32+ random bytes from the interface, used for encryption keys and file ids.
    pub entropy: Vec<u8>,
}

pub struct Session {
    pub(crate) core: fude_core::Session,
    pub(crate) doc: Document,
    original: Vec<u8>,
    password: Option<String>,
    /// Page object of each model page id.
    objects: BTreeMap<PageId, ObjectId>,
    pages_root: ObjectId,
    /// Pages whose layers must be rewritten before the next export.
    dirty: BTreeSet<PageId>,
    /// Pages that already carry their current layer.
    /// Layer stream written by this session for a page, replaced on the next write.
    layered: BTreeMap<PageId, ObjectId>,
    images: Vec<ImageSource>,
    sources: Vec<SourceDoc>,
    pub(crate) resources: Resources,
    flags: Flags,
    /// Bookmarks of the original file, shown until the user edits them.
    original_outline: Vec<OutlineItem>,
    creator: Option<String>,
    metadata_edited: bool,
    compress: Option<(u8, u32)>,
    security: Option<Security>,
    warnings: Vec<String>,
    renders: BTreeMap<PageId, Render>,
    /// Number of base copies written; the viewer reloads when it changes.
    base_version: u32,
    /// A command changed page content since the last base copy.
    base_dirty: bool,
    /// The base copy still shows the original page content (no content command applied).
    base_initial: bool,
    /// Text layouts by style and box width, shared by equal objects.
    layouts: BTreeMap<u64, crate::fonts::TextLayout>,
}

/// Page ids before a command and the pages right after it. While the history is
/// replayed the live model is already in its final state, so every command gets the
/// snapshot that belongs to it.
struct Structure {
    before: Vec<PageId>,
    after: Vec<fude_core::PageInfo>,
}

impl Structure {
    /// Pages the command created, in document order.
    fn created(&self) -> Vec<PageId> {
        self.after.iter().map(|page| page.id).filter(|id| !self.before.contains(id)).collect()
    }
}

/// Objects a `Flatten` command will write into the page, as the model has them now.
fn flatten_targets(core: &fude_core::Session, op: &Operation) -> BTreeMap<PageId, Vec<Overlay>> {
    match op {
        Operation::Flatten { page_ids, annotations: true, .. } => page_ids.iter().map(|id| (*id, core.objects(*id).iter().filter(|o| o.kind.flattenable()).cloned().collect())).collect(),
        _ => BTreeMap::new(),
    }
}

fn rect_object(values: [f32; 4]) -> Object {
    Object::Array(values.iter().map(|v| Object::Real(crate::n(*v) as f64)).collect())
}

/// Loads a file and flattens the page tree so every page dictionary owns its boxes
/// and resources.
fn load(bytes: &[u8], password: Option<&str>) -> PdfResult<(Document, Vec<ObjectId>, ObjectId)> {
    let options = password.map(LoadOptions::with_password).unwrap_or_default();
    let mut doc = Document::load_mem_with_options(bytes, options)?;
    // A file that waits for its password loads with `/Encrypt` still in the trailer: the
    // document is not usable until it is opened again with the password.
    if doc.trailer.has(b"Encrypt") && doc.encryption_state.is_none() {
        return Err(PdfError::new("password", if password.is_some() { "Неверный пароль" } else { "Для открытия файла нужен пароль" }));
    }
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    if pages.is_empty() {
        return Err(PdfError::new("empty", "В документе нет страниц"));
    }
    let root = doc.catalog()?.get(b"Pages").and_then(Object::as_reference)?;
    for page in &pages {
        let geom = page_geom(&doc, *page)?;
        let resources = crate::geom::inherited(&doc, *page, b"Resources").cloned();
        let dict = doc.get_dictionary_mut(*page)?;
        dict.set("Parent", root);
        dict.set("MediaBox", rect_object(geom.media));
        dict.set("CropBox", rect_object(geom.crop));
        dict.set("Rotate", geom.rotation as i64);
        if geom.unit != 1.0 {
            dict.set("UserUnit", Object::Real(geom.unit as f64));
        } else {
            dict.remove(b"UserUnit");
        }
        if let Some(resources) = resources {
            dict.set("Resources", resources);
        }
    }
    let root_dict = doc.get_dictionary_mut(root)?;
    root_dict.set("Kids", Object::Array(pages.iter().map(|p| Object::Reference(*p)).collect()));
    root_dict.set("Count", pages.len() as i64);
    Ok((doc, pages, root))
}

/// Objects listed in `/Annots` of a page.
pub fn page_annotation_ids(doc: &Document, page: ObjectId) -> Vec<ObjectId> {
    let mut ids = Vec::new();
    if let Ok(dict) = doc.get_dictionary(page) {
        match dict.get(b"Annots") {
            Ok(Object::Array(items)) => ids.extend(items.iter().filter_map(|i| i.as_reference().ok())),
            Ok(Object::Reference(id)) => {
                if let Ok(Object::Array(items)) = doc.get_object(*id) {
                    ids.extend(items.iter().filter_map(|i| i.as_reference().ok()));
                }
            }
            _ => {}
        }
    }
    ids
}

/// Model objects for the annotations of a page; converted annotations get `/NM`.
fn read_annotations(doc: &mut Document, page: ObjectId, pages: &[ObjectId], first_id: &mut u32) -> PdfResult<Vec<Overlay>> {
    let geom = page_geom(doc, page)?;
    let mut list = Vec::new();
    for annot in page_annotation_ids(doc, page) {
        if let Some(mut object) = inspect::annotation_object(doc, annot, &geom, pages) {
            object.id = *first_id;
            *first_id += 1;
            doc.get_dictionary_mut(annot)?.set("NM", Object::String(format!("fude-{}", object.id).into_bytes(), StringFormat::Literal));
            list.push(object);
        }
    }
    Ok(list)
}

impl Session {
    pub fn open(bytes: Vec<u8>, password: Option<&str>) -> PdfResult<Session> {
        if bytes.len() > MAX_PDF_BYTES {
            return Err(PdfError::new("tooLarge", "Файл больше 300 МБ"));
        }
        let (mut doc, pages, pages_root) = load(&bytes, password)?;
        let mut page_infos = Vec::with_capacity(pages.len());
        let mut model_objects: BTreeMap<PageId, Vec<Overlay>> = BTreeMap::new();
        let mut next_id = 1u32;
        for (index, page) in pages.iter().enumerate() {
            let geom = page_geom(&doc, *page)?;
            let (width, height) = geom.size();
            page_infos.push(PageInfo { id: index as u32 + 1, width, height, rotation: geom.rotation });
            let list = read_annotations(&mut doc, *page, &pages, &mut next_id)?;
            if !list.is_empty() {
                model_objects.insert(index as u32 + 1, list);
            }
        }
        let fields = forms::read(&doc, &pages)?;
        let metadata = inspect::metadata(&doc);
        let creator = inspect::creator(&doc);
        let flags = inspect::flags(&doc, pages.len(), password.is_some_and(|p| !p.is_empty()));
        let outline = inspect::outline(&doc, &pages);
        let core = fude_core::Session::new(page_infos, model_objects, fields, metadata)?;
        let objects: BTreeMap<PageId, ObjectId> = pages.iter().enumerate().map(|(i, p)| (i as u32 + 1, *p)).collect();
        let mut warnings = Vec::new();
        if flags.signed {
            warnings.push("Документ подписан криптографической подписью. После сохранения изменений подпись станет недействительной.".to_string());
        }
        if flags.xfa {
            warnings.push("Форма XFA не поддерживается: заполняются только обычные поля AcroForm.".to_string());
        }
        let mut session = Session {
            core,
            doc,
            original: bytes,
            password: password.filter(|p| !p.is_empty()).map(str::to_string),
            objects,
            pages_root,
            dirty: BTreeSet::new(),
            layered: BTreeMap::new(),
            images: Vec::new(),
            sources: Vec::new(),
            resources: Resources::default(),
            flags,
            original_outline: outline,
            creator,
            metadata_edited: false,
            compress: None,
            security: None,
            warnings,
            renders: BTreeMap::new(),
            base_version: 0,
            base_dirty: true,
            base_initial: true,
            layouts: BTreeMap::new(),
        };
        session.reset_renders();
        Ok(session)
    }

    /// Maps every page to its place in the base copy.
    fn reset_renders(&mut self) {
        self.renders = self.core.pages().iter().enumerate().map(|(index, page)| (page.id, Render { doc: 0, index: index as u32, unit: self.page_geometry(page.id).map(|g| g.unit).unwrap_or(1.0), crop: [0.0, 0.0, page.width, page.height] })).collect();
    }

    /// Where the viewer finds the pixels of a page.
    pub fn render(&self, page_id: PageId) -> Option<Render> {
        self.renders.get(&page_id).copied()
    }

    /// `(id, render)` of every page in document order.
    pub fn renders(&self) -> Vec<(PageId, Render)> {
        self.core.pages().iter().filter_map(|page| self.renders.get(&page.id).map(|r| (page.id, *r))).collect()
    }

    pub fn base_version(&self) -> u32 {
        self.base_version
    }

    pub fn base_dirty(&self) -> bool {
        self.base_dirty
    }

    /// Page content for the viewer: the document as the commands left it, without the
    /// objects of the model (the interface draws those) and with the annotations of the
    /// model hidden. Annotations the model does not know stay visible. Nothing in the
    /// working document changes.
    pub fn export_base(&mut self) -> PdfResult<Vec<u8>> {
        self.flush()?;
        let mut doc = self.doc.clone();
        for (page_id, layer) in &self.layered {
            if let Ok(page) = self.page_object(*page_id) {
                layers::set_layer_content(&mut doc, page, Vec::new(), Some(*layer))?;
            }
        }
        for page in self.order() {
            for annot in page_annotation_ids(&doc, page) {
                if layers::fude_id(&doc, annot).is_none() {
                    continue;
                }
                let hide = |doc: &mut Document, id: ObjectId| -> PdfResult<()> {
                    let flags = doc.get_dictionary(id)?.get(b"F").ok().and_then(|value| value.as_i64().ok()).unwrap_or(0);
                    doc.get_dictionary_mut(id)?.set("F", Object::Integer(flags | 34));
                    Ok(())
                };
                let popup = doc.get_dictionary(annot).ok().and_then(|d| d.get(b"Popup").ok()).and_then(|value| value.as_reference().ok());
                hide(&mut doc, annot)?;
                if let Some(popup) = popup.filter(|id| doc.get_object(*id).is_ok()) {
                    hide(&mut doc, popup)?;
                }
            }
        }
        doc.prune_objects();
        let mut buffer = Vec::new();
        doc.save_to(&mut buffer)?;
        self.base_version += 1;
        self.base_dirty = false;
        self.base_initial = !self.core.log().iter().any(is_content);
        self.reset_renders();
        Ok(buffer)
    }

    /// Text layout of one object, exactly as the writer draws it: `None` for objects
    /// without text. Typed signatures are laid out at size 1 so the interface scales them.
    pub fn object_layout(&mut self, object: &Overlay) -> PdfResult<Option<crate::fonts::TextLayout>> {
        use crate::fonts::Face;
        let key = {
            let text = serde_json::to_string(&object.kind).unwrap_or_default();
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for byte in text.bytes().chain(object.w.to_le_bytes()) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100_0000_01b3);
            }
            hash
        };
        if let Some(layout) = self.layouts.get(&key) {
            return Ok(Some(layout.clone()));
        }
        let layout = match &object.kind {
            fude_core::Kind::Text(style) => {
                let face = Face::for_style(style.font, style.bold);
                let font = self.resources.loaded_font(face)?;
                let fallback = if face == Face::Manrope { None } else { Some(self.resources.loaded_font(Face::Manrope)?) };
                crate::fonts::layout(&font, fallback.as_deref(), style, object.w)
            }
            fude_core::Kind::Signature(fude_core::Ink::Typed { name }) => {
                // The same faces as `layers::typed_signature`, so the page and the file stretch the name alike.
                let font = self.resources.loaded_font(layers::SIGNATURE_FACE)?;
                let fallback = Some(self.resources.loaded_font(Face::Manrope)?);
                crate::fonts::layout(&font, fallback.as_deref(), &fude_core::TextStyle { text: name.trim().to_string(), size: 1.0, ..Default::default() }, f32::INFINITY)
            }
            _ => return Ok(None),
        };
        self.layouts.insert(key, layout.clone());
        Ok(Some(layout))
    }

    /// Layouts of the text objects of the given pages, by object id.
    pub fn page_layouts(&mut self, page_ids: &[PageId]) -> PdfResult<BTreeMap<PageId, BTreeMap<u32, crate::fonts::TextLayout>>> {
        let mut out = BTreeMap::new();
        for &page_id in page_ids {
            let objects = self.core.objects(page_id).to_vec();
            let mut map = BTreeMap::new();
            for object in objects {
                if let Some(layout) = self.object_layout(&object)? {
                    map.insert(object.id, layout);
                }
            }
            if !map.is_empty() {
                out.insert(page_id, map);
            }
        }
        Ok(out)
    }

    /// Writes pending model layers, so the page shows what the export would show.
    pub fn flush_for_viewer(&mut self) -> PdfResult<()> {
        self.flush()
    }

    /// Images the page draws itself, without those the model added.
    pub fn page_images(&self, page_id: PageId) -> PdfResult<Vec<crate::textops::PlacedImage>> {
        let page = self.page_object(page_id)?;
        let geom = page_geom(&self.doc, page)?;
        Ok(crate::textops::placed_images(&self.doc, page, &geom)?.into_iter().filter(|image| !self.resources.images.values().any(|(id, _)| crate::textops::pack_id(*id) == image.xobject)).collect())
    }

    // ----- queries ---------------------------------------------------------------------

    pub fn core(&self) -> &fude_core::Session {
        &self.core
    }

    /// The model, for allocating ids of generated objects.
    pub fn core_mut(&mut self) -> &mut fude_core::Session {
        &mut self.core
    }

    pub fn flags(&self) -> &Flags {
        &self.flags
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// Bookmarks as `(title, level, 0-based page)`; unresolved targets are dropped.
    pub fn outline(&self) -> Vec<OutlineItem> {
        let edited = self.core.bookmarks();
        if self.core.log().iter().any(|op| matches!(op, Operation::SetBookmarks { .. })) {
            return edited.iter().map(|b| OutlineItem { title: b.title.clone(), level: b.level as usize, page: self.core.position(b.page_id).map(|p| p as u32) }).collect();
        }
        let count = self.core.pages().len() as u32;
        self.original_outline.iter().filter(|item| item.page.map(|p| p < count).unwrap_or(true)).cloned().collect()
    }

    pub fn page_geometry(&self, page_id: PageId) -> PdfResult<PageGeom> {
        let page = self.objects.get(&page_id).copied().ok_or_else(|| PdfError::new("missingPage", "Страница не найдена"))?;
        page_geom(&self.doc, page).map_err(Into::into)
    }

    pub fn page_object(&self, page_id: PageId) -> PdfResult<ObjectId> {
        self.objects.get(&page_id).copied().ok_or_else(|| PdfError::new("missingPage", "Страница не найдена"))
    }

    /// Page objects in the order of the model.
    pub fn order(&self) -> Vec<ObjectId> {
        self.core.pages().iter().filter_map(|p| self.objects.get(&p.id).copied()).collect()
    }

    /// The document as it is now, with every accepted command applied.
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// Glyphs of a page in page space, as the file currently draws them. This is the
    /// text that search, selection and copy use, independent of the viewer. Pending
    /// edits are written into the document first.
    pub fn page_text(&mut self, page_id: PageId) -> PdfResult<Vec<crate::textops::Glyph>> {
        self.flush()?;
        let page = self.page_object(page_id)?;
        let geom = page_geom(&self.doc, page)?;
        crate::textops::extract(&self.doc, page, &geom)
    }

    /// Layout of a text box exactly as the writer draws it, for the interface.
    pub fn layout_text(&mut self, style: &fude_core::TextStyle, box_width: f32) -> PdfResult<crate::fonts::TextLayout> {
        use crate::fonts::Face;
        let face = Face::for_style(style.font, style.bold);
        let font = self.resources.loaded_font(face)?;
        let fallback = if face == Face::Manrope { None } else { Some(self.resources.loaded_font(Face::Manrope)?) };
        Ok(crate::fonts::layout(&font, fallback.as_deref(), style, box_width))
    }

    /// Text blocks of a page as the converters read them.
    pub fn blocks(&mut self, page_id: PageId) -> PdfResult<export::Blocks> {
        let glyphs = self.page_text(page_id)?;
        let model = self.core.page(page_id).ok_or_else(|| PdfError::new("missingPage", "Страница не найдена"))?;
        Ok(export::blocks(&glyphs, model.width, model.height))
    }

    /// Word file with the text of every page.
    pub fn to_docx(&mut self, title: Option<&str>) -> PdfResult<Vec<u8>> {
        let ids: Vec<PageId> = self.core.pages().iter().map(|page| page.id).collect();
        let pages: Vec<export::Blocks> = ids.iter().map(|id| self.blocks(*id)).collect::<PdfResult<_>>()?;
        export::docx(&pages, title)
    }

    /// Excel file with one sheet per page.
    pub fn to_xlsx(&mut self) -> PdfResult<Vec<u8>> {
        let ids: Vec<PageId> = self.core.pages().iter().map(|page| page.id).collect();
        let mut pages = Vec::with_capacity(ids.len());
        for id in ids {
            let glyphs = self.page_text(id)?;
            let page = self.core.page(id).ok_or_else(|| PdfError::new("missingPage", "Страница не найдена"))?;
            pages.push(export::table_blocks(&glyphs, page.width, page.height));
        }
        export::xlsx(&pages)
    }

    /// Images drawn on a page, with the number of images that could not be decoded.
    pub fn images_of(&self, page_id: PageId) -> PdfResult<(Vec<crate::images::ExtractedImage>, usize)> {
        let page = self.page_object(page_id)?;
        Ok(crate::images::extract(&self.doc, page))
    }

    /// Plain text of every page, each page as one string.
    pub fn text(&mut self) -> PdfResult<Vec<String>> {
        let ids: Vec<PageId> = self.core.pages().iter().map(|page| page.id).collect();
        ids.iter().map(|id| Ok(crate::textops::page_text(&self.page_text(*id)?))).collect()
    }

    pub fn images(&self) -> &[ImageSource] {
        &self.images
    }

    /// Registers an image for `Kind::Image` objects and returns its index.
    pub fn add_image(&mut self, data: Vec<u8>) -> PdfResult<u32> {
        let source = crate::images::load(data)?;
        if self.images.len() >= 2000 {
            return Err(PdfError::new("tooLarge", "Слишком много изображений в одном документе"));
        }
        self.images.push(source);
        Ok(self.images.len() as u32 - 1)
    }

    /// Opens another file to merge pages from; returns its index and page count.
    pub fn add_source(&mut self, bytes: Vec<u8>, password: Option<&str>) -> PdfResult<(u32, usize)> {
        if self.sources.len() >= 50 {
            return Err(PdfError::new("tooLarge", "Слишком много файлов для объединения"));
        }
        let (doc, pages, _) = load(&bytes, password)?;
        let count = pages.len();
        self.sources.push(SourceDoc { doc, pages, bytes: None });
        Ok((self.sources.len() as u32 - 1, count))
    }

    /// The source file as the viewer loads it: normalised and without encryption.
    pub fn source_bytes(&mut self, source: u32) -> PdfResult<&[u8]> {
        let source = self.sources.get_mut(source as usize).ok_or_else(|| PdfError::new("missingSource", "Файл для вставки не открыт"))?;
        if source.bytes.is_none() {
            let mut buffer = Vec::new();
            source.doc.save_to(&mut buffer)?;
            source.bytes = Some(buffer);
        }
        Ok(source.bytes.as_deref().unwrap_or(&[]))
    }

    pub fn source_page_size(&self, source: u32, index: u32) -> PdfResult<(f32, f32, i32)> {
        let source = self.sources.get(source as usize).ok_or_else(|| PdfError::new("missingSource", "Файл для вставки не открыт"))?;
        let page = *source.pages.get(index as usize).ok_or_else(|| PdfError::new("badArgument", "Страница не найдена"))?;
        let geom = page_geom(&source.doc, page)?;
        let (width, height) = geom.size();
        Ok((width, height, geom.rotation))
    }

    // ----- commands --------------------------------------------------------------------

    pub fn apply(&mut self, op: Operation) -> PdfResult<fude_core::Change> {
        // Rebuilding a live OCR layer would otherwise restore the original words after replacement.
        if let Operation::ReplaceText { page_id, edits } = &op {
            if self.core.ocr(*page_id).is_some_and(|layer| layer.words.iter().any(|word| {
                let rect = fude_core::Rect { x: word.x, y: word.y, w: word.w, h: word.h };
                edits.iter().any(|edit| edit.region.intersects(&rect))
            })) {
                return Err(PdfError::new("ocrEdit", "Сохраните и заново откройте PDF перед заменой распознанного текста"));
            }
        }
        let flattened = flatten_targets(&self.core, &op);
        let before = self.core.pages().iter().map(|page| page.id).collect();
        let change = self.core.apply(op.clone())?;
        if let Err(error) = self.apply_to_doc(&op, &flattened, Structure { before, after: self.core.pages().to_vec() }) {
            self.core.undo();
            self.rebuild()?;
            return Err(error);
        }
        Ok(change)
    }


    /// Merges pages of a previously added source file. The pages are read into the
    /// command, so replaying the history needs only the command.
    pub fn insert_pages(&mut self, source: u32, before: Option<PageId>, indices: Vec<u32>) -> PdfResult<fude_core::Change> {
        let op = self.prepare_insert(source, before, indices)?;
        self.apply(op)
    }

    pub fn undo(&mut self) -> PdfResult<bool> {
        if !self.core.undo() {
            return Ok(false);
        }
        self.rebuild()?;
        Ok(true)
    }

    pub fn redo(&mut self) -> PdfResult<bool> {
        if !self.core.redo() {
            return Ok(false);
        }
        self.rebuild()?;
        Ok(true)
    }

    /// Reopens the original file and replays the log.
    fn rebuild(&mut self) -> PdfResult<()> {
        let (doc, pages, pages_root) = load(&self.original, self.password.as_deref())?;
        let objects: BTreeMap<PageId, ObjectId> = pages.iter().enumerate().map(|(i, p)| (i as u32 + 1, *p)).collect();
        self.doc = doc;
        self.objects = objects;
        self.pages_root = pages_root;
        self.resources = Resources::default();
        self.compress = None;
        self.security = None;
        self.metadata_edited = false;
        self.dirty.clear();
        self.layered.clear();
        // Pages of a base copy that still shows the original content follow the
        // replayed structure commands; otherwise the base copy is written anew.
        if self.base_initial {
            self.reset_renders();
        }
        // Every command needs the model as it was before and after that command.
        let steps: std::cell::RefCell<Vec<(Operation, BTreeMap<PageId, Vec<Overlay>>, Structure)>> = std::cell::RefCell::new(Vec::new());
        self.core.replay_with(
            |core, op| steps.borrow_mut().push((op.clone(), flatten_targets(core, op), Structure { before: core.pages().iter().map(|page| page.id).collect(), after: Vec::new() })),
            |core| steps.borrow_mut().last_mut().expect("`after` follows `before`").2.after = core.pages().to_vec(),
        );
        for (op, flattened, structure) in steps.into_inner() {
            self.apply_to_doc(&op, &flattened, structure)?;
        }
        let missing = self.core.pages().iter().any(|p| !self.objects.contains_key(&p.id));
        if missing {
            return Err(PdfError::new("internal", "Не удалось восстановить структуру документа"));
        }
        if !self.base_initial {
            self.base_dirty = true;
            self.reset_renders();
        }
        Ok(())
    }

    fn apply_to_doc(&mut self, op: &Operation, flattened: &BTreeMap<PageId, Vec<Overlay>>, model: Structure) -> PdfResult<()> {
        let mut structure = false;
        match op {
            Operation::RotatePages { page_ids, .. } => {
                for id in page_ids {
                    let page = self.page_object(*id)?;
                    let rotation = model.after.iter().find(|page| page.id == *id).map(|page| page.rotation).unwrap_or(0);
                    self.doc.get_dictionary_mut(page)?.set("Rotate", rotation as i64);
                }
                self.dirty.extend(page_ids.iter().copied());
            }
            Operation::MovePages { .. } => structure = true,
            Operation::DeletePages { page_ids } => {
                for id in page_ids {
                    self.renders.remove(id);
                    self.layered.remove(id);
                    if let Some(page) = self.objects.remove(id) {
                        for annot in page_annotation_ids(&self.doc, page) {
                            self.doc.objects.remove(&annot);
                        }
                        self.doc.objects.remove(&page);
                    }
                }
                self.dirty.retain(|id| self.objects.contains_key(id));
                structure = true;
            }
            Operation::DuplicatePages { page_ids } => {
                // Every new page follows the page it copies.
                for index in 1..model.after.len() {
                    let (copy, original) = (model.after[index].id, model.after[index - 1].id);
                    if model.before.contains(&copy) || !page_ids.contains(&original) {
                        continue;
                    }
                    let clone = self.clone_page(self.objects[&original])?;
                    if let Some(layer) = self.layered.get(&original).copied() {
                        layers::drop_layer(&mut self.doc, clone, layer)?;
                    }
                    self.objects.insert(copy, clone);
                    if let Some(render) = self.renders.get(&original).copied() {
                        self.renders.insert(copy, render);
                    }
                    self.dirty.insert(copy);
                }
                structure = true;
            }
            Operation::InsertPages { source, pages, .. } => {
                let fresh = model.created();
                for (imported, page_id) in pages.iter().zip(fresh) {
                    let object = self.import_page(*source, imported)?;
                    self.objects.insert(page_id, object);
                    let unit = page_geom(&self.doc, object).map(|g| g.unit).unwrap_or(1.0);
                    self.renders.insert(page_id, Render { doc: source + 1, index: imported.source_index, unit, crop: [0.0, 0.0, imported.width, imported.height] });
                    self.dirty.insert(page_id);
                }
                structure = true;
            }
            Operation::SplitPage { page_id, axis, at } => {
                // The model replaced the page with two new ids at its place.
                let created = model.created();
                let [first, second] = created[..] else {
                    return Err(PdfError::new("internal", "Не удалось найти половины страницы"));
                };
                let render = self.renders.remove(page_id);
                self.dirty.remove(page_id);
                let source = self.objects.remove(page_id).ok_or_else(|| PdfError::new("internal", "Страница не найдена"))?;
                // Both halves get their own layer; neither keeps the one of the whole page.
                if let Some(layer) = self.layered.remove(page_id) {
                    layers::drop_layer(&mut self.doc, source, layer)?;
                }
                let geom = page_geom(&self.doc, source)?;
                let vertical = *axis == fude_core::Axis::Vertical;
                let first_crop = if vertical { [geom.crop[0], geom.crop[1], geom.crop[0] + (geom.crop[2] - geom.crop[0]) * at, geom.crop[3]] } else { [geom.crop[0], geom.crop[1], geom.crop[2], geom.crop[1] + (geom.crop[3] - geom.crop[1]) * at] };
                let second_crop = if vertical { [first_crop[2], geom.crop[1], geom.crop[2], geom.crop[3]] } else { [geom.crop[0], first_crop[3], geom.crop[2], geom.crop[3]] };
                let second_id = self.clone_page(source)?;
                {
                    let dict = self.doc.get_dictionary_mut(source)?;
                    dict.set("CropBox", rect_object(first_crop));
                    dict.set("MediaBox", rect_object(first_crop));
                }
                {
                    let dict = self.doc.get_dictionary_mut(second_id)?;
                    dict.set("CropBox", rect_object(second_crop));
                    dict.set("MediaBox", rect_object(second_crop));
                }
                self.objects.insert(first, source);
                self.objects.insert(second, second_id);
                self.dirty.insert(first);
                self.dirty.insert(second);
                if let Some(render) = render {
                    let [x, y, w, h] = render.crop;
                    let (left_or_top, right_or_bottom) = if vertical { ([x, y, w * *at, h], [x + w * *at, y, w - w * *at, h]) } else { ([x, y, w, h * *at], [x, y + h * *at, w, h - h * *at]) };
                    self.renders.insert(first, Render { crop: left_or_top, ..render });
                    self.renders.insert(second, Render { crop: right_or_bottom, ..render });
                }
                structure = true;
            }
            Operation::AddObjects { page_id, .. } | Operation::UpdateObject { page_id, .. } | Operation::RemoveObjects { page_id, .. } | Operation::SetOcr { page_id, .. } => {
                self.dirty.insert(*page_id);
            }
            Operation::ClearObjects { page_ids, .. } | Operation::RemoveOcr { page_ids } => {
                self.dirty.extend(page_ids.iter().copied());
            }
            Operation::SetMetadata { .. } => {
                self.metadata_edited = true;
            }
            Operation::SetBookmarks { items } => {
                let pages = self.core.pages();
                let outline: Vec<OutlineItem> = items.iter().map(|b| OutlineItem { title: b.title.clone(), level: b.level as usize, page: pages.iter().position(|p| p.id == b.page_id).map(|p| p as u32) }).collect();
                self.write_outline(&outline)?;
            }
            Operation::AddFields { page_id, .. } => {
                let page = self.page_object(*page_id)?;
                let geom = page_geom(&self.doc, page)?;
                let fields: Vec<Field> = self.core.fields(*page_id).to_vec();
                let Session { doc, resources, .. } = self;
                forms::add_fields(doc, resources, page, &geom, &fields)?;
                self.dirty.insert(*page_id);
            }
            Operation::SetFieldValue { name, value, export } => {
                forms::set_value(&mut self.doc, &mut self.resources, name, value, export.as_deref())?;
            }
            Operation::RemoveFields { names } => forms::remove_fields(&mut self.doc, names)?,
            Operation::ReplaceImage { page_id, xobject, occurrence, src } => {
                let page = self.page_object(*page_id)?;
                let geom = page_geom(&self.doc, page)?;
                let source = self.images.get(*src as usize).cloned().ok_or_else(|| PdfError::new("missingImage", "Изображение не найдено. Добавьте его заново"))?;
                let (name, id) = self.resources.image(&mut self.doc, *src, &source)?;
                layers::set_resource(&mut self.doc, page, b"XObject", name.as_bytes(), Object::Reference(id))?;
                if !redact::replace_image(&mut self.doc, page, &geom, crate::textops::unpack_id(*xobject), *occurrence, name.as_bytes())? {
                    return Err(PdfError::new("badArgument", "Это изображение нельзя заменить: оно нарисовано внутри формы"));
                }
                self.dirty.insert(*page_id);
                self.base_dirty = true;
            }
            Operation::Redact { regions } => {
                self.base_dirty = true;
                for region in regions {
                    let page = self.page_object(region.page_id)?;
                    let geom = page_geom(&self.doc, page)?;
                    let report = redact::apply(&mut self.doc, page, &geom, &region.rects)?;
                    if report.blocked > 0 {
                        return Err(PdfError::new("blocked", "Область пересекает рисунок или изображение, которое нельзя переписать без потери данных. Расширьте область или закройте объект целиком."));
                    }
                    self.warnings.extend(report.warnings);
                    self.dirty.insert(region.page_id);
                }
            }
            Operation::ReplaceText { page_id, edits } => {
                self.base_dirty = true;
                let page = self.page_object(*page_id)?;
                let geom = page_geom(&self.doc, page)?;
                redact::replace_text(&mut self.doc, page, &geom, edits)?;
                self.dirty.insert(*page_id);
                self.dirty.extend(edits.iter().flat_map(|edit| edit.continuation.iter().map(|item| item.page_id)));
            }
            Operation::Flatten { page_ids, fields, annotations } => {
                self.base_dirty = true;
                for id in page_ids {
                    let page = self.page_object(*id)?;
                    let geom = page_geom(&self.doc, page)?;
                    if *annotations {
                        let flat: Vec<Overlay> = flattened.get(id).cloned().unwrap_or_default();
                        layers::flatten(&mut self.doc, &mut self.resources, page, &geom, &flat)?;
                    }
                    if *fields {
                        forms::flatten(&mut self.doc, &mut self.resources, page, &geom)?;
                    }
                    self.dirty.insert(*id);
                }
            }
            Operation::Compress { quality, max_dpi } => self.compress = Some((*quality, *max_dpi)),
            Operation::SetSecurity { security } => self.security = Some(security.clone()),
        }
        if structure {
            self.sync_pages_root()?;
            self.repair_references()?;
        }
        Ok(())
    }

    fn sync_pages_root(&mut self) -> PdfResult<()> {
        let order = self.order();
        let dict = self.doc.get_dictionary_mut(self.pages_root)?;
        dict.set("Kids", Object::Array(order.iter().map(|p| Object::Reference(*p)).collect()));
        dict.set("Count", order.len() as i64);
        Ok(())
    }

    /// Keeps bookmarks, named destinations and internal links consistent with the
    /// pages that still exist.
    fn repair_references(&mut self) -> PdfResult<()> {
        let outline = self.outline();
        self.write_outline(&outline)?;
        let order = self.order();
        let mut broken = Vec::new();
        for page in &order {
            for annot in page_annotation_ids(&self.doc, *page) {
                let Ok(dict) = self.doc.get_dictionary(annot) else { continue };
                if dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|s| s == b"Link") {
                    let target = inspect::link_target_page(&self.doc, dict);
                    if target.is_some_and(|page| !order.contains(&page)) {
                        broken.push(annot);
                    }
                }
            }
        }
        for annot in broken {
            self.doc.objects.remove(&annot);
            for page in &order {
                if let Ok(items) = layers::annots_array_mut(&mut self.doc, *page) {
                    items.retain(|item| item.as_reference().is_ok_and(|id| id != annot));
                }
            }
        }
        let names = inspect::named_destinations(&self.doc);
        let stale: Vec<Vec<u8>> = names.into_iter().filter(|(_, page)| !order.contains(&page)).map(|(name, _)| name).collect();
        if !stale.is_empty() {
            inspect::remove_named_destinations(&mut self.doc, &stale);
        }
        Ok(())
    }

    /// Copies a page dictionary with its annotations; content and resources stay shared.
    fn clone_page(&mut self, source: ObjectId) -> PdfResult<ObjectId> {
        let mut dict = self.doc.get_dictionary(source)?.clone();
        let mut annots = Vec::new();
        for annot in page_annotation_ids(&self.doc, source) {
            let copy = match self.doc.get_object(annot) {
                Ok(Object::Dictionary(inner)) => Object::Dictionary(inner.clone()),
                Ok(Object::Stream(stream)) => Object::Stream(stream.clone()),
                _ => continue,
            };
            annots.push(Object::Reference(self.doc.add_object(copy)));
        }
        if !annots.is_empty() {
            dict.set("Annots", Object::Array(annots));
        }
        dict.set("Parent", self.pages_root);
        Ok(self.doc.add_object(Object::Dictionary(dict)))
    }

    /// Reads pages of a source file for `InsertPages`, converting annotations and
    /// fields the same way as at open.
    fn prepare_insert(&mut self, source: u32, before: Option<PageId>, indices: Vec<u32>) -> PdfResult<Operation> {
        let count = self.sources.get(source as usize).map(|s| s.pages.len()).ok_or_else(|| PdfError::new("missingSource", "Файл для вставки не открыт"))?;
        let unique: BTreeSet<u32> = indices.iter().copied().collect();
        if indices.is_empty() || unique.len() != indices.len() || indices.iter().any(|i| *i as usize >= count) {
            return Err(PdfError::new("badArgument", "Выберите существующие страницы для вставки"));
        }
        let mut pages = Vec::new();
        let source_doc = &self.sources[source as usize];
        for index in &indices {
            let object = source_doc.pages[*index as usize];
            let geom = page_geom(&source_doc.doc, object)?;
            let (width, height) = geom.size();
            let mut objects = Vec::new();
            for annot in page_annotation_ids(&source_doc.doc, object) {
                if let Some(object) = inspect::annotation_object(&source_doc.doc, annot, &geom, &source_doc.pages) {
                    objects.push(object);
                }
            }
            let fields = forms::read(&source_doc.doc, &[object])?.remove(&1).unwrap_or_default();
            pages.push(ImportedPage { source_index: *index, width, height, rotation: geom.rotation, objects, fields });
        }
        let ids = self.core.allocate_ids(pages.iter().map(|p| p.objects.len()).sum());
        let mut next = ids.into_iter();
        for page in &mut pages {
            for object in &mut page.objects {
                object.id = next.next().unwrap_or(0);
            }
            let taken: Vec<String> = self.core.view().fields.iter().map(|(_, f)| f.name.clone()).collect();
            for field in &mut page.fields {
                let base = field.name.clone();
                let mut candidate = base.clone();
                let mut suffix = 2;
                while taken.contains(&candidate) {
                    candidate = format!("{base} ({suffix})");
                    suffix += 1;
                }
                field.name = candidate;
            }
        }
        Ok(Operation::InsertPages { source, before, pages })
    }

    /// Copies a page object graph from a source document into this one.
    fn import_page(&mut self, source: u32, imported: &ImportedPage) -> PdfResult<ObjectId> {
        let source = &self.sources[source as usize];
        let object = source.pages[imported.source_index as usize];
        let mut map = BTreeMap::new();
        let copied = copy_object(&mut self.doc, &source.doc, &Object::Reference(object), &mut map, true)?;
        let page = copied.as_reference()?;
        let geom = page_geom(&self.doc, page)?;
        // Annotations converted into model objects are regenerated from the model.
        let keep: Vec<Object> = page_annotation_ids(&self.doc, page).into_iter().filter(|annot| inspect::annotation_object(&self.doc, *annot, &geom, &self.order()).is_none()).map(Object::Reference).collect();
        {
            let dict = self.doc.get_dictionary_mut(page)?;
            if keep.is_empty() {
                dict.remove(b"Annots");
            } else {
                dict.set("Annots", Object::Array(keep));
            }
            dict.set("Parent", self.pages_root);
        }
        forms::adopt_widgets(&mut self.doc, page, &imported.fields)?;
        Ok(page)
    }

    fn write_outline(&mut self, items: &[OutlineItem]) -> PdfResult<()> {
        let order = self.order();
        let mut ids = Vec::new();
        for item in items {
            let mut dict = dictionary! { "Title" => crate::utf16_string(&item.title) };
            if let Some(page) = item.page.and_then(|p| order.get(p as usize).copied()) {
                dict.set("Dest", Object::Array(vec![Object::Reference(page), Object::Name(b"XYZ".to_vec()), Object::Null, Object::Null, Object::Null]));
            }
            ids.push(self.doc.add_object(Object::Dictionary(dict)));
        }
        let mut previous_at_level: BTreeMap<usize, ObjectId> = BTreeMap::new();
        for (index, id) in ids.iter().enumerate() {
            let level = items[index].level;
            if let Some(prev) = previous_at_level.get(&level).copied() {
                self.doc.get_dictionary_mut(prev)?.set("Next", *id);
                self.doc.get_dictionary_mut(*id)?.set("Prev", prev);
            }
            let parent = (0..level).rev().find_map(|l| previous_at_level.get(&l).copied()).unwrap_or(self.pages_root);
            let dict = self.doc.get_dictionary_mut(*id)?;
            dict.set("Parent", parent);
            let parent_dict = self.doc.get_dictionary_mut(parent)?;
            if previous_at_level.get(&level).is_none() {
                parent_dict.set("First", *id);
            }
            parent_dict.set("Last", *id);
            previous_at_level.insert(level, *id);
            previous_at_level.retain(|l, _| *l <= level);
        }
        let mut root = dictionary! { "Type" => "Outlines", "Count" => ids.len() as i64 };
        if let (Some(first), Some(last)) = (ids.first(), ids.last()) {
            root.set("First", *first);
            root.set("Last", *last);
        }
        let root_id = self.doc.add_object(Object::Dictionary(root));
        self.doc.catalog_mut()?.set("Outlines", root_id);
        Ok(())
    }

    // ----- writing ---------------------------------------------------------------------

    /// Rewrites the layers of all dirty pages.
    fn flush(&mut self) -> PdfResult<()> {
        let mut pending: Vec<PageId> = std::mem::take(&mut self.dirty).into_iter().collect();
        for page in self.core.pages() {
            if (!self.core.objects(page.id).is_empty() || self.core.ocr(page.id).is_some()) && !self.layered.contains_key(&page.id) {
                pending.push(page.id);
            }
        }
        pending.sort_unstable();
        pending.dedup();
        for &page_id in &pending {
            let result = (|| -> PdfResult<()> {
                let page = self.page_object(page_id)?;
                let geom = page_geom(&self.doc, page)?;
                let objects = self.core.objects(page_id).to_vec();
                let ocr = self.core.ocr(page_id).cloned();
                let Session { doc, resources, images, .. } = self;
                let previous = self.layered.get(&page_id).copied();
                let (write, refs) = layers::build(doc, resources, &geom, &objects, ocr.as_ref(), images, false)?;
                let layer = layers::install(doc, page, &write, &refs, previous)?;
                layers::sync_annotations(doc, page, &write.annotations)?;
                match layer {
                    Some(id) => {
                        self.layered.insert(page_id, id);
                    }
                    None => {
                        self.layered.remove(&page_id);
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                self.dirty.extend(pending.iter().copied());
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn export(&mut self, options: &ExportOptions) -> PdfResult<(Vec<u8>, ExportResult)> {
        let original_len = self.original.len();
        if self.metadata_edited || options.now.is_some() {
            self.write_metadata(options.now.as_deref())?;
        }
        self.flush()?;
        let mut doc = self.doc.clone();
        let mut warnings: Vec<String> = self.take_warnings();
        let mut compressed = None;
        if let Some((quality, max_dpi)) = self.compress {
            let report = export::compress(&mut doc, quality, max_dpi, &self.order())?;
            if report.before <= report.after {
                warnings.push("Пересжатие не уменьшило файл: изображения оставлены как в оригинале.".to_string());
            } else {
                compressed = Some(report);
            }
        }
        if options.pdfa {
            export::prepare_pdfa(&mut doc, self.core.metadata(), options.now.as_deref(), self.creator.as_deref())?;
        }
        let entropy: Vec<u8> = if options.entropy.len() >= 32 { options.entropy.clone() } else { self.original.clone() };
        match &self.security {
            Some(security) => security::apply(&mut doc, security, &entropy)?,
            None => security::preserve(&mut doc)?,
        }
        export::ensure_id(&mut doc, &entropy);
        doc.prune_objects();
        let mut buffer = Vec::with_capacity(original_len.max(1 << 20));
        doc.save_to(&mut buffer)?;
        let pages = self.core.pages().len();
        let exported_len = buffer.len();
        if buffer == self.original {
            return Ok((buffer, ExportResult { pages, original_len, exported_len, checks: vec![], warnings, compressed: None }));
        }
        let checks = if options.skip_verify { vec![] } else { self.verify(&buffer)? };
        Ok((buffer, ExportResult { pages, original_len, exported_len, checks, warnings, compressed }))
    }

    fn write_metadata(&mut self, now: Option<&str>) -> PdfResult<()> {
        let info = inspect::info_dictionary(self.core.metadata(), self.creator.as_deref(), now);
        let info_id = self.doc.add_object(Object::Dictionary(info));
        self.doc.trailer.set("Info", Object::Reference(info_id));
        if self.metadata_edited {
            let meta = self.core.metadata().clone();
            let mut stream = Stream::new(dictionary! { "Type" => "Metadata", "Subtype" => "XML" }, inspect::xmp_packet(meta.title.as_deref(), meta.author.as_deref(), meta.subject.as_deref(), meta.keywords.as_deref()));
            stream.compress()?;
            let stream_id = self.doc.add_object(Object::Stream(stream));
            self.doc.catalog_mut()?.set("Metadata", Object::Reference(stream_id));
        }
        Ok(())
    }

    /// Reopens the copy and compares it with the model.
    fn verify(&self, bytes: &[u8]) -> PdfResult<Vec<Check>> {
        let password = self.security.as_ref().and_then(|s| s.user.as_deref()).or(self.password.as_deref());
        let options = password.map(LoadOptions::with_password).unwrap_or_default();
        let mut checks = Vec::new();
        match Document::load_mem_with_options(bytes, options) {
            Ok(copy) => {
                let pages: Vec<ObjectId> = copy.page_iter().collect();
                checks.push(Check { name: "Число страниц".into(), ok: pages.len() == self.core.pages().len(), detail: format!("{} в копии, {} в редакторе", pages.len(), self.core.pages().len()) });
                let mut rotation_ok = true;
                for (index, page) in pages.iter().enumerate() {
                    let Some(model) = self.core.pages().get(index) else { break };
                    let stored = copy.get_dictionary(*page).and_then(|d| d.get(b"Rotate")).and_then(Object::as_i64).unwrap_or(0) as i32;
                    if stored != model.rotation {
                        rotation_ok = false;
                    }
                }
                checks.push(Check { name: "Поворот страниц".into(), ok: rotation_ok, detail: if rotation_ok { "Совпадает с редактором".into() } else { "Отличается от редактора".into() } });
                // A page that has content in the editor must have content in the copy.
                let mut content_ok = true;
                for (index, page) in pages.iter().enumerate() {
                    let Some(model) = self.core.pages().get(index) else { break };
                    let in_editor = self.page_object(model.id).is_ok_and(|id| self.doc.get_dictionary(id).is_ok_and(|d| d.has(b"Contents")));
                    if in_editor && !copy.get_dictionary(*page).is_ok_and(|d| d.has(b"Contents")) {
                        content_ok = false;
                    }
                }
                checks.push(Check { name: "Содержимое страниц".into(), ok: content_ok, detail: if content_ok { "Страницы с правками записаны".into() } else { "Страница с правками осталась без содержимого".into() } });
                if self.security.is_none() && self.flags.encrypted {
                    checks.push(Check { name: "Шифрование".into(), ok: copy.was_encrypted(), detail: "Исходное шифрование сохранено".into() });
                }
                if let Some(security) = &self.security {
                    let wanted = security.user.as_deref().is_some_and(|p| !p.is_empty()) || security.owner.as_deref().is_some_and(|p| !p.is_empty());
                    let encrypted = copy.was_encrypted();
                    checks.push(Check { name: "Шифрование".into(), ok: encrypted == wanted, detail: if wanted { "Копия защищена паролем".into() } else { "Пароль снят".into() } });
                }
            }
            Err(error) => checks.push(Check { name: "Повторное открытие копии".into(), ok: false, detail: error.to_string() }),
        }
        Ok(checks)
    }

    pub fn original_bytes(&self) -> &[u8] {
        &self.original
    }
}

/// Deep-copies an object (and everything it refers to) from another document.
pub(crate) fn copy_object(target: &mut Document, source: &Document, object: &Object, map: &mut BTreeMap<ObjectId, ObjectId>, is_page: bool) -> PdfResult<Object> {
    Ok(match object {
        Object::Reference(id) => {
            if let Some(mapped) = map.get(id) {
                return Ok(Object::Reference(*mapped));
            }
            let new_id = target.new_object_id();
            map.insert(*id, new_id);
            let inner = source.get_object(*id)?;
            let copied = copy_object(target, source, inner, map, false)?;
            target.objects.insert(new_id, copied);
            Object::Reference(new_id)
        }
        Object::Dictionary(dict) => {
            let mut copy = Dictionary::new();
            for (key, value) in dict.iter() {
                if is_page && matches!(key.as_slice(), b"Parent" | b"StructParents" | b"Tabs") {
                    continue;
                }
                copy.set(key.clone(), copy_object(target, source, value, map, false)?);
            }
            Object::Dictionary(copy)
        }
        Object::Array(items) => Object::Array(items.iter().map(|item| copy_object(target, source, item, map, false)).collect::<PdfResult<_>>()?),
        Object::Stream(stream) => Object::Stream(stream.clone()),
        other => other.clone(),
    })
}
