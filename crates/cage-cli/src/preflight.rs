//! Steps shared by `build`, `start` and `doctor`: a checked config, generated
//! artefacts and the state of the image.

use anyhow::bail;
use cage_core::{
    Config,
    validate::{self, Issue, Severity},
};
use cage_docker::{Artifacts, Docker, EngineInfo, HostIds};

use crate::{App, ui};

/// Loads the profile, prints every issue and stops when there are errors.
pub fn checked_config(app: &App) -> anyhow::Result<Config> {
    let cfg = app.load()?;
    let issues = validate::validate(&cfg, &app.paths);
    print_issues(&issues);
    if validate::has_errors(&issues) {
        bail!("исправь профиль `{0}`: cage configure --profile {0}", app.profile);
    }
    Ok(cfg)
}

pub fn print_issues(issues: &[Issue]) {
    for i in issues {
        match i.severity {
            Severity::Error => ui::fail(i),
            Severity::Warning => ui::warn(i),
        }
    }
}

/// Renders the build context and stores it in the profile's state directory.
pub fn write_artifacts(app: &App, cfg: &Config) -> anyhow::Result<Artifacts> {
    let artifacts = cage_docker::render(&app.profile, cfg, host_ids())?;
    artifacts.write_to(&app.paths.build_dir(&app.profile))?;
    Ok(artifacts)
}

/// Docker Desktop and OrbStack map file ownership, native Linux does not:
/// there the container user must have the ids of the person running cage.
pub fn host_ids() -> HostIds {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(me) = std::fs::metadata("/proc/self")
            && me.uid() != 0
        {
            return HostIds { uid: me.uid(), gid: me.gid() };
        }
    }
    HostIds::default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageState {
    Missing,
    Outdated,
    Fresh,
}

pub async fn image_state(docker: &Docker, app: &App, wanted: &Artifacts) -> anyhow::Result<ImageState> {
    Ok(match docker.image_hash(&app.profile).await? {
        None => ImageState::Missing,
        Some(hash) if hash == wanted.image_hash => ImageState::Fresh,
        Some(_) => ImageState::Outdated,
    })
}

/// Limits Docker would refuse with a cryptic message, or silently exceed.
pub fn limit_problems(cfg: &Config, engine: &EngineInfo) -> Vec<Issue> {
    let mut out = Vec::new();
    if cfg.resources.cpus > f64::from(engine.cpus) {
        out.push(Issue {
            severity: Severity::Error,
            key: "resources.cpus".into(),
            message: format!("в конфиге {}, а Docker доступно ядер: {}", cfg.resources.cpus, engine.cpus),
        });
    }
    if validate::parse_size(&cfg.resources.memory).is_some_and(|m| m > engine.memory_bytes) {
        out.push(Issue {
            severity: Severity::Warning,
            key: "resources.memory".into(),
            message: format!(
                "лимит {} больше памяти, выделенной Docker ({})",
                cfg.resources.memory,
                ui::bytes(engine.memory_bytes)
            ),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_compared_with_the_engine() {
        let engine = EngineInfo {
            server_version: "29".into(),
            compose_version: "5".into(),
            platform: "Docker Desktop".into(),
            cpus: 4,
            memory_bytes: 8 << 30,
        };
        let mut cfg = Config::default();
        assert!(limit_problems(&cfg, &engine).is_empty());
        cfg.resources.cpus = 4.5;
        cfg.resources.memory = "16g".into();
        let keys: Vec<_> = limit_problems(&cfg, &engine).into_iter().map(|i| (i.severity, i.key)).collect();
        assert_eq!(keys, [(Severity::Error, "resources.cpus".into()), (Severity::Warning, "resources.memory".into())]);
    }
}
