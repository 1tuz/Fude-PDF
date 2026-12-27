//! Builds the sample document of the application, «Путеводитель по Японии», with the
//! writer of Fude PDF itself: every page is real content (text, vectors, JPEG images)
//! that any viewer opens. The page titles are not in the file: the application adds
//! them as editable text objects when the sample opens (`guide-japan.json`).
//!
//!     cargo run -p fude-pdf --example make_sample
use std::io::Cursor;

use fude_core::{Align, Font, Kind, Overlay, TextStyle};
use fude_pdf::fonts::{self, Face};
use fude_pdf::geom::PageGeom;
use fude_pdf::layers;
use fude_pdf::{images, n, rgb};
use lopdf::{dictionary, Object, Stream, StringFormat};

const W: f32 = 595.276;
const H: f32 = 841.89;
const INK: &str = "#142947";
const RED: &str = "#C44427";

const TITLES: [&str; 6] = ["Япония", "Маршрут", "Токио", "Киото", "Осака", "Химэдзи"];
const NOTES: [(&str, &str); 5] = [
    ("Семь дней в Японии", "Три города и поездка к замку Химэдзи"),
    ("Первые два дня", "Утром пройдите от храма Сэнсо-дзи к реке Сумида. К вечеру поднимитесь на смотровую площадку Токийской башни, когда над крышами зажигаются огни."),
    ("День третий и четвёртый", "Начните с алых ворот Фусими Инари. За верхним поворотом тропы слышно, как ветер шевелит бамбук. Обратно спуститесь по восточной дорожке."),
    ("День пятый и шестой", "К закату выходите на набережную Дотонбори. С моста Эбису хорошо видно, как свет вывесок дрожит в воде. За горячими такояки сверните в переулок."),
    ("День седьмой", "От станции идите прямо по широкой улице Отэмаэ. Белые стены замка видны уже издалека. Весной остановитесь у рва, где цветёт сакура."),
];

/// Folder that holds `assets/` (pictures of the guide) and `fude/` (this project).
fn project() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// Filled circle in page space (four Bézier arcs).
fn circle(cx: f32, cy: f32, radius: f32) -> String {
    let k = 0.5523;
    let (dx, dy) = (radius * k, radius);
    format!(
        "{} {} m {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c h\n",
        n(cx - radius), n(cy), n(cx - radius), n(cy + dy), n(cx - dx), n(cy + dy), n(cx), n(cy + dy),
        n(cx + dx), n(cy + dy), n(cx + radius), n(cy + dy), n(cx + radius), n(cy),
        n(cx + radius), n(cy - dy), n(cx + dx), n(cy - dy), n(cx), n(cy - dy),
        n(cx - dx), n(cy - dy), n(cx - radius), n(cy - dy), n(cx - radius), n(cy)
    )
}

/// One line of text whose visual middle is at `(x, middle_y)`, as the mockup draws it.
fn line(id: u32, text: &str, x: f32, middle_y: f32, w: f32, size: f32, font: Font, color: &str, align: Align, tracking: f32) -> Overlay {
    let ascent = match font {
        Font::Prata => 1.056,
        Font::Manrope => 1.068,
    };
    let baseline = middle_y + 0.35 * size;
    let height = size * 1.3;
    Overlay {
        id,
        kind: Kind::Text(TextStyle { text: text.into(), font, size, bold: matches!(font, Font::Manrope) && size <= 20.0, align, tracking, line_height: 1.3, ..Default::default() }),
        x,
        y: baseline - ascent * size,
        w,
        h: height,
        color: color.into(),
        opacity: 100,
        angle: 0.0,
        label: None,
    }
}

/// A paragraph of body text: words wrapped at `width`, `leading` between lines.
fn paragraph(id: u32, text: &str, x: f32, first_middle_y: f32, width: f32, size: f32, leading: f32) -> (Overlay, usize) {
    let font = fonts::Font::load(Face::Manrope).unwrap();
    let style = TextStyle { text: text.into(), size, line_height: leading / size, ..Default::default() };
    let laid = fonts::layout(&font, None, &style, width);
    let count = laid.lines.len().max(1);
    // The first line sits where the mockup centres it; the box grows downwards from there.
    let top = first_middle_y + 0.35 * size - laid.first_baseline;
    let object = Overlay {
        id,
        kind: Kind::Text(TextStyle { text: text.into(), size, line_height: leading / size, ..Default::default() }),
        x,
        y: top,
        w: width,
        h: count as f32 * leading,
        color: INK.into(),
        opacity: 100,
        angle: 0.0,
        label: None,
    };
    (object, count)
}

/// The `index`-th city of the four-tile picture, cut out and re-encoded.
fn city_tile(data: &[u8], index: usize, aspect: f32) -> images::ImageSource {
    let picture = image::load_from_memory(data).unwrap().to_rgb8();
    let (width, height) = picture.dimensions();
    let (tile_w, tile_h) = (width / 2, height / 2);
    let side = tile_w.min(tile_h) as f32 - 8.0;
    let (sw, sh) = (side.min(side * aspect), side.min(side / aspect));
    let left = (index % 2) as u32 * tile_w + ((tile_w as f32 - sw) / 2.0) as u32;
    let top = (index / 2) as u32 * tile_h + ((tile_h as f32 - sh) / 2.0) as u32;
    let crop = image::imageops::crop_imm(&picture, left, top, sw as u32, sh as u32).to_image();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut Cursor::new(&mut out), 92).encode_image(&crop).unwrap();
    images::load(out).unwrap()
}

