//! Variables and raw Dockerfile instructions baked into the image.

use std::collections::BTreeMap;

use cage_core::{
    Config,
    validate::{Severity, validate_static},
};

use crate::{
    ui,
    wizard::prompt::{self, Entry},
};

#[derive(Clone, Copy)]
enum Item {
    Env,
    Dockerfile,
}

pub fn edit(cfg: &mut Config) -> anyhow::Result<()> {
    let options = vec![
        (Item::Env, "Переменные окружения".into(), "видны всем программам в контейнере".into()),
        (Item::Dockerfile, "Команды Dockerfile".into(), "свои шаги сборки после установки пакетов".into()),
    ];
    while let Some(item) = prompt::choose("Образ:", options.clone(), 0)? {
        match item {
            Item::Env => {
                let mut items: Vec<_> = cfg.environment.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
                let help = "ИМЯ=значение. Секретам здесь не место: значение прочитает любая программа";
                prompt::edit_list("Переменные:", &mut items, Entry::Lines, help, |all| check_env(cfg, all))?;
                if let Ok(env) = parse_env(&items) {
                    cfg.environment.env = env;
                }
                for i in validate_static(cfg) {
                    if i.severity == Severity::Warning && i.key.starts_with("environment.env.") {
                        ui::warn(i);
                    }
                }
            }
            Item::Dockerfile => {
                prompt::say(
                    "Команды выполняются с правами root после установки пакетов, по порядку. cage их не проверяет: \
                     ошибку покажет сборка.",
                );
                let mut lines: Vec<_> = cfg.environment.dockerfile.lines().map(str::to_owned).collect();
                let help = "Одна строка Dockerfile, например RUN corepack enable";
                prompt::edit_list("Dockerfile:", &mut lines, Entry::Lines, help, |_| Ok(()))?;
                // Do not report a change when only the final line break differs.
                if !lines.iter().eq(cfg.environment.dockerfile.lines()) {
                    cfg.environment.dockerfile = lines.join("\n");
                }
            }
        }
    }
    Ok(())
}

fn parse_env(items: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for item in items {
        let (name, value) = item.split_once('=').ok_or("нужна запись вида ИМЯ=значение")?;
        if env.insert(name.trim().to_owned(), value.to_owned()).is_some() {
            return Err(format!("переменная {} указана дважды", name.trim()));
        }
    }
    Ok(env)
}

fn check_env(cfg: &Config, items: &[String]) -> Result<(), String> {
    let mut draft = cfg.clone();
    draft.environment.env = parse_env(items)?;
    let error = validate_static(&draft)
        .into_iter()
        .find(|i| i.severity == Severity::Error && i.key.starts_with("environment.env."));
    error.map_or(Ok(()), |i| Err(format!("{}: {}", i.key.trim_start_matches("environment.env."), i.message)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables() {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let c = Config::default();
        assert_eq!(
            parse_env(&own(&["A=1=2", "B="])).unwrap(),
            [("A", "1=2"), ("B", "")].map(|(k, v)| (k.into(), v.into())).into()
        );
        assert!(check_env(&c, &own(&["A=1"])).is_ok());
        assert!(check_env(&c, &own(&["A"])).is_err());
        assert!(check_env(&c, &own(&["A=1", "A=2"])).unwrap_err().contains("дважды"));
        assert!(check_env(&c, &own(&["PATH=/x"])).unwrap_err().contains("управляет cage"));
        assert!(check_env(&c, &own(&["1A=x"])).is_err());
    }
}
