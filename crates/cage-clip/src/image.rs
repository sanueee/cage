//! Clipboard access for macOS and Windows.

use crate::{ClipError, HostClipboard, ImageSource};

impl ImageSource for HostClipboard {
    fn read_png(&self, _max_mb: u32) -> Result<Option<Vec<u8>>, ClipError> {
        todo!()
    }

    fn has_image(&self) -> Result<bool, ClipError> {
        todo!()
    }
}
