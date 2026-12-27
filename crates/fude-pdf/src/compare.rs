//! Comparing two documents page by page: text lines and embedded images. The result
//! lists every difference with its place on both pages.
use std::collections::{BTreeMap, BTreeSet};

use fude_core::Rect;
use lopdf::{Document, ObjectId};
use serde::Serialize;

use crate::export::{self, Line};
use crate::geom::page_geom;
use crate::textops;
use crate::PdfResult;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    /// `added`, `removed`, `modified`, `images`, `pageAdded` or `pageRemoved`.
    pub kind: String,
    /// 0-based page numbers in the two documents.
    pub page_a: Option<u32>,
    pub page_b: Option<u32>,
    pub before: String,
    pub after: String,
    pub rects_a: Vec<Rect>,
    pub rects_b: Vec<Rect>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub pages_a: usize,
    pub pages_b: usize,
    pub changes: Vec<Change>,
    pub same: bool,
}

fn line_rect(line: &Line) -> Rect {
    Rect { x: line.x, y: line.y, w: line.width, h: line.size * 1.2 }
}

fn digest(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

fn image_set(doc: &Document, page: ObjectId) -> BTreeSet<(u64, u32, u32)> {
    let mut set = BTreeSet::new();
    fn visit(doc: &Document, owner: ObjectId, seen: &mut Vec<ObjectId>, set: &mut BTreeSet<(u64, u32, u32)>, depth: usize) {
        if depth > 16 || seen.contains(&owner) {
            return;
        }
        seen.push(owner);
        let Some(resources) = crate::geom::resources_dict(doc, owner) else { return };
        let xobjects = match resources.get(b"XObject") {
            Ok(lopdf::Object::Reference(id)) => doc.get_dictionary(*id).ok(),
            Ok(lopdf::Object::Dictionary(dict)) => Some(dict),
            _ => None,
        };
        let Some(xobjects) = xobjects else { return };
        for (_, value) in xobjects.iter() {
            let Ok(id) = value.as_reference() else { continue };
            match doc.get_object(id) {
                Ok(lopdf::Object::Stream(stream)) if stream.dict.get(b"Subtype").and_then(lopdf::Object::as_name).is_ok_and(|s| s == b"Image") => {
                    let (w, h) = (stream.dict.get(b"Width").and_then(lopdf::Object::as_i64).unwrap_or(0) as u32, stream.dict.get(b"Height").and_then(lopdf::Object::as_i64).unwrap_or(0) as u32);
                    set.insert((digest(&stream.content.clone()), w, h));
                }
                Ok(lopdf::Object::Stream(stream)) if stream.dict.get(b"Subtype").and_then(lopdf::Object::as_name).is_ok_and(|s| s == b"Form") => visit(doc, id, seen, set, depth + 1),
                _ => {}
            }
        }
    }
    visit(doc, page, &mut Vec::new(), &mut set, 0);
    set
}

/// Pairs and singles of two line lists, anchored on lines unique to both sides.
fn diff_lines(a: &[Line], b: &[Line]) -> Vec<(Option<usize>, Option<usize>)> {
    fn count(lines: &[Line]) -> BTreeMap<&str, usize> {
        let mut counts = BTreeMap::new();
        for line in lines {
            *counts.entry(line.text.as_str()).or_default() += 1;
        }
        counts
    }
    fn recurse(a: &[Line], b: &[Line], offset: (usize, usize), out: &mut Vec<(Option<usize>, Option<usize>)>) {
        if a.is_empty() {
            out.extend(b.iter().enumerate().map(|(j, _)| (None, Some(j + offset.1))));
            return;
        }
        if b.is_empty() {
            out.extend(a.iter().enumerate().map(|(i, _)| (Some(i + offset.0), None)));
            return;
        }
        let (ca, cb) = (count(a), count(b));
        let positions: BTreeMap<&str, usize> = b.iter().enumerate().filter(|(_, line)| cb.get(line.text.as_str()) == Some(&1) && ca.get(line.text.as_str()) == Some(&1)).map(|(j, line)| (line.text.as_str(), j)).collect();
        let anchors: Vec<(usize, usize)> = a.iter().enumerate().filter_map(|(i, line)| positions.get(line.text.as_str()).map(|j| (i, *j))).collect();
        // Longest increasing subsequence of anchor positions on side B.
        let mut tails: Vec<usize> = Vec::new();
        let mut previous: Vec<Option<usize>> = Vec::new();
        for (index, (_, j)) in anchors.iter().enumerate() {
            let position = tails.partition_point(|t| anchors[*t].1 < *j);
            if position == tails.len() {
                tails.push(index);
            } else {
                tails[position] = index;
            }
            previous.push(if position == 0 { None } else { Some(tails[position - 1]) });
        }
        let mut chain: Vec<usize> = Vec::new();
        let mut current = tails.last().copied();
        while let Some(index) = current {
            chain.push(index);
            current = previous[index];
        }
        chain.reverse();
        let mut last = (0usize, 0usize);
        for index in chain.into_iter().chain(std::iter::once(usize::MAX)) {
            let (ia, ib) = if index == usize::MAX { (a.len(), b.len()) } else { anchors[index] };
            recurse_simple(&a[last.0..ia], &b[last.1..ib], (offset.0 + last.0, offset.1 + last.1), out);
            if index != usize::MAX {
                out.push((Some(ia + offset.0), Some(ib + offset.1)));
                last = (ia + 1, ib + 1);
            }
        }
    }
    fn recurse_simple(a: &[Line], b: &[Line], offset: (usize, usize), out: &mut Vec<(Option<usize>, Option<usize>)>) {
        if a.is_empty() || b.is_empty() {
            recurse(a, b, offset, out);
            return;
        }
        // Lines that both sides share (not unique) are matched inside the gap.
        let shared: Vec<&str> = a.iter().map(|l| l.text.as_str()).filter(|t| b.iter().any(|l| l.text == *t)).take(40).collect();
        if shared.is_empty() {
            for index in 0..a.len().max(b.len()) {
                out.push((a.get(index).map(|_| offset.0 + index), b.get(index).map(|_| offset.1 + index)));
            }
            return;
        }
        let anchor = shared[0];
        let (ia, ib) = (a.iter().position(|l| l.text == anchor).unwrap_or(0), b.iter().position(|l| l.text == anchor).unwrap_or(0));
        recurse(&a[..ia], &b[..ib], offset, out);
        out.push((Some(offset.0 + ia), Some(offset.1 + ib)));
        recurse(&a[ia + 1..], &b[ib + 1..], (offset.0 + ia + 1, offset.1 + ib + 1), out);
    }
    let mut out = Vec::new();
    recurse(a, b, (0, 0), &mut out);
    out
}

/// Compares two loaded documents.
pub fn compare(a: &Document, b: &Document) -> PdfResult<Comparison> {
    let pages_a: Vec<ObjectId> = a.page_iter().collect();
    let pages_b: Vec<ObjectId> = b.page_iter().collect();
    let mut changes = Vec::new();
    for index in 0..pages_a.len().max(pages_b.len()) {
        match (pages_a.get(index), pages_b.get(index)) {
            (Some(_), None) => changes.push(Change { kind: "pageRemoved".into(), page_a: Some(index as u32), page_b: None, before: String::new(), after: String::new(), rects_a: Vec::new(), rects_b: Vec::new() }),
            (None, Some(_)) => changes.push(Change { kind: "pageAdded".into(), page_a: None, page_b: Some(index as u32), before: String::new(), after: String::new(), rects_a: Vec::new(), rects_b: Vec::new() }),
            (Some(pa), Some(pb)) => {
                let geom_a = page_geom(a, *pa)?;
                let geom_b = page_geom(b, *pb)?;
                let lines_a = export::blocks(&textops::extract(a, *pa, &geom_a)?, 0.0, 0.0).blocks.into_iter().flat_map(|block| block.lines).collect::<Vec<_>>();
                let lines_b = export::blocks(&textops::extract(b, *pb, &geom_b)?, 0.0, 0.0).blocks.into_iter().flat_map(|block| block.lines).collect::<Vec<_>>();
                for (ia, ib) in diff_lines(&lines_a, &lines_b) {
                    match (ia, ib) {
                        (Some(i), Some(j)) if lines_a[i].text != lines_b[j].text => changes.push(Change { kind: "modified".into(), page_a: Some(index as u32), page_b: Some(index as u32), before: lines_a[i].text.clone(), after: lines_b[j].text.clone(), rects_a: vec![line_rect(&lines_a[i])], rects_b: vec![line_rect(&lines_b[j])] }),
                        (Some(i), None) => changes.push(Change { kind: "removed".into(), page_a: Some(index as u32), page_b: Some(index as u32), before: lines_a[i].text.clone(), after: String::new(), rects_a: vec![line_rect(&lines_a[i])], rects_b: Vec::new() }),
                        (None, Some(j)) => changes.push(Change { kind: "added".into(), page_a: Some(index as u32), page_b: Some(index as u32), before: String::new(), after: lines_b[j].text.clone(), rects_a: Vec::new(), rects_b: vec![line_rect(&lines_b[j])] }),
                        _ => {}
                    }
                }
                if image_set(a, *pa) != image_set(b, *pb) {
                    changes.push(Change { kind: "images".into(), page_a: Some(index as u32), page_b: Some(index as u32), before: String::new(), after: String::new(), rects_a: Vec::new(), rects_b: Vec::new() });
                }
            }
            _ => {}
        }
    }
    let same = changes.is_empty() && pages_a.len() == pages_b.len();
    Ok(Comparison { pages_a: pages_a.len(), pages_b: pages_b.len(), changes, same })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::Line;

    fn line(text: &str, x: f32) -> Line {
        Line { text: text.into(), x, y: 0.0, width: 10.0, size: 10.0 }
    }

    #[test]
    fn diff_finds_added_and_removed_lines() {
        let a = vec![line("Первая", 0.0), line("Вторая", 0.0), line("Третья", 0.0)];
        let b = vec![line("Первая", 0.0), line("Новая", 0.0), line("Третья", 0.0)];
        let pairs = diff_lines(&a, &b);
        assert_eq!(pairs, vec![(Some(0), Some(0)), (Some(1), Some(1)), (Some(2), Some(2))]);
        let b = vec![line("Первая", 0.0), line("Третья", 0.0), line("Четвёртая", 0.0)];
        let pairs = diff_lines(&a, &b);
        assert!(pairs.contains(&(Some(1), None)), "{pairs:?}");
        assert!(pairs.contains(&(None, Some(2))), "{pairs:?}");
    }

    #[test]
    fn identical_lines_do_not_change() {
        let a = vec![line("Один", 0.0), line("Два", 0.0)];
        assert_eq!(diff_lines(&a, &a), vec![(Some(0), Some(0)), (Some(1), Some(1))]);
    }
}
