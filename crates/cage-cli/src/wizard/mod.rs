//! Building blocks of `cage init` and `cage configure`: pure logic that can be
//! tested, and thin section editors that only ask questions.

use cage_core::{
    Config, Paths, ProfileName,
    validate::{Severity, validate_static},
};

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

/// Applies `change` to a copy and asks the shared rules about `key`, so that a
/// prompt never accepts what saving would refuse.
pub fn check_draft(cfg: &Config, key: &str, change: impl FnOnce(&mut Config)) -> Result<(), String> {
    let mut draft = cfg.clone();
    change(&mut draft);
    let error = validate_static(&draft).into_iter().find(|i| i.severity == Severity::Error && i.key == key);
    error.map_or(Ok(()), |i| Err(i.message))
}
