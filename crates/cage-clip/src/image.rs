//! Clipboard access for macOS and Windows.

use crate::{ClipError, HostClipboard, ImageSource};

impl ImageSource for HostClipboard {
    fn read_png(&self, max_mb: u32) -> Result<Option<Vec<u8>>, ClipError> {
        native::read_png(max_mb)
    }

    fn has_image(&self) -> Result<bool, ClipError> {
        native::has_image()
    }
}

#[cfg(target_os = "macos")]
mod native {
    use objc2::rc::{Retained, autoreleasepool};
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::{NSArray, NSString};

    use super::{check_bitmap, check_size, convert, unavailable};
    use crate::ClipError;

    const PNG: &str = "public.png";
    /// The only other format `arboard` decodes.
    const TIFF: &str = "public.tiff";

    // Threads of the tokio pool have no autorelease pool of their own; without
    // one every picture read here would stay in memory until the thread exits.

    pub fn has_image() -> Result<bool, ClipError> {
        autoreleasepool(|_| {
            let types = NSArray::from_retained_slice(&[NSString::from_str(PNG), NSString::from_str(TIFF)]);
            Ok(pasteboard()?.availableTypeFromArray(&types).is_some())
        })
    }

    pub fn read_png(max_mb: u32) -> Result<Option<Vec<u8>>, ClipError> {
        autoreleasepool(|_| {
            let pasteboard = pasteboard()?;
            if let Some(png) = pasteboard.dataForType(&NSString::from_str(PNG)) {
                check_size(png.len(), max_mb)?;
                return Ok(Some(png.to_vec()));
            }
            let Some(tiff) = pasteboard.dataForType(&NSString::from_str(TIFF)) else { return Ok(None) };
            check_bitmap(tiff.len(), max_mb)?;
            convert(max_mb)
        })
    }

    /// `generalPasteboard` panics where macOS provides none, for example in a
    /// session without a graphical login. `arboard` reports that as an error.
    fn pasteboard() -> Result<Retained<NSPasteboard>, ClipError> {
        arboard::Clipboard::new().map_err(|_| unavailable("this macOS session has no clipboard"))?;
        Ok(NSPasteboard::generalPasteboard())
    }
}

#[cfg(windows)]
mod native {
    use std::num::{NonZeroU32, NonZeroUsize};

    use clipboard_win::{Clipboard, ErrorCode, formats::CF_DIBV5, is_format_avail, raw, register_format};

    use super::{check_bitmap, check_size, convert, unavailable};
    use crate::ClipError;

    /// Other programs hold the clipboard for a few milliseconds at a time.
    /// The library waits 5 ms after every failed attempt.
    const OPEN_ATTEMPTS: usize = 20;

    pub fn has_image() -> Result<bool, ClipError> {
        Ok(is_format_avail(png_format()?) || is_format_avail(CF_DIBV5))
    }

    pub fn read_png(max_mb: u32) -> Result<Option<Vec<u8>>, ClipError> {
        let png = png_format()?;
        let open = Clipboard::new_attempts(OPEN_ATTEMPTS).map_err(|e| failure("another program is using it", e))?;
        if is_format_avail(png) {
            check_size(size(png), max_mb)?;
            let mut out = Vec::new();
            raw::get_vec(png, &mut out).map_err(|e| failure("failed to read the PNG", e))?;
            return Ok(Some(out));
        }
        // Windows derives this format from CF_DIB and CF_BITMAP on demand.
        if !is_format_avail(CF_DIBV5) {
            return Ok(None);
        }
        check_bitmap(size(CF_DIBV5), max_mb)?;
        // `arboard` opens the clipboard itself, and only one owner is allowed.
        drop(open);
        convert(max_mb)
    }

    /// Programs publish PNG under this name; the call returns its number.
    fn png_format() -> Result<u32, ClipError> {
        register_format("PNG")
            .map(NonZeroU32::get)
            .ok_or_else(|| unavailable("Windows did not register the PNG format"))
    }

    fn size(format: u32) -> usize {
        raw::size(format).map_or(0, NonZeroUsize::get)
    }

