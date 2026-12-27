//! Building blocks of `cage init` and `cage configure`: pure logic that can be
//! tested, and thin section editors that only ask questions.

use cage_core::{Paths, ProfileName};

pub mod paths;
pub mod presets;
pub mod prompt;
pub mod secrets;
pub mod sections;
pub mod summary;
pub mod text;

/// Everything an editor needs besides the draft of the config.
pub struct Wizard<'a> {
    pub paths: &'a Paths,
    pub profile: &'a ProfileName,
    pub pending: secrets::Pending,
}
