//! `cage`: run CLI tools and AI agents in an isolated Linux sandbox.

mod commands;
mod keys;
mod live;
mod pick;
mod preflight;
mod session;
mod signals;
mod theme;
mod ui;
mod wizard;

use std::process::ExitCode;

use anyhow::Context;
use cage_core::{Config, Paths, ProfileName, store};
use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "cage", version, about = "Isolated Linux sandbox for CLI tools and AI agents")]
#[command(propagate_version = true, arg_required_else_help = true)]
struct Cli {
    /// Configuration profile (default: the one chosen with `cage profile use`)
    #[arg(short, long, global = true, value_name = "NAME")]
    profile: Option<ProfileName>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a profile with the step-by-step wizard
    Init(InitArgs),
    /// Change any section of the profile through a menu
    Configure,
    /// Generate the Dockerfile and compose.yaml and build the image
    Build(BuildArgs),
    /// Check the proxy, start the bridges and open a session in the container
    Start(StartArgs),
    /// Open one more terminal in the running container
    Attach(AttachArgs),
    /// Show the log of the network bridge
    Logs(LogsArgs),
    /// Check Docker, the config, permissions, ports and the proxy
    Doctor,
    /// Manage profiles
    #[command(subcommand)]
    Profile(ProfileCommand),
    /// Show the colour themes or choose one
    Theme {
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(theme::THEMES.map(|t| t.name)))]
        name: Option<String>,
    },
}

#[derive(Args, Default)]
pub struct InitArgs {
    /// Replace an existing profile
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Default)]
pub struct BuildArgs {
    /// Build without the layer cache
    #[arg(long)]
    pub no_cache: bool,
    /// Only generate the files and show where they are
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Default)]
pub struct StartArgs {
    /// Check the whole proxy list and choose by hand
    #[arg(short, long)]
    pub check: bool,
    /// Command to run instead of the shell, for example: cage start -- claude
    #[arg(last = true, value_name = "COMMAND")]
    pub command: Vec<String>,
}

#[derive(Args, Default)]
pub struct AttachArgs {
    /// Command to run instead of the shell
    #[arg(last = true, value_name = "COMMAND")]
    pub command: Vec<String>,
}

#[derive(Args, Default)]
pub struct LogsArgs {
    /// Follow new events
    #[arg(short, long)]
    pub follow: bool,
    /// How many recent events to show
    #[arg(short = 'n', long, default_value_t = 50, value_name = "N")]
    pub lines: usize,
    /// Live dashboard: active connections, traffic and errors
    #[arg(long, conflicts_with_all = ["follow", "json"])]
    pub live: bool,
    /// Only failures
    #[arg(long)]
    pub failed: bool,
    /// Raw JSON lines
    #[arg(long)]
    pub json: bool,
}

#[derive(Subcommand)]
pub enum ProfileCommand {
    /// List profiles
    List,
    /// Make a profile the default one
    Use { name: ProfileName },
    /// Remove a profile; the volume with the home folder is deleted only after a confirmation
    Remove { name: ProfileName },
}

/// What every command needs.
pub struct App {
    pub paths: Paths,
    pub profile: ProfileName,
}

impl App {
    /// Loads the active profile with a hint when it does not exist yet.
    pub fn load(&self) -> anyhow::Result<Config> {
        match store::load(&self.paths.profile_file(&self.profile)) {
            Err(store::StoreError::NotFound(_)) => {
                anyhow::bail!("profile `{0}` does not exist yet, create it: cage init --profile {0}", self.profile)
            }
            other => Ok(other?),
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            ui::fail(format!("failed to start cage: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let code = runtime.block_on(run(cli)).unwrap_or_else(|e| {
        ui::fail(format!("{e:#}"));
        ExitCode::FAILURE
    });
    // Dropping the runtime would wait for a clipboard call the OS is stuck in.
    runtime.shutdown_timeout(std::time::Duration::from_millis(500));
    code
}

async fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let paths = Paths::discover().context("failed to find the home folder")?;
    let settings = store::Settings::load(&paths)?;
    if let Some(problem) = theme::activate(settings.theme.as_deref()) {
        ui::warn(problem);
    }
    let profile = match cli.profile {
        Some(p) => p,
        None => match settings.default_profile {
            Some(p) => p.parse().context("settings.toml: default_profile")?,
            None => ProfileName::default(),
        },
    };
    let app = App { paths, profile };
    match cli.command {
        Command::Init(a) => commands::init::run(&app, a).await,
        Command::Configure => commands::configure::run(&app).await,
        Command::Build(a) => commands::build::run(&app, a).await,
        Command::Start(a) => commands::start::run(&app, a).await,
        Command::Attach(a) => commands::attach::run(&app, a).await,
        Command::Logs(a) => commands::logs::run(&app, a).await,
        Command::Doctor => commands::doctor::run(&app).await,
        Command::Profile(c) => commands::profile::run(&app, c).await,
        Command::Theme { name } => commands::theme::run(&app.paths, name.as_deref()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_definition_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
