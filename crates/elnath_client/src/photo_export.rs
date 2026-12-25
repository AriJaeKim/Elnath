//! Privacy-safe clean-UI PNG export (`P93`).
//!
//! Writes strictly clean PNG streams containing ONLY `IHDR`, `sRGB`, `IDAT`,
//! and `IEND` chunks (zero `tEXt`, `iTXt`, `zTXt`, `tIME`, `eXIf`, or other
//! metadata chunks that could leak paths, timestamps, hostnames, or usernames),
//! using exclusive file creation (`OpenOptions::create_new(true)`) so existing
//! files and symlinks are never overwritten or clobbered.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime caller yet; Wave P3-A PII-free clean PNG export"
    )
)]

use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use std::{
    fmt,
    fs::OpenOptions,
    io::{self, Write},
    path::Path,
};

/// Maximum exported photo width in pixels (`4096`).
pub const MAX_EXPORT_WIDTH: u32 = 4096;
/// Maximum exported photo height in pixels (`4096`).
pub const MAX_EXPORT_HEIGHT: u32 = 4096;
/// Standard 8-byte PNG file signature.
pub const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
/// Exhaustive allowlist of PNG chunk types permitted in exported photos.
pub const ALLOWED_CHUNKS: [[u8; 4]; 4] = [*b"IHDR", *b"sRGB", *b"IDAT", *b"IEND"];
/// sRGB Perceptual rendering intent payload byte (`0x00`).
const SRGB_PERCEPTUAL_INTENT: u8 = 0;

