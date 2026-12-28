//! `fude-pdf`: the Rust adapter that reads, edits and writes PDF files for Fude PDF.
//!
//! The adapter never decides what is allowed: `fude-core` validates every command and
//! keeps the history. This crate replays accepted commands against a `lopdf` document
//! and writes a new file. The original bytes are never modified.

pub mod compare;
pub mod export;
pub mod forms;
pub mod fonts;
pub mod geom;
pub mod images;
pub mod import;
pub mod inspect;
pub mod layers;
pub mod metrics;
pub mod redact;
pub mod security;
pub mod session;
pub mod textops;

pub use fonts::Face;

use serde::Serialize;

/// An error safe to show to the user: a stable code and a message without document content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfError {
    pub code: String,
    pub message: String,
}

impl PdfError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self { code: code.to_string(), message: message.into() }
    }
}

impl std::fmt::Display for PdfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for PdfError {}

impl From<fude_core::CoreError> for PdfError {
    fn from(error: fude_core::CoreError) -> Self {
        Self { code: error.code.to_string(), message: error.message }
    }
}

impl From<lopdf::Error> for PdfError {
    fn from(error: lopdf::Error) -> Self {
        use lopdf::Error as E;
        match &error {
            E::Parse(lopdf::ParseError::InvalidFileHeader) => Self::new("notPdf", "Файл не начинается с заголовка PDF"),
            E::Xref(_) => Self::new("damaged", "В файле не найдена таблица ссылок. Возможно, он повреждён или загружен не полностью"),
            E::Decryption(_) => Self::new("password", "Неверный пароль или неподдерживаемый способ шифрования"),
            E::InvalidPassword => Self::new("password", "Неверный пароль"),
            E::Decompress(lopdf::DecompressError::MemoryLimitExceeded { limit, .. }) => Self::new("tooLarge", format!("Файл распаковывается больше {} МБ. Обработка остановлена, чтобы не исчерпать память", limit / 1_048_576)),
            E::IO(_) => Self::new("io", "Ошибка чтения файла"),
            E::DictKey(_) => Self::new("damaged", "В файле отсутствует обязательная запись"),
            _ => Self::new("damaged", "Не удалось разобрать PDF. Файл может быть повреждён"),
        }
    }
}

impl From<lopdf::encryption::DecryptionError> for PdfError {
    fn from(error: lopdf::encryption::DecryptionError) -> Self {
        use lopdf::encryption::DecryptionError as E;
        match error {
            E::IncorrectPassword => Self::new("password", "Неверный пароль"),
            E::UnsupportedEncryption | E::UnsupportedVersion | E::UnsupportedRevision => Self::new("unsupported", "Способ шифрования не поддерживается"),
            _ => Self::new("password", "Не удалось расшифровать файл"),
        }
    }
}

impl From<std::io::Error> for PdfError {
    fn from(_: std::io::Error) -> Self {
        Self::new("io", "Ошибка записи файла")
    }
}

pub type PdfResult<T> = Result<T, PdfError>;

/// `#rrggbb` → `[r g b]` in the 0–1 range used by PDF colours.
pub fn rgb(value: &str) -> [f32; 3] {
    let bytes = value.as_bytes();
    if bytes.len() == 7 && bytes[0] == b'#' {
        let channel = |i: usize| u8::from_str_radix(std::str::from_utf8(&bytes[i..i + 2]).unwrap_or("ff"), 16).unwrap_or(255);
        let to = |v: u8| v as f32 / 255.0;
        return [to(channel(1)), to(channel(3)), to(channel(5))];
    }
    [0.0, 0.0, 0.0]
}

/// `[r g b]` in 0–1 → `#rrggbb`.
pub fn hex_color(r: f32, g: f32, b: f32) -> String {
    let hex = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", hex(r), hex(g), hex(b))
}

/// Rounds a float for writing into a content stream (3 decimals are enough at any zoom).
pub fn n(value: f32) -> f32 {
    let rounded = (value * 1000.0).round() / 1000.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// Reads a text string (literal or hex, PDFDocEncoding or UTF-16BE) as `String`.
pub fn text_string(bytes: &[u8]) -> String {
    lopdf::decode_text_string(&lopdf::Object::String(bytes.to_vec(), lopdf::StringFormat::Literal)).unwrap_or_else(|_| String::from_utf8_lossy(bytes).into_owned())
}

/// Writes a text string as UTF-16BE with the BOM, the form every reader understands.
pub fn utf16_string(text: &str) -> lopdf::Object {
    let mut bytes = Vec::new();
    lopdf::encode_utf16_be(text, &mut bytes);
    lopdf::Object::String(bytes, lopdf::StringFormat::Hexadecimal)
}

/// Reads `/Rect`-style arrays, correcting swapped corners.
pub fn pdf_rect(object: &lopdf::Object) -> Option<[f32; 4]> {
    let array = object.as_array().ok()?;
    if array.len() < 4 {
        return None;
    }
    let mut values = [0f32; 4];
    for (slot, item) in values.iter_mut().zip(array.iter()) {
        *slot = number(item)?;
        if !slot.is_finite() {
            return None;
        }
    }
    if values[0] > values[2] {
        values.swap(0, 2);
    }
    if values[1] > values[3] {
        values.swap(1, 3);
    }
    Some(values)
}

/// `/Rect` of a dictionary, when it is a valid array of numbers.
pub fn dict_rect(dict: &lopdf::Dictionary) -> Option<[f32; 4]> {
    dict.get(b"Rect").ok().and_then(pdf_rect)
}

/// Reads an integer or real number, if it is finite.
pub fn number(object: &lopdf::Object) -> Option<f32> {
    let value = match object {
        lopdf::Object::Integer(value) => *value as f32,
        lopdf::Object::Real(value) => *value as f32,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_round_trip() {
        assert_eq!(hex_color(0.078431375, 0.16078431, 0.27843137), "#142947");
        assert_eq!(rgb("#ffffff"), [1.0, 1.0, 1.0]);
        assert_eq!(rgb("bad"), [0.0, 0.0, 0.0]);
    }

    #[test]
    fn numbers_are_written_cleanly() {
        assert_eq!(n(0.0004), 0.0);
        assert_eq!(n(12.34567), 12.346);
    }

    #[test]
    fn rects_are_normalised() {
        use lopdf::Object;
        let rect = Object::Array(vec![Object::Real(10.0), Object::Real(20.0), Object::Real(5.0), Object::Real(15.0)]);
        assert_eq!(pdf_rect(&rect), Some([5.0, 15.0, 10.0, 20.0]));
    }
}
