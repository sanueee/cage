//! `cage attach`: one more terminal in a running sandbox.

use std::process::ExitCode;

use crate::{App, AttachArgs};

pub async fn run(_app: &App, _args: AttachArgs) -> anyhow::Result<ExitCode> {
    todo!()
}
