//! JPEG validation / generation and a one-page PDF wrapper.

use crate::error::{Error, Result};
use crate::model::ColorMode;

pub fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes.starts_with(&[0xff, 0xd8]) && find_eoi(bytes).is_some()
}

pub fn is_pdf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF") && bytes.windows(5).any(|w| w == b"%%EOF")
}

fn find_eoi(bytes: &[u8]) -> Option<usize> {
    bytes.windows(2).rposition(|w| w == [0xff, 0xd9])
}

/// Read width/height from SOF0/SOF1/SOF2.
pub fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 4 < bytes.len() {
        if bytes[i] != 0xff {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if marker == 0xd8 || marker == 0xd9 || (0xd0..=0xd7).contains(&marker) {
            i += 2;
            continue;
        }
        if i + 4 > bytes.len() {
            break;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if matches!(marker, 0xc0 | 0xc1 | 0xc2) && i + 9 < bytes.len() {
            let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
            return Some((w, h));
        }
        i += 2 + len;
    }
    None
}

/// Tiny but structurally valid JPEG used by the fake device. A COM marker
/// carries the job parameters so tests can inspect the payload without
/// depending on pixel dumps.
pub fn synthetic_jpeg(comment: &str, color: ColorMode) -> Vec<u8> {
    let mut com = Vec::from(b"\xff\xfe".as_slice());
    let payload = comment.as_bytes();
    let len = (payload.len() + 2) as u16;
    com.extend_from_slice(&len.to_be_bytes());
    com.extend_from_slice(payload);

    // 8×8 SOF0, 1 component (gray) or 3 (color). Entropy is a stub; we only
    // promise SOI/SOF/EOI so validators and the PDF wrapper can work.
    let mut sof = vec![0xff, 0xc0];
    let nf: u8 = if color == ColorMode::Color { 3 } else { 1 }; // gray + lineart
    let sof_len = 8 + 3 * nf as u16;
    sof.extend_from_slice(&sof_len.to_be_bytes());
    sof.push(8);
    sof.extend_from_slice(&8u16.to_be_bytes());
    sof.extend_from_slice(&8u16.to_be_bytes());
    sof.push(nf);
    for c in 1..=nf {
        sof.push(c);
        sof.push(0x11);
        sof.push(0);
    }
    let sos = [
        0xff, 0xda, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3f, 0x00, 0x00,
    ];
    let mut out = vec![0xff, 0xd8];
    out.extend_from_slice(&com);
    out.extend_from_slice(&sof);
    out.extend_from_slice(&sos);
    out.extend_from_slice(&[0xff, 0xd9]);
    out
}

pub fn jpeg_comment(bytes: &[u8]) -> Option<String> {
    let mut i = 2;
    while i + 4 < bytes.len() {
        if bytes[i] != 0xff {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if marker == 0xfe {
            let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
            if i + 2 + len <= bytes.len() && len >= 2 {
                return Some(String::from_utf8_lossy(&bytes[i + 4..i + 2 + len]).into_owned());
            }
        }
        if marker == 0xd8 || marker == 0xd9 {
            i += 2;
            continue;
        }
        if i + 4 > bytes.len() {
            break;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        i += 2 + len;
    }
    None
}

/// Wrap a JPEG in a one-page PDF using `/Filter /DCTDecode`.
/// Physical page size is `pixels / dpi` inches, expressed in 72-dpi points.
pub fn jpeg_to_pdf(jpeg: &[u8]) -> Result<Vec<u8>> {
    jpeg_to_pdf_at_dpi(jpeg, 72)
}

pub fn jpeg_to_pdf_at_dpi(jpeg: &[u8], dpi: u32) -> Result<Vec<u8>> {
    if !is_jpeg(jpeg) {
        return Err(Error::protocol("cannot wrap non-JPEG bytes as PDF"));
    }
    let (w, h) = jpeg_dimensions(jpeg).unwrap_or((8, 8));
    let d = dpi.max(1) as f64;
    let pw = w as f64 / d * 72.0;
    let ph = h as f64 / d * 72.0;
    let content = format!("q {pw:.2} 0 0 {ph:.2} 0 0 cm /Im0 Do Q\n");
    let mut pdf = Vec::new();
    let mut offsets = Vec::new();
    let obj = |pdf: &mut Vec<u8>, offsets: &mut Vec<usize>, body: &[u8]| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(body);
    };
    pdf.extend_from_slice(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n");
    obj(
        &mut pdf,
        &mut offsets,
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
    );
    obj(
        &mut pdf,
        &mut offsets,
        b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
    );
    let page = format!(
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.2} {ph:.2}] \
         /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>\nendobj\n"
    );
    obj(&mut pdf, &mut offsets, page.as_bytes());
    let colorspace = if jpeg_is_gray(jpeg) {
        "/DeviceGray"
    } else {
        "/DeviceRGB"
    };
    let img_header = format!(
        "4 0 obj\n<< /Type /XObject /Subtype /Image /Width {w} /Height {h} \
         /ColorSpace {colorspace} /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
        jpeg.len()
    );
    offsets.push(pdf.len());
    pdf.extend_from_slice(img_header.as_bytes());
    pdf.extend_from_slice(jpeg);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let stream = format!(
        "5 0 obj\n<< /Length {} >>\nstream\n{content}endstream\nendobj\n",
        content.len()
    );
    obj(&mut pdf, &mut offsets, stream.as_bytes());
    let xref_at = pdf.len();
    let count = offsets.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {count}\n").as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for off in &offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n")
            .as_bytes(),
    );
    Ok(pdf)
}

