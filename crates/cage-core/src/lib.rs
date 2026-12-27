//! Shared, I/O-light building blocks of cage: the declarative config, the
//! routing engine, the SSRF filter, proxy parsing and secret handling.
//!
//! Nothing in this crate talks to the network or to Docker.

pub mod config;
pub mod paths;
pub mod proxy;
pub mod routing;
pub mod secret;
pub mod ssrf;
pub mod state;
pub mod store;
pub mod target;
pub mod validate;

pub use config::Config;
pub use paths::{Paths, ProfileName};
pub use proxy::ProxyEndpoint;
pub use routing::{Route, Router};
pub use secret::{Secret, SecretRef};
pub use target::{Host, Target};
