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
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "cage", version, about = "Isolated Linux sandbox for CLI tools and AI agents")]
#[command(propagate_version = true)]
struct Cli {
    /// Configuration profile (default: the one chosen with `cage profile use`)
    #[arg(short, long, global = true, value_name = "NAME")]
    profile: Option<ProfileName>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Create a profile with the step-by-step wizard
    Init(InitArgs),
    /// Change any section of the profile through a menu
    Configure,
    /// Generate the Dockerfile and compose.yaml and build the image
    Build(BuildArgs),
    /// Check the proxy and open a session in the container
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

/// `Cli::parse()` with the colours of the program, which are known only at run
/// time and cannot be written into the attributes above.
fn parse() -> Cli {
    let mut command = Cli::command().styles(ui::help_styles());
    let matches = command.get_matches_mut();
    Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.format(&mut command).exit())
}

/// Comes before everything that prints, help included. Settings that cannot be
/// read are reported by the commands that need them.
fn choose_theme() {
    let saved = Paths::discover().and_then(|p| store::Settings::load(&p).ok()).and_then(|s| s.theme);
    if let Some(problem) = theme::activate(saved.as_deref()) {
        ui::warn(problem);
    }
}

fn main() -> ExitCode {
    choose_theme();
    let cli = parse();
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
    let profile = match cli.profile {
        Some(p) => p,
        None => match store::Settings::load(&paths)?.default_profile {
            Some(p) => p.parse().context("settings.toml: default_profile")?,
            None => ProfileName::default(),
        },
    };
    let app = App { paths, profile };
    match cli.command {
        None => commands::welcome::run(&app),
        Some(Command::Init(a)) => commands::init::run(&app, a).await,
        Some(Command::Configure) => commands::configure::run(&app).await,
        Some(Command::Build(a)) => commands::build::run(&app, a).await,
        Some(Command::Start(a)) => commands::start::run(&app, a).await,
        Some(Command::Attach(a)) => commands::attach::run(&app, a).await,
        Some(Command::Logs(a)) => commands::logs::run(&app, a).await,
        Some(Command::Doctor) => commands::doctor::run(&app).await,
        Some(Command::Profile(c)) => commands::profile::run(&app, c).await,
        Some(Command::Theme { name }) => commands::theme::run(&app.paths, name.as_deref()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn only_the_top_level_works_without_a_command() {
        for args in [&["cage"][..], &["cage", "--profile", "work"]] {
            assert!(Cli::try_parse_from(args).unwrap().command.is_none(), "{args:?}");
        }
        assert!(Cli::try_parse_from(["cage", "profile"]).is_err());
    }
}
