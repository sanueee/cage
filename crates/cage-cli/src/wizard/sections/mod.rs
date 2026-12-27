//! One editor per section, shared by `init` and `configure`. Every editor
//! starts from the current values and changes the draft only with complete
//! answers. The ones used as wizard steps return `false` when left with Esc.

mod agents;
mod folders;
mod image;
mod limits;
mod proxy;
mod reputation;
mod routing;
mod settings;
mod tools;

use cage_core::Config;

use super::{Wizard, summary::Section};

pub use limits::for_this_machine;
pub use routing::first_run as routing_first_run;
pub use settings::container_first_run;

pub fn edit(section: Section, cfg: &mut Config, wiz: &mut Wizard) -> anyhow::Result<bool> {
    match section {
        Section::Folders => return folders::edit(cfg, wiz),
        Section::Tools => return tools::edit(cfg),
        Section::Proxy => return proxy::edit(cfg, wiz),
        Section::Routing => return routing::edit(cfg),
        Section::Reputation => return reputation::edit(cfg, wiz),
        Section::Limits => return limits::edit(cfg),
        Section::Container => settings::container(cfg)?,
        Section::Network => settings::network(cfg)?,
        Section::Clipboard => settings::clipboard(cfg)?,
        Section::Security => settings::security(cfg)?,
        Section::Agents => agents::edit(cfg)?,
        Section::Git => settings::git(cfg)?,
        Section::Image => image::edit(cfg)?,
    }
    Ok(true)
}
