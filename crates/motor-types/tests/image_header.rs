// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test image_header`: SOF/IHDR header parsing without Pillow.

use motor_types::{header_dimensions, parse_jpeg_size, parse_png_size, ImageHeaderError};
use serde_json::Value;

fn golden() -> Value {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p2/golden.json");
    let raw = std::fs::read_to_string(path).expect("read p2 golden.json");
    serde_json::from_str(&raw).expect("parse p2_golden.json")
}

fn half_hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2), "odd hex length");
    (0..text.len() / 2)
        .map(|index| u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).expect("hex"))
        .collect()
}

#[test]
fn golden_png_ihdr_matches() {
    let golden = golden();
    let image = &golden["image"];
    let bytes = half_hex(image["png_hex"].as_str().expect("png_hex"));
    let expected = (
        image["png_size"][0].as_u64().expect("width") as u32,
        image["png_size"][1].as_u64().expect("height") as u32,
    );
    assert_eq!(parse_png_size(&bytes), Ok(expected));
    assert_eq!(header_dimensions(&bytes), Ok(expected));
}

#[test]
fn golden_jpeg_sof_matches() {
    let golden = golden();
    let image = &golden["image"];
    let bytes = half_hex(image["jpeg_hex"].as_str().expect("jpeg_hex"));
    let expected = (
        image["jpeg_size"][0].as_u64().expect("width") as u32,
        image["jpeg_size"][1].as_u64().expect("height") as u32,
    );
    assert_eq!(parse_jpeg_size(&bytes), Ok(expected));
    assert_eq!(header_dimensions(&bytes), Ok(expected));
}

#[test]
fn rejects_non_jpeg_and_truncated_headers() {
    assert_eq!(
        parse_jpeg_size(b"not-a-jpeg"),
        Err(ImageHeaderError::NotJpeg)
    );
    assert_eq!(
        parse_jpeg_size(&[0xFF, 0xD8]),
        Err(ImageHeaderError::SofNotFound)
    );
    assert_eq!(parse_png_size(&[0; 23]), Err(ImageHeaderError::TooShort));
}
