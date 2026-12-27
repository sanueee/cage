//! One editor per section, shared by `init` and `configure`. Every editor
//! starts from the current values and changes the draft only with complete
//! answers. It returns `false` when the user left it with Esc.

mod folders;
mod proxy;
mod reputation;
mod routing;
mod tools;

pub use folders::edit as folders;
pub use proxy::edit as proxy;
pub use reputation::edit as reputation;
pub use routing::{edit as routing, first_run as routing_first_run};
pub use tools::edit as tools;