fn main() {
    let root = project();
    let out_dir = root.join("fude/web/public/sample");
    std::fs::create_dir_all(&out_dir).unwrap();
    let cover = images::load(std::fs::read(root.join("assets/cover.jpg")).unwrap()).unwrap();
    let cities = std::fs::read(root.join("assets/cities.jpg")).unwrap();

    let mut doc = lopdf::Document::with_version("1.5");
    doc.trailer.set("Info", Object::Dictionary(dictionary! { "Title" => Object::String("Путеводитель по Японии".as_bytes().to_vec(), StringFormat::Literal), "Creator" => "Fude PDF" }));
    let pages_id = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Pages" }));
    let mut resources = layers::Resources::default();
    let geom = PageGeom { media: [0.0, 0.0, W, H], crop: [0.0, 0.0, W, H], unit: 1.0, rotation: 0 };
    let cover = images::embed(&mut doc, &cover).unwrap();
    let mut page_ids = Vec::new();
    let mut sample_objects: Vec<(usize, Vec<Overlay>)> = Vec::new();

    for (index, _) in TITLES.iter().enumerate() {
        let mut back = String::new();
        let mut texts: Vec<Overlay> = Vec::new();
        // Images of this page's background: resource name and object.
        let mut pictures: Vec<(String, lopdf::ObjectId)> = Vec::new();
        let mut next_id = 1u32;
        let mut add = |list: &mut Vec<Overlay>, object: Overlay| {
            let mut object = object;
            object.id = next_id;
            next_id += 1;
            list.push(object);
        };
        // The mockup keeps the title apart from the page; the application adds it.
        let mut title_objects = Vec::new();
        if index == 0 {
            back.push_str(&images::draw_command(&format!("/{}", cover.1), 0.0, 0.0, W, H));
            pictures.push((cover.1.clone(), cover.0));
            back.push_str(&format!("{} {} {} rg\n{} f\n", n(rgb(RED)[0]), n(rgb(RED)[1]), n(rgb(RED)[2]), circle(168.0, 59.0, 6.0)));
            add(&mut texts, line(0, "ПУТЕВОДИТЕЛЬ / 2026", 46.0, 60.0, 540.0, 14.0, Font::Manrope, INK, Align::Center, 3.3));
            add(&mut texts, line(0, "ТОКИО • КИОТО • ОСАКА", 46.0, 254.0, 503.0, 15.0, Font::Manrope, INK, Align::Center, 3.6));
            title_objects.push(Overlay { id: 0, kind: Kind::Text(TextStyle { text: TITLES[0].into(), font: Font::Prata, size: 100.0, align: Align::Center, ..Default::default() }), x: 75.0, y: 92.0, w: 445.0, h: 130.0, color: INK.into(), opacity: 100, angle: 0.0, label: None });
        } else {
            back.push_str(&format!("{} {} {} rg\n0 0 {} {} re f\n", n(rgb("#fffaee")[0]), n(rgb("#fffaee")[1]), n(rgb("#fffaee")[2]), n(W), n(H)));
            add(&mut texts, line(0, "ЯПОНИЯ / 2026", 46.0, 33.0, 300.0, 12.0, Font::Manrope, RED, Align::Left, 2.6));
            add(&mut texts, line(0, &format!("0{}", index + 1), 346.0, 33.0, 200.0, 14.0, Font::Manrope, INK, Align::Right, 0.0));
            title_objects.push(Overlay { id: 0, kind: Kind::Text(TextStyle { text: TITLES[index].into(), font: Font::Prata, size: 56.0, align: Align::Left, ..Default::default() }), x: 46.0, y: 62.0, w: 503.0, h: 73.0, color: INK.into(), opacity: 100, angle: 0.0, label: None });
            if index == 1 {
                let tile = city_tile(&cities, 0, 503.0 / 242.0);
                let (id, name) = images::embed(&mut doc, &tile).unwrap();
                pictures.push((name.clone(), id));
                back.push_str(&images::draw_command(&format!("/{name}"), 46.0, 153.0, 503.0, 242.0));
                add(&mut texts, line(0, NOTES[0].0, 46.0, 442.0, 503.0, 26.0, Font::Prata, INK, Align::Left, 0.0));
                let rows = [("Токио", "01 — 02", "03"), ("Киото", "03 — 04", "04"), ("Осака", "05 — 06", "05"), ("Химэдзи", "07", "06")];
                for (row, (city, range, number)) in rows.iter().enumerate() {
                    let y = 505.0 + row as f32 * 75.0;
                    back.push_str(&format!("{} {} {} rg\n{} {} {} {} re f\n", n(rgb("#d5cec2")[0]), n(rgb("#d5cec2")[1]), n(rgb("#d5cec2")[2]), n(46.0), n(y - 32.0), n(502.0), n(1.0)));
                    add(&mut texts, line(0, range, 47.0, y, 100.0, 16.0, Font::Manrope, RED, Align::Left, 0.0));
                    add(&mut texts, line(0, city, 161.0, y, 200.0, 24.0, Font::Prata, INK, Align::Left, 0.0));
                    add(&mut texts, line(0, number, 344.0, y, 200.0, 18.0, Font::Manrope, INK, Align::Right, 0.0));
                }
            } else {
                let tile = city_tile(&cities, index - 2, W / 393.0);
                let (id, name) = images::embed(&mut doc, &tile).unwrap();
                pictures.push((name.clone(), id));
                back.push_str(&images::draw_command(&format!("/{name}"), 0.0, 151.0, W, 393.0));
                add(&mut texts, line(0, NOTES[index - 1].0, 46.0, 601.0, 503.0, 29.0, Font::Prata, INK, Align::Left, 0.0));
                let (body, _) = paragraph(0, NOTES[index - 1].1, 46.0, 655.0, 500.0, 18.0, 30.0);
                add(&mut texts, body);
                back.push_str(&format!("{} {} {} rg\n{} {} {} {} re f\n", n(rgb(RED)[0]), n(rgb(RED)[1]), n(rgb(RED)[2]), n(46.0), n(800.0), n(37.0), n(4.0)));
            }
        }
        // The background is written in page space (origin top-left, y down) inside the
        // matrix that maps it onto user space; the layer of the texts does the same.
        // Background first, then the text layer of the page.
        let background = doc.add_object(Object::Stream({
            let mut stream = Stream::new(dictionary! {}, format!("q {} {} {} {} {} {} cm\n{}Q\n", n(geom.base_matrix()[0]), n(geom.base_matrix()[1]), n(geom.base_matrix()[2]), n(geom.base_matrix()[3]), n(geom.base_matrix()[4]), n(geom.base_matrix()[5]), back).into_bytes());
            stream.compress().unwrap();
            stream
        }));
        let page = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Page", "Parent" => pages_id, "MediaBox" => vec![0.into(), 0.into(), W.into(), H.into()], "Contents" => background }));
        page_ids.push(page);
        // The images of the background need their resources on the page.
        for (name, id) in &pictures {
            layers::set_resource(&mut doc, page, b"XObject", name.as_bytes(), Object::Reference(*id)).unwrap();
        }
        let (write, refs) = layers::build(&mut doc, &mut resources, &geom, &texts, None, &[], false).unwrap();
        layers::install(&mut doc, page, &write, &refs, None).unwrap();
        sample_objects.push((index + 1, title_objects));
    }

    doc.get_dictionary_mut(pages_id).unwrap().set("Kids", Object::Array(page_ids.iter().map(|id| Object::Reference(*id)).collect()));
    doc.get_dictionary_mut(pages_id).unwrap().set("Count", page_ids.len() as i64);
    let catalog = doc.add_object(Object::Dictionary(dictionary! { "Type" => "Catalog", "Pages" => pages_id }));
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    std::fs::write(out_dir.join("guide-japan.pdf"), &bytes).unwrap();

    // Bookmarks make the outline of the application non-empty.
    let mut session = fude_pdf::session::Session::open(bytes, None).unwrap();
    let ids: Vec<u32> = session.core().pages().iter().map(|page| page.id).collect();
    let bookmarks = TITLES.iter().enumerate().map(|(index, title)| fude_core::Bookmark { title: title.to_string(), page_id: ids[index], level: 0 }).collect();
    session.apply(fude_core::Operation::SetBookmarks { items: bookmarks }).unwrap();
    let mut metadata = session.core().metadata().clone();
    metadata.title = Some("Путеводитель по Японии".into());
    metadata.author = Some("Fude PDF".into());
    metadata.subject = Some("Семь дней в Японии: Токио, Киото, Осака и замок Химэдзи".into());
    metadata.keywords = Some("Япония, путеводитель, Токио, Киото, Осака".into());
    session.apply(fude_core::Operation::SetMetadata { metadata }).unwrap();
    let (bytes, report) = session.export(&fude_pdf::session::ExportOptions { now: Some("2026-12-20T12:00:00+03:00".into()), entropy: vec![3u8; 32], ..Default::default() }).unwrap();
    assert!(report.checks.iter().all(|check| check.ok), "{report:#?}");
    std::fs::write(out_dir.join("guide-japan.pdf"), &bytes).unwrap();

    let mut objects = serde_json::Map::new();
    for (page, list) in &sample_objects {
        objects.insert(page.to_string(), serde_json::to_value(list).unwrap());
    }
    let json = serde_json::json!({ "name": "Путеводитель по Японии.pdf", "select": { "page": 1, "index": 0 }, "objects": objects });
    std::fs::write(out_dir.join("guide-japan.json"), serde_json::to_string_pretty(&json).unwrap() + "\n").unwrap();
    println!("sample: {} bytes, {} pages", bytes.len(), page_ids.len());
}