    fn failure(what: &str, error: ErrorCode) -> ClipError {
        ClipError::Unavailable(format!("{what} (Windows error code {})", error.raw_code()))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod native {
    use crate::ClipError;

    pub fn has_image() -> Result<bool, ClipError> {
        Err(ClipError::Unsupported)
    }

    pub fn read_png(_max_mb: u32) -> Result<Option<Vec<u8>>, ClipError> {
        Err(ClipError::Unsupported)
    }
}

/// The slow path: decodes the bitmap the clipboard has and encodes it as PNG.
#[cfg(any(target_os = "macos", windows))]
fn convert(max_mb: u32) -> Result<Option<Vec<u8>>, ClipError> {
    match arboard::Clipboard::new().and_then(|mut c| c.get_image()) {
        Ok(image) => encode(image.width, image.height, &image.bytes, max_mb).map(Some),
        // The clipboard changed after the format check.
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(arboard::Error::ClipboardOccupied) => Err(unavailable("another program is using it")),
        Err(_) => Err(unavailable("failed to read the image format")),
    }
}

#[cfg(any(target_os = "macos", windows, test))]
fn encode(width: usize, height: usize, rgba: &[u8], max_mb: u32) -> Result<Vec<u8>, ClipError> {
    let bytes = width.checked_mul(height).and_then(|n| n.checked_mul(4)).ok_or(ClipError::TooLarge(max_mb))?;
    check_bitmap(bytes, max_mb)?;
    let png = try_encode(width, height, rgba).map_err(|_| unavailable("failed to convert the image to PNG"))?;
    check_size(png.len(), max_mb)?;
    Ok(png)
}

#[cfg(any(target_os = "macos", windows, test))]
fn try_encode(width: usize, height: usize, rgba: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width.try_into()?, height.try_into()?);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgba)?;
    writer.finish()?;
    Ok(out)
}

#[cfg(any(target_os = "macos", windows, test))]
fn check_size(bytes: usize, max_mb: u32) -> Result<(), ClipError> {
    if bytes as u64 > u64::from(max_mb) << 20 { Err(ClipError::TooLarge(max_mb)) } else { Ok(()) }
}

/// Uncompressed pictures are much larger than the PNG they become, so they get
/// a limit of their own: 256 MB is enough for an 8K screen.
#[cfg(any(target_os = "macos", windows, test))]
fn check_bitmap(bytes: usize, max_mb: u32) -> Result<(), ClipError> {
    if bytes > 256 << 20 { Err(ClipError::TooLarge(max_mb)) } else { Ok(()) }
}

#[cfg(any(target_os = "macos", windows, test))]
fn unavailable(reason: &str) -> ClipError {
    ClipError::Unavailable(reason.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_pixels_without_loss() {
        let rgba: Vec<u8> = (0..5 * 3 * 4).collect();
        let png = encode(5, 3, &rgba, 1).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(&png)).read_info().unwrap();
        let mut out = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut out).unwrap();
        assert_eq!((info.width, info.height, info.color_type), (5, 3, png::ColorType::Rgba));
        assert_eq!(out, rgba);
    }

    #[test]
    fn size_is_checked_before_encoding() {
        // The pixel buffer is empty, so reaching the encoder would give another error.
        for (width, height) in [(1 << 13, (1 << 13) + 1), (usize::MAX, 2), (usize::MAX / 2, 2)] {
            assert!(matches!(encode(width, height, &[], 1), Err(ClipError::TooLarge(1))), "{width}x{height}");
        }
    }

    #[test]
    fn a_large_bitmap_may_become_a_small_png() {
        let rgba = vec![0; 1024 * 1024 * 4];
        assert!(encode(1024, 1024, &rgba, 1).is_ok());
    }

    #[test]
    fn inconsistent_pixels_are_an_error() {
        for (width, height, len) in [(0, 0, 0), (0, 5, 0), (2, 2, 15), (2, 2, 17)] {
            assert!(matches!(encode(width, height, &vec![0; len], 1), Err(ClipError::Unavailable(_))));
        }
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn other_systems_are_unsupported() {
        assert!(matches!(HostClipboard.has_image(), Err(ClipError::Unsupported)));
        assert!(matches!(HostClipboard.read_png(1), Err(ClipError::Unsupported)));
    }
}
