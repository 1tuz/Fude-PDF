//! Saved chains of operations (Flows): a named, ordered list of steps that is resolved
//! against the open document and run file by file.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::PageId;
use crate::ops::{CoreError, CoreResult, Operation};

pub const FLOW_SCHEMA: u32 = 1;

/// Step names of the chain editor that are not commands. The core expands them into
/// commands (`expand`) except `ocr`, which only the browser can run; `compress` is a
/// command itself.
pub const MACROS: &[&str] = &["watermark", "pageNumbers", "ocr", "compress", "rotateAll", "removeMetadata", "flattenAll"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowStep {
    pub op: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flow {
    pub schema: u32,
    pub name: String,
    #[serde(default)]
    pub steps: Vec<FlowStep>,
}

impl Flow {
    pub fn validate(&self) -> CoreResult<()> {
        if self.schema != FLOW_SCHEMA {
            return Err(CoreError::new("badSchema", format!("Неизвестная версия схемы цепочки: {}", self.schema)));
        }
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 120 {
            return Err(CoreError::new("badArgument", "У цепочки должно быть название до 120 знаков"));
        }
        if self.steps.len() > 100 {
            return Err(CoreError::new("tooLarge", "В цепочке не может быть больше 100 шагов"));
        }
        for step in &self.steps {
            if step.op == "setSecurity" {
                return Err(CoreError::new("badArgument", "Цепочки не работают с паролями"));
            }
            let text = serde_json::to_string(&step.args).unwrap_or_default();
            if text.contains("password") {
                return Err(CoreError::new("badArgument", "Цепочки не хранят пароли"));
            }
        }
        Ok(())
    }
}

/// `pageIds` selectors: a list of ids, `"all"`, or `{"from": 1, "to": 5}` (1-based).
pub fn select_pages(session: &crate::session::Session, selector: &Value) -> CoreResult<Vec<PageId>> {
    let pages = session.pages();
    match selector {
        Value::String(s) if s == "all" => Ok(pages.iter().map(|p| p.id).collect()),
        Value::Object(range) => {
            let from = range.get("from").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
            let to = range.get("to").and_then(Value::as_u64).map(|v| v as usize).unwrap_or(pages.len()).min(pages.len());
            if from > to {
                return Err(CoreError::new("badArgument", "Некорректный диапазон страниц"));
            }
            Ok(pages[from - 1..to].iter().map(|p| p.id).collect())
        }
        Value::Array(list) => list
            .iter()
            .map(|v| {
                v.as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| CoreError::new("badArgument", "Некорректный список страниц"))
            })
            .collect(),
        _ => Err(CoreError::new("badArgument", "Некорректный выбор страниц")),
    }
}

/// Reads a whole number from the arguments of a step.
fn number(args: &Value, name: &str) -> CoreResult<f32> {
    args.get(name)
        .and_then(Value::as_f64)
        .map(|value| value as f32)
        .ok_or_else(|| CoreError::new("badCommand", format!("В шаге не хватает числа «{name}»")))
}

/// Reads a yes/no flag of a step; `default` when it is missing.
fn flag(args: &Value, name: &str, default: bool) -> bool {
    args.get(name).and_then(Value::as_bool).unwrap_or(default)
}

/// One `addObjects` command per page for objects a generator made; the session assigns ids.
fn generated(made: Vec<(PageId, crate::model::Overlay)>) -> Vec<Operation> {
    let mut groups: std::collections::BTreeMap<PageId, Vec<crate::model::Overlay>> = std::collections::BTreeMap::new();
    for (page_id, object) in made {
        groups.entry(page_id).or_default().push(object);
    }
    groups
        .into_iter()
        .map(|(page_id, objects)| {
            let objects = objects.into_iter().map(|mut object| {
                object.id = 0;
                object
            }).collect();
            Operation::AddObjects { page_id, objects }
        })
        .collect()
}

/// Steps that are not commands themselves but expand into them: page numbers and
/// watermarks on every page, turning all pages, clearing the metadata, flattening
/// everything. `compress` is a command already; `ocr` runs in the browser.
fn expand(session: &crate::session::Session, step: &FlowStep, args: &Value) -> CoreResult<Option<Vec<Operation>>> {
    if !args.is_object() {
        return Err(CoreError::new("badCommand", "Некорректные аргументы шага"));
    }
    let all = || select_pages(session, &Value::String("all".into()));
    let pages = |selector: &Value| -> CoreResult<Vec<(PageId, crate::model::PageInfo)>> {
        let ids = select_pages(session, selector)?;
        Ok(ids.into_iter().filter_map(|id| session.page(id).map(|page| (id, page.clone()))).collect())
    };
    let out = match step.op.as_str() {
        "ocr" => return Err(CoreError::new("browserStep", "Распознавание текста выполняется в браузере, а не в движке")),
        "rotateAll" => vec![Operation::RotatePages { page_ids: all()?, degrees: number(args, "degrees")? as i32 }],
        "removeMetadata" => vec![Operation::SetMetadata { metadata: crate::model::Metadata::default() }],
        "flattenAll" => vec![Operation::Flatten { page_ids: all()?, fields: flag(args, "fields", true), annotations: flag(args, "annotations", true) }],
        "watermark" => {
            let spec: crate::generate::WatermarkSpec = serde_json::from_value(args.clone()).map_err(|_| CoreError::new("badCommand", "Некорректные настройки водяного знака"))?;
            generated(crate::generate::watermark(&pages(&Value::String("all".into()))?, &spec)?)
        }
        "pageNumbers" => {
            let spec: crate::generate::PageNumberSpec = serde_json::from_value(args.clone()).map_err(|_| CoreError::new("badCommand", "Некорректные настройки номеров страниц"))?;
            let selector = args.get("pages").cloned().unwrap_or(Value::String("all".into()));
            generated(crate::generate::page_numbers(&pages(&selector)?, &spec)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(out))
}

/// Replaces page selectors in the arguments and returns the commands of the step: one
/// for a command, several when the step is a macro, none for an empty result.
pub fn resolve_steps(session: &crate::session::Session, step: &FlowStep) -> CoreResult<Vec<Operation>> {
    let mut args = step.args.clone();
    if let Some(expanded) = expand(session, step, &args)? {
        return Ok(expanded);
    }
    if let Some(pages) = args.get_mut("pageIds") {
        let ids = select_pages(session, pages)?;
        *pages = serde_json::to_value(ids).map_err(|_| CoreError::new("badArgument", "Некорректный выбор страниц"))?;
    }
    if !args.is_object() {
        return Err(CoreError::new("badCommand", "Некорректные аргументы шага"));
    }
    let command = serde_json::json!({ "op": step.op, "args": args });
    let op: Operation =
        serde_json::from_value(command).map_err(|e| CoreError::new("badCommand", format!("Шаг «{}» не распознан: {e}", step.op)))?;
    if !op.allowed_in_flow() {
        return Err(CoreError::new("badArgument", "Этот шаг нельзя сохранить в цепочке"));
    }
    Ok(vec![op])
}

/// Runs every step of the chain on the session; the first failure stops the run and
/// reports the step number (1-based). Steps before it stay applied and can be undone.
pub fn run(session: &mut crate::session::Session, flow: &Flow) -> CoreResult<usize> {
    flow.validate()?;
    for (index, step) in flow.steps.iter().enumerate() {
        let prefix = |e: CoreError| CoreError::new(e.code, format!("Шаг {}: {}", index + 1, e.message));
        for op in resolve_steps(session, step).map_err(prefix)? {
            session.apply(op).map_err(prefix)?;
        }
    }
    Ok(flow.steps.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Metadata, PageInfo};
    use crate::session::Session;
    use std::collections::BTreeMap;

    fn session() -> Session {
        let pages = (0..5).map(|i| PageInfo { id: i, width: 100.0, height: 100.0, rotation: 0 }).collect();
        Session::new(pages, BTreeMap::new(), BTreeMap::new(), Metadata::default()).unwrap()
    }

    #[test]
    fn selectors_cover_all_and_ranges() {
        let s = session();
        assert_eq!(select_pages(&s, &serde_json::json!("all")).unwrap(), vec![1, 2, 3, 4, 5]);
        assert_eq!(select_pages(&s, &serde_json::json!({"from": 2, "to": 4})).unwrap(), vec![2, 3, 4]);
        assert_eq!(select_pages(&s, &serde_json::json!([5])).unwrap(), vec![5]);
        assert!(select_pages(&s, &serde_json::json!({"from": 4, "to": 2})).is_err());
        assert!(select_pages(&s, &serde_json::json!("some")).is_err());
    }

    #[test]
    fn steps_resolve_into_commands() {
        let s = session();
        let step = FlowStep { op: "rotatePages".into(), args: serde_json::json!({"pageIds": "all", "degrees": 90}) };
        assert_eq!(resolve_steps(&s, &step).unwrap(), vec![Operation::RotatePages { page_ids: vec![1, 2, 3, 4, 5], degrees: 90 }]);
        let mismatch = FlowStep { op: "movePages".into(), args: serde_json::json!({"pageIds": "all", "degrees": 90}) };
        assert_eq!(resolve_steps(&s, &mismatch).unwrap_err().code, "badCommand");
    }

    #[test]
    fn macros_expand_into_commands() {
        let s = session();
        let numbers = FlowStep { op: "pageNumbers".into(), args: serde_json::json!({"format": "{n} из {total}", "pages": {"from": 2, "to": 4}, "start": 7}) };
        let ops = resolve_steps(&s, &numbers).unwrap();
        assert_eq!(ops.len(), 3);
        for (op, page) in ops.iter().zip([2u32, 3, 4]) {
            let Operation::AddObjects { page_id, objects } = op else { panic!() };
            assert_eq!(*page_id, page);
            let crate::model::Kind::Text(style) = &objects[0].kind else { panic!() };
            assert_eq!(style.text, format!("{} из 3", 7 + page - 2));
        }
        let watermark = FlowStep { op: "watermark".into(), args: serde_json::json!({"type": "text", "text": "Копия", "opacity": 20}) };
        assert_eq!(resolve_steps(&s, &watermark).unwrap().len(), 5);
        let turn = FlowStep { op: "rotateAll".into(), args: serde_json::json!({"degrees": 180}) };
        assert_eq!(resolve_steps(&s, &turn).unwrap(), vec![Operation::RotatePages { page_ids: vec![1, 2, 3, 4, 5], degrees: 180 }]);
        let flat = FlowStep { op: "flattenAll".into(), args: serde_json::json!({}) };
        assert!(matches!(&resolve_steps(&s, &flat).unwrap()[..], [Operation::Flatten { page_ids, fields: true, annotations: true }] if page_ids.len() == 5));
        assert!(matches!(resolve_steps(&s, &FlowStep { op: "removeMetadata".into(), args: serde_json::json!({}) }).unwrap()[..], [Operation::SetMetadata { .. }]));
        let ocr = FlowStep { op: "ocr".into(), args: serde_json::json!({"language": "rus"}) };
        assert_eq!(resolve_steps(&s, &ocr).unwrap_err().code, "browserStep");
        let empty = FlowStep { op: "pageNumbers".into(), args: serde_json::json!({"pages": []}) };
        assert!(resolve_steps(&s, &empty).unwrap().is_empty());
    }

    #[test]
    fn macros_run_like_commands_and_undo() {
        let mut s = session();
        let flow = Flow {
            schema: 1,
            name: "Оформить".into(),
            steps: vec![
                FlowStep { op: "rotateAll".into(), args: serde_json::json!({"degrees": 90}) },
                FlowStep { op: "pageNumbers".into(), args: serde_json::json!({}) },
            ],
        };
        assert_eq!(run(&mut s, &flow).unwrap(), 2);
        // One command for the turn and five for the page numbers; each can be undone.
        assert_eq!(s.revision(), 6);
        assert_eq!(s.objects(3).len(), 1);
        for _ in 0..6 {
            s.undo();
        }
        assert_eq!(s.revision(), 0);
        assert!(s.objects(3).is_empty());
        assert_eq!(s.page(3).unwrap().rotation, 0);
    }

    #[test]
    fn run_stops_at_the_failing_step() {
        let mut s = session();
        let flow = Flow {
            schema: 1,
            name: "Проверка".into(),
            steps: vec![
                FlowStep { op: "rotatePages".into(), args: serde_json::json!({"pageIds": [2], "degrees": 90}) },
                FlowStep { op: "deletePages".into(), args: serde_json::json!({"pageIds": "all"}) },
            ],
        };
        let err = run(&mut s, &flow).unwrap_err();
        assert!(err.message.starts_with("Шаг 2"), "{}", err.message);
        assert_eq!(s.page(2).unwrap().rotation, 90);
        assert_eq!(s.revision(), 1);
    }

    #[test]
    fn flow_validation() {
        let mut flow = Flow { schema: 1, name: "Подготовить сканы".into(), steps: vec![] };
        assert!(flow.validate().is_ok());
        flow.schema = 2;
        assert_eq!(flow.validate().unwrap_err().code, "badSchema");
        flow.schema = 1;
        flow.steps = (0..101).map(|_| FlowStep { op: "compress".into(), args: serde_json::json!({}) }).collect();
        assert_eq!(flow.validate().unwrap_err().code, "tooLarge");
        flow.steps = vec![FlowStep { op: "setSecurity".into(), args: serde_json::json!({}) }];
        assert_eq!(flow.validate().unwrap_err().code, "badArgument");
    }
}
