//! `cage`: run CLI tools and AI agents in an isolated Linux sandbox.

mod commands;
mod keys;
mod live;
mod pick;
mod preflight;
mod session;
mod signals;
mod ui;
mod wizard;

use std::process::ExitCode;

use anyhow::Context;
use cage_core::{Config, Paths, ProfileName, store};
use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "cage", version, about = "Изолированная Linux-песочница для CLI-инструментов и AI-агентов")]
#[command(propagate_version = true, arg_required_else_help = true)]
struct Cli {
    /// Профиль конфигурации (по умолчанию выбранный через `cage profile use`)
    #[arg(short, long, global = true, value_name = "ИМЯ")]
    profile: Option<ProfileName>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Создать профиль с помощью пошагового мастера
    Init(InitArgs),
    /// Изменить любой раздел профиля через меню
    Configure,
    /// Сгенерировать Dockerfile и compose.yaml и собрать образ
    Build(BuildArgs),
    /// Проверить прокси, поднять мосты и открыть сессию в контейнере
    Start(StartArgs),
    /// Открыть ещё один терминал в работающем контейнере
    Attach(AttachArgs),
    /// Показать журнал сетевого моста
    Logs(LogsArgs),
    /// Проверить Docker, конфиг, права, порты и прокси
    Doctor,
    /// Управление профилями
    #[command(subcommand)]
    Profile(ProfileCommand),
}

#[derive(Args, Default)]
pub struct InitArgs {
    /// Заменить существующий профиль
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Default)]
pub struct BuildArgs {
    /// Собрать без кеша слоёв
    #[arg(long)]
    pub no_cache: bool,
    /// Только сгенерировать файлы и показать, где они лежат
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Default)]
pub struct StartArgs {
    /// Опросить весь список прокси и выбрать вручную
    #[arg(short, long)]
    pub check: bool,
    /// Команда вместо оболочки, например: cage start -- claude
    #[arg(last = true, value_name = "КОМАНДА")]
    pub command: Vec<String>,
}

#[derive(Args, Default)]
pub struct AttachArgs {
    /// Команда вместо оболочки
    #[arg(last = true, value_name = "КОМАНДА")]
    pub command: Vec<String>,
}

#[derive(Args, Default)]
pub struct LogsArgs {
    /// Следить за новыми событиями
    #[arg(short, long)]
    pub follow: bool,
    /// Сколько последних событий показать
    #[arg(short = 'n', long, default_value_t = 50, value_name = "N")]
    pub lines: usize,
    /// Живая панель: активные соединения, трафик и ошибки
    #[arg(long, conflicts_with_all = ["follow", "json"])]
    pub live: bool,
    /// Только отказы и ошибки
    #[arg(long)]
    pub failed: bool,
    /// Исходные JSON-строки
    #[arg(long)]
    pub json: bool,
}

#[derive(Subcommand)]
pub enum ProfileCommand {
    /// Список профилей
    List,
    /// Сделать профиль используемым по умолчанию
    Use { name: ProfileName },
    /// Удалить профиль; том с домашней папкой удаляется только с подтверждением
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
                anyhow::bail!("профиля `{0}` ещё нет, создай его: cage init --profile {0}", self.profile)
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
            ui::fail(format!("не удалось запустить cage: {e}"));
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
    let paths = Paths::discover().context("не удалось определить домашнюю папку")?;
    let profile = match cli.profile {
        Some(p) => p,
        None => match store::Settings::load(&paths)?.default_profile {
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
