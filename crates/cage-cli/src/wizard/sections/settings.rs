//! Sections that only `configure` shows: container, network, clipboard,
//! security and git.

use cage_core::{Config, config::Isolation};

use crate::{
    ui,
    wizard::{
        check_draft,
        paths::rename_user,
        prompt::{self, Entry},
        summary::{isolation_name, yes_no},
    },
};

/// Menu over the fields of a section; `None` when the user is done with it.
fn field_menu<T: Clone>(question: &str, fields: &[(T, &str, String)]) -> anyhow::Result<Option<T>> {
    let mut options: Vec<_> =
        fields.iter().map(|(v, name, now)| (Some(v.clone()), (*name).to_owned(), now.clone())).collect();
    options.push((None, "Готово".into(), String::new()));
    Ok(prompt::choose(question, options, 0)?.flatten())
}

#[derive(Clone, Copy)]
enum ContainerField {
    User,
    Shell,
    Workdir,
}

pub fn container(cfg: &mut Config) -> anyhow::Result<()> {
    while let Some(field) = field_menu(
        "Контейнер:",
        &[
            (ContainerField::User, "Пользователь", cfg.container.user.clone()),
            (ContainerField::Shell, "Оболочка", cfg.container.shell.clone()),
            (ContainerField::Workdir, "Стартовая папка", cfg.container.effective_workdir()),
        ],
    )? {
        match field {
            ContainerField::User => {
                let check = |s: &str| check_draft(cfg, "container.user", |c| c.container.user = s.into());
                let help = "Обычный пользователь Linux без прав root. Его папка: /home/<имя>";
                let Some(user) = prompt::text("Имя пользователя:", &cfg.container.user, help, check)?
                else {
                    continue;
                };
                if user != cfg.container.user {
                    rename_user(cfg, &user);
                    ui::note(format!("пути папок в контейнере перенесены в {}", cfg.container.home()));
                }
            }
            ContainerField::Shell => {
                let check = |s: &str| check_draft(cfg, "container.shell", |c| c.container.shell = s.into());
                let help = "bash есть всегда; другую оболочку добавь пакетом apt в разделе «Инструменты»";
                if let Some(shell) = prompt::text("Оболочка:", &cfg.container.shell, help, check)? {
                    cfg.container.shell = shell;
                }
            }
            ContainerField::Workdir => {
                let help = "Путь в контейнере, где откроется терминал. Пустая строка: домашняя папка";
                let check = |s: &str| check_draft(cfg, "container.workdir", |c| c.container.workdir = s.into());
                if let Some(dir) = prompt::text("Стартовая папка:", &cfg.container.workdir, help, check)?
                {
                    cfg.container.workdir = dir;
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum NetworkField {
    Isolation,
    Timeout,
    IpUrl,
    LivenessUrl,
}

pub fn network(cfg: &mut Config) -> anyhow::Result<()> {
    while let Some(field) = field_menu(
        "Сеть:",
        &[
            (NetworkField::Isolation, "Изоляция", isolation_name(cfg.network.isolation).into()),
            (NetworkField::Timeout, "Таймаут соединения", format!("{} с", cfg.network.connect_timeout_secs)),
            (NetworkField::IpUrl, "Адрес для проверки IP", cfg.network.ip_check_url.clone()),
            (NetworkField::LivenessUrl, "Адрес для проверки прокси", cfg.network.liveness_url.clone()),
        ],
    )? {
        match field {
            NetworkField::Isolation => ask_isolation(cfg)?,
            NetworkField::Timeout => {
                let key = "network.connect_timeout_secs";
                let check = |s: &str| {
                    let secs = s.parse().map_err(|_| "нужно целое число секунд".to_owned())?;
                    check_draft(cfg, key, |c| c.network.connect_timeout_secs = secs)
                };
                let now = cfg.network.connect_timeout_secs.to_string();
                let help = "Сколько секунд ждать соединения через прокси, от 1 до 300";
                if let Some(secs) = prompt::text("Таймаут, секунд:", &now, help, check)? {
                    cfg.network.connect_timeout_secs = secs.parse()?;
                }
            }
            NetworkField::IpUrl => {
                let check = |s: &str| check_draft(cfg, "network.ip_check_url", |c| c.network.ip_check_url = s.into());
                let help = "Сервис, который отвечает твоим IP: текстом или JSON с полем ip";
                if let Some(url) = prompt::text("Адрес:", &cfg.network.ip_check_url, help, check)? {
                    cfg.network.ip_check_url = url;
                }
            }
            NetworkField::LivenessUrl => {
                let check = |s: &str| check_draft(cfg, "network.liveness_url", |c| c.network.liveness_url = s.into());
                let help = "Страница, которая отвечает кодом 204; по ней измеряется задержка прокси";
                if let Some(url) = prompt::text("Адрес:", &cfg.network.liveness_url, help, check)? {
                    cfg.network.liveness_url = url;
                }
            }
        }
    }
    Ok(())
}

fn ask_isolation(cfg: &mut Config) -> anyhow::Result<()> {
    let options = vec![
        (Isolation::Strict, "strict".into(), "у контейнера нет выхода в сеть мимо моста".into()),
        (Isolation::Soft, "soft".into(), "есть обычная сеть Docker, мост можно обойти".into()),
    ];
    let start = usize::from(cfg.network.isolation == Isolation::Soft);
    let Some(picked) = prompt::choose("Изоляция:", options, start)? else { return Ok(()) };
    if picked == Isolation::Soft && cfg.network.isolation == Isolation::Strict {
        ui::warn("soft снимает главную защиту cage");
        prompt::say(
            "Программа, которая не смотрит на HTTP_PROXY, выйдет в интернет с твоего настоящего IP. \
             Правила маршрутов и журнал на неё не действуют. Это нужно только для программ, которые не умеют \
             работать через HTTP-прокси.",
        );
        if prompt::confirm("Всё равно включить soft?", false)? != Some(true) {
            return Ok(());
        }
    }
    cfg.network.isolation = picked;
    Ok(())
}

#[derive(Clone, Copy)]
enum ClipboardField {
    Enabled,
    Size,
}

pub fn clipboard(cfg: &mut Config) -> anyhow::Result<()> {
    prompt::say(
        "Программы в контейнере могут попросить картинку из буфера обмена, например скриншот. \
         Текст из буфера они не получат и записать в него ничего не смогут.",
    );
    while let Some(field) = field_menu(
        "Буфер обмена:",
        &[
            (ClipboardField::Enabled, "Отдавать картинки", yes_no(cfg.clipboard.enabled).into()),
            (ClipboardField::Size, "Предельный размер", format!("{} МБ", cfg.clipboard.max_mb)),
        ],
    )? {
        match field {
            ClipboardField::Enabled => cfg.clipboard.enabled = !cfg.clipboard.enabled,
            ClipboardField::Size => {
                let check = |s: &str| {
                    let mb = s.parse().map_err(|_| "нужно целое число".to_owned())?;
                    check_draft(cfg, "clipboard.max_mb", |c| c.clipboard.max_mb = mb)
                };
                let now = cfg.clipboard.max_mb.to_string();
                if let Some(mb) = prompt::text("Размер, МБ:", &now, "От 1 до 256", check)? {
                    cfg.clipboard.max_mb = mb.parse()?;
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum SecurityField {
    ReadOnly,
    NoNewPrivileges,
    TmpNoexec,
    CapDrop,
    CapAdd,
}

pub fn security(cfg: &mut Config) -> anyhow::Result<()> {
    use SecurityField::{CapAdd, CapDrop, NoNewPrivileges, ReadOnly, TmpNoexec};
    while let Some(field) = {
        let s = &cfg.security;
        let drops_all = s.cap_drop.iter().any(|c| c == "ALL");
        let extra = if s.cap_add.is_empty() { "нет".into() } else { s.cap_add.join(", ") };
        let fields = [
            (ReadOnly, "Корень только для чтения", yes_no(s.read_only).into()),
            (NoNewPrivileges, "Запрет повышения прав", yes_no(s.no_new_privileges).into()),
            (TmpNoexec, "Запрет запуска программ из /tmp", yes_no(s.tmp_noexec).into()),
            (CapDrop, "Снять все capabilities", yes_no(drops_all).into()),
            (CapAdd, "Вернуть отдельные capabilities", extra),
        ];
        field_menu("Безопасность:", &fields)?
    } {
        let s = &mut cfg.security;
        match field {
            ReadOnly => {
                let risk = "Программа в контейнере сможет подменить системные файлы до конца сессии.";
                s.read_only = toggle(s.read_only, risk)?;
            }
            NoNewPrivileges => {
                let risk = "Программы с битом setuid смогут получить права root внутри контейнера.";
                s.no_new_privileges = toggle(s.no_new_privileges, risk)?;
            }
            TmpNoexec => {
                let risk = "Скачанный в /tmp файл можно будет запустить.";
                s.tmp_noexec = toggle(s.tmp_noexec, risk)?;
            }
            CapDrop => {
                let now = s.cap_drop.iter().any(|c| c == "ALL");
                let risk = "Процессы с правами root в контейнере получат стандартный набор привилегий Docker.";
                if toggle(now, risk)? != now {
                    s.cap_drop = if now { Vec::new() } else { vec!["ALL".into()] };
                }
            }
            CapAdd => {
                prompt::say(
                    "Capability это отдельная привилегия ядра. Возвращай только ту, без которой программа не \
                     работает. ALL, SYS_ADMIN, SYS_PTRACE, SYS_MODULE и NET_ADMIN позволяют обойти изоляцию.",
                );
                let mut caps = cfg.security.cap_add.clone();
                let check = |list: &[String]| {
                    (0..list.len()).try_for_each(|i| {
                        check_draft(cfg, &format!("security.cap_add[{i}]"), |c| c.security.cap_add = list.to_vec())
                            .map_err(|why| format!("`{}`: {why}", list[i]))
                    })
                };
                prompt::edit_list(
                    "Вернуть capabilities:",
                    &mut caps,
                    Entry::Words,
                    "Например NET_BIND_SERVICE",
                    check,
                )?;
                let new: Vec<_> = caps.iter().filter(|c| !cfg.security.cap_add.contains(c)).cloned().collect();
                let question = format!("Дать контейнеру {}?", new.join(", "));
                if new.is_empty() || prompt::confirm(&question, false)? == Some(true) {
                    cfg.security.cap_add = caps;
                }
            }
        }
    }
    Ok(())
}

/// Switching a protection on is free, switching it off needs a confirmation.
fn toggle(on: bool, risk: &str) -> anyhow::Result<bool> {
    if !on {
        return Ok(true);
    }
    ui::warn("это ослабит защиту");
    prompt::say(risk);
    Ok(prompt::confirm("Выключить?", false)? != Some(true))
}

#[derive(Clone, Copy)]
enum GitField {
    Tokens,
    Name,
    Email,
}

pub fn git(cfg: &mut Config) -> anyhow::Result<()> {
    let or_unset = |s: &str| if s.is_empty() { "не задано".to_owned() } else { s.to_owned() };
    while let Some(field) = field_menu(
        "Git:",
        &[
            (GitField::Tokens, "Токен на каждый репозиторий", yes_no(cfg.git.per_repo_tokens).into()),
            (GitField::Name, "Имя автора", or_unset(&cfg.git.user_name)),
            (GitField::Email, "Почта автора", or_unset(&cfg.git.user_email)),
        ],
    )? {
        match field {
            GitField::Tokens => {
                cfg.git.per_repo_tokens = !cfg.git.per_repo_tokens;
                if cfg.git.per_repo_tokens {
                    prompt::say(
                        "Для каждого репозитория понадобится свой fine-grained токен GitHub. Утечка одного токена \
                         откроет один репозиторий, а не весь аккаунт. Токены хранятся в томе домашней папки.",
                    );
                }
            }
            GitField::Name => {
                if let Some(name) = prompt::text("Имя автора:", &cfg.git.user_name, "Для git commit", one_line)?
                {
                    cfg.git.user_name = name;
                }
            }
            GitField::Email => {
                let help = "Для git commit. На GitHub можно взять адрес вида имя@users.noreply.github.com";
                if let Some(mail) = prompt::text("Почта автора:", &cfg.git.user_email, help, one_line)? {
                    cfg.git.user_email = mail;
                }
            }
        }
    }
    Ok(())
}

/// Pasted text can contain line breaks.
fn one_line(s: &str) -> Result<(), String> {
    if s.chars().any(char::is_control) {
        Err("нужна одна строка без управляющих символов".into())
    } else {
        Ok(())
    }
}