pub fn is_bmp(bytes: &[u8]) -> bool {
    bytes.len() >= 54 && bytes.starts_with(b"BM")
}

pub fn is_dib(bytes: &[u8]) -> bool {
    if bytes.len() < 40 {
        return false;
    }
    let header = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    header == 40 || header == 108 || header == 124
}

pub fn is_tiff(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && (bytes.starts_with(&[b'I', b'I', 42, 0]) || bytes.starts_with(&[b'M', b'M', 0, 42]))
}

/// 32-bit top-down BGRA BMP used by tests and the WSD stand-in.
pub fn solid_bmp_bgra(width: u32, height: u32, b: u8, g: u8, r: u8) -> Vec<u8> {
    let row = width as usize * 4;
    let pixel_bytes = row * height as usize;
    let file_size = (14 + 40 + pixel_bytes) as u32;
    let mut out = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(-(height as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&11811u32.to_le_bytes());
    out.extend_from_slice(&11811u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for _ in 0..height as usize * width as usize {
        out.extend_from_slice(&[b, g, r, 0]);
    }
    out
}

pub fn raster_to_jpeg(bytes: &[u8]) -> Result<Vec<u8>> {
    let (w, h, rgb) = decode_bmp_or_dib(bytes)?;
    rgb_to_jpeg(&rgb, w, h, 80)
}

pub fn rgb_to_jpeg(rgb: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || width > u16::MAX as u32 || height > u16::MAX as u32 {
        return Err(Error::protocol("JPEG dimensions out of range"));
    }
    let expected = width as usize * height as usize * 3;
    if rgb.len() < expected {
        return Err(Error::protocol("RGB buffer shorter than width×height"));
    }
    let mut out = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut out, quality);
    encoder
        .encode(
            &rgb[..expected],
            width as u16,
            height as u16,
            jpeg_encoder::ColorType::Rgb,
        )
        .map_err(|e| Error::protocol(format!("jpeg encode: {e}")))?;
    Ok(out)
}

pub fn decode_bmp_or_dib(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    if is_bmp(bytes) {
        let pixel_off = u32::from_le_bytes(bytes[10..14].try_into().unwrap()) as usize;
        parse_dib(&bytes[14..], bytes, pixel_off)
    } else if is_dib(bytes) {
        let header = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        parse_dib(bytes, bytes, header)
    } else {
        Err(Error::protocol("not a BMP/DIB image"))
    }
}

fn parse_dib(info: &[u8], file: &[u8], pixel_off: usize) -> Result<(u32, u32, Vec<u8>)> {
    if info.len() < 40 {
        return Err(Error::protocol("truncated DIB header"));
    }
    let width = i32::from_le_bytes(info[4..8].try_into().unwrap());
    let height_raw = i32::from_le_bytes(info[8..12].try_into().unwrap());
    let planes = u16::from_le_bytes(info[12..14].try_into().unwrap());
    let bits = u16::from_le_bytes(info[14..16].try_into().unwrap());
    let compression = u32::from_le_bytes(info[16..20].try_into().unwrap());
    if width <= 0 || planes != 1 {
        return Err(Error::protocol("unsupported BMP geometry"));
    }
    // BI_RGB (0) and BI_BITFIELDS (3, color masks, not a codec).
    if compression != 0 && compression != 3 {
        return Err(Error::protocol("compressed BMP is not supported"));
    }
    let header_size = u32::from_le_bytes(info[0..4].try_into().unwrap()) as usize;
    let colors_used = u32::from_le_bytes(info[32..36].try_into().unwrap()) as usize;
    let mask_bytes = if compression == 3 && header_size == 40 {
        12
    } else {
        0
    };
    // The M177fw writes biClrUsed = 256 even for a 1-bit page whose palette
    // has two entries, so never read more than the bit depth allows.
    let pal_entries = if bits <= 8 {
        let max = 1usize << bits;
        if colors_used == 0 {
            max
        } else {
            colors_used.min(max)
        }
    } else {
        0
    };
    let dib_origin = if file.len() > info.len() {
        file.len() - info.len()
    } else {
        0
    };
    let computed_off = dib_origin + header_size + mask_bytes + pal_entries * 4;
    let pix_off = if pixel_off >= computed_off {
        pixel_off
    } else {
        computed_off
    };
    let palette: Vec<[u8; 3]> = if pal_entries > 0 {
        let pal_start = header_size + mask_bytes;
        (0..pal_entries)
            .map(|i| {
                let o = pal_start + i * 4;
                let b = *info.get(o).unwrap_or(&0);
                let g = *info.get(o + 1).unwrap_or(&0);
                let r = *info.get(o + 2).unwrap_or(&0);
                [r, g, b]
            })
            .collect()
    } else {
        Vec::new()
    };
    let (red_mask, green_mask, blue_mask) = if compression == 3 && bits == 32 {
        read_bitfields_masks(info, header_size)
    } else {
        (0x00ff_0000, 0x0000_ff00, 0x0000_00ff)
    };
    let top_down = height_raw < 0;
    let height = height_raw.unsigned_abs();
    let w = width as u32;
    let h = height;
    let row_bytes = ((w as usize * bits as usize + 31) / 32) * 4;
    let pixels = file
        .get(pix_off..)
        .ok_or_else(|| Error::protocol("BMP pixel offset past end of buffer"))?;
    let mut rgb = vec![0u8; w as usize * h as usize * 3];
    for y in 0..h as usize {
        let src_y = if top_down { y } else { h as usize - 1 - y };
        let start = src_y * row_bytes;
        let row = pixels
            .get(start..start + row_bytes)
            .ok_or_else(|| Error::protocol("BMP row past end of buffer"))?;
        for x in 0..w as usize {
            let dst = (y * w as usize + x) * 3;
            match bits {
                32 => {
                    let i = x * 4;
                    let pix = u32::from_le_bytes(row[i..i + 4].try_into().unwrap());
                    rgb[dst] = extract_mask(pix, red_mask);
                    rgb[dst + 1] = extract_mask(pix, green_mask);
                    rgb[dst + 2] = extract_mask(pix, blue_mask);
                }
                24 => {
                    let i = x * 3;
                    rgb[dst] = row[i + 2];
                    rgb[dst + 1] = row[i + 1];
                    rgb[dst + 2] = row[i];
                }
                1 | 2 | 4 | 8 => {
                    let per_byte = 8 / bits as usize;
                    let byte = row[x / per_byte];
                    let shift = 8 - bits as usize * (x % per_byte + 1);
                    let idx = ((byte >> shift) & ((1u16 << bits) - 1) as u8) as usize;
                    let [r, g, b] = palette
                        .get(idx)
                        .copied()
                        .unwrap_or([idx as u8, idx as u8, idx as u8]);
                    rgb[dst] = r;
                    rgb[dst + 1] = g;
                    rgb[dst + 2] = b;
                }
                _ => {
                    return Err(Error::protocol(format!(
                        "unsupported BMP bit depth {bits}"
                    )))
                }
            }
        }
    }
    Ok((w, h, rgb))
}

fn read_bitfields_masks(info: &[u8], header_size: usize) -> (u32, u32, u32) {
    let off = if header_size >= 56 { 40 } else { header_size };
    if off + 12 <= info.len() {
        let r = u32::from_le_bytes(info[off..off + 4].try_into().unwrap());
        let g = u32::from_le_bytes(info[off + 4..off + 8].try_into().unwrap());
        let b = u32::from_le_bytes(info[off + 8..off + 12].try_into().unwrap());
        (r, g, b)
    } else {
        (0x00ff_0000, 0x0000_ff00, 0x0000_00ff)
    }
}

fn extract_mask(pix: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones();
    let raw = (pix & mask) >> shift;
    if bits >= 8 {
        (raw >> (bits - 8)) as u8
    } else {
        ((raw * 255) / ((1u32 << bits) - 1).max(1)) as u8
    }
}

pub fn jpeg_to_rgb(jpeg: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(jpeg));
    let pixels = decoder
        .decode()
        .map_err(|e| Error::protocol(format!("jpeg decode: {e}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| Error::protocol("jpeg decode produced no header"))?;
    let w = info.width as u32;
    let h = info.height as u32;
    let rgb = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => pixels,
        jpeg_decoder::PixelFormat::L8 => pixels
            .into_iter()
            .flat_map(|v| [v, v, v])
            .collect(),
        jpeg_decoder::PixelFormat::CMYK32 => {
            return Err(Error::protocol("CMYK JPEG is not supported"))
        }
        other => {
            return Err(Error::protocol(format!(
                "unsupported JPEG pixel format {other:?}"
            )))
        }
    };
    Ok((w, h, rgb))
}

fn threshold_rgb(rgb: &[u8]) -> Vec<u8> {
    rgb.chunks_exact(3)
        .flat_map(|p| {
            let y = (p[0] as u16 * 30 + p[1] as u16 * 59 + p[2] as u16 * 11) / 100;
            let v = if y < 128 { 0 } else { 255 };
            [v, v, v]
        })
        .collect()
}

pub fn rgb_to_tiff(rgb: &[u8], width: u32, height: u32, dpi: u32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        return Err(Error::protocol("TIFF dimensions out of range"));
    }
    let expected = width as usize * height as usize * 3;
    if rgb.len() < expected {
        return Err(Error::protocol("RGB buffer shorter than width×height"));
    }
    let strip = &rgb[..expected];
    // Little-endian TIFF, one uncompressed RGB strip, 12 IFD entries.
    let mut t = Vec::new();
    t.extend_from_slice(b"II*\0");
    let ifd_at = 8u32;
    t.extend_from_slice(&ifd_at.to_le_bytes());
    t.extend_from_slice(&12u16.to_le_bytes());
    let bits_at = 8 + 2 + 12 * 12 + 4;
    let res_at = bits_at + 6;
    let data_at = res_at + 16;
    fn entry(tag: u16, ty: u16, count: u32, value: u32) -> Vec<u8> {
        let mut e = Vec::with_capacity(12);
        e.extend_from_slice(&tag.to_le_bytes());
        e.extend_from_slice(&ty.to_le_bytes());
        e.extend_from_slice(&count.to_le_bytes());
        e.extend_from_slice(&value.to_le_bytes());
        e
    }
    // SHORT=3 LONG=4 RATIONAL=5
    t.extend_from_slice(&entry(256, 4, 1, width));
    t.extend_from_slice(&entry(257, 4, 1, height));
    t.extend_from_slice(&entry(258, 3, 3, bits_at));
    t.extend_from_slice(&entry(259, 3, 1, 1));
    t.extend_from_slice(&entry(262, 3, 1, 2));
    t.extend_from_slice(&entry(273, 4, 1, data_at));
    t.extend_from_slice(&entry(277, 3, 1, 3));
    t.extend_from_slice(&entry(278, 4, 1, height));
    t.extend_from_slice(&entry(279, 4, 1, strip.len() as u32));
    t.extend_from_slice(&entry(282, 5, 1, res_at));
    t.extend_from_slice(&entry(283, 5, 1, res_at + 8));
    t.extend_from_slice(&entry(296, 3, 1, 2));
    t.extend_from_slice(&0u32.to_le_bytes());
    t.extend_from_slice(&8u16.to_le_bytes());
    t.extend_from_slice(&8u16.to_le_bytes());
    t.extend_from_slice(&8u16.to_le_bytes());
    let d = dpi.max(1);
    t.extend_from_slice(&d.to_le_bytes());
    t.extend_from_slice(&1u32.to_le_bytes());
    t.extend_from_slice(&d.to_le_bytes());
    t.extend_from_slice(&1u32.to_le_bytes());
    t.extend_from_slice(strip);
    Ok(t)
}

pub fn gray_to_tiff(gray: &[u8], width: u32, height: u32, dpi: u32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        return Err(Error::protocol("TIFF dimensions out of range"));
    }
    let expected = width as usize * height as usize;
    if gray.len() < expected {
        return Err(Error::protocol("gray buffer shorter than width×height"));
    }
    let strip = &gray[..expected];
    let mut t = Vec::new();
    t.extend_from_slice(b"II*\0");
    let ifd_at = 8u32;
    t.extend_from_slice(&ifd_at.to_le_bytes());
    t.extend_from_slice(&12u16.to_le_bytes());
    let res_at = 8 + 2 + 12 * 12 + 4;
    let data_at = res_at + 16;
    fn entry(tag: u16, ty: u16, count: u32, value: u32) -> Vec<u8> {
        let mut e = Vec::with_capacity(12);
        e.extend_from_slice(&tag.to_le_bytes());
        e.extend_from_slice(&ty.to_le_bytes());
        e.extend_from_slice(&count.to_le_bytes());
        e.extend_from_slice(&value.to_le_bytes());
        e
    }
    t.extend_from_slice(&entry(256, 4, 1, width));
    t.extend_from_slice(&entry(257, 4, 1, height));
    t.extend_from_slice(&entry(258, 3, 1, 8));
    t.extend_from_slice(&entry(259, 3, 1, 1));
    t.extend_from_slice(&entry(262, 3, 1, 1)); // BlackIsZero
    t.extend_from_slice(&entry(273, 4, 1, data_at));
    t.extend_from_slice(&entry(277, 3, 1, 1));
    t.extend_from_slice(&entry(278, 4, 1, height));
    t.extend_from_slice(&entry(279, 4, 1, strip.len() as u32));
    t.extend_from_slice(&entry(282, 5, 1, res_at));
    t.extend_from_slice(&entry(283, 5, 1, res_at + 8));
    t.extend_from_slice(&entry(296, 3, 1, 2));
    t.extend_from_slice(&0u32.to_le_bytes());
    let d = dpi.max(1);
    t.extend_from_slice(&d.to_le_bytes());
    t.extend_from_slice(&1u32.to_le_bytes());
    t.extend_from_slice(&d.to_le_bytes());
    t.extend_from_slice(&1u32.to_le_bytes());
    t.extend_from_slice(strip);
    Ok(t)
}

