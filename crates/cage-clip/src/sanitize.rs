//! Reduces a PNG to the picture itself. Programs put captions, file paths,
//! prompts and camera data into PNG metadata; the sandbox gets none of it.

use crate::ClipError;

const SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";

/// Everything a viewer needs to show the picture with the right colours and size.
const KEEP: [[u8; 4]; 12] = [
    *b"IHDR", *b"PLTE", *b"IDAT", *b"IEND", *b"tRNS", *b"gAMA", *b"cHRM", *b"sRGB", *b"iCCP", *b"sBIT", *b"pHYs",
    *b"cICP",
];

/// Copies the kept chunks byte for byte; nothing is decoded or encoded again.
pub fn sanitize(png: &[u8]) -> Result<Vec<u8>, ClipError> {
    strip(png).ok_or_else(|| ClipError::Unavailable("it contains a corrupted PNG".into()))
}

fn strip(png: &[u8]) -> Option<Vec<u8>> {
    let mut rest = png.strip_prefix(&SIGNATURE)?;
    let mut out = Vec::with_capacity(png.len());
    out.extend(SIGNATURE);
    let mut has_pixels = false;
    loop {
        let len = usize::try_from(u32::from_be_bytes(*rest.first_chunk()?)).ok()?;
        // Length, type and CRC take 4 bytes each.
        let (chunk, next) = rest.split_at_checked(len.checked_add(12)?)?;
        let kind = *chunk[4..].first_chunk()?;

        let is_first = out.len() == SIGNATURE.len();
        if is_first != (kind == *b"IHDR") {
            return None;
        }
        if KEEP.contains(&kind) {
            out.extend(chunk);
        }
        match &kind {
            b"IHDR" if len != 13 => return None,
            b"IDAT" => has_pixels = true,
            // Anything after the end marker is not part of the picture.
            b"IEND" => return (len == 0 && has_pixels).then_some(out),
            _ => {}
        }
        rest = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(prepare: impl FnOnce(&mut png::Encoder<&mut Vec<u8>>)) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, 3, 2);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_palette(vec![1, 2, 3, 4, 5, 6]);
        prepare(&mut encoder);
        encoder.write_header().unwrap().write_image_data(&[0, 1, 1, 0, 1, 0]).unwrap();
        out
    }

    /// The sanitiser does not verify CRCs, so a made-up one is enough.
    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [&(data.len() as u32).to_be_bytes()[..], kind, data, b"crc!"].concat()
    }

    fn kinds(png: &[u8]) -> Vec<String> {
        let mut rest = &png[8..];
        let mut out = Vec::new();
        while !rest.is_empty() {
            let len = u32::from_be_bytes(*rest.first_chunk().unwrap()) as usize;
            out.push(String::from_utf8(rest[4..8].to_vec()).unwrap());
            rest = &rest[len + 12..];
        }
        out
    }

    fn pixels(png: &[u8]) -> Vec<u8> {
        let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        let mut out = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut out).unwrap();
        out
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn drops_every_kind_of_metadata() {
        let clean = picture(|_| {});
        let with_text = picture(|e| {
            e.add_text_chunk("Comment".into(), "secret one".into()).unwrap();
            e.add_ztxt_chunk("Description".into(), "secret two".into()).unwrap();
            e.add_itxt_chunk("XML:com.adobe.xmp".into(), "secret three".into()).unwrap();
        });
        assert!(contains(&with_text, b"secret one") && contains(&with_text, b"iTXt"));
        // 8 bytes of signature and 25 of IHDR come first.
        let (head, tail) = with_text.split_at(33);
        let extra = [chunk(b"eXIf", b"secret"), chunk(b"tIME", b"secret!"), chunk(b"prVt", b"secret")].concat();
        let dirty = [head, &extra, tail].concat();

        let result = sanitize(&dirty).unwrap();
        assert_eq!(result, clean);
        assert_eq!(pixels(&result), pixels(&dirty));
    }

    #[test]
    fn keeps_what_affects_the_look() {
        let png = picture(|e| {
            e.set_trns(vec![0, 128]);
            e.set_source_gamma(png::ScaledFloat::new(0.45455));
            e.set_pixel_dims(Some(png::PixelDimensions { xppu: 5669, yppu: 5669, unit: png::Unit::Meter }));
        });
        assert_eq!(sanitize(&png).unwrap(), png);
        assert_eq!(kinds(&png), ["IHDR", "pHYs", "gAMA", "PLTE", "tRNS", "IDAT", "IEND"]);
    }

    #[test]
    fn drops_data_after_the_end() {
        let png = picture(|_| {});
        let padded = [&png[..], b"\0\0\0 text after the picture"].concat();
        assert_eq!(sanitize(&padded).unwrap(), png);
    }

    #[test]
    fn every_truncation_is_an_error() {
        let png = picture(|e| e.add_text_chunk("Comment".into(), "text".into()).unwrap());
        for len in 0..png.len() {
            assert!(sanitize(&png[..len]).is_err(), "{len} of {} bytes", png.len());
        }
    }

    #[test]
    fn broken_structure_is_an_error() {
        let png = picture(|_| {});
        let (head, tail) = png.split_at(33);
        let (signature, ihdr) = head.split_at(8);
        let iend = &png[png.len() - 12..];
        let cases: [(&str, Vec<u8>); 7] = [
            ("not a PNG", b"GIF89a, definitely not a PNG file".to_vec()),
            ("no IHDR", [signature, tail].concat()),
            ("two IHDR", [head, ihdr, tail].concat()),
            ("short IHDR", [signature, &chunk(b"IHDR", &[0; 5]), tail].concat()),
            ("no pixels", [head, iend].concat()),
            ("IEND with data", [&png[..png.len() - 12], &chunk(b"IEND", b"text")].concat()),
            ("huge length", [head, &[0xff; 4], &tail[4..]].concat()),
        ];
        for (name, data) in cases {
            assert!(sanitize(&data).is_err(), "{name}");
        }
    }

    #[test]
    fn corrupted_bytes_never_panic() {
        let png = picture(|e| e.add_text_chunk("Comment".into(), "text".into()).unwrap());
        for i in 0..png.len() {
            for value in [0x00, 0x01, 0x7f, 0x80, 0xff] {
                let mut bad = png.clone();
                bad[i] = value;
                let _ = sanitize(&bad);
            }
        }
    }
}
