// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Image header parsing without Pillow (`motor/common/utils/image_utils.py`).
//!
//! Only the frozen header bytes are read; pixels are never decoded.

/// Header parse failures, mirroring the Python `ValueError` cases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageHeaderError {
    /// Bytes are too short to contain the required header.
    TooShort,
    /// Not a JPEG (missing SOI magic).
    NotJpeg,
    /// JPEG scan reached SOS/EOI without a SOF marker.
    SofNotFound,
}

impl std::fmt::Display for ImageHeaderError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::TooShort => "image header too short",
            Self::NotJpeg => "Not a JPEG",
            Self::SofNotFound => "JPEG SOF marker not found",
        };
        formatter.write_str(text)
    }
}

impl std::error::Error for ImageHeaderError {}

/// JPEG Start-Of-Frame markers that carry the frame dimensions.
const SOF_MARKERS: [u8; 13] = [
    0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF,
];

/// Parse PNG dimensions from the IHDR chunk (bytes 16..24).
///
/// # Errors
/// Returns [`ImageHeaderError::TooShort`] when fewer than 24 bytes are supplied.
pub fn parse_png_size(data: &[u8]) -> Result<(u32, u32), ImageHeaderError> {
    if data.len() < 24 {
        return Err(ImageHeaderError::TooShort);
    }
    let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    Ok((width, height))
}

/// Parse JPEG dimensions by walking segment headers to the first SOF marker.
///
/// # Errors
/// Returns [`ImageHeaderError::NotJpeg`] without the SOI magic, and
/// [`ImageHeaderError::SofNotFound`] when scanning ends first.
pub fn parse_jpeg_size(data: &[u8]) -> Result<(u32, u32), ImageHeaderError> {
    let length = data.len();
    if length < 2 || data[0..2] != [0xFF, 0xD8] {
        return Err(ImageHeaderError::NotJpeg);
    }
    let mut idx = 2usize;
    while idx + 9 < length {
        if data[idx] != 0xFF {
            idx += 1;
            continue;
        }
        let marker = data[idx + 1];
        if marker == 0xFF {
            idx += 1;
            continue;
        }
        if SOF_MARKERS.contains(&marker) {
            let height = (u16::from(data[idx + 5]) << 8) | u16::from(data[idx + 6]);
            let width = (u16::from(data[idx + 7]) << 8) | u16::from(data[idx + 8]);
            return Ok((u32::from(width), u32::from(height)));
        }
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if idx + 3 >= length {
            break;
        }
        let seg_len = (u16::from(data[idx + 2]) << 8) | u16::from(data[idx + 3]);
        if seg_len < 2 {
            break;
        }
        idx += 2 + usize::from(seg_len);
    }
    Err(ImageHeaderError::SofNotFound)
}

/// Dimensions from a header buffer, selecting PNG by its signature and JPEG otherwise.
///
/// # Errors
/// Propagates the selected parser's [`ImageHeaderError`].
pub fn header_dimensions(data: &[u8]) -> Result<(u32, u32), ImageHeaderError> {
    if data.starts_with(b"\x89PNG") {
        parse_png_size(data)
    } else {
        parse_jpeg_size(data)
    }
}
