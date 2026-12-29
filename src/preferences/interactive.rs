//! Interactive terminal home and guided settings flows for Dagtie.
use super::{
    AgentPreference, DraftTask, Language, SavedProfile, TeamProfile, credential_like, discovery,
    now_ms, path_value, planner, private_dir, private_file, root, state, ui, update, valid_name,
};
use rust_agent_cli_dev::workspace::{Result, project_base};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    env, fs,
    path::{Path, PathBuf},
};
use ui::{
    Banner, MenuItem, Session, StyledLine, Theme, Tone, begin_form, box_width, format_age,
    format_nusd, pause_screen, pick_menu, progress_bar, prompt_raw, render_card, safe_text,
    short_path, split_row,
};
#[cfg(feature = "http")]
use ui::{format_rate_per_m, parse_per_million_to_nusd, parse_usd_to_nusd};

struct App {
    lang: Language,
    theme: Theme,
    session: Session,
    banner: Option<Banner>,
}

impl App {
    fn t<'a>(&self, en: &'a str, zh: &'a str) -> &'a str {
        if self.lang == Language::Zh { zh } else { en }
    }

    fn set_ok(&mut self, en: impl Into<String>, zh: impl Into<String>) {
        self.banner = Some(Banner::ok(if self.lang == Language::Zh {
            zh.into()
        } else {
            en.into()
        }));
    }

    fn set_warn(&mut self, en: impl Into<String>, zh: impl Into<String>) {
        self.banner = Some(Banner::warn(if self.lang == Language::Zh {
            zh.into()
        } else {
            en.into()
        }));
    }

    fn field(&self, en: &str, zh: &str, default: Option<&str>) -> Result<String> {
        let value = prompt_raw(&self.theme, self.t(en, zh), default)?;
        if value.chars().any(char::is_control) || credential_like(&value) {
            return Err("credentials are not allowed here; use environment variable names");
        }
        Ok(value)
    }

    fn number(&self, en: &str, zh: &str, default: u64, min: u64, max: u64) -> Result<u64> {
        let n = self
            .field(en, zh, Some(&default.to_string()))?
            .parse::<u64>()
            .map_err(|_| "expected a valid integer")?;
        if !(min..=max).contains(&n) {
            return Err("number outside allowed range");
        }
        Ok(n)
    }

    fn yes_explicit(&self, en: &str, zh: &str) -> Result<bool> {
        let answer = self.field(en, zh, Some("no"))?.to_ascii_lowercase();
        Ok(matches!(answer.as_str(), "yes" | "y" | "是" | "确认"))
    }

    fn home_header(&self) -> Result<String> {
        let s = state()?;
        let cwd = env::current_dir().map_err(|_| "current directory unavailable")?;
        let is_git = project_base(&cwd).is_ok();
        let w = box_width();
        let inner = w.saturating_sub(4);

        let lang_pill = if self.lang == Language::Zh {
            "中文"
        } else {
            "EN"
        };
        let stats = if self.lang == Language::Zh {
            format!(
                "{lang_pill} · {} 个团队 · {} 个项目",
                s.profiles.len(),
                s.projects.len()
            )
        } else {
            format!(
                "{lang_pill} · {} teams · {} projects",
                s.profiles.len(),
                s.projects.len()
            )
        };
        let left_brand = format!("◆ Dagtie  v{}", env!("CARGO_PKG_VERSION"));

        let git_badge = match (is_git, self.lang) {
            (true, Language::Zh) => "● Git 仓库",
            (true, Language::En) => "● Git repo",
            (false, Language::Zh) => "○ 非 Git 目录",
            (false, Language::En) => "○ Not a Git repo",
        };
        let dir_label = format!("{}  {}", self.t("Dir", "目录"), short_path(&cwd));

        let mut caps = Vec::new();
        if cfg!(feature = "http") {
            caps.push(self.t("HTTP", "在线模型"));
        }
        if cfg!(feature = "acp") {
            caps.push(self.t("ACP", "外部助手"));
        }
        if cfg!(feature = "tui") {
            caps.push(self.t("TUI", "交互面板"));
        }
        if cfg!(feature = "plugins") {
            caps.push(self.t("Plugins", "本地插件"));
        }
        let detected = discovery::scan();
        let cap_line = if !detected.ready.is_empty() {
            if self.lang == Language::Zh {
                format!(
                    "默认离线安全 · 本机识别 {} 个可直连助手 · 支持在线模型与外部助手",
                    detected.ready.len()
                )
            } else {
                format!(
                    "Offline-safe · {} local agent(s) ready · HTTP + ACP supported",
                    detected.ready.len()
                )
            }
        } else if caps.is_empty() {
            self.t("Offline simulation build", "离线安全精简版")
                .to_owned()
        } else {
            format!(
                "{} · {}",
                self.t("Offline-safe default", "默认离线安全"),
                caps.join(" · ")
            )
        };

        let lines = vec![
            StyledLine::toned(split_row(&left_brand, &stats, inner), Tone::Accent, true),
            StyledLine::toned(
                split_row(&dir_label, git_badge, inner),
                if is_git { Tone::Plain } else { Tone::Muted },
                false,
            ),
            StyledLine::muted(cap_line),
        ];
        Ok(render_card(&self.theme, None, &lines, w, true))
    }

    fn section_header(&self, title_en: &str, title_zh: &str, lines: Vec<StyledLine>) -> String {
        let w = box_width();
        let body = if lines.is_empty() {
            vec![StyledLine::muted(self.t(title_en, title_zh))]
        } else {
            lines
        };
        render_card(
            &self.theme,
            Some(self.t(title_en, title_zh)),
            &body,
            w,
            true,
        )
    }

