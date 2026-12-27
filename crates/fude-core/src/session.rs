//! The core session: document state, command validation and history.
//!
//! The session never touches PDF bytes. It starts from the pages, objects and fields
//! that the adapter read from the file and accepts `Operation`s. Every accepted
//! operation is appended to a log, so `undo` and `redo` replay the log from the
//! initial state; the adapter does the same against the original file.
use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::model::{Align, Field, FieldType, Font, Kind, Metadata, OcrLayer, Overlay, PageId, PageInfo, Rect, TextStyle};
use crate::ops::{limits, valid_color, valid_text, Axis, CoreError, CoreResult, Operation};

/// What the interface must refresh after a command.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub revision: u64,
    /// Pages whose content changed.
    pub pages: Vec<PageId>,
    /// The page list, order, rotation or size changed.
    pub structure: bool,
    pub metadata: bool,
    /// Object ids created by the command.
    pub created: Vec<u32>,
}

/// A snapshot of the model for the interface.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewState {
    pub revision: u64,
    pub can_undo: bool,
    pub can_redo: bool,
    pub pages: Vec<PageInfo>,
    pub objects: BTreeMap<PageId, Vec<Overlay>>,
    /// `(page id, field)` pairs in page order.
    pub fields: Vec<(PageId, Field)>,
    /// Mean OCR confidence per page.
    pub ocr: BTreeMap<PageId, f32>,
    pub metadata: Metadata,
    pub bookmarks: Vec<crate::ops::Bookmark>,
}

#[derive(Clone, Debug, Default)]
struct Initial {
    pages: Vec<PageInfo>,
    objects: BTreeMap<PageId, Vec<Overlay>>,
    fields: BTreeMap<PageId, Vec<Field>>,
    metadata: Metadata,
}

#[derive(Debug, Default)]
pub struct Session {
    initial: Initial,
    pages: Vec<PageInfo>,
    objects: BTreeMap<PageId, Vec<Overlay>>,
    ocr: BTreeMap<PageId, OcrLayer>,
    fields: BTreeMap<PageId, Vec<Field>>,
    metadata: Metadata,
    bookmarks: Vec<crate::ops::Bookmark>,
    next_object_id: u32,
    next_page_id: PageId,
    log: Vec<Operation>,
    redo_stack: Vec<Operation>,
}

impl Session {
    /// Starts from what the adapter read in an empty document.
    pub fn new(pages: Vec<PageInfo>, objects: BTreeMap<PageId, Vec<Overlay>>, fields: BTreeMap<PageId, Vec<Field>>, metadata: Metadata) -> CoreResult<Session> {
        let mut session = Session::default();
        session.ingest(pages, objects, fields, metadata)?;
        session.initial = Initial {
            pages: session.pages.clone(),
            objects: session.objects.clone(),
            fields: session.fields.clone(),
            metadata: session.metadata.clone(),
        };
        Ok(session)
    }

    fn ingest(&mut self, pages: Vec<PageInfo>, objects: BTreeMap<PageId, Vec<Overlay>>, fields: BTreeMap<PageId, Vec<Field>>, metadata: Metadata) -> CoreResult<()> {
        self.pages.clear();
        self.objects.clear();
        self.fields.clear();
        self.next_object_id = 1;
        self.next_page_id = 1;
        self.metadata = metadata;
        self.bookmarks.clear();
        for mut page in pages {
            self.check_page(&page)?;
            page.id = self.take_page_id();
            self.pages.push(page);
        }
        for (page_id, list) in objects {
            self.check_page_id(page_id)?;
            let mut ids = Vec::with_capacity(list.len());
            let mut batch = BTreeSet::new();
            for mut object in list {
                self.check_object(&object, &self.page(page_id).unwrap())?;
                self.adopt_object_id(&mut object, &mut batch);
                ids.push(object);
            }
            self.objects.insert(page_id, ids);
        }
        for (page_id, list) in fields {
            self.check_page_id(page_id)?;
            for field in &list {
                self.check_field(field, &self.page(page_id).unwrap(), true)?;
            }
            self.fields.insert(page_id, list);
        }
        Ok(())
    }

    fn take_page_id(&mut self) -> PageId {
        let id = self.next_page_id;
        self.next_page_id += 1;
        id
    }

    fn take_object_id(&mut self) -> u32 {
        let id = self.next_object_id;
        self.next_object_id += 1;
        id
    }

    /// Reserves `count` fresh object ids for objects the caller builds itself.
    pub fn allocate_ids(&mut self, count: usize) -> Vec<u32> {
        (0..count).map(|_| self.take_object_id()).collect()
    }

    fn id_is_free(&self, id: u32) -> bool {
        self.objects.values().flatten().all(|o| o.id != id)
    }

    /// Keeps a caller-supplied id when it is free, otherwise assigns one.
    fn adopt_object_id(&mut self, object: &mut Overlay, batch: &mut BTreeSet<u32>) {
        if object.id == 0 || object.id > i32::MAX as u32 || batch.contains(&object.id) || !self.id_is_free(object.id) {
            object.id = self.take_object_id();
        } else {
            // Imported annotations already have ids. Future automatic ids must skip them.
            self.next_object_id = self.next_object_id.max(object.id + 1);
        }
        batch.insert(object.id);
    }

    // ----- queries -------------------------------------------------------------------

    pub fn page(&self, id: PageId) -> Option<&PageInfo> {
        self.pages.iter().find(|p| p.id == id)
    }

    pub fn pages(&self) -> &[PageInfo] {
        &self.pages
    }

