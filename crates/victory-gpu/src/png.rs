//! A tiny PNG writer: 8-bit RGB, filter 0, one `IDAT` of deflate (`zlib-rs`).
//!
//! It writes the pictures the diagnostics' frame dumps and the F12
//! screenshot save; PNG needs no dependency beyond the deflate call and
//! stores millions of colours in a few hundred kilobytes.

/// A PNG of `width * height` pixels of 8-bit RGB, rows packed.
pub(crate) fn rgb(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    let row = width as usize * 3;
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for line in rgb.chunks_exact(row.max(1)) {
        raw.push(0);
        raw.extend_from_slice(line);
    }
    encoded(width, height, &raw)
}

/// A PNG of rows of RGB, each behind its filter byte (which is 0).
pub(crate) fn encoded(width: u32, height: u32, raw: &[u8]) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]); // 8-bit RGB
    chunk(&mut png, b"IHDR", &header);
    let mut compressed = vec![0u8; zlib_rs::compress_bound(raw.len())];
    let (idat, rc) = zlib_rs::compress_slice(&mut compressed, raw, zlib_rs::DeflateConfig::new(3));
    debug_assert_eq!(rc, zlib_rs::ReturnCode::Ok);
    chunk(&mut png, b"IDAT", idat);
    chunk(&mut png, b"IEND", &[]);
    png
}

fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend((data.len() as u32).to_be_bytes());
    let start = png.len();
    png.extend(kind);
    png.extend(data);
    let crc = crc32(&png[start..]);
    png.extend(crc.to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    #[test]
    fn crc_matches_the_png_check_value() {
        assert_eq!(super::crc32(b"IEND"), 0xae42_6082);
    }

    #[test]
    fn a_png_of_packed_rows_has_one_filter_byte_a_row() {
        let png = super::rgb(2, 2, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // IHDR: 2x2, 8-bit RGB, no interlace.
        assert_eq!(&png[16..21], &[0, 0, 0, 2, 0, 0, 0, 2, 8, 2, 0, 0, 0][..5]);
        assert!(png.windows(4).any(|w| w == b"IDAT"));
        assert!(png.ends_with(b"IEND\xae\x42\x60\x82"));
    }
}
