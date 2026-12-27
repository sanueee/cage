//! Steps shared by `build`, `start` and `doctor`: a checked config, generated
//! artefacts and the state of the image.

use anyhow::bail;
use cage_core::{
    Config,
    config::Isolation,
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
        bail!("fix the profile `{0}`: cage configure --profile {0}", app.profile);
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

/// The promise of `isolation = "strict"`, checked on the running container
/// instead of trusted: container engines differ in how they build networks.
pub async fn check_isolation(docker: &Docker, app: &App, cfg: &Config) -> anyhow::Result<()> {
    if cfg.network.isolation == Isolation::Strict && docker.has_default_route(&app.profile).await? {
        bail!("the container has a way to the network past the bridge although network.isolation = \"strict\"");
    }
    Ok(())
}

/// Limits Docker would refuse with a cryptic message, or silently exceed, and
/// engines with a known hole in the isolation.
pub fn engine_problems(cfg: &Config, engine: &EngineInfo) -> Vec<Issue> {
    let mut out = Vec::new();
    // Docker Desktop has its own resolver and was never affected.
    if leaks_dns(&engine.server_version) && !engine.platform.contains("Docker Desktop") {
        out.push(Issue {
            severity: Severity::Warning,
            key: "docker".into(),
            message: format!(
                "version {} lets DNS queries out of the closed network (CVE-2024-29018), update to 25.0.5 or newer",
                engine.server_version
            ),
        });
    }
    if cfg.resources.cpus > f64::from(engine.cpus) {
        out.push(Issue {
            severity: Severity::Error,
            key: "resources.cpus".into(),
            message: format!("the config has {}, cores available to Docker: {}", cfg.resources.cpus, engine.cpus),
        });
    }
    if validate::parse_size(&cfg.resources.memory).is_some_and(|m| m > engine.memory_bytes) {
        out.push(Issue {
            severity: Severity::Warning,
            key: "resources.memory".into(),
            message: format!(
                "the limit {} is larger than the memory given to Docker ({})",
                cfg.resources.memory,
                ui::bytes(engine.memory_bytes)
            ),
        });
    }
    out
}

/// The fix also went into 23.0.11, which this check does not know about.
fn leaks_dns(version: &str) -> bool {
    let mut parts = version.split(['.', '-', '+']).map_while(|p| p.parse::<u32>().ok());
    let version = [parts.next(), parts.next(), parts.next()].map(Option::unwrap_or_default);
    // A version nobody can read is not a reason to scare anyone.
    version[0] != 0 && version < [25, 0, 5]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_engines_leak_dns() {
        for v in ["20.10.24", "24.0.9", "25.0.4", "25.0.3-1"] {
            assert!(leaks_dns(v), "{v}");
        }
        for v in ["25.0.5", "26.0.0", "28.1.1+1", "29.0.0-rc.1", "dev", ""] {
            assert!(!leaks_dns(v), "{v}");
        }
    }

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
        assert!(engine_problems(&cfg, &engine).is_empty());
        cfg.resources.cpus = 4.5;
        cfg.resources.memory = "16g".into();
        let keys: Vec<_> = engine_problems(&cfg, &engine).into_iter().map(|i| (i.severity, i.key)).collect();
        assert_eq!(keys, [(Severity::Error, "resources.cpus".into()), (Severity::Warning, "resources.memory".into())]);
    }
}