#[derive(Debug)]
pub enum PhotoExportError {
    InvalidDimensions { width: u32, height: u32 },
    BufferLengthMismatch { expected: usize, actual: usize },
    EmptyPath,
    MalformedPng(&'static str),
    EncodeFailed(String),
    Io(io::Error),
}

impl fmt::Display for PhotoExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions { width, height } => write!(
                f,
                "invalid photo dimensions {width}x{height} (must be 1..={MAX_EXPORT_WIDTH} x 1..={MAX_EXPORT_HEIGHT})"
            ),
            Self::BufferLengthMismatch { expected, actual } => {
                write!(
                    f,
                    "RGBA buffer length {actual} does not match expected {expected} bytes"
                )
            }
            Self::EmptyPath => write!(f, "export path must not be empty"),
            Self::MalformedPng(reason) => write!(f, "malformed PNG stream: {reason}"),
            Self::EncodeFailed(reason) => write!(f, "PNG encode failed: {reason}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for PhotoExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

/// Compute the IEEE 802.3 CRC-32 used by PNG chunks over `chunk_type || data`.
pub fn png_chunk_crc32(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn append_chunk(
    out: &mut Vec<u8>,
    chunk_type: &[u8; 4],
    data: &[u8],
) -> Result<(), PhotoExportError> {
    let len = u32::try_from(data.len())
        .map_err(|_| PhotoExportError::MalformedPng("chunk length exceeds u32"))?;
    let crc = png_chunk_crc32(chunk_type, data);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc.to_be_bytes());
    Ok(())
}

/// Filter a PNG byte stream down to strictly `IHDR`, a single canonical `sRGB`
/// chunk (Perceptual intent), `IDAT` chunks, and `IEND`, stripping every
/// metadata or ancillary chunk (`tEXt`, `iTXt`, `zTXt`, `tIME`, `eXIf`, etc.).
pub fn sanitize_png_chunks(raw_png: &[u8]) -> Result<Vec<u8>, PhotoExportError> {
    if raw_png.len() < PNG_SIGNATURE.len() || raw_png[..8] != PNG_SIGNATURE {
        return Err(PhotoExportError::MalformedPng("invalid PNG signature"));
    }
    let mut out = Vec::with_capacity(raw_png.len().saturating_add(16));
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut pos = PNG_SIGNATURE.len();
    let mut saw_ihdr = false;
    let mut saw_idat = false;
    let mut saw_iend = false;

    while pos < raw_png.len() {
        let header_end = pos
            .checked_add(8)
            .ok_or(PhotoExportError::MalformedPng("chunk header overflow"))?;
        if header_end > raw_png.len() {
            return Err(PhotoExportError::MalformedPng("truncated chunk header"));
        }
        let len = u32::from_be_bytes([
            raw_png[pos],
            raw_png[pos + 1],
            raw_png[pos + 2],
            raw_png[pos + 3],
        ]) as usize;
        let chunk_type = [
            raw_png[pos + 4],
            raw_png[pos + 5],
            raw_png[pos + 6],
            raw_png[pos + 7],
        ];
        let data_end = header_end
            .checked_add(len)
            .ok_or(PhotoExportError::MalformedPng("chunk data overflow"))?;
        let chunk_end = data_end
            .checked_add(4)
            .ok_or(PhotoExportError::MalformedPng("chunk crc overflow"))?;
        if chunk_end > raw_png.len() {
            return Err(PhotoExportError::MalformedPng("truncated chunk payload"));
        }
        let data = &raw_png[header_end..data_end];
        let stored_crc = u32::from_be_bytes([
            raw_png[data_end],
            raw_png[data_end + 1],
            raw_png[data_end + 2],
            raw_png[data_end + 3],
        ]);
        if png_chunk_crc32(&chunk_type, data) != stored_crc {
            return Err(PhotoExportError::MalformedPng("chunk CRC mismatch"));
        }

        match &chunk_type {
            b"IHDR" => {
                if saw_ihdr || pos != PNG_SIGNATURE.len() {
                    return Err(PhotoExportError::MalformedPng(
                        "misplaced or duplicate IHDR",
                    ));
                }
                out.extend_from_slice(&raw_png[pos..chunk_end]);
                append_chunk(&mut out, b"sRGB", &[SRGB_PERCEPTUAL_INTENT])?;
                saw_ihdr = true;
            }
            b"IDAT" => {
                if !saw_ihdr || saw_iend {
                    return Err(PhotoExportError::MalformedPng("IDAT outside image body"));
                }
                out.extend_from_slice(&raw_png[pos..chunk_end]);
                saw_idat = true;
            }
            b"IEND" => {
                if !saw_ihdr || !saw_idat {
                    return Err(PhotoExportError::MalformedPng("IEND before IHDR/IDAT"));
                }
                out.extend_from_slice(&raw_png[pos..chunk_end]);
                saw_iend = true;
                break;
            }
            _ => {
                // Drop every ancillary/metadata chunk (tEXt, iTXt, zTXt, tIME, eXIf, pHYs, etc.).
            }
        }
        pos = chunk_end;
    }

    if !saw_ihdr || !saw_idat || !saw_iend {
        return Err(PhotoExportError::MalformedPng(
            "missing required PNG chunks",
        ));
    }
    Ok(out)
}

/// Encode an `RGBA8` buffer into a verified, PII-free PNG byte stream containing
/// ONLY `IHDR`, `sRGB`, `IDAT`, and `IEND` chunks.
pub fn encode_clean_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, PhotoExportError> {
    if width == 0 || height == 0 || width > MAX_EXPORT_WIDTH || height > MAX_EXPORT_HEIGHT {
        return Err(PhotoExportError::InvalidDimensions { width, height });
    }
    let expected = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(PhotoExportError::InvalidDimensions { width, height })?;
    if rgba.len() != expected {
        return Err(PhotoExportError::BufferLengthMismatch {
            expected,
            actual: rgba.len(),
        });
    }

    let mut raw_png = Vec::new();
    let encoder = PngEncoder::new(&mut raw_png);
    encoder
        .write_image(rgba, width, height, ExtendedColorType::Rgba8)
        .map_err(|err| PhotoExportError::EncodeFailed(err.to_string()))?;

    sanitize_png_chunks(&raw_png)
}

/// Export an `RGBA8` image to `path` as a strictly PII-free PNG containing ONLY
/// `IHDR`, `sRGB`, `IDAT`, and `IEND` chunks.
///
/// Opens the destination with `OpenOptions::new().write(true).create_new(true)`
/// so existing files and symlinks are never overwritten or clobbered. On write
/// or flush failure, the incomplete file is retained rather than unlinked by
/// pathname to avoid a TOCTOU removal of a concurrent replacement file.
pub fn export_clean_png(
    path: &Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<usize, PhotoExportError> {
    if path.as_os_str().is_empty() {
        return Err(PhotoExportError::EmptyPath);
    }
    let png_bytes = encode_clean_png(width, height, rgba)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(PhotoExportError::Io)?;
    // Do not unlink `path` by pathname on write/flush failure: once the handle
    // is dropped, a concurrent actor could replace `path` and a pathname
    // `fs::remove_file(path)` would delete that unrelated file. Retain the
    // incomplete file and surface the `io::Error` directly.
    file.write_all(&png_bytes)
        .and_then(|()| file.flush())
        .map_err(PhotoExportError::Io)?;
    Ok(png_bytes.len())
}

/// Parse a PNG stream's chunk type sequence while validating signature, bounds,
/// and per-chunk IEEE CRC-32 checksums.
pub fn parse_png_chunk_types(bytes: &[u8]) -> Result<Vec<[u8; 4]>, PhotoExportError> {
    if bytes.len() < PNG_SIGNATURE.len() || bytes[..8] != PNG_SIGNATURE {
        return Err(PhotoExportError::MalformedPng("invalid PNG signature"));
    }
    let mut chunks = Vec::new();
    let mut pos = PNG_SIGNATURE.len();
    while pos < bytes.len() {
        let header_end = pos
            .checked_add(8)
            .ok_or(PhotoExportError::MalformedPng("chunk header overflow"))?;
        if header_end > bytes.len() {
            return Err(PhotoExportError::MalformedPng("truncated chunk header"));
        }
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let chunk_type = [
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ];
        let data_end = header_end
            .checked_add(len)
            .ok_or(PhotoExportError::MalformedPng("chunk data overflow"))?;
        let chunk_end = data_end
            .checked_add(4)
            .ok_or(PhotoExportError::MalformedPng("chunk crc overflow"))?;
        if chunk_end > bytes.len() {
            return Err(PhotoExportError::MalformedPng("truncated chunk payload"));
        }
        let data = &bytes[header_end..data_end];
        let stored_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);
        if png_chunk_crc32(&chunk_type, data) != stored_crc {
            return Err(PhotoExportError::MalformedPng("chunk CRC mismatch"));
        }
        chunks.push(chunk_type);
        pos = chunk_end;
        if &chunk_type == b"IEND" {
            if pos != bytes.len() {
                return Err(PhotoExportError::MalformedPng("trailing bytes after IEND"));
            }
            break;
        }
    }
    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_path(label: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "elnath-photo-export-{label}-{}-{nonce}.png",
            std::process::id()
        ))
    }

