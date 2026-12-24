//! The QR codes and barcodes a picture shows, read here so that nobody has to go through a scanner app for them
//! (decision D1410).

use std::collections::HashSet;

use rxing::helpers::detect_multiple_in_luma_with_hints;
use rxing::{BarcodeFormat, DecodeHints};

/// Formats that check themselves: the others (ITF, Codabar, Code 39) can be read out of any striped picture.
const FORMATS: [(BarcodeFormat, &str); 9] = [
    (BarcodeFormat::QR_CODE, "QR code"),
    (BarcodeFormat::DATA_MATRIX, "Data Matrix code"),
    (BarcodeFormat::AZTEC, "Aztec code"),
    (BarcodeFormat::PDF_417, "PDF417 code"),
    (BarcodeFormat::CODE_128, "barcode"),
    (BarcodeFormat::EAN_13, "barcode"),
    (BarcodeFormat::EAN_8, "barcode"),
    (BarcodeFormat::UPC_A, "barcode"),
    (BarcodeFormat::UPC_E, "barcode"),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Code {
    pub kind: &'static str,
    pub text: String,
    /// Its middle, in the picture's pixels.
    pub x: f32,
    pub y: f32,
}

/// The codes in a PNG, from the top down.
pub fn codes(png: &[u8]) -> Result<Vec<Code>, String> {
    let (w, h, rgb) = crate::marks::rgb(png)?;
    let luma = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| ((u32::from(p[0]) * 77 + u32::from(p[1]) * 150 + u32::from(p[2]) * 29) >> 8) as u8)
        .collect();
    let mut hints = DecodeHints {
        PossibleFormats: Some(HashSet::from(FORMATS.map(|(format, _)| format))),
        TryHarder: Some(true),
        ..Default::default()
    };
    // No code in the picture is an error to the library.
    let found = detect_multiple_in_luma_with_hints(luma, w, h, &mut hints).unwrap_or_default();
    let mut out: Vec<Code> = Vec::new();
    for code in found {
        let kind = FORMATS
            .iter()
            .find(|(format, _)| format == code.getBarcodeFormat());
        let points = code.getPoints();
        if let Some((_, kind)) = kind
            && !points.is_empty()
            && !out.iter().any(|had| had.text == code.getText())
        {
            let middle = |of: fn(&rxing::Point) -> f32| {
                let (low, high) = points
                    .iter()
                    .map(of)
                    .fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(v), h.max(v)));
                (low + high) / 2.0
            };
            out.push(Code {
                kind,
                text: code.getText().to_string(),
                x: middle(|p| p.x),
                y: middle(|p| p.y),
            });
        }
    }
    out.sort_by(|a, b| a.y.total_cmp(&b.y));
    Ok(out)
}