    pub fn objects(&self, page_id: PageId) -> &[Overlay] {
        self.objects.get(&page_id).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn fields(&self, page_id: PageId) -> &[Field] {
        self.fields.get(&page_id).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn ocr(&self, page_id: PageId) -> Option<&OcrLayer> {
        self.ocr.get(&page_id)
    }

    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    pub fn bookmarks(&self) -> &[crate::ops::Bookmark] {
        &self.bookmarks
    }

    pub fn log(&self) -> &[Operation] {
        &self.log
    }

    pub fn revision(&self) -> u64 {
        self.log.len() as u64
    }

    pub fn view(&self) -> ViewState {
        let mut fields = Vec::new();
        for page in &self.pages {
            if let Some(list) = self.fields.get(&page.id) {
                fields.extend(list.iter().map(|f| (page.id, f.clone())));
            }
        }
        ViewState {
            bookmarks: self.bookmarks.clone(),
            revision: self.revision(),
            can_undo: !self.log.is_empty(),
            can_redo: !self.redo_stack.is_empty(),
            pages: self.pages.clone(),
            objects: self.objects.clone(),
            fields,
            ocr: self.ocr.iter().map(|(id, layer)| (*id, layer.confidence)).collect(),
            metadata: self.metadata.clone(),
        }
    }

    /// Index of a page in the current order.
    pub fn position(&self, id: PageId) -> Option<usize> {
        self.pages.iter().position(|p| p.id == id)
    }

    // ----- history -------------------------------------------------------------------

    /// Validates and applies a command. On error the model is unchanged.
    pub fn apply(&mut self, op: Operation) -> CoreResult<Change> {
        self.redo_stack.clear();
        let mut change = Change::default();
        self.run(&op, &mut change)?;
        self.log.push(op);
        change.revision = self.revision();
        Ok(change)
    }

    pub fn undo(&mut self) -> bool {
        if self.log.is_empty() {
            return false;
        }
        let op = self.log.pop().unwrap_or_else(|| unreachable!());
        self.redo_stack.push(op);
        self.replay();
        true
    }

    pub fn redo(&mut self) -> bool {
        if self.redo_stack.is_empty() {
            return false;
        }
        let op = self.redo_stack.pop().unwrap_or_else(|| unreachable!());
        let mut change = Change::default();
        self.run(&op, &mut change).expect("a command that passed validation once passes again");
        self.log.push(op);
        true
    }

    /// Replays the log from the initial state: `before` sees the model as it was right
    /// before each command and `after` as it is right after it. Adapters that keep their
    /// own copy of the document redo their side with it after undo or redo.
    pub fn replay_with(&self, mut before: impl FnMut(&Session, &Operation), mut after: impl FnMut(&Session)) {
        let mut session = Session::default();
        session
            .ingest(self.initial.pages.clone(), self.initial.objects.clone(), self.initial.fields.clone(), self.initial.metadata.clone())
            .expect("the initial state passed validation");
        for op in &self.log {
            before(&session, op);
            let mut change = Change::default();
            session.run(op, &mut change).expect("a logged command replays");
            after(&session);
        }
    }

    /// Rebuilds the model from the initial state and the log.
    fn replay(&mut self) {
        let initial = self.initial.clone();
        let log = std::mem::take(&mut self.log);
        self.ocr.clear();
        let redo = std::mem::take(&mut self.redo_stack);
        self.ingest(initial.pages, initial.objects, initial.fields, initial.metadata)
            .expect("the initial state passed validation");
        for op in &log {
            let mut change = Change::default();
            self.run(op, &mut change).expect("a logged command replays");
        }
        self.log = log;
        self.redo_stack = redo;
    }

    // ----- command execution -----------------------------------------------------------

    fn run(&mut self, op: &Operation, change: &mut Change) -> CoreResult<()> {
        match op {
            Operation::RotatePages { page_ids, degrees } => {
                self.check_page_ids(page_ids)?;
                if degrees % 90 != 0 || degrees.abs() > 360_000 {
                    return Err(CoreError::new("badArgument", "Угол поворота должен быть кратен 90°"));
                }
                for id in page_ids {
                    let page = self.pages.iter_mut().find(|p| p.id == *id).unwrap_or_else(|| unreachable!());
                    page.rotation = (page.rotation + degrees).rem_euclid(360);
                }
                change.pages = page_ids.clone();
                change.structure = true;
            }
            Operation::MovePages { page_ids, before } => {
                self.check_page_ids(page_ids)?;
                if let Some(before) = before {
                    self.check_page_id(*before)?;
                    if page_ids.contains(before) {
                        return Err(CoreError::new("badArgument", "Страница не может стоять перед самой собой"));
                    }
                }
                let moving: Vec<PageInfo> = self.pages.iter().filter(|p| page_ids.contains(&p.id)).cloned().collect();
                self.pages.retain(|p| !page_ids.contains(&p.id));
                let at = before.and_then(|b| self.pages.iter().position(|p| p.id == b)).unwrap_or(self.pages.len());
                self.pages.splice(at..at, moving);
                change.structure = true;
            }
            Operation::DeletePages { page_ids } => {
                self.check_page_ids(page_ids)?;
                if self.pages.len() <= page_ids.len() {
                    return Err(CoreError::new("badArgument", "Нельзя удалить все страницы документа"));
                }
                self.pages.retain(|p| !page_ids.contains(&p.id));
                for id in page_ids {
                    self.objects.remove(id);
                    self.ocr.remove(id);
                    self.fields.remove(id);
                }
                change.structure = true;
            }
            Operation::DuplicatePages { page_ids } => {
                self.check_page_ids(page_ids)?;
                self.check_page_count(page_ids.len())?;
                let mut insertions = Vec::new();
                for (index, page) in self.pages.clone().iter().enumerate() {
                    if !page_ids.contains(&page.id) {
                        continue;
                    }
                    let id = self.take_page_id();
                    let mut copy = page.clone();
                    copy.id = id;
                    let objects = self.objects.get(&page.id).cloned().unwrap_or_default();
                    let fields = self.fields.get(&page.id).cloned().unwrap_or_default();
                    let ocr = self.ocr.get(&page.id).cloned();
                    insertions.push((index + 1 + insertions.len(), copy, objects, fields, ocr));
                }
                for (at, copy, mut objects, fields, ocr) in insertions {
                    self.pages.insert(at, copy);
                    for object in &mut objects {
                        object.id = self.take_object_id();
                    }
                    let page_id = self.pages[at].id;
                    if !objects.is_empty() {
                        self.objects.insert(page_id, objects);
                    }
                    if !fields.is_empty() {
                        self.fields.insert(page_id, fields);
                    }
                    if let Some(ocr) = ocr {
                        self.ocr.insert(page_id, ocr);
                    }
                }
                change.structure = true;
            }
            Operation::InsertPages { pages, before, .. } => {
                self.check_page_count(pages.len())?;
                if let Some(before) = before {
                    self.check_page_id(*before)?;
                }
                let mut at = before.and_then(|b| self.pages.iter().position(|p| p.id == b)).unwrap_or(self.pages.len());
                for imported in pages {
                    let id = self.take_page_id();
                    let page = PageInfo { id, width: imported.width, height: imported.height, rotation: imported.rotation };
                    self.check_page(&page)?;
                    let mut ids = Vec::with_capacity(imported.objects.len());
                    let mut batch = BTreeSet::new();
                    for mut object in imported.objects.clone() {
                        self.check_object(&object, &page)?;
                        self.adopt_object_id(&mut object, &mut batch);
                        ids.push(object);
                    }
                    if !imported.fields.is_empty() {
                        for field in &imported.fields {
                            self.check_field(field, &page, true)?;
                        }
                        self.fields.insert(id, imported.fields.clone());
                    }
                    if !ids.is_empty() {
                        self.objects.insert(id, ids);
                    }
                    self.pages.insert(at, page);
                    at += 1;
                }
                change.structure = true;
            }
            Operation::SplitPage { page_id, axis, at } => {
                self.check_page_id(*page_id)?;
                self.check_page_count(1)?;
                if !(0.05..=0.95).contains(at) {
                    return Err(CoreError::new("badArgument", "Линия разреза должна проходить внутри страницы"));
                }
                let index = self.position(*page_id).unwrap_or_else(|| unreachable!());
                let page = self.pages[index].clone();
                let vertical = *axis == Axis::Vertical;
                let first_size = if vertical { page.width } else { page.height } * at;
                let mut first = page.clone();
                let mut second = page.clone();
                first.id = self.take_page_id();
                second.id = self.take_page_id();
                if vertical {
                    (first.width, second.width) = (first_size, page.width - first_size);
                } else {
                    (first.height, second.height) = (first_size, page.height - first_size);
                }
                let cut = first_size;
                let mut left = Vec::new();
                let mut right = Vec::new();
                for mut object in self.objects.remove(page_id).unwrap_or_default() {
                    let (center, shift) = if vertical { (object.x + object.w / 2.0, object.x) } else { (object.y + object.h / 2.0, object.y) };
                    if center <= cut {
                        left.push(object);
                        continue;
                    }
                    if vertical {
                        object.x = shift - cut;
                    } else {
                        object.y = shift - cut;
                    }
                    right.push(object);
                }
                let mut fields_left = Vec::new();
                let mut fields_right = Vec::new();
                for mut field in self.fields.remove(page_id).unwrap_or_default() {
                    if (if vertical { field.x + field.w / 2.0 } else { field.y + field.h / 2.0 }) <= cut {
                        fields_left.push(field);
                    } else {
                        if vertical {
                            field.x -= cut;
                        } else {
                            field.y -= cut;
                        }
                        fields_right.push(field);
                    }
                }
                if let Some(mut layer) = self.ocr.remove(page_id) {
                    let mut rest = Vec::new();
                    layer.words.retain_mut(|word| {
                        let (start, size) = if vertical { (word.x, word.w) } else { (word.y, word.h) };
                        if start + size / 2.0 > cut {
                            if vertical {
                                word.x -= cut;
                            } else {
                                word.y -= cut;
                            }
                            rest.push(word.clone());
                            return false;
                        }
                        true
                    });
                    let second_confidence = if rest.is_empty() { 0.0 } else { rest.iter().map(|w| w.confidence).sum::<f32>() / rest.len() as f32 };
                    self.ocr.insert(first.id, layer);
                    self.ocr.insert(second.id, OcrLayer { language: String::new(), words: rest, confidence: second_confidence });
                }
                if !left.is_empty() {
                    self.objects.insert(first.id, left);
                }
                if !right.is_empty() {
                    self.objects.insert(second.id, right);
                }
                if !fields_left.is_empty() {
                    self.fields.insert(first.id, fields_left);
                }
                if !fields_right.is_empty() {
                    self.fields.insert(second.id, fields_right);
                }
                self.pages.splice(index..=index, [first, second]);
                change.structure = true;
            }
            Operation::AddObjects { page_id, objects } => {
                let page = self.page(*page_id).ok_or_else(|| CoreError::new("missingPage", "Страница не найдена"))?.clone();
                if objects.len() > limits::OBJECTS_PER_COMMAND {
                    return Err(CoreError::new("tooLarge", "Слишком много объектов для одной команды"));
                }
                let mut ids = Vec::with_capacity(objects.len());
                let mut checked = Vec::with_capacity(objects.len());
                let mut batch = BTreeSet::new();
                for mut object in objects.clone() {
                    self.check_object(&object, &page)?;
                    self.adopt_object_id(&mut object, &mut batch);
                    ids.push(object.id);
                    checked.push(object);
                }
                self.objects.entry(*page_id).or_default().extend(checked);
                change.pages = vec![*page_id];
                change.created = ids;
            }
            Operation::UpdateObject { page_id, object } => {
                let page = self.page(*page_id).ok_or_else(|| CoreError::new("missingPage", "Страница не найдена"))?.clone();
                self.check_object(object, &page)?;
                let list = self.objects.get_mut(page_id).ok_or_else(|| CoreError::new("missingObject", "Объект не найден"))?;
                let slot = list.iter_mut().find(|o| o.id == object.id).ok_or_else(|| CoreError::new("missingObject", "Объект не найден"))?;
                *slot = object.clone();
                change.pages = vec![*page_id];
            }
            Operation::RemoveObjects { page_id, ids } => {
                let list = self.objects.get_mut(page_id).ok_or_else(|| CoreError::new("missingObject", "Объект не найден"))?;
                for id in ids {
                    let index = list.iter().position(|o| o.id == *id).ok_or_else(|| CoreError::new("missingObject", "Объект не найден"))?;
                    list.remove(index);
                }
                change.pages = vec![*page_id];
            }
            Operation::ClearObjects { page_ids, kinds } => {
                self.check_page_ids(page_ids)?;
                let mut touched = Vec::new();
                for id in page_ids {
                    if let Some(list) = self.objects.get_mut(id) {
                        let before = list.len();
                        match kinds {
                            None => list.clear(),
                            Some(kinds) => list.retain(|o| !kinds.iter().any(|k| k == o.kind.name())),
                        }
                        if list.len() != before {
                            touched.push(*id);
                        }
                    }
                }
                change.pages = touched;
            }
            Operation::SetBookmarks { items } => {
                let mut level = 0u32;
                for item in items {
                    self.check_page_id(item.page_id)?;
                    if item.title.trim().is_empty() || item.title.chars().count() > 500 || !valid_text(&item.title) {
                        return Err(CoreError::new("badArgument", "У закладки должно быть название до 500 знаков"));
                    }
                    if item.level > level + 1 || item.level > 32 {
                        return Err(CoreError::new("badArgument", "Некорректный уровень вложенности закладок"));
                    }
                    level = item.level;
                }
                self.bookmarks = items.clone();
                change.structure = true;
            }
            Operation::SetMetadata { metadata } => {
                let fields: [(&str, &Option<String>); 5] = [
                    ("Название", &metadata.title),
                    ("Автор", &metadata.author),
                    ("Тема", &metadata.subject),
                    ("Ключевые слова", &metadata.keywords),
                    ("Дата", &metadata.created),
                ];
                for (label, value) in fields {
                    if let Some(value) = value {
                        if !valid_text(value) || value.chars().count() > 2000 {
                            return Err(CoreError::new("badArgument", format!("Слишком длинное значение: {label}")));
                        }
                    }
                }
                if let Some(modified) = &metadata.modified {
                    if modified.chars().count() > 64 {
                        return Err(CoreError::new("badArgument", "Некорректная дата изменения"));
                    }
                }
                self.metadata = metadata.clone();
                change.metadata = true;
            }
            Operation::SetOcr { page_id, layer } => {
                self.check_page_id(*page_id)?;
                if layer.words.len() > limits::OCR_WORDS {
                    return Err(CoreError::new("tooLarge", "Слишком много слов для одной страницы"));
                }
                if layer.language.chars().count() > 64 {
                    return Err(CoreError::new("badArgument", "Некорректный код языка"));
                }
                for word in &layer.words {
                    let rect = Rect { x: word.x, y: word.y, w: word.w, h: word.h };
                    if !rect.is_valid() || !valid_text(&word.text) {
                        return Err(CoreError::new("badArgument", "Слово распознанного текста имеет неверные координаты"));
                    }
                }
                let mut layer = layer.clone();
                layer.confidence = if layer.words.is_empty() {
                    0.0
                } else {
                    layer.words.iter().map(|w| w.confidence.clamp(0.0, 100.0)).sum::<f32>() / layer.words.len() as f32
                };
                self.ocr.insert(*page_id, layer);
                change.pages = vec![*page_id];
            }
            Operation::RemoveOcr { page_ids } => {
                self.check_page_ids(page_ids)?;
                for id in page_ids {
                    self.ocr.remove(id);
                }
                change.pages = page_ids.clone();
            }
            Operation::AddFields { page_id, fields } => {
                let page = self.page(*page_id).ok_or_else(|| CoreError::new("missingPage", "Страница не найдена"))?.clone();
                if fields.len() > limits::FIELDS_PER_COMMAND {
                    return Err(CoreError::new("tooLarge", "Слишком много полей для одной команды"));
                }
                for field in fields {
                    self.check_field(field, &page, false)?;
                }
                self.fields.entry(*page_id).or_default().extend(fields.iter().cloned());
                change.pages = vec![*page_id];
            }
            Operation::SetFieldValue { name, value, export } => {
                let mut found = false;
                for list in self.fields.values_mut() {
                    for field in list.iter_mut() {
                        if field.name != *name {
                            continue;
                        }
                        found = true;
                        check_value(field, value, export.as_deref())?;
                        if field.field_type == FieldType::Checkbox || field.field_type == FieldType::Radio {
                            field.export = export.clone().or_else(|| field.export.clone());
                        }
                        field.value = value.clone();
                    }
                }
                if !found {
                    return Err(CoreError::new("missingField", format!("Поле «{name}» не найдено")));
                }
                change.pages = self.fields.iter().filter(|(_, list)| list.iter().any(|f| f.name == *name)).map(|(id, _)| *id).collect();
            }
            Operation::RemoveFields { names } => {
                let mut touched = Vec::new();
                for (page_id, list) in &mut self.fields {
                    let before = list.len();
                    list.retain(|f| !names.contains(&f.name));
                    if list.len() != before {
                        touched.push(*page_id);
                    }
                }
                if touched.is_empty() {
                    return Err(CoreError::new("missingField", "Поля не найдены"));
                }
                change.pages = touched;
            }
            Operation::Redact { regions } => {
                if regions.is_empty() {
                    return Err(CoreError::new("badArgument", "Не выбрана область удаления"));
                }
                let mut touched = Vec::new();
                for region in regions {
                    self.check_page_id(region.page_id)?;
                    if region.rects.is_empty() {
                        return Err(CoreError::new("badArgument", "Не выбрана область удаления"));
                    }
                    for rect in &region.rects {
                        if !rect.is_valid() || rect.w <= 0.0 || rect.h <= 0.0 {
                            return Err(CoreError::new("badArgument", "Некорректная область удаления"));
                        }
                    }
                    // Objects inside a removed region go with the content.
                    if let Some(list) = self.objects.get_mut(&region.page_id) {
                        list.retain(|o| !region.rects.iter().any(|r| r.intersects(&Rect { x: o.x, y: o.y, w: o.w, h: o.h })));
                    }
                    if let Some(layer) = self.ocr.get_mut(&region.page_id) {
                        layer.words.retain(|w| !region.rects.iter().any(|r| r.intersects(&Rect { x: w.x, y: w.y, w: w.w, h: w.h })));
                    }
                    touched.push(region.page_id);
                }
                change.pages = touched;
            }
            Operation::ReplaceText { page_id, edits } => {
                let page = self.page(*page_id).ok_or_else(|| CoreError::new("missingPage", "Страница не найдена"))?.clone();
                if edits.is_empty() {
                    return Err(CoreError::new("badArgument", "Не выбран текст для замены"));
                }
                for edit in edits {
                    if !edit.region.is_valid() || edit.region.w <= 0.0 || edit.region.h <= 0.0 {
                        return Err(CoreError::new("badArgument", "Некорректная область текста"));
                    }
                    if let Some(object) = &edit.replacement {
                        if !matches!(object.kind, Kind::Text(_)) {
                            return Err(CoreError::new("badArgument", "Замещающий объект должен быть текстом"));
                        }
                        self.check_object(object, &page)?;
                    }
                    for item in &edit.continuation {
                        let target = self.page(item.page_id).ok_or_else(|| CoreError::new("missingPage", "Страница для продолжения не найдена"))?.clone();
                        if !matches!(item.object.kind, Kind::Text(_)) {
                            return Err(CoreError::new("badArgument", "Продолжение должно быть текстом"));
                        }
                        self.check_object(&item.object, &target)?;
                    }
                }
                let mut created = Vec::new();
                let mut touched = vec![*page_id];
                for edit in edits {
                    if let Some(mut object) = edit.replacement.clone() {
                        object.id = self.take_object_id();
                        created.push(object.id);
                        self.objects.entry(*page_id).or_default().push(object);
                    }
                    for item in &edit.continuation {
                        let mut object = item.object.clone();
                        object.id = self.take_object_id();
                        created.push(object.id);
                        self.objects.entry(item.page_id).or_default().push(object);
                        if !touched.contains(&item.page_id) {
                            touched.push(item.page_id);
                        }
                    }
                }
                change.pages = touched;
                change.created = created;
            }
            Operation::Flatten { page_ids, fields, annotations } => {
                self.check_page_ids(page_ids)?;
                if !fields && !annotations {
                    return Err(CoreError::new("badArgument", "Выберите, что объединить"));
                }
                // The adapter writes appearances into the page; the model forgets the items.
                for id in page_ids {
                    if *fields {
                        self.fields.remove(id);
                    }
                    if *annotations {
                        if let Some(list) = self.objects.get_mut(id) {
                            list.retain(|o| !o.kind.flattenable());
                        }
                    }
                }
                change.pages = page_ids.clone();
            }
            Operation::Compress { quality, max_dpi } => {
                if !(10..=100).contains(quality) || !(36..=600).contains(max_dpi) {
                    return Err(CoreError::new("badArgument", "Некорректные настройки сжатия"));
                }
                change.pages = self.pages.iter().map(|p| p.id).collect();
            }
            Operation::ReplaceImage { page_id, .. } => {
                self.check_page_id(*page_id)?;
                change.pages = vec![*page_id];
            }
            Operation::SetSecurity { security } => {
                if let Some(owner) = &security.owner {
                    if owner.is_empty() || owner.len() > 128 {
                        return Err(CoreError::new("badArgument", "Некорректный пароль владельца"));
                    }
                }
                if let Some(user) = &security.user {
                    if user.len() > 128 || security.owner.is_none() {
                        return Err(CoreError::new("badArgument", "Для пароля пользователя нужен пароль владельца"));
                    }
                }
            }
        }
        Ok(())
    }

    // ----- validation -------------------------------------------------------------------

    fn check_page_count(&self, extra: usize) -> CoreResult<()> {
        if self.pages.len() + extra > limits::PAGES {
            return Err(CoreError::new("tooLarge", "Слишком много страниц в документе"));
        }
        Ok(())
    }

    fn check_page(&self, page: &PageInfo) -> CoreResult<()> {
        let finite = [page.width, page.height].iter().all(|v| v.is_finite());
        if !finite || page.width < 1.0 || page.height < 1.0 || page.width > 14400.0 || page.height > 14400.0 {
            return Err(CoreError::new("badPage", "Некорректный размер страницы"));
        }
        if page.rotation.rem_euclid(90) != 0 {
            return Err(CoreError::new("badPage", "Некорректный поворот страницы"));
        }
        Ok(())
    }

    fn check_page_id(&self, id: PageId) -> CoreResult<()> {
        if self.page(id).is_none() {
            return Err(CoreError::new("missingPage", "Страница не найдена"));
        }
        Ok(())
    }

    fn check_page_ids(&self, ids: &[PageId]) -> CoreResult<()> {
        if ids.is_empty() {
            return Err(CoreError::new("badArgument", "Не выбраны страницы"));
        }
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            self.check_page_id(*id)?;
            if !seen.insert(*id) {
                return Err(CoreError::new("badArgument", "Страница повторяется в команде"));
            }
        }
        Ok(())
    }

    fn check_object(&self, object: &Overlay, page: &PageInfo) -> CoreResult<()> {
        let numbers = [object.x, object.y, object.w, object.h, object.angle];
        if numbers.iter().any(|v| !v.is_finite()) {
            return Err(CoreError::new("badArgument", "Координаты объекта должны быть числами"));
        }
        if object.w <= 0.0 || object.h <= 0.0 || object.w > 14400.0 * 4.0 || object.h > 14400.0 * 4.0 {
            return Err(CoreError::new("badArgument", "Некорректный размер объекта"));
        }
        // The centre must be on the page; objects may hang over the edge.
        let (cx, cy) = (object.x + object.w / 2.0, object.y + object.h / 2.0);
        if cx < 0.0 || cy < 0.0 || cx > page.width || cy > page.height {
            return Err(CoreError::new("badArgument", "Объект находится за пределами страницы"));
        }
        if object.opacity > 100 {
            return Err(CoreError::new("badArgument", "Непрозрачность должна быть от 0 до 100"));
        }
        if object.kind.uses_color() && !valid_color(&object.color) {
            return Err(CoreError::new("badArgument", "Некорректный цвет"));
        }
        match &object.kind {
            Kind::Text(style) => self.check_text_style(style)?,
            Kind::Signature(ink) => match ink {
                crate::model::Ink::Drawn { lines, width } => self.check_lines(lines, *width)?,
                crate::model::Ink::Typed { name } => {
                    if name.trim().is_empty() || name.chars().count() > 80 {
                        return Err(CoreError::new("badArgument", "Введите имя для подписи"));
                    }
                }
            },
            Kind::Ink(drawing) => self.check_lines(&drawing.lines, drawing.width)?,
            Kind::Image(_) => {}
            Kind::Square(style) | Kind::Circle(style) => {
                if !style.fill.eq_ignore_ascii_case("none") && !valid_color(&style.fill) {
                    return Err(CoreError::new("badArgument", "Некорректный цвет заливки"));
                }
                if !style.stroke.eq_ignore_ascii_case("none") && !valid_color(&style.stroke) {
                    return Err(CoreError::new("badArgument", "Некорректный цвет контура"));
                }
                if !style.stroke_width.is_finite() || style.stroke_width < 0.0 || style.stroke_width > 200.0 {
                    return Err(CoreError::new("badArgument", "Некорректная толщина контура"));
                }
            }
            Kind::Note { text } => {
                if text.trim().is_empty() || !valid_text(text) {
                    return Err(CoreError::new("badArgument", "Заметка не может быть пустой"));
                }
            }
            Kind::Link(target) => {
                if let Some(url) = &target.url {
                    let lower = url.to_ascii_lowercase();
                    let allowed = ["https://", "http://", "mailto:"].iter().any(|s| lower.starts_with(s));
                    if !allowed || url.len() > 2048 || url.chars().any(char::is_control) {
                        return Err(CoreError::new("badArgument", "Допустимы только ссылки http(s) и mailto"));
                    }
                }
                if target.url.is_none() && target.page.is_none() {
                    return Err(CoreError::new("badArgument", "У ссылки нет адреса"));
                }
            }
            Kind::Highlight | Kind::Underline | Kind::StrikeOut => {}
        }
        Ok(())
    }

    fn check_text_style(&self, style: &TextStyle) -> CoreResult<()> {
        if style.text.trim().is_empty() || !valid_text(&style.text) {
            return Err(CoreError::new("badArgument", "Введите текст"));
        }
        if !style.size.is_finite() || !(1.0..=2000.0).contains(&style.size) {
            return Err(CoreError::new("badArgument", "Некорректный размер шрифта"));
        }
        if !style.tracking.is_finite() || style.tracking.abs() > 200.0 || !style.line_height.is_finite() || !(0.5..=4.0).contains(&style.line_height) {
            return Err(CoreError::new("badArgument", "Некорректные параметры текста"));
        }
        Ok(())
    }

    fn check_lines(&self, lines: &[Vec<[f32; 2]>], width: f32) -> CoreResult<()> {
        if lines.is_empty() {
            return Err(CoreError::new("badArgument", "Нарисуйте подпись"));
        }
        let mut points = 0usize;
        for line in lines {
            if line.is_empty() {
                return Err(CoreError::new("badArgument", "Пустой штрих"));
            }
            points += line.len();
            if line.iter().flatten().any(|v| !v.is_finite() || v.abs() > 1.0e6) {
                return Err(CoreError::new("badArgument", "Координаты штриха должны быть числами"));
            }
        }
        if points > 100_000 {
            return Err(CoreError::new("tooLarge", "Слишком много точек в штрихах"));
        }
        if !width.is_finite() || !(0.1..=200.0).contains(&width) {
            return Err(CoreError::new("badArgument", "Некорректная толщина пера"));
        }
        Ok(())
    }

    fn check_field(&self, field: &Field, page: &PageInfo, imported: bool) -> CoreResult<()> {
        let name = field.name.trim();
        if name.is_empty() || name.chars().count() > 200 || name.contains('\0') {
            return Err(CoreError::new("badArgument", "У поля должно быть имя"));
        }
        let taken = self.fields.values().flatten().any(|f| f.name == field.name);
        if taken && !imported {
            return Err(CoreError::new("duplicateField", format!("Поле «{}» уже есть в документе", field.name)));
        }
        if [field.x, field.y, field.w, field.h].iter().any(|v| !v.is_finite()) || field.w <= 0.0 || field.h <= 0.0 {
            return Err(CoreError::new("badArgument", "Некорректный размер поля"));
        }
        if field.x + field.w / 2.0 < 0.0 || field.y + field.h / 2.0 < 0.0 || field.x + field.w / 2.0 > page.width || field.y + field.h / 2.0 > page.height {
            return Err(CoreError::new("badArgument", "Поле находится за пределами страницы"));
        }
        match field.field_type {
            FieldType::Combobox | FieldType::List => {
                // A list read from a file may have no options; new ones get them in the interface.
                if field.options.len() > 1000 {
                    return Err(CoreError::new("badArgument", "У списка слишком много вариантов"));
                }
            }
            FieldType::Checkbox | FieldType::Radio => {
                if field.export.as_deref().unwrap_or("Yes").is_empty() {
                    return Err(CoreError::new("badArgument", "Некорректное значение флажка"));
                }
            }
            FieldType::Text => {}
        }
        if !valid_text(&field.value) {
            return Err(CoreError::new("badArgument", "Слишком длинное значение поля"));
        }
        Ok(())
    }

}

fn check_value(field: &Field, value: &str, export: Option<&str>) -> CoreResult<()> {
        if !valid_text(value) {
            return Err(CoreError::new("badArgument", "Слишком длинное значение поля"));
        }
        match field.field_type {
            FieldType::Combobox | FieldType::List => {
                if !value.is_empty() && !field.options.is_empty() && !field.options.iter().any(|o| o == value) {
                    return Err(CoreError::new("badArgument", "Значения нет в списке"));
                }
            }
            FieldType::Checkbox | FieldType::Radio => {
                let on = export.or(field.export.as_deref()).unwrap_or("Yes");
                if !value.is_empty() && value != on && value != "Off" {
                    return Err(CoreError::new("badArgument", "Некорректное значение флажка"));
                }
            }
            FieldType::Text => {}
        }
    Ok(())
}

/// Reassigns fresh ids to imported objects and keeps names unique.
pub fn renumber(objects: &mut [Overlay], next: &mut u32) {
    for object in objects {
        object.id = *next;
        *next += 1;
    }
}

/// Default text object centred on a page; used by generators and the interface.
pub fn text_object(id: u32, text: &str, x: f32, y: f32, w: f32, size: f32) -> Overlay {
    Overlay {
        id,
        kind: Kind::Text(TextStyle { text: text.to_string(), font: Font::Manrope, size, bold: false, italic: false, underline: false, strike: false, align: Align::Left, tracking: 0.0, line_height: 1.3 }),
        x,
        y,
        w,
        h: size * 1.3,
        color: crate::model::default_color(),
        opacity: 100,
        angle: 0.0,
        label: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Kind;

    fn session() -> Session {
        let pages = (0..3).map(|i| PageInfo { id: i, width: 595.0, height: 842.0, rotation: 0 }).collect();
        Session::new(pages, BTreeMap::new(), BTreeMap::new(), Metadata::default()).unwrap()
    }

    fn ids(s: &Session) -> Vec<PageId> {
        s.pages().iter().map(|p| p.id).collect()
    }

    fn add(s: &mut Session, page: PageId, x: f32) -> u32 {
        let change = s
            .apply(Operation::AddObjects { page_id: page, objects: vec![text_object(0, "Тест", x, 10.0, 100.0, 12.0)] })
            .unwrap();
        change.created[0]
    }

    #[test]
    fn rotate_move_and_history() {
        let mut s = session();
        s.apply(Operation::RotatePages { page_ids: vec![2], degrees: 90 }).unwrap();
        assert_eq!(s.page(2).unwrap().rotation, 90);
        s.apply(Operation::MovePages { page_ids: vec![3], before: Some(2) }).unwrap();
        assert_eq!(ids(&s), vec![1, 3, 2]);
        assert!(s.undo());
        assert_eq!(ids(&s), vec![1, 2, 3]);
        assert_eq!(s.page(2).unwrap().rotation, 90);
        assert!(s.undo());
        assert_eq!(s.page(2).unwrap().rotation, 0);
        assert!(!s.undo());
        assert!(s.redo());
        assert!(s.redo());
        assert_eq!(ids(&s), vec![1, 3, 2]);
        assert_eq!(s.revision(), 2);
    }

    #[test]
    fn move_page_before_itself_is_rejected() {
        let mut s = session();
        let err = s.apply(Operation::MovePages { page_ids: vec![2], before: Some(2) }).unwrap_err();
        assert_eq!(err.code, "badArgument");
        assert_eq!(s.revision(), 0);
    }

    #[test]
    fn delete_needs_one_page_left() {
        let mut s = session();
        s.apply(Operation::DeletePages { page_ids: vec![1, 3] }).unwrap();
        assert_eq!(ids(&s), vec![2]);
        assert_eq!(s.apply(Operation::DeletePages { page_ids: vec![2] }).unwrap_err().code, "badArgument");
    }

    #[test]
    fn duplicate_copies_objects_with_new_ids() {
        let mut s = session();
        let a = add(&mut s, 1, 5.0);
        s.apply(Operation::DuplicatePages { page_ids: vec![1] }).unwrap();
        assert_eq!(ids(&s), vec![1, 4, 2, 3]);
        let copy = s.objects(4)[0].id;
        assert_ne!(a, copy);
        assert_eq!(s.objects(4)[0].x, 5.0);
    }

    #[test]
    fn fresh_object_ids_skip_imported_and_duplicate_ids() {
        let original = text_object(1, "Link", 4.0, 10.0, 100.0, 12.0);
        let mut s = Session::new(session().pages, BTreeMap::from([(1, vec![original])]), BTreeMap::new(), Metadata::default()).unwrap();
        assert_eq!(add(&mut s, 1, 20.0), 2);
        let item = text_object(9, "Name", 5.0, 30.0, 100.0, 12.0);
        let change = s.apply(Operation::AddObjects { page_id: 1, objects: vec![item.clone(), item] }).unwrap();
        assert_eq!(change.created, [9, 10]);
        assert_eq!(s.allocate_ids(1), [11]);
    }

    #[test]
    fn object_commands_validate_ids() {
        let mut s = session();
        let a = add(&mut s, 2, 5.0);
        assert_eq!(s.apply(Operation::AddObjects { page_id: 9, objects: vec![] }).unwrap_err().code, "missingPage");
        let mut updated = s.objects(2)[0].clone();
        updated.x = 300.0;
        s.apply(Operation::UpdateObject { page_id: 2, object: updated.clone() }).unwrap();
        assert_eq!(s.objects(2)[0].x, 300.0);
        updated.id = 77;
        assert_eq!(s.apply(Operation::UpdateObject { page_id: 2, object: updated }).unwrap_err().code, "missingObject");
        s.apply(Operation::RemoveObjects { page_id: 2, ids: vec![a] }).unwrap();
        assert!(s.objects(2).is_empty());
        assert!(s.undo());
        assert_eq!(s.objects(2)[0].x, 300.0);
    }

    #[test]
    fn bad_objects_are_rejected_without_changes() {
        let mut s = session();
        let cases: Vec<Overlay> = vec![
            Overlay { kind: Kind::Text(TextStyle { text: " ".into(), size: 12.0, ..Default::default() }), w: 10.0, h: 10.0, x: 0.0, y: 0.0, ..text_object(0, "a", 0.0, 0.0, 10.0, 12.0) },
            Overlay { x: f32::NAN, ..text_object(0, "a", 0.0, 0.0, 10.0, 12.0) },
            Overlay { x: 10_000.0, ..text_object(0, "a", 0.0, 0.0, 10.0, 12.0) },
            Overlay { color: "red".into(), ..text_object(0, "a", 0.0, 0.0, 10.0, 12.0) },
            Overlay { kind: Kind::Link(crate::model::LinkTarget { url: Some("javascript:alert(1)".into()), page: None }), ..text_object(0, "a", 0.0, 0.0, 10.0, 12.0) },
            Overlay { kind: Kind::Signature(crate::model::Ink::Drawn { lines: vec![], width: 2.0 }), ..text_object(0, "a", 0.0, 0.0, 10.0, 12.0) },
        ];
        for object in cases {
            assert!(s.apply(Operation::AddObjects { page_id: 1, objects: vec![object] }).is_err());
        }
        assert_eq!(s.revision(), 0);
        assert!(s.view().can_undo == false);
    }

    #[test]
    fn fields_require_unique_names_and_valid_values() {
        let mut s = session();
        let field = |name: &str, field_type: FieldType, options: Vec<&str>, export: Option<&str>| Field {
            name: name.into(),
            field_type,
            x: 10.0,
            y: 10.0,
            w: 100.0,
            h: 20.0,
            value: String::new(),
            options: options.into_iter().map(String::from).collect(),
            export: export.map(String::from),
            multiline: false,
        };
        s.apply(Operation::AddFields { page_id: 1, fields: vec![field("choice", FieldType::Combobox, vec!["а", "б"], None), field("ok", FieldType::Checkbox, vec![], Some("Yes"))] }).unwrap();
        assert_eq!(s.apply(Operation::AddFields { page_id: 2, fields: vec![field("ok", FieldType::Checkbox, vec![], None)] }).unwrap_err().code, "duplicateField");
        assert_eq!(s.apply(Operation::SetFieldValue { name: "choice".into(), value: "в".into(), export: None }).unwrap_err().code, "badArgument");
        s.apply(Operation::SetFieldValue { name: "choice".into(), value: "б".into(), export: None }).unwrap();
        s.apply(Operation::SetFieldValue { name: "ok".into(), value: "Yes".into(), export: None }).unwrap();
        assert_eq!(s.fields(1)[0].value, "б");
        assert_eq!(s.fields(1)[1].value, "Yes");
    }

    #[test]
    fn split_assigns_objects_by_centre() {
        let mut s = session();
        add(&mut s, 1, 10.0);
        add(&mut s, 1, 400.0);
        s.apply(Operation::SplitPage { page_id: 1, axis: Axis::Vertical, at: 0.5 }).unwrap();
        assert_eq!(ids(&s), vec![4, 5, 2, 3]);
        assert_eq!(s.page(4).unwrap().width, 297.5);
        assert!(s.objects(4)[0].x < 297.5);
        assert_eq!(s.objects(5)[0].x, 400.0 - 297.5);
    }

    #[test]
    fn supplied_ids_are_kept_when_free() {
        let mut s = session();
        let ids = s.allocate_ids(2);
        assert_eq!(ids, vec![1, 2]);
        let mut object = text_object(ids[0], "Первый", 1.0, 1.0, 50.0, 12.0);
        s.apply(Operation::AddObjects { page_id: 1, objects: vec![object.clone()] }).unwrap();
        object.kind = Kind::Text(TextStyle { text: "Второй".into(), size: 12.0, ..Default::default() });
        object.id = ids[0];
        let change = s.apply(Operation::AddObjects { page_id: 1, objects: vec![object] }).unwrap();
        assert_ne!(change.created[0], ids[0]);
        assert!(s.id_is_free(ids[1]));
    }

    #[test]
    fn bookmarks_replace_the_tree() {
        let mut s = session();
        let item = |title: &str, page_id: PageId, level: u32| crate::ops::Bookmark { title: title.into(), page_id, level };
        s.apply(Operation::SetBookmarks { items: vec![item("Глава 1", 1, 0), item("Пункт", 2, 1)] }).unwrap();
        assert_eq!(s.bookmarks().len(), 2);
        assert_eq!(s.apply(Operation::SetBookmarks { items: vec![item("Прыжок", 2, 2)] }).unwrap_err().code, "badArgument");
        assert_eq!(s.apply(Operation::SetBookmarks { items: vec![item(" ", 2, 0)] }).unwrap_err().code, "badArgument");
        assert!(s.undo());
        assert!(s.bookmarks().is_empty());
        assert!(s.redo());
        assert_eq!(s.bookmarks().len(), 2);
    }

    #[test]
    fn revision_is_visible() {
        let s = session();
        let view = s.view();
        assert_eq!(view.revision, 0);
        assert_eq!(view.pages.len(), 3);
    }
}
