//! One editor per section, shared by `init` and `configure`. Every editor
//! starts from the current values and changes the draft only with complete
//! answers. It returns `false` when the user left it with Esc.

mod folders;
mod tools;

pub use folders::edit as folders;
pub use tools::edit as tools;