    #[test]
    fn srgb_perceptual_crc_matches_png_spec() {
        // ISO/IEC 15948 IEEE CRC-32 of "sRGB\x00".
        assert_eq!(png_chunk_crc32(b"sRGB", &[0]), 0xAECE_1CE9);
    }

    #[test]
    fn export_clean_png_writes_only_allowed_chunks_and_roundtrips_pixels() {
        let width = 16_u32;
        let height = 12_u32;
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&[(x * 15) as u8, (y * 20) as u8, ((x + y) * 9) as u8, 255]);
            }
        }

        let path = temp_path("clean");
        let written = export_clean_png(&path, width, height, &rgba).unwrap();
        let disk_bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(disk_bytes.len(), written);

        let chunk_types = parse_png_chunk_types(&disk_bytes).unwrap();
        assert!(chunk_types.len() >= 4, "{chunk_types:?}");
        assert_eq!(chunk_types[0], *b"IHDR");
        assert_eq!(chunk_types[1], *b"sRGB");
        assert_eq!(*chunk_types.last().unwrap(), *b"IEND");
        for chunk in &chunk_types {
            assert!(
                ALLOWED_CHUNKS.contains(chunk),
                "unexpected metadata chunk {:?}",
                std::str::from_utf8(chunk)
            );
        }
        assert!(
            chunk_types[2..chunk_types.len() - 1]
                .iter()
                .all(|c| c == b"IDAT")
        );

        let decoded = image::load_from_memory_with_format(&disk_bytes, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (width, height));
        assert_eq!(decoded.as_raw(), &rgba);
    }

    #[test]
    fn export_clean_png_refuses_to_overwrite_existing_file() {
        let path = temp_path("no-clobber");
        std::fs::write(&path, b"existing-photo").unwrap();

        let rgba = [255_u8, 0, 128, 255];
        let err = export_clean_png(&path, 1, 1, &rgba).unwrap_err();
        assert!(matches!(
            err,
            PhotoExportError::Io(ref io_err) if io_err.kind() == io::ErrorKind::AlreadyExists
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"existing-photo");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn export_clean_png_rejects_invalid_dimensions_lengths_and_empty_path() {
        let path = temp_path("invalid");
        assert!(matches!(
            export_clean_png(Path::new(""), 1, 1, &[0, 0, 0, 255]),
            Err(PhotoExportError::EmptyPath)
        ));
        for (w, h) in [
            (0, 1),
            (1, 0),
            (MAX_EXPORT_WIDTH + 1, 1),
            (1, MAX_EXPORT_HEIGHT + 1),
        ] {
            assert!(matches!(
                export_clean_png(&path, w, h, &[]),
                Err(PhotoExportError::InvalidDimensions { .. })
            ));
        }
        assert!(matches!(
            export_clean_png(&path, 2, 2, &[0_u8; 12]),
            Err(PhotoExportError::BufferLengthMismatch {
                expected: 16,
                actual: 12,
            })
        ));
        // Invalid validation must never create a file on disk.
        assert!(!path.exists());
    }

    #[test]
    fn sanitize_png_chunks_strips_all_pii_metadata_chunks() {
        let base = encode_clean_png(2, 2, &[10_u8; 16]).unwrap();
        // Inject tEXt, iTXt, zTXt, tIME, eXIf, and pHYs chunks right after IHDR.
        let ihdr_end = PNG_SIGNATURE.len() + 4 + 4 + 13 + 4;
        let mut dirty = Vec::new();
        dirty.extend_from_slice(&base[..ihdr_end]);
        for (chunk_type, payload) in [
            (b"tEXt", b"Author\0tester".as_slice()),
            (b"iTXt", b"Comment\0\0\0\0\0secret".as_slice()),
            (b"zTXt", b"Path\0\0fake".as_slice()),
            (
                b"tIME",
                &[
                    2026u16.to_be_bytes()[0],
                    2026u16.to_be_bytes()[1],
                    12,
                    25,
                    1,
                    2,
                    3,
                ],
            ),
            (b"eXIf", b"Exif\0\0fake".as_slice()),
            (b"pHYs", &[0, 0, 11, 19, 0, 0, 11, 19, 1]),
        ] {
            append_chunk(&mut dirty, chunk_type, payload).unwrap();
        }
        dirty.extend_from_slice(&base[ihdr_end..]);

        let dirty_chunks = parse_png_chunk_types(&dirty).unwrap();
        assert!(dirty_chunks.contains(b"tEXt"));
        assert!(dirty_chunks.contains(b"eXIf"));
        assert!(dirty_chunks.contains(b"tIME"));

        let cleaned = sanitize_png_chunks(&dirty).unwrap();
        let clean_chunks = parse_png_chunk_types(&cleaned).unwrap();
        assert_eq!(clean_chunks, vec![*b"IHDR", *b"sRGB", *b"IDAT", *b"IEND"]);
    }
}