    fn welcome_language(&mut self) -> Result<()> {
        let w = box_width();
        let card = render_card(
            &self.theme,
            Some("◆ Dagtie"),
            &[
                StyledLine::accent("Welcome to Dagtie · 欢迎使用 Dagtie"),
                StyledLine::muted("Lightweight multi-agent workspace · Offline & safe by default"),
                StyledLine::muted("轻量多智能体协作工具 · 默认离线安全，执行前先确认"),
            ],
            w,
            true,
        );
        let items = vec![
            MenuItem::new(Some('1'), "简体中文", "中文菜单与配置引导"),
            MenuItem::new(Some('2'), "English", "English menus and setup guides"),
        ];
        if let Some(idx) = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &card,
            None,
            Some("Choose language / 选择界面语言"),
            &items,
            0,
            false,
        )? {
            let value = if idx == 0 { Language::Zh } else { Language::En };
            update(|s| {
                s.language = value;
                Ok(())
            })?;
            self.lang = value;
        }
        Ok(())
    }

    fn choose_language(&mut self) -> Result<()> {
        let card = self.section_header(
            "Language",
            "界面语言",
            vec![StyledLine::muted(self.t(
                "Saved locally in ~/.dagtie. Protocols and JSON fields remain unchanged.",
                "自动保存在本机 ~/.dagtie，不影响已有配置与项目数据。",
            ))],
        );
        let items = vec![
            MenuItem::new(Some('1'), "简体中文", "中文菜单与引导").with_badge(
                if self.lang == Language::Zh {
                    "当前"
                } else {
                    "ZH"
                },
                if self.lang == Language::Zh {
                    Tone::Green
                } else {
                    Tone::Muted
                },
            ),
            MenuItem::new(Some('2'), "English", "English menus and prompts").with_badge(
                if self.lang == Language::En {
                    "Current"
                } else {
                    "EN"
                },
                if self.lang == Language::En {
                    Tone::Green
                } else {
                    Tone::Muted
                },
            ),
            MenuItem::new(Some('q'), self.t("Back", "返回"), ""),
        ];
        let initial = usize::from(self.lang == Language::En);
        if let Some(idx) = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &card,
            None,
            None,
            &items,
            initial,
            true,
        )? {
            let next = match idx {
                0 => Language::Zh,
                1 => Language::En,
                _ => return Ok(()),
            };
            update(|s| {
                s.language = next;
                Ok(())
            })?;
            self.lang = next;
            self.set_ok("Language set to English.", "界面语言已切换为简体中文。");
        }
        Ok(())
    }

    fn teams_hub(&mut self) -> Result<()> {
        loop {
            let saved = state()?.profiles;
            let header = self.section_header(
                "Teams & Roles",
                "团队与角色",
                vec![StyledLine::muted(if saved.is_empty() {
                    self.t(
                        "No saved teams yet. Create one to reuse roles, models and external agents.",
                        "还没有保存的团队。新建一个即可复用角色、模型与外部助手配置。",
                    )
                    .to_owned()
                } else if self.lang == Language::Zh {
                    format!(
                        "已保存 {} 个团队配置（仅保存环境变量名与偏好，不存真实密钥）",
                        saved.len()
                    )
                } else {
                    format!(
                        "{} saved team profile(s) (env-var references only, never raw keys)",
                        saved.len()
                    )
                })],
            );

            let names: Vec<String> = saved.keys().cloned().collect();
            let mut items = vec![
                MenuItem::new(
                    Some('n'),
                    self.t("+ Create new team", "+ 新建团队"),
                    self.t(
                        "Set up roles, models & concurrency",
                        "配置新团队的角色、模型与并发",
                    ),
                )
                .with_badge("NEW", Tone::Accent),
            ];
            for (idx, (name, profile)) in saved.iter().enumerate() {
                let kind = profile.config.kind();
                let tone = match kind {
                    "mixed" => Tone::Green,
                    "acp" => Tone::Accent,
                    _ => Tone::Blue,
                };
                let roles_preview = profile
                    .config
                    .agents
                    .keys()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                let sub = if self.lang == Language::Zh {
                    format!(
                        "{} 角色 · 并发 {} · {roles_preview}",
                        profile.config.agents.len(),
                        profile.config.max_parallel
                    )
                } else {
                    format!(
                        "{} roles · parallel {} · {roles_preview}",
                        profile.config.agents.len(),
                        profile.config.max_parallel
                    )
                };
                let key = (idx < 9).then(|| char::from(b'1' + idx as u8));
                items.push(
                    MenuItem::new(key, safe_text(name, 24), sub)
                        .with_badge(kind.to_ascii_uppercase(), tone),
                );
            }
            items.push(MenuItem::new(Some('q'), self.t("← Back", "← 返回首页"), ""));

            let banner = self.banner.take();
            let Some(choice) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &header,
                banner.as_ref(),
                Some(self.t("Select a team or create one", "选择已有团队或新建")),
                &items,
                0,
                true,
            )?
            else {
                return Ok(());
            };

            if choice == 0 {
                begin_form(
                    &self.session,
                    &self.theme,
                    self.t("Create New Team", "新建团队"),
                    Some(self.t(
                        "Use lowercase letters, digits, '-' or '_' (e.g. my-team).",
                        "使用小写字母、数字、- 或 _ 命名（例如 my-team）。",
                    )),
                    &[],
                );
                let name = self.field("Team name", "团队名称", None)?;
                if !valid_name(&name) {
                    self.set_warn(
                        "Invalid name: use lowercase letters, digits, '-' or '_'.",
                        "名称不合法：请用小写字母、数字、短横线或下划线。",
                    );
                    continue;
                }
                let existing = state()?.profiles.remove(&name).map(|p| p.config);
                let cfg = existing.unwrap_or(TeamProfile {
                    agents: BTreeMap::new(),
                    max_parallel: 1,
                    primary_agent: None,
                    http_account: None,
                    acp_registry: None,
                });
                self.edit_team(name, cfg)?;
            } else if choice <= names.len() {
                let team_name = names[choice - 1].clone();
                self.team_detail(&team_name)?;
            } else {
                return Ok(());
            }
        }
    }

    fn team_detail(&mut self, name: &str) -> Result<()> {
        loop {
            let Some(saved) = state()?.profiles.remove(name) else {
                return Ok(());
            };
            let cfg = saved.config;
            let header = self.render_team_card(name, &cfg);
            let items = vec![
                MenuItem::new(
                    Some('1'),
                    self.t("Edit roles & settings", "编辑角色与设置"),
                    self.t(
                        "Add/remove roles, models or limits",
                        "增删角色、更换模型或调整并发",
                    ),
                ),
                MenuItem::new(
                    Some('2'),
                    self.t("View raw JSON config", "查看完整 JSON 配置"),
                    self.t("Inspect exact stored preferences", "查看本地保存的原始配置"),
                ),
                MenuItem::new(
                    Some('d'),
                    self.t("Delete team profile", "删除此团队配置"),
                    self.t(
                        "Removes profile only; keeps project files",
                        "仅删除偏好，不动项目代码",
                    ),
                )
                .with_badge(self.t("DEL", "删除"), Tone::Red),
                MenuItem::new(Some('q'), self.t("← Back", "← 返回团队列表"), ""),
            ];
            let banner = self.banner.take();
            let Some(choice) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &header,
                banner.as_ref(),
                None,
                &items,
                0,
                true,
            )?
            else {
                return Ok(());
            };
            match choice {
                0 => self.edit_team(name.to_owned(), cfg)?,
                1 => {
                    let pretty =
                        serde_json::to_string_pretty(&cfg).map_err(|_| "cannot format profile")?;
                    let w = box_width();
                    let lines: Vec<StyledLine> = pretty
                        .lines()
                        .map(|l| StyledLine::plain(l.to_owned()))
                        .collect();
                    let card = render_card(&self.theme, Some(name), &lines, w, false);
                    pause_screen(&self.session, &self.theme, self.lang, &card)?;
                }
                2 => {
                    let confirm_card = self.section_header(
                        "Confirm Delete",
                        "确认删除团队",
                        vec![StyledLine::toned(
                            if self.lang == Language::Zh {
                                format!("确定删除团队「{name}」吗？（不会影响任何项目文件或 Git 记录）")
                            } else {
                                format!("Delete saved team \"{name}\"? (Project files & Git history are untouched.)")
                            },
                            Tone::Yellow,
                            true,
                        )],
                    );
                    let confirm_items = vec![
                        MenuItem::new(Some('n'), self.t("Cancel", "取消"), ""),
                        MenuItem::new(Some('y'), self.t("Yes, delete team", "确认删除"), "")
                            .with_badge(self.t("DELETE", "删除"), Tone::Red),
                    ];
                    if pick_menu(
                        &self.session,
                        &self.theme,
                        self.lang,
                        &confirm_card,
                        None,
                        None,
                        &confirm_items,
                        0,
                        true,
                    )? == Some(1)
                    {
                        update(|s| {
                            s.profiles.remove(name);
                            Ok(())
                        })?;
                        self.set_ok(
                            format!("Removed team \"{name}\"."),
                            format!("已删除团队「{name}」。"),
                        );
                        return Ok(());
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn render_team_card(&self, name: &str, cfg: &TeamProfile) -> String {
        let w = box_width();
        let inner = w.saturating_sub(4);
        let mut lines = vec![StyledLine::toned(
            split_row(
                &format!(
                    "{}: {}  ·  {}: {}",
                    self.t("Type", "类型"),
                    cfg.kind().to_ascii_uppercase(),
                    self.t("Parallel", "并发"),
                    cfg.max_parallel
                ),
                &format!(
                    "{}: {}",
                    self.t("Default", "默认角色"),
                    cfg.primary_agent.as_deref().unwrap_or("-")
                ),
                inner,
            ),
            Tone::Accent,
            true,
        )];
        if let Some(acc) = &cfg.http_account {
            lines.push(StyledLine::muted(format!(
                "{}: {}",
                self.t("HTTP budget account", "本地预算账户"),
                safe_text(acc, 48)
            )));
        }
        if let Some(reg) = &cfg.acp_registry {
            let exists = reg.is_file();
            let mark = if exists { "✓" } else { "○" };
            lines.push(StyledLine::toned(
                format!(
                    "{}: {}  {mark}",
                    self.t("ACP registry", "外部助手注册表"),
                    short_path(reg)
                ),
                if exists { Tone::Green } else { Tone::Yellow },
                false,
            ));
        }
        if cfg.agents.is_empty() {
            lines.push(StyledLine::toned(
                self.t(
                    "No roles added yet — add at least one role below.",
                    "还没有添加角色，请先在下方添加至少一个角色。",
                ),
                Tone::Yellow,
                false,
            ));
        } else {
            lines.push(StyledLine::muted("─".repeat(inner)));
            for (id, agent) in &cfg.agents {
                match agent {
                    AgentPreference::Http {
                        profile,
                        timeout_ms,
                        url_env,
                        key_env,
                        ..
                    } => {
                        let ready =
                            env::var_os(url_env).is_some() && env::var_os(key_env).is_some();
                        let badge = if ready {
                            self.t("env ✓", "环境 ✓")
                        } else {
                            self.t("env ○", "环境 ○")
                        };
                        let left = format!(
                            "• {id} [HTTP]  {}  ({}K · {}s)",
                            safe_text(&profile.model, 24),
                            profile.context_k.unwrap_or(0),
                            timeout_ms / 1000
                        );
                        lines.push(StyledLine::toned(
                            split_row(&left, badge, inner),
                            if ready { Tone::Plain } else { Tone::Yellow },
                            false,
                        ));
                    }
                    AgentPreference::Acp {
                        registry_id,
                        timeout_ms,
                        ..
                    } => {
                        let t_s = timeout_ms
                            .map(|ms| format!("{}s", ms / 1000))
                            .unwrap_or_else(|| "-".into());
                        lines.push(StyledLine::plain(format!(
                            "• {id} [ACP]   {}  ({t_s})",
                            safe_text(registry_id, 28)
                        )));
                    }
                }
            }
        }
        let title = if self.lang == Language::Zh {
            format!("团队 · {name}")
        } else {
            format!("Team · {name}")
        };
        render_card(&self.theme, Some(&title), &lines, w, true)
    }

    fn edit_team(&mut self, name: String, mut cfg: TeamProfile) -> Result<()> {
        let mut pending_acp: BTreeMap<String, discovery::ManagedEntry> = BTreeMap::new();
        loop {
            let header = self.render_team_card(&name, &cfg);
            let mut items = vec![MenuItem::new(
                Some('1'),
                self.t("+ Add or edit role", "+ 添加 / 修改角色"),
                self.t(
                    "Pick a preset or custom role ID",
                    "从常用角色预设挑选或自定义",
                ),
            )];
            if !cfg.agents.is_empty() {
                items.push(MenuItem::new(
                    Some('2'),
                    self.t("− Remove role", "− 移除角色"),
                    self.t("Delete a role from this team", "从此团队中移除指定角色"),
                ));
                items.push(MenuItem::new(
                    Some('3'),
                    self.t("Team settings", "并发与账户设置"),
                    self.t(
                        "Concurrency, default role, budget & registry",
                        "并发数、默认角色、预算账户与注册表",
                    ),
                ));
                items.push(
                    MenuItem::new(
                        Some('s'),
                        self.t("✓ Review & save team", "✓ 确认并保存团队"),
                        self.t("Validate and save to ~/.dagtie", "核对无误后保存到本机"),
                    )
                    .with_badge(self.t("SAVE", "保存"), Tone::Green),
                );
            }
            items.push(MenuItem::new(
                Some('q'),
                self.t("← Discard & back", "← 放弃修改并返回"),
                "",
            ));

            let banner = self.banner.take();
            let Some(choice) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &header,
                banner.as_ref(),
                None,
                &items,
                0,
                true,
            )?
            else {
                return Ok(());
            };

            if choice == 0 {
                if let Err(e) = self.edit_role(&mut cfg, &mut pending_acp) {
                    if e == "terminal closed" {
                        return Err(e);
                    }
                    self.banner = Some(Banner::err(e));
                }
            } else if !cfg.agents.is_empty() && choice == 1 {
                self.remove_role(&mut cfg)?;
            } else if !cfg.agents.is_empty() && choice == 2 {
                if let Err(e) = self.edit_team_settings(&mut cfg) {
                    if e == "terminal closed" {
                        return Err(e);
                    }
                    self.banner = Some(Banner::err(e));
                }
            } else if !cfg.agents.is_empty() && choice == 3 {
                match self.finalize_and_save_team(&name, &mut cfg, &pending_acp) {
                    Ok(true) => return Ok(()),
                    Ok(false) => {}
                    Err(e) => {
                        if e == "terminal closed" {
                            return Err(e);
                        }
                        self.banner = Some(Banner::err(e));
                    }
                }
            } else {
                return Ok(());
            }
        }
    }

    fn edit_role(
        &mut self,
        cfg: &mut TeamProfile,
        pending_acp: &mut BTreeMap<String, discovery::ManagedEntry>,
    ) -> Result<()> {
        let presets: [(&str, &str, &str, &str, &str); 4] = [
            (
                "frontend",
                "前端界面与交互",
                "Frontend UI & interaction",
                "Frontend implementation and interface review.",
                "负责前端界面实现与交互审查。",
            ),
            (
                "backend",
                "后端接口与核心逻辑",
                "Backend API & core logic",
                "Backend architecture, data flow and tests.",
                "负责后端核心逻辑、接口与测试。",
            ),
            (
                "review",
                "代码审查与边界检查",
                "Code review & edge cases",
                "Review diffs, security boundaries and regressions.",
                "负责代码审查、安全边界与回归检查。",
            ),
            (
                "helper",
                "通用开发与辅助",
                "General coding & helper",
                "Focused edits, docs and small utilities.",
                "负责通用编码、文档与辅助任务。",
            ),
        ];

        let header = self.section_header(
            "Add / Edit Role",
            "添加或修改角色",
            vec![StyledLine::muted(self.t(
                "Presets are just convenient starting points — any role can bind any model or external agent.",
                "预设只是方便起名，任何角色都可以自由绑定任意在线模型或外部助手。",
            ))],
        );
        let mut items = Vec::new();
        let mut slot_ids: Vec<Option<String>> = Vec::new();
        for (idx, (id, zh_sub, en_sub, _, _)) in presets.iter().enumerate() {
            let exists = cfg.agents.contains_key(*id);
            let mut item = MenuItem::new(
                Some(char::from(b'1' + idx as u8)),
                *id,
                self.t(en_sub, zh_sub),
            );
            if exists {
                item = item.with_badge(self.t("EDIT", "已存在"), Tone::Accent);
            }
            items.push(item);
            slot_ids.push(Some((*id).to_owned()));
        }
        for id in cfg.agents.keys() {
            if presets.iter().all(|(p, ..)| p != &id.as_str()) {
                items.push(
                    MenuItem::new(
                        None,
                        safe_text(id, 24),
                        self.t("Edit existing custom role", "修改已有自定义角色"),
                    )
                    .with_badge(self.t("EDIT", "编辑"), Tone::Accent),
                );
                slot_ids.push(Some(id.clone()));
            }
        }
        items.push(MenuItem::new(
            Some('c'),
            self.t("+ Custom role ID", "+ 自定义角色 ID"),
            self.t("Enter any lowercase ID", "自己输入任意小写英文名"),
        ));
        slot_ids.push(None);
        items.push(MenuItem::new(Some('q'), self.t("← Back", "← 返回"), ""));

        let Some(pick) = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &header,
            None,
            Some(self.t("Pick a role", "选择角色")),
            &items,
            0,
            true,
        )?
        else {
            return Ok(());
        };
        if pick >= slot_ids.len() {
            return Ok(());
        }

        let id = match &slot_ids[pick] {
            Some(id) => id.clone(),
            None => {
                begin_form(
                    &self.session,
                    &self.theme,
                    self.t("Custom Role ID", "自定义角色 ID"),
                    Some(self.t(
                        "Lowercase letters, digits, '-' or '_' (max 16 roles per team).",
                        "小写字母、数字、- 或 _（每个团队最多 16 个角色）。",
                    )),
                    &[],
                );
                self.field("Role ID", "角色 ID", None)?
            }
        };
        if !valid_name(&id) || (!cfg.agents.contains_key(&id) && cfg.agents.len() >= 16) {
            return Err("invalid role ID or 16-role limit reached");
        }

        let old = cfg.agents.get(&id);
        let default_backend = usize::from(matches!(old, Some(AgentPreference::Acp { .. })));
        let backend_header = self.section_header(
            "Choose Backend",
            "选择执行后端",
            vec![StyledLine::accent(if self.lang == Language::Zh {
                format!("正在配置角色：{id}")
            } else {
                format!("Configuring role: {id}")
            })],
        );
        let backend_items = vec![
            MenuItem::new(
                Some('1'),
                self.t("HTTP Model (Direct API)", "在线模型 (HTTP 接口)"),
                self.t(
                    "Connect via endpoint & key env vars with local budget caps",
                    "通过环境变量接大模型接口，支持本地花费上限",
                ),
            )
            .with_badge("HTTP", Tone::Blue),
            MenuItem::new(
                Some('2'),
                self.t("External Agent (ACP)", "外部助手 (ACP 协议)"),
                self.t(
                    "Launch an approved local CLI agent with its own login",
                    "调用本机已批准的外部编程助手（由其自行登录）",
                ),
            )
            .with_badge("ACP", Tone::Accent),
            MenuItem::new(Some('q'), self.t("← Cancel", "← 取消"), ""),
        ];
        let Some(backend_pick) = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &backend_header,
            None,
            None,
            &backend_items,
            default_backend,
            true,
        )?
        else {
            return Ok(());
        };
        if backend_pick > 1 {
            return Ok(());
        }

        let preset_desc = presets
            .iter()
            .find(|(p, ..)| *p == id)
            .map(|(_, _, _, en_d, zh_d)| self.t(en_d, zh_d));
        let old_role = old.map(|a| match a {
            AgentPreference::Http { role, .. } | AgentPreference::Acp { role, .. } => role.as_str(),
        });

        if backend_pick == 0 {
            let prior = match old {
                Some(AgentPreference::Http {
                    profile,
                    timeout_ms,
                    url_env,
                    key_env,
                    ..
                }) => Some((profile, *timeout_ms, url_env.as_str(), key_env.as_str())),
                _ => None,
            };
            begin_form(
                &self.session,
                &self.theme,
                self.t("Configure HTTP Role", "配置在线模型角色"),
                Some(self.t(
                    "Press Enter to keep defaults. Never paste raw API keys — enter env-var names only.",
                    "直接按回车可使用中括号里的默认值。切勿粘贴真实密钥，只填环境变量名。",
                )),
                &[StyledLine::accent(format!("Role: {id} · HTTP"))],
            );
            let role = self.field(
                "Role instructions",
                "角色职责说明",
                old_role.or(preset_desc).or(Some(&id)),
            )?;
            let model = self.field("Model ID", "模型 ID", prior.map(|p| p.0.model.as_str()))?;
            let url_env = self.field(
                "Endpoint ENV NAME (not URL)",
                "接口地址环境变量名（不是网址）",
                Some(prior.map_or("DAGTIE_API_URL", |p| p.2)),
            )?;
            let key_env = self.field(
                "API key ENV NAME (not secret)",
                "密钥环境变量名（不是真实密钥）",
                Some(prior.map_or("DAGTIE_API_KEY", |p| p.3)),
            )?;

            let window = self.pick_window(prior.and_then(|p| p.0.window_tokens))?;
            let timeout_ms = self.pick_timeout(prior.map_or(30_000, |p| p.1), &[30, 60, 120])?;

            begin_form(
                &self.session,
                &self.theme,
                self.t("Token Budget & Output Cap", "上下文预算与输出上限"),
                Some(self.t(
                    "Press Enter to accept recommended defaults.",
                    "直接回车即可沿用推荐默认值。",
                )),
                &[StyledLine::muted(format!(
                    "{id} · {model} · window={window} · timeout={}s",
                    timeout_ms / 1000
                ))],
            );
            let default_k = prior
                .and_then(|p| p.0.context_k)
                .map(u64::from)
                .unwrap_or_else(|| (window / 2048).clamp(4, 32));
            let context_k = self.number(
                "Local context budget (in K, 1K = 1024)",
                "本地上下文预算 K（1K = 1024）",
                default_k,
                1,
                8192,
            )? as u32;
            let default_out = prior.map_or(512, |p| p.0.output).min(window - 1).max(1);
            let output = self.number(
                "Max output tokens",
                "单次最大输出 Token 数",
                default_out,
                1,
                window - 1,
            )?;
            let input_limit = self.number(
                "Provider input limit (0 = same as window)",
                "服务端输入上限（填 0 表示同窗口大小）",
                prior.and_then(|p| p.0.input_limit).unwrap_or(0).min(window),
                0,
                window,
            )?;

            let mut profile = prior.map(|p| p.0.clone()).unwrap_or(
                serde_json::from_value(serde_json::json!({
                    "model": "candidate",
                    "window_tokens": 8192,
                    "output": 512,
                    "margin": 64
                }))
                .map_err(|_| "profile template failed")?,
            );
            profile.model = model;
            profile.window_tokens = Some(window);
            profile.input_limit = (input_limit != 0).then_some(input_limit);
            profile.context_k = Some(context_k);
            profile.output = output;
            cfg.agents.insert(
                id.clone(),
                AgentPreference::Http {
                    role,
                    profile,
                    timeout_ms,
                    url_env,
                    key_env,
                },
            );
        } else {
            let prior = match old {
                Some(AgentPreference::Acp {
                    registry_id,
                    timeout_ms,
                    ..
                }) => Some((registry_id.as_str(), *timeout_ms)),
                _ => None,
            };
            enum AcpSource {
                Detected(discovery::ReadyAgent),
                FromFile(String),
                InstallMissing,
                Manual,
            }
            let chosen = loop {
                let scan = discovery::scan();
                let installable = scan.installable();
                let existing_entries = cfg
                    .acp_registry
                    .as_deref()
                    .map(discovery::list_registry_ids)
                    .unwrap_or_default();
                let mut card_lines = vec![StyledLine::accent(if self.lang == Language::Zh {
                    format!("正在为角色「{id}」选择本机外部助手")
                } else {
                    format!("Choose a local external agent for role \"{id}\"")
                })];
                if scan.ready.is_empty() {
                    card_lines.push(StyledLine::muted(self.t(
                        "No ACP-ready local agents auto-detected on PATH. You can install an adapter or enter a custom ID.",
                        "暂未自动识别到可直接接入的助手，可安装官方适配器或手动填写注册表 ID。",
                    )));
                } else {
                    card_lines.push(StyledLine::toned(
                        if self.lang == Language::Zh {
                            format!(
                                "已自动识别 {} 个支持直连的本机助手（保存团队时自动写入本地私有注册表）",
                                scan.ready.len()
                            )
                        } else {
                            format!(
                                "Detected {} ready local agent(s) — select one to bind directly on save",
                                scan.ready.len()
                            )
                        },
                        Tone::Green,
                        false,
                    ));
                }
                if !scan.needs_adapter.is_empty() {
                    let others = scan
                        .needs_adapter
                        .iter()
                        .map(|c| c.label)
                        .collect::<Vec<_>>()
                        .join(" · ");
                    card_lines.push(StyledLine::toned(
                        if self.lang == Language::Zh {
                            format!("另检测到本机已装（需适配器/暂未开放 ACP）：{others}")
                        } else {
                            format!("Also installed (need ACP adapter): {others}")
                        },
                        Tone::Yellow,
                        false,
                    ));
                }
                let acp_header =
                    self.section_header("Local External Agents", "自动识别本机助手", card_lines);

                let mut sources: Vec<AcpSource> = Vec::new();
                let mut acp_items: Vec<MenuItem> = Vec::new();
                for agent in &scan.ready {
                    let idx = acp_items.len();
                    let key = (idx < 9).then(|| char::from(b'1' + idx as u8));
                    let loc = if agent.is_managed_adapter() {
                        self.t("~/.dagtie/adapters", "~/.dagtie/adapters")
                            .to_owned()
                    } else {
                        short_path(&agent.display_path)
                    };
                    let sub = format!("{}  ·  {loc}", agent.command_preview());
                    acp_items.push(
                        MenuItem::new(key, agent.label, sub)
                            .with_badge(self.t("READY", "可直连"), Tone::Green),
                    );
                    sources.push(AcpSource::Detected(agent.clone()));
                }
                for (reg_id, bin) in existing_entries {
                    if scan.ready.iter().any(|a| a.id == reg_id) {
                        continue;
                    }
                    let idx = acp_items.len();
                    let key = (idx < 9).then(|| char::from(b'1' + idx as u8));
                    acp_items.push(
                        MenuItem::new(key, reg_id.clone(), short_path(&bin))
                            .with_badge(self.t("FILE", "已配置"), Tone::Blue),
                    );
                    sources.push(AcpSource::FromFile(reg_id));
                }
                if !installable.is_empty() {
                    let names = installable
                        .iter()
                        .map(|c| c.label)
                        .collect::<Vec<_>>()
                        .join(" / ");
                    acp_items.push(
                        MenuItem::new(
                            Some('i'),
                            self.t(
                                "⬇ Install official adapter(s)",
                                "⬇ 一键安装缺失的官方适配器",
                            ),
                            if self.lang == Language::Zh {
                                format!("为 {names} 下载官方适配器到 ~/.dagtie")
                            } else {
                                format!("Download official adapter(s) for {names} into ~/.dagtie")
                            },
                        )
                        .with_badge(self.t("AUTH", "需授权"), Tone::Yellow),
                    );
                    sources.push(AcpSource::InstallMissing);
                }
                acp_items.push(MenuItem::new(
                    Some('m'),
                    self.t("+ Manual registry Agent ID", "+ 手动填写注册表 Agent ID"),
                    self.t(
                        "Use an entry from your own ACP JSON file",
                        "使用自定义外部助手注册表里的 ID",
                    ),
                ));
                sources.push(AcpSource::Manual);
                acp_items.push(MenuItem::new(Some('q'), self.t("← Cancel", "← 取消"), ""));

                let banner = self.banner.take();
                let Some(acp_pick) = pick_menu(
                    &self.session,
                    &self.theme,
                    self.lang,
                    &acp_header,
                    banner.as_ref(),
                    Some(self.t("Select an agent to bind", "选择要接入的助手")),
                    &acp_items,
                    0,
                    true,
                )?
                else {
                    return Ok(());
                };
                if acp_pick >= sources.len() {
                    return Ok(());
                }
                if matches!(sources[acp_pick], AcpSource::InstallMissing) {
                    if let Err(e) = self.install_adapters_flow(&scan) {
                        if e == "terminal closed" {
                            return Err(e);
                        }
                        self.banner = Some(Banner::err(e));
                    }
                    continue;
                }
                break sources.swap_remove(acp_pick);
            };

            let used_by_others: HashSet<String> = cfg
                .agents
                .iter()
                .filter(|(k, _)| *k != &id)
                .filter_map(|(_, a)| match a {
                    AgentPreference::Acp { registry_id, .. } => Some(registry_id.clone()),
                    AgentPreference::Http { .. } => None,
                })
                .collect();

            match chosen {
                AcpSource::Detected(agent) => {
                    begin_form(
                        &self.session,
                        &self.theme,
                        self.t("Bind Detected Local Agent", "接入已识别的本机助手"),
                        Some(self.t(
                            "Press Enter to keep the default role instructions. Dagtie never reads this agent's login tokens.",
                            "直接按回车沿用默认职责说明。Dagtie 不会读取该助手的登录凭据。",
                        )),
                        &[
                            StyledLine::accent(format!(
                                "{}  ·  {}",
                                agent.label,
                                agent.command_preview()
                            )),
                            StyledLine::muted(short_path(&agent.display_path)),
                        ],
                    );
                    let role = self.field(
                        "Role instructions",
                        "角色职责说明",
                        old_role.or(preset_desc).or(Some(&id)),
                    )?;
                    let timeout_ms = self.pick_timeout(
                        prior.and_then(|p| p.1).unwrap_or(agent.default_timeout_ms),
                        &[30, 90, 120],
                    )?;
                    let reg_id = discovery::unique_registry_id(agent.id, &id, &used_by_others);
                    pending_acp.insert(reg_id.clone(), agent.to_managed_entry(timeout_ms));
                    cfg.acp_registry = Some(discovery::managed_registry_path()?);
                    cfg.agents.insert(
                        id.clone(),
                        AgentPreference::Acp {
                            role,
                            registry_id: reg_id,
                            timeout_ms: Some(timeout_ms),
                        },
                    );
                }
                AcpSource::FromFile(existing_id) => {
                    begin_form(
                        &self.session,
                        &self.theme,
                        self.t("Configure External Agent (ACP)", "配置外部助手角色"),
                        None,
                        &[StyledLine::accent(format!(
                            "Role: {id} · ACP ({existing_id})"
                        ))],
                    );
                    let role = self.field(
                        "Role instructions",
                        "角色职责说明",
                        old_role.or(preset_desc).or(Some(&id)),
                    )?;
                    let timeout_ms = self
                        .pick_timeout(prior.and_then(|p| p.1).unwrap_or(90_000), &[30, 90, 120])?;
                    cfg.agents.insert(
                        id.clone(),
                        AgentPreference::Acp {
                            role,
                            registry_id: existing_id,
                            timeout_ms: Some(timeout_ms),
                        },
                    );
                }
                AcpSource::Manual => {
                    begin_form(
                        &self.session,
                        &self.theme,
                        self.t("Configure External Agent (ACP)", "配置外部助手角色"),
                        Some(self.t(
                            "References an approved entry in your local ACP registry file.",
                            "填写你本地外部助手注册表里已批准的 Agent ID。",
                        )),
                        &[StyledLine::accent(format!("Role: {id} · ACP"))],
                    );
                    let role = self.field(
                        "Role instructions",
                        "角色职责说明",
                        old_role.or(preset_desc).or(Some(&id)),
                    )?;
                    let registry_id = self.field(
                        "Approved registry Agent ID",
                        "已批准的注册表 Agent ID",
                        prior.map(|p| p.0),
                    )?;
                    let timeout_ms = self
                        .pick_timeout(prior.and_then(|p| p.1).unwrap_or(90_000), &[30, 90, 120])?;
                    cfg.agents.insert(
                        id.clone(),
                        AgentPreference::Acp {
                            role,
                            registry_id,
                            timeout_ms: Some(timeout_ms),
                        },
                    );
                }
                AcpSource::InstallMissing => unreachable!(),
            }
        }

        if cfg.primary_agent.is_none() {
            cfg.primary_agent = Some(id.clone());
        }
        self.set_ok(
            format!("Updated role \"{id}\"."),
            format!("已更新角色「{id}」。"),
        );
        Ok(())
    }

    fn pick_window(&self, prior: Option<u64>) -> Result<u64> {
        let presets: [(u64, &str, &str); 4] = [
            (8_192, "8K (8,192)", "紧凑小窗口 / 测试用"),
            (32_768, "32K (32,768)", "轻量日常任务"),
            (131_072, "128K (131,072)", "主流大模型常用窗口"),
            (204_800, "200K (204,800)", "长上下文大模型"),
        ];
        let header = self.section_header(
            "Context Window",
            "选择模型上下文窗口大小",
            vec![StyledLine::muted(self.t(
                "Match your model provider's actual context window.",
                "请按所选模型的真实上下文窗口选择。",
            ))],
        );
        let mut items = Vec::new();
        let mut values = Vec::new();
        if let Some(p) = prior
            && presets.iter().all(|(v, ..)| *v != p)
        {
            items.push(
                MenuItem::new(
                    Some('1'),
                    format!("{p} tokens"),
                    self.t("Keep existing value", "保留当前值"),
                )
                .with_badge(self.t("CURRENT", "当前"), Tone::Accent),
            );
            values.push(Some(p));
        }
        for (v, label, zh_sub) in presets {
            let key_idx = items.len();
            let key = (key_idx < 9).then(|| char::from(b'1' + key_idx as u8));
            let mut item = MenuItem::new(key, label, self.t("Common model window", zh_sub));
            if prior == Some(v) {
                item = item.with_badge(self.t("CURRENT", "当前"), Tone::Accent);
            }
            items.push(item);
            values.push(Some(v));
        }
        items.push(MenuItem::new(
            Some('c'),
            self.t("Custom token count", "自定义窗口大小"),
            self.t(
                "Enter exact number (1,024 .. 10,000,000)",
                "手动输入精确数字",
            ),
        ));
        values.push(None);

        let initial = prior
            .and_then(|p| values.iter().position(|v| *v == Some(p)))
            .unwrap_or(0);
        let pick = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &header,
            None,
            None,
            &items,
            initial,
            false,
        )?
        .ok_or("cancelled")?;
        match values[pick] {
            Some(v) => Ok(v),
            None => {
                begin_form(
                    &self.session,
                    &self.theme,
                    self.t("Custom Context Window", "自定义上下文窗口"),
                    None,
                    &[],
                );
                self.number(
                    "Provider context window tokens",
                    "服务端上下文窗口 Token 数",
                    prior.unwrap_or(8192),
                    1024,
                    10_000_000,
                )
            }
        }
    }

    fn pick_timeout(&self, prior_ms: u64, seconds_presets: &[u64; 3]) -> Result<u64> {
        let header = self.section_header(
            "Task Timeout",
            "单任务超时时间",
            vec![StyledLine::muted(self.t(
                "Maximum time allowed before a task is cleanly stopped.",
                "单次任务最多运行多久（超时自动停止，不会无限等待）。",
            ))],
        );
        let mut items = Vec::new();
        let mut values = Vec::new();
        for (i, &secs) in seconds_presets.iter().enumerate() {
            let ms = secs * 1000;
            let mut item = MenuItem::new(
                Some(char::from(b'1' + i as u8)),
                if self.lang == Language::Zh {
                    format!("{secs} 秒")
                } else {
                    format!("{secs}s")
                },
                format!("{ms} ms"),
            );
            if prior_ms == ms {
                item = item.with_badge(self.t("CURRENT", "当前"), Tone::Accent);
            }
            items.push(item);
            values.push(Some(ms));
        }
        items.push(MenuItem::new(
            Some('c'),
            self.t("Custom (ms)", "自定义（毫秒）"),
            self.t("100 .. 600,000 ms", "范围 100 ~ 600000 毫秒"),
        ));
        values.push(None);

        let initial = values
            .iter()
            .position(|v| *v == Some(prior_ms))
            .unwrap_or(0);
        let pick = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &header,
            None,
            None,
            &items,
            initial,
            false,
        )?
        .ok_or("cancelled")?;
        match values[pick] {
            Some(ms) => Ok(ms),
            None => {
                begin_form(
                    &self.session,
                    &self.theme,
                    self.t("Custom Timeout", "自定义超时时间"),
                    None,
                    &[],
                );
                self.number(
                    "Task timeout (ms)",
                    "任务超时（毫秒）",
                    prior_ms,
                    100,
                    600_000,
                )
            }
        }
    }

    fn remove_role(&mut self, cfg: &mut TeamProfile) -> Result<()> {
        let ids: Vec<String> = cfg.agents.keys().cloned().collect();
        let header = self.section_header("Remove Role", "移除角色", vec![]);
        let mut items: Vec<MenuItem> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let key = (i < 9).then(|| char::from(b'1' + i as u8));
                MenuItem::new(key, id.clone(), self.t("Remove from team", "从团队移除"))
            })
            .collect();
        items.push(MenuItem::new(Some('q'), self.t("← Cancel", "← 取消"), ""));
        if let Some(pick) = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &header,
            None,
            None,
            &items,
            0,
            true,
        )? && pick < ids.len()
        {
            let id = &ids[pick];
            cfg.agents.remove(id);
            if cfg.primary_agent.as_deref() == Some(id.as_str()) {
                cfg.primary_agent = cfg.agents.keys().next().cloned();
            }
            self.set_ok(
                format!("Removed role \"{id}\"."),
                format!("已移除角色「{id}」。"),
            );
        }
        Ok(())
    }

    fn edit_team_settings(&mut self, cfg: &mut TeamProfile) -> Result<()> {
        let kind = cfg.kind();
        let max_cap = if kind == "acp" { 4 } else { 2 };
        begin_form(
            &self.session,
            &self.theme,
            self.t("Team Settings", "团队并发与账户设置"),
            Some(self.t(
                "Press Enter to keep current values.",
                "直接按回车保留当前设置。",
            )),
            &[],
        );
        if kind != "acp" {
            let acc = self.field(
                "HTTP local budget account name",
                "本地 HTTP 预算账户名（可用“本地预算”创建）",
                cfg.http_account.as_deref().or(Some("default-budget")),
            )?;
            cfg.http_account = Some(acc);
        } else {
            cfg.http_account = None;
        }
        if kind != "http" {
            let reg = self.field(
                "Trusted ACP registry absolute path",
                "可信外部助手注册表绝对路径",
                cfg.acp_registry.as_deref().and_then(|p| p.to_str()),
            )?;
            cfg.acp_registry = Some(PathBuf::from(reg));
        } else {
            cfg.acp_registry = None;
        }
        cfg.max_parallel = self.number(
            "Maximum parallel agents",
            "最大并行智能体数量",
            cfg.max_parallel.min(max_cap).max(1) as u64,
            1,
            max_cap as u64,
        )? as usize;

        let roles: Vec<String> = cfg.agents.keys().cloned().collect();
        if roles.len() == 1 {
            cfg.primary_agent = Some(roles[0].clone());
        } else if !roles.is_empty() {
            let header = self.section_header(
                "Default Single-Task Role",
                "选择默认单任务角色",
                vec![StyledLine::muted(self.t(
                    "Used automatically when starting a quick single-agent task.",
                    "单智能体快速任务默认交给该角色执行。",
                ))],
            );
            let items: Vec<MenuItem> = roles
                .iter()
                .enumerate()
                .map(|(i, id)| {
                    let key = (i < 9).then(|| char::from(b'1' + i as u8));
                    let mut it = MenuItem::new(key, id.clone(), "");
                    if cfg.primary_agent.as_deref() == Some(id.as_str()) {
                        it = it.with_badge(self.t("CURRENT", "当前"), Tone::Accent);
                    }
                    it
                })
                .collect();
            let initial = cfg
                .primary_agent
                .as_deref()
                .and_then(|p| roles.iter().position(|r| r == p))
                .unwrap_or(0);
            if let Some(pick) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &header,
                None,
                None,
                &items,
                initial,
                false,
            )? {
                cfg.primary_agent = Some(roles[pick].clone());
            }
        }
        self.set_ok("Team settings updated.", "团队设置已更新。");
        Ok(())
    }

    fn finalize_and_save_team(
        &mut self,
        name: &str,
        cfg: &mut TeamProfile,
        pending_acp: &BTreeMap<String, discovery::ManagedEntry>,
    ) -> Result<bool> {
        let kind = cfg.kind();
        if kind == "empty" {
            return Err("add at least one role before saving");
        }
        let needs_http = kind != "acp" && cfg.http_account.is_none();
        let needs_acp = kind != "http" && cfg.acp_registry.is_none();
        if needs_http || needs_acp {
            self.edit_team_settings(cfg)?;
        }
        if kind == "acp" {
            cfg.http_account = None;
        }
        if kind == "http" {
            cfg.acp_registry = None;
        }
        if cfg.primary_agent.is_none() {
            cfg.primary_agent = cfg.agents.keys().next().cloned();
        }
        let max_cap = if kind == "acp" { 4 } else { 2 };
        cfg.max_parallel = cfg.max_parallel.clamp(1, max_cap);
        cfg.validate()?;

        let referenced_acp: HashSet<&str> = cfg
            .agents
            .values()
            .filter_map(|a| match a {
                AgentPreference::Acp { registry_id, .. } => Some(registry_id.as_str()),
                AgentPreference::Http { .. } => None,
            })
            .collect();
        let active_pending: BTreeMap<String, discovery::ManagedEntry> = pending_acp
            .iter()
            .filter(|(k, _)| referenced_acp.contains(k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        let mut summary = self.render_team_card(name, cfg);
        if !active_pending.is_empty() && kind != "http" {
            let w = box_width();
            let mut approve_lines = vec![StyledLine::muted(self.t(
                "Saving will also register these approved local agents in ~/.dagtie/acp-agents.json:",
                "保存时会将以下已选中的本机助手写入私有 ~/.dagtie/acp-agents.json：",
            ))];
            for (reg_id, entry) in &active_pending {
                let args = if entry.args.is_empty() {
                    String::new()
                } else {
                    format!(" {}", entry.args.join(" "))
                };
                approve_lines.push(StyledLine::toned(
                    format!("✓ {reg_id} → {}{args}", short_path(&entry.binary)),
                    Tone::Green,
                    false,
                ));
            }
            summary.push_str(&render_card(
                &self.theme,
                Some(self.t("Approved Local Agents", "本次批准接入的本机助手")),
                &approve_lines,
                w,
                false,
            ));
        }
        let items = vec![
            MenuItem::new(
                Some('y'),
                self.t("✓ Save team locally", "✓ 确认保存到本地"),
                self.t(
                    "Writes private 0600 file in ~/.dagtie",
                    "以私有权限保存到 ~/.dagtie",
                ),
            )
            .with_badge(self.t("SAVE", "保存"), Tone::Green),
            MenuItem::new(Some('q'), self.t("← Keep editing", "← 返回继续修改"), ""),
        ];
        if pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &summary,
            None,
            Some(self.t("Review & confirm", "核对并保存")),
            &items,
            0,
            true,
        )? == Some(0)
        {
            if !active_pending.is_empty() && kind != "http" {
                let reg_path = discovery::save_managed_entries(&active_pending)?;
                cfg.acp_registry = Some(reg_path);
            }
            let cloned = cfg.clone();
            update(|s| {
                s.profiles.insert(
                    name.to_owned(),
                    SavedProfile {
                        modified_ms: now_ms(),
                        config: cloned,
                    },
                );
                Ok(())
            })?;
            self.set_ok(
                format!("Saved team \"{name}\" locally."),
                format!("已保存团队「{name}」到本地。"),
            );
            return Ok(true);
        }
        Ok(false)
    }

    fn pick_saved_team(
        &mut self,
        title_en: &str,
        title_zh: &str,
        http_only: bool,
    ) -> Result<Option<(String, TeamProfile)>> {
        let saved = state()?.profiles;
        let matching: Vec<(String, TeamProfile)> = saved
            .into_iter()
            .map(|(k, v)| (k, v.config))
            .filter(|(_, c)| !http_only || c.kind() != "acp")
            .collect();
        if matching.is_empty() {
            let card = self.section_header(
                title_en,
                title_zh,
                vec![StyledLine::toned(
                    if http_only {
                        self.t(
                            "No saved HTTP or mixed team found yet.",
                            "还没有包含在线模型 (HTTP) 的团队配置。",
                        )
                    } else {
                        self.t(
                            "No saved teams yet. Create a team first to get started.",
                            "还没有保存的团队配置，请先去创建一个团队。",
                        )
                    },
                    Tone::Yellow,
                    false,
                )],
            );
            let items = vec![
                MenuItem::new(
                    Some('1'),
                    self.t("→ Go to Teams & roles", "→ 前往创建团队"),
                    "",
                ),
                MenuItem::new(Some('q'), self.t("← Back", "← 返回"), ""),
            ];
            if pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &card,
                None,
                None,
                &items,
                0,
                true,
            )? == Some(0)
            {
                self.teams_hub()?;
            }
            return Ok(None);
        }
        let header = self.section_header(title_en, title_zh, vec![]);
        let mut items: Vec<MenuItem> = matching
            .iter()
            .enumerate()
            .map(|(i, (name, cfg))| {
                let key = (i < 9).then(|| char::from(b'1' + i as u8));
                let sub = if self.lang == Language::Zh {
                    format!("{} 角色 · 并发 {}", cfg.agents.len(), cfg.max_parallel)
                } else {
                    format!("{} roles · parallel {}", cfg.agents.len(), cfg.max_parallel)
                };
                MenuItem::new(key, name.clone(), sub)
                    .with_badge(cfg.kind().to_ascii_uppercase(), Tone::Blue)
            })
            .collect();
        items.push(MenuItem::new(Some('q'), self.t("← Back", "← 返回"), ""));
        let Some(pick) = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &header,
            None,
            Some(self.t("Choose a team", "选择团队")),
            &items,
            0,
            true,
        )?
        else {
            return Ok(None);
        };
        if pick < matching.len() {
            Ok(Some(matching[pick].clone()))
        } else {
            Ok(None)
        }
    }

    fn new_task(&mut self) -> Result<()> {
        let Some((name, cfg)) = self.pick_saved_team("New Task", "新建任务", false)? else {
            return Ok(());
        };
        let current = env::current_dir().map_err(|_| "current directory unavailable")?;
        begin_form(
            &self.session,
            &self.theme,
            self.t("New Task · Project", "新建任务 · 选择项目目录"),
            Some(self.t(
                "Press Enter to use the current Git directory.",
                "直接按回车使用当前目录（需为已有提交的 Git 仓库）。",
            )),
            &[StyledLine::muted(format!(
                "{}: {name} · {}: {}",
                self.t("Team", "团队"),
                self.t("Current", "当前"),
                short_path(&current)
            ))],
        );
        let path_input = self.field("Git project directory", "Git 项目目录", current.to_str())?;
        let path = path_value(&path_input)?;
        env::set_current_dir(&path).map_err(|_| "cannot open project")?;

        let mode_header = self.section_header(
            "Task Mode",
            "选择执行模式",
            vec![StyledLine::muted(format!(
                "{}: {name} · {}",
                self.t("Team", "团队"),
                short_path(&path)
            ))],
        );
        let mode_items = vec![
            MenuItem::new(
                Some('1'),
                self.t("Single agent", "单智能体任务"),
                self.t(
                    "One focused goal assigned to one role",
                    "一个明确目标交给单个角色完成",
                ),
            ),
            MenuItem::new(
                Some('2'),
                self.t("Multi-agent DAG", "多智能体任务图"),
                self.t(
                    "Split into dependent tasks with parallel waves",
                    "拆分多个带先后依赖的子任务并行推进",
                ),
            ),
            MenuItem::new(Some('q'), self.t("← Cancel", "← 取消"), ""),
        ];
        let Some(mode_pick) = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &mode_header,
            None,
            None,
            &mode_items,
            0,
            true,
        )?
        else {
            return Ok(());
        };
        if mode_pick > 1 {
            return Ok(());
        }

        begin_form(
            &self.session,
            &self.theme,
            self.t("Task Goal", "填写任务目标"),
            Some(self.t(
                "Describe what you want accomplished. Offline preview runs first with zero model calls.",
                "写清任务目标。接下来会先离线预览方案，不会立刻调用模型或花钱。",
            )),
            &[],
        );
        let goal = self.field("Overall task goal", "任务总目标", None)?;
        let mut req = planner::Request {
            goal,
            primary_agent: None,
            work_items: vec![],
            shared_data: String::new(),
        };

        let role_ids: Vec<String> = cfg.agents.keys().cloned().collect();
        if mode_pick == 0 {
            let role = self.pick_role_id(&cfg, &role_ids, cfg.primary_agent.as_deref())?;
            req.primary_agent = Some(role);
        } else {
            let n = self.number("Number of work items", "工作项数量（2 ~ 32）", 2, 2, 32)?;
            for i in 1..=n {
                let role = self.pick_role_id(&cfg, &role_ids, None)?;
                begin_form(
                    &self.session,
                    &self.theme,
                    &if self.lang == Language::Zh {
                        format!("工作项 {i}/{n} · 角色 {role}")
                    } else {
                        format!("Work Item {i}/{n} · Role {role}")
                    },
                    Some(self.t(
                        "Leave dependencies blank for tasks that can start immediately.",
                        "前置依赖留空表示可以第一波直接开始。",
                    )),
                    &[],
                );
                let id = self.field("Task ID", "任务 ID", Some(&format!("task-{i}")))?;
                let item_goal = self.field("Task goal", "子任务目标", None)?;
                let split_csv = |s: String| {
                    s.split(',')
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_owned)
                        .collect()
                };
                let depends_on = split_csv(self.field(
                    "Depends on task IDs (comma separated)",
                    "前置依赖任务 ID（逗号分隔，空=无）",
                    Some(""),
                )?);
                let handoff_from = split_csv(self.field(
                    "Handoff text from direct dependencies",
                    "需要交接文本的直接上游 ID（空=无）",
                    Some(""),
                )?);
                req.work_items.push(DraftTask {
                    id,
                    agent_id: role,
                    goal: item_goal,
                    depends_on,
                    handoff_from,
                });
            }
        }

        let ticket = planner::build(&name, req)?;
        super::record(path, "manual", None, None, &[])?;
        self.preview_and_launch(ticket)
    }

    fn pick_role_id(
        &self,
        cfg: &TeamProfile,
        role_ids: &[String],
        preferred: Option<&str>,
    ) -> Result<String> {
        if role_ids.len() == 1 {
            return Ok(role_ids[0].clone());
        }
        let header = self.section_header("Select Role", "选择负责角色", vec![]);
        let items: Vec<MenuItem> = role_ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let key = (i < 9).then(|| char::from(b'1' + i as u8));
                let (badge, sub, tone) = match &cfg.agents[id] {
                    AgentPreference::Http { profile, .. } => {
                        ("HTTP", safe_text(&profile.model, 28), Tone::Blue)
                    }
                    AgentPreference::Acp { registry_id, .. } => {
                        ("ACP", safe_text(registry_id, 28), Tone::Accent)
                    }
                };
                MenuItem::new(key, id.clone(), sub).with_badge(badge, tone)
            })
            .collect();
        let initial = preferred
            .and_then(|p| role_ids.iter().position(|r| r == p))
            .unwrap_or(0);
        let pick = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &header,
            None,
            None,
            &items,
            initial,
            false,
        )?
        .ok_or("cancelled")?;
        Ok(role_ids[pick].clone())
    }

    fn preview_and_launch(&mut self, ticket: planner::Ticket) -> Result<()> {
        loop {
            let card = self.render_preview_card(&ticket);
            let items = vec![
                #[cfg(all(feature = "http", feature = "acp"))]
                MenuItem::new(
                    Some('r'),
                    self.t("▶ Confirm & launch plan", "▶ 确认并启动执行"),
                    self.t(
                        "Requires run name and explicit 'yes' for external calls/charges",
                        "需命名本次运行，并再次输入 yes 确认外部调用与可能费用",
                    ),
                )
                .with_badge(self.t("RUN", "执行"), Tone::Green),
                MenuItem::new(
                    Some('j'),
                    self.t("{ } View raw preview JSON", "{ } 查看完整原始 JSON"),
                    self.t(
                        "Inspect exact approval ticket payload",
                        "查看精确的预览凭证与完整字段",
                    ),
                ),
                MenuItem::new(
                    Some('q'),
                    self.t("← Preview only, return home", "← 仅预览，不发送请求"),
                    "",
                ),
            ];

            let Some(choice) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &card,
                None,
                Some(self.t("Next step", "下一步")),
                &items,
                items.len() - 1,
                true,
            )?
            else {
                self.set_warn(
                    "Preview only; no request sent.",
                    "仅预览方案，未发送任何请求。",
                );
                return Ok(());
            };

            #[cfg(all(feature = "http", feature = "acp"))]
            if choice == 0 {
                begin_form(
                    &self.session,
                    &self.theme,
                    self.t("Launch Approved Plan", "启动已预览方案"),
                    Some(self.t(
                        "This will run external calls/processes and may incur provider charges.",
                        "确认后会启动真实外部调用/进程，并可能产生对应账号费用。",
                    )),
                    &[StyledLine::muted(format!(
                        "Approval ID: {}",
                        &ticket.approval_id[..ticket.approval_id.len().min(16)]
                    ))],
                );
                let run_name = self.field("New run name", "本次运行名称（小写英文/数字）", None)?;
                if !valid_name(&run_name) {
                    return Err("invalid run name");
                }
                if self.yes_explicit(
                    "Authorize external calls/processes and possible charges? type yes",
                    "确认启动以上方案、授权外部调用及可能费用？输入 yes",
                )? {
                    let id = ticket.approval_id.clone();
                    planner::execute(&run_name, &id, ticket, &["--allow-external".into()])?;
                    self.set_ok(
                        format!("Run \"{run_name}\" finished."),
                        format!("运行「{run_name}」已执行完成。"),
                    );
                    return Ok(());
                }
                self.set_warn(
                    "Preview only; no request sent.",
                    "已取消启动，未发送任何请求。",
                );
                return Ok(());
            }

            let json_idx = usize::from(cfg!(all(feature = "http", feature = "acp")));
            if choice == json_idx {
                let pretty =
                    serde_json::to_string_pretty(&ticket).map_err(|_| "cannot format preview")?;
                let w = box_width();
                let lines: Vec<StyledLine> = pretty
                    .lines()
                    .take(40)
                    .map(|l| StyledLine::plain(l.to_owned()))
                    .collect();
                let raw_card = render_card(&self.theme, Some("Preview JSON"), &lines, w, false);
                pause_screen(&self.session, &self.theme, self.lang, &raw_card)?;
            } else {
                self.set_warn(
                    "Preview only; no request sent.",
                    "仅预览方案，未发送任何请求。",
                );
                return Ok(());
            }
        }
    }

    fn render_preview_card(&self, ticket: &planner::Ticket) -> String {
        let w = box_width();
        let inner = w.saturating_sub(4);
        let s = ticket.summary();
        let mode = s["mode"].as_str().unwrap_or("single");
        let backend = s["backend_kind"].as_str().unwrap_or("-");
        let parallel = s["max_parallel"].as_u64().unwrap_or(1);
        let short_id = &ticket.approval_id[..ticket.approval_id.len().min(12)];

        let mut lines = vec![
            StyledLine::toned(
                split_row(
                    &format!(
                        "{}: {}  ·  {}",
                        self.t("Team", "团队"),
                        ticket.profile_name(),
                        backend.to_ascii_uppercase()
                    ),
                    &format!("ID {short_id}…"),
                    inner,
                ),
                Tone::Accent,
                true,
            ),
            StyledLine::muted(split_row(
                &format!(
                    "{}: {}",
                    self.t("Project", "项目"),
                    short_path(Path::new(ticket.approved_project()))
                ),
                &format!("{mode} · ×{parallel}"),
                inner,
            )),
            StyledLine::muted("─".repeat(inner)),
        ];

        if let Some(waves) = s["waves_assuming_success"].as_array() {
            for (idx, wave) in waves.iter().enumerate() {
                let names = wave
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("  ‖  ")
                    })
                    .unwrap_or_default();
                let label = if self.lang == Language::Zh {
                    format!("波次 {}  ▸  {names}", idx + 1)
                } else {
                    format!("Wave {}  ▸  {names}", idx + 1)
                };
                lines.push(StyledLine::plain(label));
            }
        }
        if let Some(tasks) = s["tasks"].as_array() {
            lines.push(StyledLine::muted("─".repeat(inner)));
            for t in tasks {
                let tid = t["task"].as_str().unwrap_or("?");
                let agent = t["agent"].as_str().unwrap_or("?");
                let bk = t["backend"].as_str().unwrap_or("?");
                let cost_str = t["estimated_cost_nusd"]
                    .as_u64()
                    .map(format_nusd)
                    .unwrap_or_else(|| self.t("unknown", "未知").into());
                let tok_str = t["known_text_tokens_estimate"]
                    .as_u64()
                    .map(|n| format!("~{n} tok"))
                    .unwrap_or_else(|| self.t("ext", "外部").into());
                lines.push(StyledLine::muted(split_row(
                    &format!("• {tid} ({agent} · {bk})"),
                    &format!("{tok_str} · {cost_str}"),
                    inner,
                )));
            }
        }
        let total_cost = s["estimated_total_cost_nusd"]
            .as_u64()
            .map(format_nusd)
            .unwrap_or_else(|| {
                self.t("Unknown (external/unpriced)", "未知（含外部或未设费率）")
                    .into()
            });
        let max_time = s["configured_wave_timeout_sum_ms"]
            .as_u64()
            .map(|ms| format!("≤ {}s", ms / 1000))
            .unwrap_or_else(|| self.t("Unknown", "未知").into());
        lines.push(StyledLine::muted("─".repeat(inner)));
        lines.push(StyledLine::toned(
            split_row(
                &format!("{}: {total_cost}", self.t("Est. cost", "预估费用")),
                &format!("{}: {max_time}", self.t("Timeout cap", "超时上限")),
                inner,
            ),
            Tone::Yellow,
            false,
        ));
        lines.push(StyledLine::toned(
            self.t(
                "✓ Offline preview · 0 planner calls · Explicit approval required",
                "✓ 离线预览完成 · 未调用任何模型 · 需明确确认才会执行",
            ),
            Tone::Green,
            false,
        ));
        render_card(
            &self.theme,
            Some(self.t("Candidate Plan Preview", "候选执行方案预览")),
            &lines,
            w,
            true,
        )
    }

    fn history_hub(&mut self) -> Result<()> {
        loop {
            let mut rows: Vec<_> = state()?.projects.into_values().collect();
            rows.sort_by_key(|p| std::cmp::Reverse(p.last_used_ms));
            let now = now_ms();
            let header = self.section_header(
                "Project History",
                "历史项目",
                vec![StyledLine::muted(if rows.is_empty() {
                    self.t(
                        "No projects recorded yet. Dagtie only indexes projects you explicitly run.",
                        "暂无记录。Dagtie 只会记录你明确运行过的项目，不会扫描硬盘。",
                    )
                    .to_owned()
                } else if self.lang == Language::Zh {
                    format!("共记录 {} 个明确使用过的项目（按最近使用排序）", rows.len())
                } else {
                    format!("{} explicitly used project(s), most recent first", rows.len())
                })],
            );

            let mut items = Vec::new();
            for (idx, p) in rows.iter().enumerate() {
                let key = (idx < 9).then(|| char::from(b'1' + idx as u8));
                let age = format_age(p.last_used_ms, now, self.lang);
                let status = format_status_counts(&p.status);
                let sub = if status.is_empty() {
                    age
                } else {
                    format!("{age}  ·  {status}")
                };
                let mut item = MenuItem::new(key, short_path(&p.path), sub);
                if let Some(prof) = &p.profile {
                    item = item.with_badge(safe_text(prof, 14), Tone::Blue);
                }
                items.push(item);
            }
            items.push(MenuItem::new(Some('q'), self.t("← Back", "← 返回首页"), ""));

            let banner = self.banner.take();
            let Some(choice) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &header,
                banner.as_ref(),
                None,
                &items,
                0,
                true,
            )?
            else {
                return Ok(());
            };
            if choice >= rows.len() {
                return Ok(());
            }
            let p = &rows[choice];
            let Some(path_str) = p.path.to_str() else {
                return Err("non UTF-8 project path");
            };
            let detail = self.section_header(
                "Project Actions",
                "项目操作",
                vec![
                    StyledLine::accent(short_path(&p.path)),
                    StyledLine::muted(format!(
                        "{}  ·  {}: {}",
                        format_age(p.last_used_ms, now, self.lang),
                        self.t("Team", "团队"),
                        p.profile.as_deref().unwrap_or("-")
                    )),
                ],
            );
            let ops = vec![
                MenuItem::new(
                    Some('1'),
                    self.t("Open project directory", "切换到此项目目录"),
                    self.t("Make this the active workspace", "设为当前工作目录"),
                ),
                MenuItem::new(
                    Some('2'),
                    self.t("Resume saved run", "续做已保存的运行"),
                    self.t(
                        "Requires saved mixed profile & confirmation",
                        "需已保存混合方案并再次确认",
                    ),
                ),
                MenuItem::new(
                    Some('3'),
                    self.t("Forget from index", "仅从列表移除"),
                    self.t(
                        "Keeps all project files & Git data intact",
                        "不删除任何项目文件或 Git 记录",
                    ),
                )
                .with_badge(self.t("FORGET", "移除"), Tone::Yellow),
                MenuItem::new(Some('q'), self.t("← Back", "← 返回"), ""),
            ];
            let Some(op) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &detail,
                None,
                None,
                &ops,
                0,
                true,
            )?
            else {
                continue;
            };
            match op {
                0 => {
                    let verified = path_value(path_str)?;
                    if verified != p.path {
                        return Err("indexed project path changed");
                    }
                    env::set_current_dir(&verified).map_err(|_| "cannot open indexed project")?;
                    super::record(verified, "manual", None, None, &[])?;
                    self.set_ok(
                        format!("Opened {}.", short_path(&p.path)),
                        format!("已切换到项目：{}", short_path(&p.path)),
                    );
                    return Ok(());
                }
                1 => {
                    begin_form(
                        &self.session,
                        &self.theme,
                        self.t("Resume Saved Run", "续做已保存运行"),
                        Some(self.t(
                            "External calls and provider charges may occur.",
                            "续做会触发外部调用并可能产生费用。",
                        )),
                        &[StyledLine::accent(short_path(&p.path))],
                    );
                    if self.yes_explicit(
                        "Resume with external calls and possible charges? type yes",
                        "确认续做并授权外部调用及可能费用？输入 yes",
                    )? {
                        super::entry(
                            "projects",
                            &["resume".into(), path_str.into(), "--allow-external".into()],
                        )?;
                        self.set_ok("Saved run resumed.", "已续做完成。");
                        return Ok(());
                    }
                }
                2 => {
                    super::entry("projects", &["forget".into(), path_str.into()])?;
                    self.set_ok(
                        "Removed from project index.",
                        "已从历史列表移除（原文件未动）。",
                    );
                }
                _ => {}
            }
        }
    }

    #[cfg(feature = "http")]
    fn budget_hub(&mut self) -> Result<()> {
        loop {
            let accounts = crate::account::list_local();
            let cwd = env::current_dir().map_err(|_| "current directory unavailable")?;
            let header = self.section_header(
                "Local HTTP Budget",
                "本地花费上限与预算账户",
                vec![
                    StyledLine::muted(format!(
                        "{}: {}",
                        self.t("Workspace", "当前目录"),
                        short_path(&cwd)
                    )),
                    StyledLine::muted(self.t(
                        "Local caps prevent runaway HTTP charges. Never makes payments; external ACP bills are separate.",
                        "本地预算只用于防超支拦截，不发生扣款；外部助手账户费用另计。",
                    )),
                ],
            );

            let mut items = vec![
                MenuItem::new(
                    Some('n'),
                    self.t("+ Create local budget account", "+ 新建本地预算账户"),
                    self.t(
                        "Set spending cap in USD and model rates per 1M tokens",
                        "按美元设置上限与每百万 Token 单价",
                    ),
                )
                .with_badge("NEW", Tone::Accent),
            ];
            for (idx, acc) in accounts.iter().enumerate() {
                let key = (idx < 9).then(|| char::from(b'1' + idx as u8));
                let (sub, badge, tone) = match crate::account::status_report(acc) {
                    Ok(v) => {
                        let spent = v["spent_nusd"].as_u64().unwrap_or(0);
                        let cap = v["state"]["policy"]["project_nusd"].as_u64().unwrap_or(0);
                        let unresolved = v["unresolved"].as_array().is_some_and(|a| !a.is_empty());
                        let bar = progress_bar(spent, cap.max(1), 10);
                        let sub = format!("{bar}  {} / {}", format_nusd(spent), format_nusd(cap));
                        if unresolved {
                            (sub, self.t("CHECK", "待核对"), Tone::Yellow)
                        } else {
                            (sub, self.t("OK", "正常"), Tone::Green)
                        }
                    }
                    Err(_) => (
                        self.t("Unable to read status", "无法读取状态").into(),
                        self.t("ERR", "异常"),
                        Tone::Red,
                    ),
                };
                items.push(MenuItem::new(key, acc.clone(), sub).with_badge(badge, tone));
            }
            items.push(MenuItem::new(Some('q'), self.t("← Back", "← 返回首页"), ""));

            let banner = self.banner.take();
            let Some(choice) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &header,
                banner.as_ref(),
                None,
                &items,
                0,
                true,
            )?
            else {
                return Ok(());
            };
            if choice == 0 {
                if let Err(e) = self.create_budget() {
                    if e == "terminal closed" {
                        return Err(e);
                    }
                    self.banner = Some(Banner::err(e));
                }
            } else if choice <= accounts.len() {
                let acc = &accounts[choice - 1];
                self.show_budget_detail(acc)?;
            } else {
                return Ok(());
            }
        }
    }

    #[cfg(feature = "http")]
    fn show_budget_detail(&self, name: &str) -> Result<()> {
        let v = crate::account::status_report(name)?;
        let spent = v["spent_nusd"].as_u64().unwrap_or(0);
        let held = v["reserved_nusd"].as_u64().unwrap_or(0);
        let cap = v["state"]["policy"]["project_nusd"].as_u64().unwrap_or(0);
        let avail = v["available_nusd"]
            .as_u64()
            .map(format_nusd)
            .unwrap_or_else(|| {
                self.t("Locked (reconcile needed)", "锁定（有待核对预留）")
                    .into()
            });
        let w = box_width();
        let inner = w.saturating_sub(4);
        let bar = progress_bar(spent.saturating_add(held), cap.max(1), 22);
        let mut lines = vec![
            StyledLine::toned(
                format!("{bar}  {} / {}", format_nusd(spent), format_nusd(cap)),
                Tone::Accent,
                true,
            ),
            StyledLine::plain(split_row(
                &format!("{}: {}", self.t("Available", "可用余额"), avail),
                &format!("{}: {}", self.t("Reserved", "在途预留"), format_nusd(held)),
                inner,
            )),
            StyledLine::muted("─".repeat(inner)),
        ];
        if let Some(rates) = v["state"]["policy"]["rates"].as_object() {
            for (model, r) in rates {
                let inp = r["input"].as_u64().unwrap_or(0);
                let cac = r["cached"].as_u64().unwrap_or(0);
                let out = r["output"].as_u64().unwrap_or(0);
                lines.push(StyledLine::plain(format!("• {}", safe_text(model, 48))));
                lines.push(StyledLine::muted(format!(
                    "  {} {} · {} {} · {} {}",
                    self.t("In", "输入"),
                    format_rate_per_m(inp),
                    self.t("Cache", "缓存"),
                    format_rate_per_m(cac),
                    self.t("Out", "输出"),
                    format_rate_per_m(out),
                )));
            }
        }
        let card = render_card(
            &self.theme,
            Some(&format!("{} · {name}", self.t("Budget", "预算账户"))),
            &lines,
            w,
            true,
        );
        pause_screen(&self.session, &self.theme, self.lang, &card)
    }

    #[cfg(feature = "http")]
    fn create_budget(&mut self) -> Result<()> {
        use rust_agent_cli_dev::billing::{Budget, Rate};
        let Some((team_name, profile)) =
            self.pick_saved_team("Create Local Budget", "新建本地预算账户", true)?
        else {
            return Ok(());
        };
        let current = env::current_dir().map_err(|_| "current directory unavailable")?;
        begin_form(
            &self.session,
            &self.theme,
            self.t("Create Local Budget Account", "新建本地预算账户"),
            Some(self.t(
                "Enter amounts in normal USD (e.g. 5 or 0.50). Rates are USD per 1M tokens.",
                "金额直接填美元即可（如 5 或 0.50），单价填「每百万 Token 多少美元」。",
            )),
            &[StyledLine::muted(format!(
                "{}: {team_name}",
                self.t("Team", "团队")
            ))],
        );
        let name = self.field(
            "Budget account name",
            "预算账户名（需与团队设置一致）",
            profile.http_account.as_deref(),
        )?;
        if profile.http_account.as_deref() != Some(name.as_str()) {
            return Err("account name must match the team's saved http_account");
        }
        let dir_in = self.field("Git project directory", "Git 项目目录", current.to_str())?;
        let path = path_value(&dir_in)?;
        project_base(&path)?;
        env::set_current_dir(&path).map_err(|_| "cannot open project")?;

        let cap_raw = self.field(
            "Project cap in USD (e.g. 5 or 1.00)",
            "项目总花费上限（美元，例如 5 或 1.00）",
            Some("1.00"),
        )?;
        let cap = parse_usd_to_nusd(&cap_raw)?;
        if cap == 0 {
            return Err("project cap must be greater than zero");
        }

        let mut policy = Budget {
            project_nusd: Some(cap),
            ..Budget::default()
        };
        for agent in profile.agents.values() {
            let AgentPreference::Http { profile, .. } = agent else {
                continue;
            };
            if policy.rates.contains_key(&profile.model) {
                continue;
            }
            println!(
                "\n  {} {}",
                self.theme.paint("◆", Tone::Blue, true),
                self.theme
                    .paint(&safe_text(&profile.model, 64), Tone::Blue, true)
            );
            let input = parse_per_million_to_nusd(&self.field(
                "Input rate (USD / 1M tokens, e.g. 1.00)",
                "非缓存输入单价（美元/百万 Token，例如 1.00）",
                Some("1.00"),
            )?)?;
            let cached = parse_per_million_to_nusd(&self.field(
                "Cached input rate (USD / 1M tokens, e.g. 0.10)",
                "缓存输入单价（美元/百万 Token，例如 0.10）",
                Some("0.10"),
            )?)?;
            let output = parse_per_million_to_nusd(&self.field(
                "Output rate (USD / 1M tokens, e.g. 2.00)",
                "输出单价（美元/百万 Token，例如 2.00）",
                Some("2.00"),
            )?)?;
            if input == 0 || output == 0 {
                return Err("positive input and output rates are required");
            }
            policy.rates.insert(
                profile.model.clone(),
                Rate {
                    input,
                    cached,
                    output,
                },
            );
        }
        if policy.rates.is_empty() {
            return Err("no HTTP roles in selected team");
        }

        let w = box_width();
        let mut lines = vec![
            StyledLine::accent(format!(
                "{}: {name}  ·  {}: {} ({cap} nUSD)",
                self.t("Account", "账户"),
                self.t("Cap", "上限"),
                format_nusd(cap)
            )),
            StyledLine::muted(format!(
                "{}: {}",
                self.t("Project", "项目"),
                short_path(&path)
            )),
        ];
        for (model, rate) in &policy.rates {
            lines.push(StyledLine::plain(format!(
                "• {}  {} / {} / {}",
                safe_text(model, 24),
                format_rate_per_m(rate.input),
                format_rate_per_m(rate.cached),
                format_rate_per_m(rate.output),
            )));
        }
        let card = render_card(
            &self.theme,
            Some(self.t("Confirm Local Budget", "确认创建本地预算")),
            &lines,
            w,
            true,
        );
        let confirm = vec![
            MenuItem::new(
                Some('y'),
                self.t("✓ Create local budget", "✓ 确认创建（不联网、不付款）"),
                "",
            )
            .with_badge(self.t("CREATE", "创建"), Tone::Green),
            MenuItem::new(Some('q'), self.t("← Cancel", "← 取消"), ""),
        ];
        if pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &card,
            None,
            None,
            &confirm,
            0,
            true,
        )? == Some(0)
        {
            crate::account::init_policy(&name, policy)?;
            self.set_ok(
                format!(
                    "Created local budget \"{name}\" (cap {}).",
                    format_nusd(cap)
                ),
                format!(
                    "已创建本地预算「{name}」（上限 {}，未产生任何扣款）。",
                    format_nusd(cap)
                ),
            );
        }
        Ok(())
    }

    fn diagnostics_hub(&mut self) -> Result<()> {
        let runs = discover_local_runs();
        let header = self.section_header(
            "Context Health",
            "上下文与缓存体检",
            vec![StyledLine::muted(self.t(
                "Reads local logs and checkpoints only — zero model calls, never loads API keys.",
                "纯本地只读检查，不联网、不发模型请求、不读取密钥。",
            ))],
        );
        let mut items = Vec::new();
        for (i, (scope, name)) in runs.iter().enumerate() {
            let key = (i < 9).then(|| char::from(b'1' + i as u8));
            let tone = if scope == "mixed" {
                Tone::Green
            } else {
                Tone::Blue
            };
            items.push(
                MenuItem::new(
                    key,
                    name.clone(),
                    self.t("Inspect saved run health", "查看此次运行的体检报告"),
                )
                .with_badge(scope.to_ascii_uppercase(), tone),
            );
        }
        items.push(MenuItem::new(
            Some('m'),
            self.t("+ Enter run name manually", "+ 手动输入运行名称"),
            self.t(
                "Specify team or mixed run name",
                "手动填写 team 或 mixed 运行名",
            ),
        ));
        items.push(MenuItem::new(Some('q'), self.t("← Back", "← 返回首页"), ""));

        let Some(pick) = pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &header,
            None,
            Some(if runs.is_empty() {
                self.t(
                    "No runs detected in current directory",
                    "当前目录暂无已保存运行记录",
                )
            } else {
                self.t(
                    "Detected runs in current repository",
                    "检测到当前仓库的运行记录",
                )
            }),
            &items,
            0,
            true,
        )?
        else {
            return Ok(());
        };
        let (scope, run_name) = if pick < runs.len() {
            runs[pick].clone()
        } else if pick == runs.len() {
            begin_form(
                &self.session,
                &self.theme,
                self.t("Inspect Run Health", "查看指定运行体检"),
                None,
                &[],
            );
            let scope = self.field(
                "Run type (team or mixed)",
                "运行类型（team 或 mixed）",
                Some("mixed"),
            )?;
            let name = self.field("Run name", "运行名称", None)?;
            (scope, name)
        } else {
            return Ok(());
        };

        let report = crate::health_report(&[scope.clone(), run_name.clone()])?;
        self.show_health_report(&scope, &run_name, &report)
    }

    fn show_health_report(&self, scope: &str, name: &str, report: &Value) -> Result<()> {
        let w = box_width();
        let inner = w.saturating_sub(4);
        let state_s = report["state"].as_str().unwrap_or("unknown");
        let usage = report
            .get("usage")
            .or_else(|| report.get("http_usage"))
            .unwrap_or(&Value::Null);
        let cache = &usage["cache"];
        let counts = &cache["counts"];
        let totals = &usage["totals"]["project"];

        let mut lines = vec![
            StyledLine::toned(
                split_row(
                    &format!("{} · {name}", scope.to_ascii_uppercase()),
                    &format!("{}: {state_s}", self.t("State", "状态")),
                    inner,
                ),
                Tone::Accent,
                true,
            ),
            StyledLine::muted("─".repeat(inner)),
        ];

        if let Some(hit_bps) = cache["observed_hit_bps"].as_u64() {
            let cov_bps = cache["coverage_of_reported_input_bps"]
                .as_u64()
                .unwrap_or(0);
            let bar = progress_bar(hit_bps, 10_000, 16);
            lines.push(StyledLine::toned(
                format!(
                    "{}: {bar}  {}.{}%  ({} {}.{}%)",
                    self.t("Cache hit", "缓存命中"),
                    hit_bps / 100,
                    (hit_bps % 100) / 10,
                    self.t("coverage", "覆盖率"),
                    cov_bps / 100,
                    (cov_bps % 100) / 10
                ),
                Tone::Green,
                false,
            ));
        } else {
            lines.push(StyledLine::toned(
                self.t(
                    "Cache hit: unknown (no reported cache field in records)",
                    "缓存命中：未知（日志中无服务端缓存字段）",
                ),
                Tone::Yellow,
                false,
            ));
        }

        let input_tok = counts["input_tokens_reported"].as_u64().unwrap_or(0);
        let cached_tok = counts["cached_tokens_reported"].as_u64().unwrap_or(0);
        let output_tok = totals["output"].as_u64().unwrap_or(0);
        let calls = counts["calls"].as_u64().unwrap_or(0);
        lines.push(StyledLine::plain(format!(
            "{}: {calls}  ·  {}: {input_tok}  ·  {}: {cached_tok}  ·  {}: {output_tok}",
            self.t("Calls", "调用"),
            self.t("In", "输入"),
            self.t("Cached", "缓存"),
            self.t("Out", "输出"),
        )));

        let est_cost = totals["cost_nusd"]
            .as_u64()
            .map(format_nusd)
            .unwrap_or_else(|| self.t("Unknown", "未知").into());
        lines.push(StyledLine::muted(format!(
            "{}: {est_cost} ({})",
            self.t("Local cost estimate", "本地估算费用"),
            self.t("not an invoice", "非正式账单")
        )));

        if let Some(fails) = report["unsuccessful_tasks"].as_array()
            && !fails.is_empty()
        {
            lines.push(StyledLine::toned(
                if self.lang == Language::Zh {
                    format!("! 有 {} 项任务未成功完成", fails.len())
                } else {
                    format!("! {} unsuccessful task(s)", fails.len())
                },
                Tone::Yellow,
                true,
            ));
        }

        let card = render_card(
            &self.theme,
            Some(self.t("Context Health Report", "上下文体检报告")),
            &lines,
            w,
            true,
        );
        let items = vec![
            MenuItem::new(
                Some('j'),
                self.t("{ } View full JSON report", "{ } 查看完整原始 JSON"),
                "",
            ),
            MenuItem::new(Some('q'), self.t("← Back", "← 返回"), ""),
        ];
        if pick_menu(
            &self.session,
            &self.theme,
            self.lang,
            &card,
            None,
            None,
            &items,
            1,
            true,
        )? == Some(0)
        {
            let pretty =
                serde_json::to_string_pretty(report).map_err(|_| "cannot format report")?;
            let raw_lines: Vec<StyledLine> = pretty
                .lines()
                .take(40)
                .map(|l| StyledLine::plain(l.to_owned()))
                .collect();
            let raw_card = render_card(&self.theme, Some("Health JSON"), &raw_lines, w, false);
            pause_screen(&self.session, &self.theme, self.lang, &raw_card)?;
        }
        Ok(())
    }

    fn settings_hub(&mut self) -> Result<()> {
        loop {
            let s = state()?;
            let dir = root()?;
            let private_ok = private_dir(&dir, false).unwrap_or(false);
            let w = box_width();
            let inner = w.saturating_sub(4);

            let lines = vec![
                StyledLine::plain(split_row(
                    &format!(
                        "{}: {}",
                        self.t("Language", "界面语言"),
                        if self.lang == Language::Zh {
                            "简体中文"
                        } else {
                            "English"
                        }
                    ),
                    &format!(
                        "{}: {}",
                        self.t("Color", "终端配色"),
                        if self.theme.color {
                            self.t("On", "开启")
                        } else {
                            self.t("Off (NO_COLOR)", "关闭")
                        }
                    ),
                    inner,
                )),
                StyledLine::toned(
                    split_row(
                        &format!("{}: {}", self.t("Config dir", "偏好目录"), short_path(&dir)),
                        if private_ok {
                            self.t("0700 Private ✓", "私有权限 ✓")
                        } else {
                            self.t("Not initialized", "尚未写入")
                        },
                        inner,
                    ),
                    if private_ok { Tone::Green } else { Tone::Muted },
                    false,
                ),
                StyledLine::muted(if self.lang == Language::Zh {
                    format!(
                        "已保存 {} 个团队 · {} 个项目 · 版本 v{}",
                        s.profiles.len(),
                        s.projects.len(),
                        env!("CARGO_PKG_VERSION")
                    )
                } else {
                    format!(
                        "{} saved team(s) · {} indexed project(s) · v{}",
                        s.profiles.len(),
                        s.projects.len(),
                        env!("CARGO_PKG_VERSION")
                    )
                }),
            ];
            let header = render_card(
                &self.theme,
                Some(self.t("Settings & Environment", "偏好设置与环境自检")),
                &lines,
                w,
                true,
            );
            let detected = discovery::scan();
            let ready_badge = if self.lang == Language::Zh {
                format!("{} 可直连", detected.ready.len())
            } else {
                format!("{} READY", detected.ready.len())
            };
            let items = vec![
                MenuItem::new(
                    Some('1'),
                    self.t("Switch language", "切换界面语言"),
                    self.t("English / 简体中文", "简体中文 / English"),
                ),
                MenuItem::new(
                    Some('2'),
                    self.t("Detected local agents", "本机已识别助手"),
                    self.t(
                        "View installed agents ready to bind to roles",
                        "查看可直连的本机助手与待适配工具",
                    ),
                )
                .with_badge(
                    ready_badge,
                    if detected.ready.is_empty() {
                        Tone::Muted
                    } else {
                        Tone::Green
                    },
                ),
                MenuItem::new(
                    Some('3'),
                    self.t("Environment readiness check", "环境与外部助手自检"),
                    self.t(
                        "Check env vars & registry files (never reads secrets)",
                        "核对环境变量与注册表是否就绪（不读密钥）",
                    ),
                ),
                MenuItem::new(
                    Some('4'),
                    self.t("Monitor panel commands", "查看监视面板用法"),
                    self.t(
                        "How to launch the read-only dagtie-tui dashboard",
                        "查看只读监视面板的快速启动命令",
                    ),
                ),
                MenuItem::new(Some('q'), self.t("← Back", "← 返回首页"), ""),
            ];
            let banner = self.banner.take();
            let Some(choice) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &header,
                banner.as_ref(),
                None,
                &items,
                0,
                true,
            )?
            else {
                return Ok(());
            };
            match choice {
                0 => self.choose_language()?,
                1 => self.show_local_agents()?,
                2 => self.show_env_readiness()?,
                3 => {
                    let guide = render_card(
                        &self.theme,
                        Some(self.t("Read-Only Monitor Panel", "只读监视面板")),
                        &[
                            StyledLine::muted(self.t(
                                "Open a second terminal to watch local logs, budgets and task status live:",
                                "可另开一个终端窗口实时查看本地进度、费用与上下文（不调用模型）：",
                            )),
                            StyledLine::accent("  dagtie-tui team <RUN_NAME>"),
                            StyledLine::accent(
                                "  dagtie-tui journal <MODEL> <SUMMARY> <RATES> <EVENTS.jsonl>",
                            ),
                            StyledLine::muted(self.t(
                                "Shortcuts inside monitor: 1-4 / Tab switch tabs · j/k scroll · r refresh · q quit",
                                "面板快捷键：1-4 / Tab 切页 · ↑↓/j/k 滚动 · r 刷新 · q 退出",
                            )),
                        ],
                        w,
                        true,
                    );
                    pause_screen(&self.session, &self.theme, self.lang, &guide)?;
                }
                _ => return Ok(()),
            }
        }
    }

    fn show_local_agents(&mut self) -> Result<()> {
        loop {
            let scan = discovery::scan();
            let installable = scan.installable();
            let managed = discovery::managed_registry_path()?;
            let w = box_width();
            let inner = w.saturating_sub(4);
            let mut lines = Vec::new();
            if scan.ready.is_empty() {
                lines.push(StyledLine::toned(
                    self.t(
                        "No ACP-ready local agents detected on PATH yet.",
                        "暂未在常用目录检测到支持 ACP 直连的助手。",
                    ),
                    Tone::Yellow,
                    false,
                ));
            } else {
                lines.push(StyledLine::accent(self.t(
                    "Ready to bind directly to roles (ACP v1):",
                    "可直接接入角色（支持 ACP v1 直连）：",
                )));
                for a in &scan.ready {
                    let loc = if a.is_managed_adapter() {
                        self.t("managed adapter", "已装入 ~/.dagtie/adapters")
                            .to_owned()
                    } else {
                        short_path(&a.display_path)
                    };
                    lines.push(StyledLine::toned(
                        split_row(
                            &format!("✓ {}  ({})", a.label, a.command_preview()),
                            &loc,
                            inner,
                        ),
                        Tone::Green,
                        false,
                    ));
                }
            }
            if !scan.needs_adapter.is_empty() {
                lines.push(StyledLine::muted("─".repeat(inner)));
                lines.push(StyledLine::plain(self.t(
                    "Also installed on this machine (not directly ACP-ready):",
                    "另检测到本机已安装（需适配器或暂不支持直连）：",
                )));
                for cli in &scan.needs_adapter {
                    lines.push(StyledLine::toned(
                        split_row(
                            &format!("○ {}", cli.label),
                            self.t(cli.note_en, cli.note_zh),
                            inner,
                        ),
                        Tone::Yellow,
                        false,
                    ));
                    lines.push(StyledLine::muted(format!("  {}", short_path(&cli.binary))));
                }
            }
            lines.push(StyledLine::muted("─".repeat(inner)));
            lines.push(StyledLine::muted(format!(
                "{}: {}",
                self.t("Managed registry", "本地私有注册表"),
                short_path(&managed)
            )));
            lines.push(StyledLine::muted(self.t(
                "Detection is read-only: never launches agents or reads login tokens.",
                "仅做本机路径识别，不启动程序、不读取任何账号凭据。",
            )));
            let card = render_card(
                &self.theme,
                Some(self.t("Detected Local Agents", "本机已识别助手")),
                &lines,
                w,
                true,
            );
            if installable.is_empty() {
                return pause_screen(&self.session, &self.theme, self.lang, &card);
            }
            let names = installable
                .iter()
                .map(|c| c.label)
                .collect::<Vec<_>>()
                .join(" / ");
            let items = vec![
                MenuItem::new(
                    Some('i'),
                    self.t(
                        "⬇ Install missing official adapter(s)",
                        "⬇ 一键安装缺失的官方适配器",
                    ),
                    if self.lang == Language::Zh {
                        format!("下载官方适配器（{names}）到 ~/.dagtie/adapters")
                    } else {
                        format!("Download official adapter(s) ({names}) into ~/.dagtie/adapters")
                    },
                )
                .with_badge(self.t("AUTH", "需授权"), Tone::Yellow),
                MenuItem::new(Some('q'), self.t("← Back", "← 返回"), ""),
            ];
            let banner = self.banner.take();
            let Some(choice) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &card,
                banner.as_ref(),
                None,
                &items,
                0,
                true,
            )?
            else {
                return Ok(());
            };
            if choice == 0 {
                if let Err(e) = self.install_adapters_flow(&scan) {
                    if e == "terminal closed" {
                        return Err(e);
                    }
                    self.banner = Some(Banner::err(e));
                }
            } else {
                return Ok(());
            }
        }
    }

    fn install_adapters_flow(&mut self, scan: &discovery::ScanResult) -> Result<()> {
        let installable = scan.installable();
        if installable.is_empty() {
            return Ok(());
        }
        if discovery::find_npm().is_none() {
            self.set_warn(
                "npm not found on this machine. Install Node.js/npm first to download adapters.",
                "未检测到 npm，请先安装 Node.js / npm 后再使用一键安装。",
            );
            return Ok(());
        }

        let selected: Vec<(&str, &str)> = if installable.len() == 1 {
            vec![(
                installable[0].label,
                installable[0].adapter_package.ok_or("missing adapter")?,
            )]
        } else {
            let header = self.section_header(
                "Install Official ACP Adapters",
                "安装官方 ACP 适配器",
                vec![StyledLine::muted(self.t(
                    "Installed privately in ~/.dagtie/adapters (no sudo, no global npm edits).",
                    "会装入私有目录 ~/.dagtie/adapters（无需管理员权限，不改全局环境）。",
                ))],
            );
            let all_names = installable
                .iter()
                .map(|c| c.label)
                .collect::<Vec<_>>()
                .join(" + ");
            let mut items = vec![
                MenuItem::new(
                    Some('a'),
                    self.t("Install all detected", "一键全部安装"),
                    all_names,
                )
                .with_badge(self.t("ALL", "全部"), Tone::Accent),
            ];
            for (idx, cli) in installable.iter().enumerate() {
                let pkg = cli.adapter_package.unwrap_or("");
                items.push(MenuItem::new(
                    Some(char::from(b'1' + idx as u8)),
                    cli.label,
                    pkg,
                ));
            }
            items.push(MenuItem::new(Some('q'), self.t("← Cancel", "← 取消"), ""));
            let Some(pick) = pick_menu(
                &self.session,
                &self.theme,
                self.lang,
                &header,
                None,
                Some(self.t("Select adapter(s)", "选择要安装的适配器")),
                &items,
                0,
                true,
            )?
            else {
                return Ok(());
            };
            if pick == 0 {
                installable
                    .iter()
                    .filter_map(|c| c.adapter_package.map(|p| (c.label, p)))
                    .collect()
            } else if pick <= installable.len() {
                let c = installable[pick - 1];
                vec![(c.label, c.adapter_package.ok_or("missing adapter")?)]
            } else {
                return Ok(());
            }
        };

        let prefix = discovery::adapters_dir()?;
        let pkgs: Vec<&str> = selected.iter().map(|(_, p)| *p).collect();
        let pkg_list = pkgs.join(" ");
        let labels = selected
            .iter()
            .map(|(l, _)| *l)
            .collect::<Vec<_>>()
            .join(" · ");

        begin_form(
            &self.session,
            &self.theme,
            self.t("Authorize Adapter Download", "确认授权下载官方适配器"),
            Some(self.t(
                "Requires network access to npm. Installs into ~/.dagtie/adapters only; never reads keys or uploads code.",
                "需要联网从 npm 官方源下载公开适配器包。仅装入私有目录，不改系统全局环境，不读取任何密钥或代码。",
            )),
            &[
                StyledLine::accent(format!("{}: {labels}", self.t("Enable", "启用助手"))),
                StyledLine::plain(format!(
                    "npm --prefix {} install --no-audit --no-fund {pkg_list}",
                    short_path(&prefix)
                )),
            ],
        );

        if !self.yes_explicit(
            "Authorize network download and install? type yes",
            "同意联网并下载安装以上官方适配器？输入 yes",
        )? {
            self.set_warn(
                "Download cancelled; no network request made.",
                "已取消下载，未发起任何网络请求。",
            );
            return Ok(());
        }

        println!(
            "\n  {}",
            self.theme.paint(
                self.t(
                    "Downloading official adapter(s) via npm, please wait…",
                    "正在通过 npm 下载安装官方适配器，请稍候…",
                ),
                Tone::Accent,
                true,
            )
        );
        let _ = std::io::Write::flush(&mut std::io::stdout());
        discovery::install_adapters(&pkgs)?;
        self.set_ok(
            format!("Installed adapter(s) for {labels} — ready to bind!"),
            format!("已安装官方适配器（{labels}），现在可直接接入角色！"),
        );
        Ok(())
    }

    fn show_env_readiness(&self) -> Result<()> {
        let saved = state()?.profiles;
        let mut envs = BTreeSet::new();
        let mut registries = BTreeSet::new();
        for p in saved.values() {
            if let Some(reg) = &p.config.acp_registry {
                registries.insert(reg.clone());
            }
            for agent in p.config.agents.values() {
                if let AgentPreference::Http {
                    url_env, key_env, ..
                } = agent
                {
                    envs.insert(url_env.clone());
                    envs.insert(key_env.clone());
                }
            }
        }

        let w = box_width();
        let inner = w.saturating_sub(4);
        let mut lines = Vec::new();
        if envs.is_empty() && registries.is_empty() {
            lines.push(StyledLine::muted(self.t(
                "No saved teams reference external env vars or registries yet.",
                "目前还没有团队引用外部环境变量或外部助手注册表。",
            )));
        } else {
            for var in &envs {
                let is_set = env::var_os(var).is_some();
                lines.push(StyledLine::toned(
                    split_row(
                        &format!("ENV  {var}"),
                        if is_set {
                            self.t("✓ set in shell", "✓ 当前终端已设置")
                        } else {
                            self.t("○ not set", "○ 未设置")
                        },
                        inner,
                    ),
                    if is_set { Tone::Green } else { Tone::Yellow },
                    false,
                ));
            }
            for reg in &registries {
                let ok = reg.is_file();
                lines.push(StyledLine::toned(
                    split_row(
                        &format!("ACP  {}", short_path(reg)),
                        if ok {
                            self.t("✓ file found", "✓ 文件存在")
                        } else {
                            self.t("○ missing", "○ 找不到文件")
                        },
                        inner,
                    ),
                    if ok { Tone::Green } else { Tone::Yellow },
                    false,
                ));
            }
            lines.push(StyledLine::muted(self.t(
                "Values are never read or printed during this check.",
                "自检只核对存在性，绝不读取或打印任何密钥内容。",
            )));
        }
        let card = render_card(
            &self.theme,
            Some(self.t("Environment Readiness", "环境与外部助手自检")),
            &lines,
            w,
            true,
        );
        pause_screen(&self.session, &self.theme, self.lang, &card)
    }
}