pub fn gray_to_jpeg(gray: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || width > u16::MAX as u32 || height > u16::MAX as u32 {
        return Err(Error::protocol("JPEG dimensions out of range"));
    }
    let expected = width as usize * height as usize;
    if gray.len() < expected {
        return Err(Error::protocol("gray buffer shorter than width×height"));
    }
    let mut out = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut out, quality);
    encoder
        .encode(
            &gray[..expected],
            width as u16,
            height as u16,
            jpeg_encoder::ColorType::Luma,
        )
        .map_err(|e| Error::protocol(format!("jpeg encode: {e}")))?;
    Ok(out)
}

pub fn jpeg_to_tiff(jpeg: &[u8], dpi: u32) -> Result<Vec<u8>> {
    let (w, h, rgb) = jpeg_to_rgb(jpeg)?;
    if jpeg_is_gray(jpeg) {
        let gray: Vec<u8> = rgb.chunks_exact(3).map(|p| p[0]).collect();
        gray_to_tiff(&gray, w, h, dpi)
    } else {
        rgb_to_tiff(&rgb, w, h, dpi)
    }
}

pub fn bitfields_bgra_bmp(width: u32, height: u32, b: u8, g: u8, r: u8) -> Vec<u8> {
    let row = width as usize * 4;
    let pixel_bytes = row * height as usize;
    let off_bits = 14u32 + 40 + 12;
    let file_size = off_bits + pixel_bytes as u32;
    let mut out = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&off_bits.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(-(height as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&11811u32.to_le_bytes());
    out.extend_from_slice(&11811u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0x00ff_0000u32.to_le_bytes());
    out.extend_from_slice(&0x0000_ff00u32.to_le_bytes());
    out.extend_from_slice(&0x0000_00ffu32.to_le_bytes());
    for _ in 0..height as usize * width as usize {
        out.extend_from_slice(&[b, g, r, 0]);
    }
    out
}

pub fn apply_lineart_jpeg(jpeg: &[u8]) -> Result<Vec<u8>> {
    let (w, h, rgb) = jpeg_to_rgb(jpeg)?;
    let bw = threshold_rgb(&rgb);
    rgb_to_jpeg(&bw, w, h, 80)
}

fn jpeg_is_gray(bytes: &[u8]) -> bool {
    let mut i = 2;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xff {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if matches!(marker, 0xc0 | 0xc1 | 0xc2) {
            return bytes[i + 9] == 1;
        }
        if i + 4 > bytes.len() {
            break;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        i += 2 + len;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_jpeg_and_pdf_are_structurally_valid() {
        let jpg = synthetic_jpeg("source=Platen color=RGB24 dpi=300", ColorMode::Color);
        assert!(is_jpeg(&jpg));
        assert_eq!(jpeg_dimensions(&jpg), Some((8, 8)));
        assert_eq!(
            jpeg_comment(&jpg).as_deref(),
            Some("source=Platen color=RGB24 dpi=300")
        );
        let pdf = jpeg_to_pdf(&jpg).unwrap();
        assert!(is_pdf(&pdf));
        assert!(pdf.windows(b"/Type /Page".len()).any(|w| w == b"/Type /Page"));
    }

    #[test]
    fn bmp_roundtrip_to_jpeg_and_tiff() {
        let bmp = solid_bmp_bgra(2, 2, 0, 0, 255);
        assert!(is_bmp(&bmp));
        let (w, h, rgb) = decode_bmp_or_dib(&bmp).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(&rgb[0..3], &[255, 0, 0]);
        let jpeg = raster_to_jpeg(&bmp).unwrap();
        assert!(is_jpeg(&jpeg));
        let tiff = rgb_to_tiff(&rgb, w, h, 300).unwrap();
        assert!(is_tiff(&tiff));
    }

    #[test]
    fn bitfields_bmp_decodes_as_uncompressed_rgb() {
        let bmp = bitfields_bgra_bmp(2, 2, 0, 0, 255);
        assert_eq!(u32::from_le_bytes(bmp[30..34].try_into().unwrap()), 3);
        let (w, h, rgb) = decode_bmp_or_dib(&bmp).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(&rgb[0..3], &[255, 0, 0]);
    }

    #[test]
    fn gray_jpeg_becomes_photometric_gray_tiff() {
        let gray = vec![40u8, 80, 160, 200];
        let jpeg = gray_to_jpeg(&gray, 2, 2, 80).unwrap();
        assert!(is_jpeg(&jpeg));
        assert!(jpeg_is_gray(&jpeg));
        let tiff = jpeg_to_tiff(&jpeg, 300).unwrap();
        assert!(is_tiff(&tiff));
        // IFD starts at 8; 12 entries of 12 bytes. Tag 262 photometric at some entry.
        let mut photometric = None;
        let mut samples = None;
        let n = u16::from_le_bytes(tiff[8..10].try_into().unwrap()) as usize;
        for i in 0..n {
            let o = 10 + i * 12;
            let tag = u16::from_le_bytes(tiff[o..o + 2].try_into().unwrap());
            let val = u32::from_le_bytes(tiff[o + 8..o + 12].try_into().unwrap());
            if tag == 262 {
                photometric = Some(val);
            }
            if tag == 277 {
                samples = Some(val);
            }
        }
        assert_eq!(photometric, Some(1), "BlackIsZero gray, not RGB=2");
        assert_eq!(samples, Some(1), "one sample per pixel");
    }

    #[test]
    fn pdf_mediabox_uses_scan_dpi_not_raw_pixels() {
        let jpeg = rgb_to_jpeg(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0], 2, 2, 80).unwrap();
        let pdf = jpeg_to_pdf_at_dpi(&jpeg, 300).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        // 2px / 300dpi * 72 = 0.48 points
        assert!(
            text.contains("MediaBox [0 0 0.48 0.48]"),
            "MediaBox must be pixels/dpi×72, got {text}"
        );
    }

    fn protocol_msg(err: Error) -> String {
        match err {
            Error::Protocol(m) => m,
            other => panic!("expected Protocol error, got {other:?}"),
        }
    }

    /// Bottom-up BMP with an explicit header so each test can vary one field.
    fn bmp_with(bits: u16, compression: u32, width: i32, height: i32, palette: &[[u8; 4]], pixels: &[u8]) -> Vec<u8> {
        let off = 14 + 40 + palette.len() * 4;
        let mut out = Vec::new();
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((off + pixels.len()) as u32).to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&(off as u32).to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(&compression.to_le_bytes());
        out.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&(palette.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for p in palette {
            out.extend_from_slice(p);
        }
        out.extend_from_slice(pixels);
        out
    }

    #[test]
    fn jpeg_probes_tolerate_padding_restart_markers_and_missing_frames() {
        // Fill bytes and RST/EOI markers before the frame header are skipped.
        let mut jpg = vec![0xff, 0xd8, 0x00, 0x00, 0xff, 0xd0, 0xff, 0xd9];
        jpg.extend_from_slice(&synthetic_jpeg("c", ColorMode::Gray)[2..]);
        assert_eq!(jpeg_dimensions(&jpg), Some((8, 8)));
        let mut gray = vec![0xff, 0xd8, 0x00, 0x00];
        gray.extend_from_slice(&synthetic_jpeg("c", ColorMode::Gray)[2..]);
        assert!(jpeg_is_gray(&gray), "fill bytes before COM/SOF are skipped");
        // No SOF at all.
        let no_sof = [0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xd9];
        assert_eq!(jpeg_dimensions(&no_sof), None);
        assert!(!jpeg_is_gray(&no_sof));
        assert_eq!(jpeg_dimensions(&[0xff, 0xd8]), None);
        // An encoder JPEG has APP0/DQT/SOF but no COM marker.
        let enc = rgb_to_jpeg(&[9; 4 * 4 * 3], 4, 4, 80).unwrap();
        assert_eq!(jpeg_dimensions(&enc), Some((4, 4)));
        assert_eq!(jpeg_comment(&enc), None);
        assert!(!jpeg_is_gray(&enc));
        // COM after padding and a restart marker is still found.
        let mut padded = vec![0xff, 0xd8, 0x00, 0xff, 0xd9];
        padded.extend_from_slice(&synthetic_jpeg("late", ColorMode::Color)[2..]);
        assert_eq!(jpeg_comment(&padded).as_deref(), Some("late"));
        // Truncated COM length is not read past the end.
        assert_eq!(jpeg_comment(&[0xff, 0xd8, 0xff, 0xfe, 0x00, 0x40, b'x']), None);
        assert!(!is_jpeg(&[0xff, 0xd8, 0x00, 0x00]), "no EOI");
        assert!(!is_jpeg(&[0xff, 0xd8]), "too short");
        assert!(!is_pdf(b"%PDF-1.4 no trailer"));
    }

    #[test]
    fn pdf_wrapper_rejects_non_jpeg_and_tags_gray_images() {
        let msg = protocol_msg(jpeg_to_pdf(b"not a jpeg").unwrap_err());
        assert!(msg.contains("non-JPEG"), "{msg}");
        let gray = gray_to_jpeg(&[0, 64, 128, 255], 2, 2, 80).unwrap();
        let pdf = jpeg_to_pdf_at_dpi(&gray, 0).unwrap();
        assert!(is_pdf(&pdf));
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/ColorSpace /DeviceGray"), "{text}");
        // dpi 0 is clamped to 1 rather than dividing by zero: 2px -> 144pt.
        assert!(text.contains("MediaBox [0 0 144.00 144.00]"), "{text}");
    }

    #[test]
    fn encoders_reject_bad_geometry_and_short_buffers() {
        for (w, h) in [(0, 1), (1, 0), (70_000, 1)] {
            let m = protocol_msg(rgb_to_jpeg(&[0; 3], w, h, 80).unwrap_err());
            assert!(m.contains("out of range"), "{m}");
            let m = protocol_msg(gray_to_jpeg(&[0; 3], w, h, 80).unwrap_err());
            assert!(m.contains("out of range"), "{m}");
        }
        let m = protocol_msg(rgb_to_jpeg(&[0; 5], 2, 1, 80).unwrap_err());
        assert!(m.contains("shorter"), "{m}");
        let m = protocol_msg(gray_to_jpeg(&[0; 1], 2, 1, 80).unwrap_err());
        assert!(m.contains("shorter"), "{m}");
        let m = protocol_msg(rgb_to_tiff(&[0; 3], 0, 1, 300).unwrap_err());
        assert!(m.contains("out of range"), "{m}");
        let m = protocol_msg(rgb_to_tiff(&[0; 5], 2, 1, 300).unwrap_err());
        assert!(m.contains("shorter"), "{m}");
        let m = protocol_msg(gray_to_tiff(&[0; 1], 1, 0, 300).unwrap_err());
        assert!(m.contains("out of range"), "{m}");
        let m = protocol_msg(gray_to_tiff(&[0; 1], 2, 1, 300).unwrap_err());
        assert!(m.contains("shorter"), "{m}");
        let m = protocol_msg(jpeg_to_tiff(b"junk", 300).unwrap_err());
        assert!(m.contains("jpeg decode"), "{m}");
    }

    #[test]
    fn bare_dib_without_file_header_decodes() {
        let bmp = solid_bmp_bgra(3, 2, 10, 20, 30);
        let dib = &bmp[14..];
        assert!(!is_bmp(dib));
        assert!(is_dib(dib));
        let (w, h, rgb) = decode_bmp_or_dib(dib).unwrap();
        assert_eq!((w, h), (3, 2));
        assert_eq!(&rgb[0..3], &[30, 20, 10]);
        assert!(!is_dib(&[0; 39]));
        assert!(!is_dib(&[7; 64]), "unknown header size");
        let m = protocol_msg(decode_bmp_or_dib(b"GIF89a................................................").unwrap_err());
        assert!(m.contains("not a BMP/DIB"), "{m}");
    }

    #[test]
    fn bmp_decoder_reads_24bit_bottom_up_and_8bit_palette() {
        // 2x2, 24-bit, bottom-up: rows padded to 8 bytes. Bottom row first.
        let px24 = [
            0, 0, 255, 0, 255, 0, 0, 0, // bottom: red, green
            255, 0, 0, 255, 255, 255, 0, 0, // top: blue, white
        ];
        let bmp = bmp_with(24, 0, 2, 2, &[], &px24);
        let (w, h, rgb) = decode_bmp_or_dib(&bmp).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(rgb, [0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 0]);

        // 8-bit with a two-entry palette; index 5 falls back to gray 5.
        let palette = [[0, 0, 0, 0], [255, 128, 0, 0]];
        let px8 = [1, 0, 5, 0];
        let bmp = bmp_with(8, 0, 3, -1, &palette, &px8);
        let (_, _, rgb) = decode_bmp_or_dib(&bmp).unwrap();
        assert_eq!(rgb, [0, 128, 255, 0, 0, 0, 5, 5, 5]);

        // colors_used = 0 means a full 256-entry palette precedes the pixels;
        // a file that omits it is rejected rather than read as palette bytes.
        let bmp = bmp_with(8, 0, 1, 1, &[], &[0, 0, 0, 0]);
        let m = protocol_msg(decode_bmp_or_dib(&bmp).unwrap_err());
        assert!(m.contains("offset past end"), "{m}");
    }

    #[test]
    fn bmp_decoder_rejects_what_it_cannot_read() {
        let m = protocol_msg(decode_bmp_or_dib(&bmp_with(24, 0, 0, 1, &[], &[0; 4])).unwrap_err());
        assert!(m.contains("geometry"), "{m}");
        let mut planes = bmp_with(24, 0, 1, 1, &[], &[0; 4]);
        planes[26] = 2;
        let m = protocol_msg(decode_bmp_or_dib(&planes).unwrap_err());
        assert!(m.contains("geometry"), "{m}");
        let m = protocol_msg(decode_bmp_or_dib(&bmp_with(24, 1, 1, 1, &[], &[0; 4])).unwrap_err());
        assert!(m.contains("compressed"), "{m}");
        let m = protocol_msg(decode_bmp_or_dib(&bmp_with(16, 0, 1, 1, &[], &[0; 4])).unwrap_err());
        assert!(m.contains("bit depth 16"), "{m}");
        let m = protocol_msg(decode_bmp_or_dib(&bmp_with(24, 0, 4, 4, &[], &[0; 4])).unwrap_err());
        assert!(m.contains("row past end"), "{m}");
        let mut far = bmp_with(24, 0, 1, 1, &[], &[0; 4]);
        far[10..14].copy_from_slice(&9999u32.to_le_bytes());
        let m = protocol_msg(decode_bmp_or_dib(&far).unwrap_err());
        assert!(m.contains("offset past end"), "{m}");
        let truncated = {
            let mut d = solid_bmp_bgra(1, 1, 0, 0, 0)[14..54].to_vec();
            d.truncate(40);
            d
        };
        // A 40-byte DIB header with no pixels at all.
        let m = protocol_msg(decode_bmp_or_dib(&truncated).unwrap_err());
        assert!(m.contains("past end"), "{m}");
        let m = protocol_msg(parse_dib(&[0; 39], &[0; 39], 0).unwrap_err());
        assert!(m.contains("truncated DIB"), "{m}");
    }

    #[test]
    fn bitfields_masks_scale_narrow_channels_and_zero_masks() {
        // 32-bit BI_BITFIELDS with 5-bit red, 6-bit green, no blue channel.
        let mut bmp = bitfields_bgra_bmp(1, 1, 0, 0, 0);
        bmp[54..58].copy_from_slice(&0x0000_f800u32.to_le_bytes());
        bmp[58..62].copy_from_slice(&0x0000_07e0u32.to_le_bytes());
        bmp[62..66].copy_from_slice(&0u32.to_le_bytes());
        bmp[66..70].copy_from_slice(&0x0000_ffffu32.to_le_bytes());
        let (_, _, rgb) = decode_bmp_or_dib(&bmp).unwrap();
        assert_eq!(rgb, [255, 255, 0]);
        assert_eq!(extract_mask(0x10, 0x10), 255, "1-bit channel");
        assert_eq!(read_bitfields_masks(&[0; 40], 40), (0x00ff_0000, 0x0000_ff00, 0x0000_00ff));
    }

    #[test]
    fn lineart_thresholds_to_pure_black_and_white() {
        let rgb = [10, 10, 10, 240, 240, 240, 200, 30, 30, 30, 200, 30];
        let jpeg = rgb_to_jpeg(&rgb, 2, 2, 95).unwrap();
        let bw = apply_lineart_jpeg(&jpeg).unwrap();
        let (w, h, px) = jpeg_to_rgb(&bw).unwrap();
        assert_eq!((w, h), (2, 2));
        // Mostly saturated after re-encoding: every sample near 0 or 255.
        assert!(px.iter().all(|&v| v < 64 || v > 192), "{px:?}");
        assert!(px[0] < 64 && px[3] > 192, "{px:?}");
        assert!(apply_lineart_jpeg(b"junk").is_err());
    }

    #[test]
    fn jpeg_decode_reports_cmyk_and_garbage() {
        let mut cmyk = Vec::new();
        jpeg_encoder::Encoder::new(&mut cmyk, 80)
            .encode(&[0u8; 2 * 2 * 4], 2, 2, jpeg_encoder::ColorType::Cmyk)
            .unwrap();
        let m = protocol_msg(jpeg_to_rgb(&cmyk).unwrap_err());
        assert!(m.contains("CMYK"), "{m}");
        let m = protocol_msg(jpeg_to_rgb(b"\xff\xd8junk").unwrap_err());
        assert!(m.contains("jpeg decode"), "{m}");
        let (w, h, rgb) = jpeg_to_rgb(&gray_to_jpeg(&[128; 4], 2, 2, 90).unwrap()).unwrap();
        assert_eq!((w, h, rgb.len()), (2, 2, 12), "gray expands to RGB");
    }

    #[test]
    fn live_wsd_mtom_bmp_decodes_without_pixel_dumps() {
        let raw = include_bytes!("../fixtures/live/wsd-RetrieveImage.mtom");
        let bmp = crate::wsd::extract_image(raw).expect("live WSD MTOM");
        assert!(is_bmp(&bmp) || is_dib(&bmp));
        let (w, h, rgb) = decode_bmp_or_dib(&bmp).expect("shipped BMP decoder");
        assert!(w > 0 && h > 0, "live WSD BMP {w}x{h}");
        assert_eq!(rgb.len(), w as usize * h as usize * 3);
    }
}
