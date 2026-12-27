//! Memory, CPU and `/tmp` limits.

use cage_core::{Config, config::Resources, validate::parse_size};

use crate::wizard::prompt;

#[derive(Clone, Copy)]
enum Answer {
    Keep,
    Recommended,
    Manual,
}

/// Half of the cores and 2 GB for each, within what an agent can use: the rest
/// stays for the host. Docker Desktop itself gets half of the memory.
pub fn recommended(cores: usize) -> Resources {
    let cpus = (cores / 2).clamp(1, 8);
    Resources { memory: format!("{}g", (cpus * 2).clamp(2, 8)), cpus: cpus as f64, ..Resources::default() }
}

pub fn for_this_machine() -> Resources {
    recommended(std::thread::available_parallelism().map_or(4, usize::from))
}

fn describe(r: &Resources) -> String {
    format!("memory {}, CPU {}, /tmp {}", r.memory, r.cpus, r.tmp_size)
}

pub fn edit(cfg: &mut Config) -> anyhow::Result<bool> {
    let ours = for_this_machine();
    let mut options = vec![(Answer::Keep, describe(&cfg.resources), "keep as is".into())];
    if describe(&ours) != describe(&cfg.resources) {
        options.push((Answer::Recommended, describe(&ours), "to fit this computer".into()));
    }
    options.push((Answer::Manual, "set by hand".into(), String::new()));
    while let Some(answer) = prompt::choose("Limits:", options.clone(), 0)? {
        match answer {
            Answer::Keep => return Ok(true),
            Answer::Recommended => {
                let r = &mut cfg.resources;
                (r.memory, r.cpus, r.tmp_size) = (ours.memory, ours.cpus, ours.tmp_size);
                return Ok(true);
            }
            Answer::Manual => {
                if let Some(manual) = ask(&cfg.resources)? {
                    cfg.resources = manual;
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn ask(now: &Resources) -> anyhow::Result<Option<Resources>> {
    let cores = std::thread::available_parallelism().map_or(0, usize::from);
    let help = "A number with the letter m or g, for example 512m or 8g";
    let Some(memory) = prompt::text("Memory:", &now.memory, help, check_size)? else { return Ok(None) };
    let help = format!("How many cores the container may use. This computer has {cores}");
    let Some(cpus) = prompt::text("CPU:", &now.cpus.to_string(), &help, |s| parse_cpus(s, cores).map(drop))? else {
        return Ok(None);
    };
    let help = "The /tmp folder lives in memory and is cleared on exit";
    let Some(tmp_size) = prompt::text("Size of /tmp:", &now.tmp_size, help, check_size)? else { return Ok(None) };
    let cpus = parse_cpus(&cpus, cores).unwrap_or(now.cpus);
    Ok(Some(Resources { memory, cpus, tmp_size, ..now.clone() }))
}

fn check_size(s: &str) -> Result<(), String> {
    match parse_size(s) {
        Some(b) if b >= 1 << 20 => Ok(()),
        _ => Err("must be a size of at least 1m, for example 512m or 4g".into()),
    }
}

/// Accepts a decimal comma. Docker refuses more cores than it has.
fn parse_cpus(s: &str, cores: usize) -> Result<f64, String> {
    match s.trim().replace(',', ".").parse::<f64>() {
        Ok(n) if n.is_finite() && n >= 0.1 && (cores == 0 || n <= cores as f64) => Ok(n),
        Ok(n) if n > cores as f64 => Err(format!("there are not that many cores, available: {cores}")),
        _ => Err("must be a number of at least 0.1, for example 2 or 1.5".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommendation_follows_the_machine_and_is_valid() {
        let of = |cores| describe(&recommended(cores));
        assert_eq!(of(1), "memory 2g, CPU 1, /tmp 512m");
        assert_eq!(of(8), "memory 8g, CPU 4, /tmp 512m");
        assert_eq!(of(64), "memory 8g, CPU 8, /tmp 512m");
        assert!(check_size(&recommended(4).memory).is_ok());
    }

    #[test]
    fn numbers_are_checked() {
        assert_eq!(parse_cpus("1,5", 4), Ok(1.5));
        assert_eq!(parse_cpus("16", 0), Ok(16.0));
        for bad in ["", "0", "-1", "nan", "inf", "8", "two"] {
            assert!(parse_cpus(bad, 4).is_err(), "{bad}");
        }
        assert!(check_size("4").is_err() && check_size("4g").is_ok());
    }
}