fn format_status_counts(status: &BTreeMap<String, usize>) -> String {
    let mut parts = Vec::new();
    for (k, v) in status {
        if *v == 0 {
            continue;
        }
        let sym = match k.as_str() {
            "succeeded" => "✓",
            "failed" | "conflict" => "✕",
            "pending" | "running" => "…",
            _ => "•",
        };
        parts.push(format!("{sym} {v}"));
    }
    parts.join(" ")
}

fn discover_local_runs() -> Vec<(String, String)> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(".git/agent-team") else {
        return found;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !valid_name(&name) {
            continue;
        }
        let p = entry.path();
        if p.join("mixed.json").is_file() {
            found.push(("mixed".to_owned(), name));
        } else if p.join("run.json").is_file() {
            found.push(("team".to_owned(), name));
        }
    }
    found.sort();
    found
}

pub fn entry() -> Result<()> {
    let dir = root()?;
    let first =
        !private_dir(&dir, false)? || private_file(&dir.join("preferences.json"), false)?.is_none();
    let mut app = App {
        lang: state()?.language,
        theme: Theme::detect(),
        session: Session::start()?,
        banner: None,
    };
    if first {
        app.welcome_language()?;
    }
    let mut last_idx = 0usize;
    loop {
        if app.session.stopped() {
            return Ok(());
        }
        let header = app.home_header()?;
        let items = vec![
            MenuItem::new(
                Some('1'),
                app.t("New task", "新建任务"),
                app.t(
                    "Single agent or multi-step team (preview first)",
                    "单智能体或多人协作，先预览再执行",
                ),
            ),
            MenuItem::new(
                Some('2'),
                app.t("Teams & roles", "团队与角色"),
                app.t(
                    "Manage roles, models, external agents & limits",
                    "配置团队角色、模型、外部助手与并发",
                ),
            ),
            MenuItem::new(
                Some('3'),
                app.t("Project history", "历史项目"),
                app.t(
                    "Switch workspace or resume a saved run",
                    "快速切换目录或续做之前的任务",
                ),
            ),
            MenuItem::new(
                Some('4'),
                app.t("Local budget", "本地预算"),
                app.t(
                    "View spending or set a local USD cost cap",
                    "查看花费进度或新建本地美元上限",
                ),
            ),
            MenuItem::new(
                Some('5'),
                app.t("Context health", "上下文体检"),
                app.t(
                    "Inspect tokens, cache hit rate & cost estimate",
                    "查看用量、缓存命中率与估算费用",
                ),
            ),
            MenuItem::new(
                Some('6'),
                app.t("Settings", "偏好设置"),
                app.t(
                    "Language, env-var readiness & local storage",
                    "切换语言、环境自检与本地配置状态",
                ),
            ),
            MenuItem::new(
                Some('w'),
                app.t("Web workbench", "本地网页工作台"),
                app.t(
                    "Open visual studio & marketplace (dagtie web)",
                    "在浏览器打开可视化控制台与插件市场",
                ),
            ),
            MenuItem::new(
                Some('q'),
                app.t("Quit", "退出"),
                app.t("Return to shell", "返回命令行"),
            ),
        ];
        let banner = app.banner.take();
        let choice = match pick_menu(
            &app.session,
            &app.theme,
            app.lang,
            &header,
            banner.as_ref(),
            None,
            &items,
            last_idx,
            true,
        ) {
            Ok(Some(idx)) => idx,
            Ok(None) => return Ok(()),
            Err("terminal closed") => return Ok(()),
            Err(e) => return Err(e),
        };
        if choice < 7 {
            last_idx = choice;
        }
        let result = match choice {
            0 => app.new_task(),
            1 => app.teams_hub(),
            2 => app.history_hub(),
            #[cfg(feature = "http")]
            3 => app.budget_hub(),
            #[cfg(not(feature = "http"))]
            3 => {
                app.set_warn(
                    "HTTP feature not built; local budget unavailable in minimal build.",
                    "当前精简构建未包含在线模型功能，无法创建本地预算。",
                );
                Ok(())
            }
            4 => app.diagnostics_hub(),
            5 => app.settings_hub(),
            6 => app.session.suspend_for_external(|| super::web_entry(&[])),
            _ => return Ok(()),
        };
        if let Err(e) = result {
            if e == "terminal closed" {
                return Ok(());
            }
            app.banner = Some(Banner::err(e));
        }
    }
}
