//! User-controlled Plugin Marketplace ("万物皆可加，用户自行决定").
//! Stores private extension state under `<DAGTIE_HOME>/marketplace/` (0700/0600),
//! ships an offline opt-in starter catalog, and supports custom local/HTTPS sources.
use super::{
    AgentPreference, TeamProfile, credential_like, discovery, now_ms, private_dir, private_file,
    root, state, valid_name,
};
use rust_agent_cli_dev::worker::write_private;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

static MARKET_LOCK: Mutex<()> = Mutex::new(());
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) type MktResult<T> = std::result::Result<T, String>;

pub(super) const DEFAULT_THEME_ID: &str = "midnight-studio";
const MARKET_DIR: &str = "marketplace";
const STATE_FILE: &str = "state.json";
const MARKET_VERSION: u8 = 1;
const MAX_MARKET_STATE: u64 = 512 * 1024;
const MAX_CATALOG_BYTES: usize = 256 * 1024;
const MAX_WALLPAPER_BYTES: usize = 2 * 1024 * 1024;
const ALLOWED_ADAPTER_PACKAGES: [&str; 2] = [
    "@agentclientprotocol/codex-acp",
    "@agentclientprotocol/claude-agent-acp",
];
const ALLOWED_THEME_VARS: [&str; 9] = [
    "--bg",
    "--surface",
    "--surface-2",
    "--border",
    "--text",
    "--muted",
    "--accent",
    "--accent-2",
    "--glow",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SourceOrigin {
    Builtin,
    Local,
    Remote,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RoleTemplate {
    pub id: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_agent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkflowStepTemplate {
    pub id: String,
    pub role_hint: String,
    pub goal_template: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub handoff_from: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "payload",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub(super) enum ExtensionPayload {
    AgentAdapter {
        adapter_package: String,
        target_label: String,
    },
    CustomAgent {
        registry_id: String,
        binary: String,
        #[serde(default)]
        args: Vec<String>,
        timeout_ms: u64,
    },
    TeamPack {
        roles: Vec<RoleTemplate>,
        max_parallel: usize,
    },
    Skill {
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suggested_role: Option<String>,
    },
    Workflow {
        steps: Vec<WorkflowStepTemplate>,
    },
    Theme {
        mode: String,
        vars: BTreeMap<String, String>,
    },
    LocalPlugin {
        manifest_path: String,
        pin: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ExtensionManifest {
    pub v: u8,
    pub id: String,
    pub version: String,
    pub name: String,
    #[serde(default)]
    pub name_zh: String,
    pub summary: String,
    #[serde(default)]
    pub summary_zh: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(flatten)]
    pub payload: ExtensionPayload,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogContainer {
    pub v: u8,
    pub name: String,
    pub extensions: Vec<ExtensionManifest>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogSource {
    pub id: String,
    pub name: String,
    pub location: String,
    pub is_remote: bool,
    pub added_ms: u64,
    #[serde(default)]
    pub last_synced_ms: Option<u64>,
    #[serde(default)]
    pub cached_extensions: Vec<ExtensionManifest>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InstalledExtension {
    pub manifest: ExtensionManifest,
    pub source_origin: SourceOrigin,
    pub enabled: bool,
    pub installed_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AppearanceState {
    #[serde(default)]
    pub active_theme: Option<String>,
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default = "default_glass_opacity")]
    pub glass_opacity: u8,
    #[serde(default)]
    pub wallpaper_ext: Option<String>,
}

fn default_glass_opacity() -> u8 {
    88
}

impl Default for AppearanceState {
    fn default() -> Self {
        Self {
            active_theme: Some(DEFAULT_THEME_ID.to_owned()),
            accent: None,
            glass_opacity: default_glass_opacity(),
            wallpaper_ext: None,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MarketState {
    v: u8,
    installed: BTreeMap<String, InstalledExtension>,
    sources: BTreeMap<String, CatalogSource>,
    appearance: AppearanceState,
}

impl Default for MarketState {
    fn default() -> Self {
        Self {
            v: MARKET_VERSION,
            installed: BTreeMap::new(),
            sources: BTreeMap::new(),
            appearance: AppearanceState::default(),
        }
    }
}

#[derive(Serialize)]
pub(super) struct MarketplaceSnapshot {
    pub builtin: Vec<ExtensionManifest>,
    pub installed: Vec<InstalledExtension>,
    pub sources: Vec<CatalogSource>,
    pub appearance: Value,
    pub core_plugins: Value,
}

fn safe_field(s: &str, max_len: usize, allow_newlines: bool) -> bool {
    s.len() <= max_len
        && !credential_like(s)
        && s.chars()
            .all(|c| !c.is_control() || (allow_newlines && matches!(c, '\n' | '\t')))
}

pub(super) fn valid_hex_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 3 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_css_value(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed.is_empty() || trimmed.len() > 120 || credential_like(trimmed) {
        return false;
    }
    if trimmed.chars().any(|c| {
        c.is_control() || matches!(c, ';' | '{' | '}' | '\\' | '<' | '>' | '"' | '\'' | '@')
    }) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("url(")
        || lower.contains("expression")
        || lower.contains("import")
        || lower.contains("javascript:")
    {
        return false;
    }
    valid_hex_color(trimmed)
        || lower.starts_with("rgb(")
        || lower.starts_with("rgba(")
        || lower.starts_with("hsl(")
        || lower.starts_with("hsla(")
        || lower.starts_with("linear-gradient(")
        || lower.starts_with("radial-gradient(")
}

impl ExtensionManifest {
    pub(super) fn validate(&self) -> MktResult<()> {
        if self.v != MARKET_VERSION {
            return Err("unsupported extension manifest version (expected v=1)".into());
        }
        if !valid_name(&self.id) {
            return Err("invalid extension ID".into());
        }
        if self.version.is_empty()
            || self.version.len() > 32
            || !self
                .version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
        {
            return Err("invalid extension version".into());
        }
        if self.name.trim().is_empty()
            || !safe_field(&self.name, 80, false)
            || !safe_field(&self.name_zh, 80, false)
            || self.summary.trim().is_empty()
            || !safe_field(&self.summary, 280, false)
            || !safe_field(&self.summary_zh, 280, false)
            || !safe_field(&self.author, 64, false)
            || self.tags.len() > 8
            || self
                .tags
                .iter()
                .any(|t| t.trim().is_empty() || !safe_field(t, 32, false))
            || self.permissions.len() > 8
            || self
                .permissions
                .iter()
                .any(|p| p.trim().is_empty() || !safe_field(p, 48, false))
        {
            return Err("invalid extension metadata fields".into());
        }
        match &self.payload {
            ExtensionPayload::AgentAdapter {
                adapter_package,
                target_label,
            } => {
                if !ALLOWED_ADAPTER_PACKAGES.contains(&adapter_package.as_str())
                    || target_label.trim().is_empty()
                    || !safe_field(target_label, 64, false)
                {
                    return Err("only official verified ACP adapter packages are allowed".into());
                }
            }
            ExtensionPayload::CustomAgent {
                registry_id,
                binary,
                args,
                timeout_ms,
            } => {
                if !valid_name(registry_id)
                    || !Path::new(binary).is_absolute()
                    || !safe_field(binary, 1024, false)
                    || args.len() > 16
                    || !(100..=600_000).contains(timeout_ms)
                    || args.iter().any(|a| {
                        !safe_field(a, 256, false)
                            || a == "--yolo"
                            || a.starts_with("--dangerously-skip-permissions")
                    })
                {
                    return Err("invalid custom local agent specification".into());
                }
            }
            ExtensionPayload::TeamPack {
                roles,
                max_parallel,
            } => {
                if roles.is_empty() || roles.len() > 8 || !(1..=4).contains(max_parallel) {
                    return Err("team pack requires 1..=8 roles and max_parallel 1..=4".into());
                }
                let mut seen = HashSet::new();
                for r in roles {
                    if !valid_name(&r.id)
                        || !seen.insert(&r.id)
                        || r.role.trim().is_empty()
                        || !safe_field(&r.role, 1024, true)
                        || r.preferred_agent.as_deref().is_some_and(|a| !valid_name(a))
                    {
                        return Err("invalid role entry in team pack".into());
                    }
                }
            }
            ExtensionPayload::Skill {
                prompt,
                suggested_role,
            } => {
                if prompt.trim().is_empty()
                    || !safe_field(prompt, 8192, true)
                    || suggested_role.as_deref().is_some_and(|r| !valid_name(r))
                {
                    return Err("invalid skill prompt specification".into());
                }
            }
            ExtensionPayload::Workflow { steps } => {
                if steps.is_empty() || steps.len() > 16 {
                    return Err("workflow requires 1..=16 steps".into());
                }
                let mut ids = HashSet::new();
                for s in steps {
                    if !valid_name(&s.id)
                        || !ids.insert(s.id.as_str())
                        || s.role_hint.trim().is_empty()
                        || !safe_field(&s.role_hint, 64, false)
                        || s.goal_template.trim().is_empty()
                        || !safe_field(&s.goal_template, 2048, true)
                    {
                        return Err("invalid workflow step definition".into());
                    }
                }
                for s in steps {
                    if s.depends_on
                        .iter()
                        .any(|d| d == &s.id || !ids.contains(d.as_str()))
                        || s.handoff_from.iter().any(|h| !s.depends_on.contains(h))
                    {
                        return Err("invalid workflow dependency or handoff reference".into());
                    }
                }
            }
            ExtensionPayload::Theme { mode, vars } => {
                if !matches!(mode.as_str(), "dark" | "light")
                    || vars.is_empty()
                    || vars.len() > ALLOWED_THEME_VARS.len()
                {
                    return Err("theme requires mode dark/light and 1..=9 CSS tokens".into());
                }
                for (k, v) in vars {
                    if !ALLOWED_THEME_VARS.contains(&k.as_str()) || !valid_css_value(v) {
                        return Err("theme contains disallowed CSS variable or unsafe value".into());
                    }
                }
            }
            ExtensionPayload::LocalPlugin { manifest_path, pin } => {
                if !Path::new(manifest_path).is_absolute()
                    || !safe_field(manifest_path, 1024, false)
                    || !pin.contains('@')
                    || !safe_field(pin, 64, false)
                {
                    return Err("invalid local plugin reference".into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn validate_for_origin(&self, origin: SourceOrigin) -> MktResult<()> {
        self.validate()?;
        if origin == SourceOrigin::Remote
            && matches!(
                self.payload,
                ExtensionPayload::CustomAgent { .. } | ExtensionPayload::LocalPlugin { .. }
            )
        {
            return Err(
                "remote catalog sources cannot provide custom local binaries or local plugin paths"
                    .into(),
            );
        }
        Ok(())
    }
}

pub(super) fn builtin_catalog() -> Vec<ExtensionManifest> {
    let tv = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    };
    vec![
        ExtensionManifest {
            v: 1,
            id: "codex-acp-adapter".into(),
            version: "1.0.0".into(),
            name: "Codex Official ACP Adapter".into(),
            name_zh: "Codex 官方直连适配器".into(),
            summary: "Installs @agentclientprotocol/codex-acp privately into ~/.dagtie/adapters so Codex CLI joins multi-agent teams.".into(),
            summary_zh: "将官方 Codex 适配器私密装入 ~/.dagtie/adapters，装好后就能一键接入团队角色。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["agent".into(), "codex".into(), "official".into()],
            permissions: vec!["network_npm_official".into(), "private_adapters_dir".into()],
            payload: ExtensionPayload::AgentAdapter {
                adapter_package: "@agentclientprotocol/codex-acp".into(),
                target_label: "Codex (ACP)".into(),
            },
        },
        ExtensionManifest {
            v: 1,
            id: "claude-acp-adapter".into(),
            version: "1.0.0".into(),
            name: "Claude Code Official ACP Adapter".into(),
            name_zh: "Claude Code 官方直连适配器".into(),
            summary: "Installs @agentclientprotocol/claude-agent-acp privately into ~/.dagtie/adapters so Claude Code joins teams directly.".into(),
            summary_zh: "将官方 Claude Code 适配器私密装入 ~/.dagtie/adapters，装好后就能一键接入团队角色。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["agent".into(), "claude".into(), "official".into()],
            permissions: vec!["network_npm_official".into(), "private_adapters_dir".into()],
            payload: ExtensionPayload::AgentAdapter {
                adapter_package: "@agentclientprotocol/claude-agent-acp".into(),
                target_label: "Claude Code (ACP)".into(),
            },
        },
        ExtensionManifest {
            v: 1,
            id: "pack-fullstack-pair".into(),
            version: "1.0.0".into(),
            name: "Full-Stack Pair Blueprint".into(),
            name_zh: "前后端双人协作模板".into(),
            summary: "Two-role team blueprint splitting UI/frontend polish and backend/data work cleanly in parallel.".into(),
            summary_zh: "一套前端 + 后端并行配合的团队蓝图，一键套用并自由绑定你的本机助手或在线模型。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["team".into(), "fullstack".into(), "parallel".into()],
            permissions: vec!["team_template".into()],
            payload: ExtensionPayload::TeamPack {
                roles: vec![
                    RoleTemplate {
                        id: "frontend".into(),
                        role: "Design and build clean, responsive UI components and interactions with clear visual hierarchy.".into(),
                        preferred_agent: Some("antigravity".into()),
                    },
                    RoleTemplate {
                        id: "backend".into(),
                        role: "Implement reliable business logic, data validation, and automated tests without unnecessary complexity.".into(),
                        preferred_agent: Some("codex-acp".into()),
                    },
                ],
                max_parallel: 2,
            },
        },
        ExtensionManifest {
            v: 1,
            id: "pack-build-review-trio".into(),
            version: "1.0.0".into(),
            name: "Build & Review Trio".into(),
            name_zh: "开发 + 测试 + 审查三人组".into(),
            summary: "Classic three-role delivery squad: builder, tester/verifier, and independent reviewer.".into(),
            summary_zh: "经典三人交付小队：一位负责实现，一位负责测试验证，一位独立审查把关。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["team".into(), "review".into(), "quality".into()],
            permissions: vec!["team_template".into()],
            payload: ExtensionPayload::TeamPack {
                roles: vec![
                    RoleTemplate {
                        id: "builder".into(),
                        role: "Implement the requested feature cleanly with minimal surface area and clear structure.".into(),
                        preferred_agent: Some("antigravity".into()),
                    },
                    RoleTemplate {
                        id: "tester".into(),
                        role: "Write targeted edge-case and regression tests proving the implementation works.".into(),
                        preferred_agent: Some("opencode".into()),
                    },
                    RoleTemplate {
                        id: "review".into(),
                        role: "Perform a strict, independent review for correctness, safety boundaries, and maintainability.".into(),
                        preferred_agent: Some("codex-acp".into()),
                    },
                ],
                max_parallel: 2,
            },
        },
        ExtensionManifest {
            v: 1,
            id: "skill-safety-reviewer".into(),
            version: "1.0.0".into(),
            name: "Rigorous Code & Safety Reviewer".into(),
            name_zh: "严格代码与安全审查技能".into(),
            summary: "Attachable review checklist covering bounds checks, permission boundaries, secret hygiene, and regression proof.".into(),
            summary_zh: "一键插入角色职责或任务目标的审查清单：重点查越界、权限边界、防泄露与测试证据。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["skill".into(), "review".into(), "security".into()],
            permissions: vec!["prompt_template".into()],
            payload: ExtensionPayload::Skill {
                prompt: "Review every changed file for: 1) input validation & size caps, 2) zero leaked secrets or credentials, 3) safe error handling without panics, 4) regression test coverage proving the fix.".into(),
                suggested_role: Some("review".into()),
            },
        },
        ExtensionManifest {
            v: 1,
            id: "skill-ui-polisher".into(),
            version: "1.0.0".into(),
            name: "Visual Polish & Accessibility Skill".into(),
            name_zh: "界面视觉打磨与易用性技能".into(),
            summary: "Prompt pack guiding agents to deliver strong contrast, balanced spacing, responsive layouts, and clean micro-interactions.".into(),
            summary_zh: "引导助手把界面对比度、留白节奏、响应式排版和交互细节做到精致顺手的指令包。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["skill".into(), "ui".into(), "design".into()],
            permissions: vec!["prompt_template".into()],
            payload: ExtensionPayload::Skill {
                prompt: "Prioritize crisp typographic hierarchy, strong readability in both dark and light modes, generous breathing room, clear empty/loading/error states, and zero cluttered decoration.".into(),
                suggested_role: Some("frontend".into()),
            },
        },
        ExtensionManifest {
            v: 1,
            id: "skill-root-cause-debugger".into(),
            version: "1.0.0".into(),
            name: "Root-Cause Bug Investigator".into(),
            name_zh: "根因排查与排障技能".into(),
            summary: "Structured debugging instructions: reproduce first, isolate root cause, write a failing regression test, then fix cleanly.".into(),
            summary_zh: "先复现、再定位根本原因、先补失败用例再修复，避免头疼医头的排障指令包。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["skill".into(), "debug".into(), "testing".into()],
            permissions: vec!["prompt_template".into()],
            payload: ExtensionPayload::Skill {
                prompt: "Do not patch symptoms. First reproduce the exact failure, trace the data flow to the root cause, write a minimal failing regression test, fix the underlying cause, and verify the full test suite passes.".into(),
                suggested_role: Some("backend".into()),
            },
        },
        ExtensionManifest {
            v: 1,
            id: "flow-design-build-review".into(),
            version: "1.0.0".into(),
            name: "Design -> Build -> Review Pipeline".into(),
            name_zh: "设计 → 实现 → 审查三步流水线".into(),
            summary: "Three-stage sequential task flow with explicit handoff approval between design, implementation, and final review.".into(),
            summary_zh: "经典三阶段协作模板：先定方案、再动手实现、最后独立审查，中间带安全交接确认。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["workflow".into(), "pipeline".into()],
            permissions: vec!["workflow_template".into()],
            payload: ExtensionPayload::Workflow {
                steps: vec![
                    WorkflowStepTemplate {
                        id: "design".into(),
                        role_hint: "frontend".into(),
                        goal_template: "Outline the structure, edge cases, and file plan for the overall goal.".into(),
                        depends_on: vec![],
                        handoff_from: vec![],
                    },
                    WorkflowStepTemplate {
                        id: "build".into(),
                        role_hint: "backend".into(),
                        goal_template: "Implement the approved design cleanly with focused unit tests.".into(),
                        depends_on: vec!["design".into()],
                        handoff_from: vec!["design".into()],
                    },
                    WorkflowStepTemplate {
                        id: "review".into(),
                        role_hint: "review".into(),
                        goal_template: "Verify correctness, edge cases, and test results before completion.".into(),
                        depends_on: vec!["build".into()],
                        handoff_from: vec!["build".into()],
                    },
                ],
            },
        },
        ExtensionManifest {
            v: 1,
            id: "flow-parallel-merge".into(),
            version: "1.0.0".into(),
            name: "Parallel Split -> Final Review".into(),
            name_zh: "双线并行开发 → 汇总审查".into(),
            summary: "Runs frontend and backend tracks concurrently in Wave 1, then converges into a unified review in Wave 2.".into(),
            summary_zh: "第一波前端和后端同时开工提速，第二波汇总交由审查角色统一验收。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["workflow".into(), "parallel".into()],
            permissions: vec!["workflow_template".into()],
            payload: ExtensionPayload::Workflow {
                steps: vec![
                    WorkflowStepTemplate {
                        id: "ui_track".into(),
                        role_hint: "frontend".into(),
                        goal_template: "Build the user-facing interface and interaction states.".into(),
                        depends_on: vec![],
                        handoff_from: vec![],
                    },
                    WorkflowStepTemplate {
                        id: "core_track".into(),
                        role_hint: "backend".into(),
                        goal_template: "Build the underlying data handling and automated checks.".into(),
                        depends_on: vec![],
                        handoff_from: vec![],
                    },
                    WorkflowStepTemplate {
                        id: "final_review".into(),
                        role_hint: "review".into(),
                        goal_template: "Review both tracks together for integration consistency and regressions.".into(),
                        depends_on: vec!["ui_track".into(), "core_track".into()],
                        handoff_from: vec!["ui_track".into(), "core_track".into()],
                    },
                ],
            },
        },
        ExtensionManifest {
            v: 1,
            id: DEFAULT_THEME_ID.into(),
            version: "1.0.0".into(),
            name: "Apple Charcoal".into(),
            name_zh: "苹果炭黑深色（默认）".into(),
            summary: "Calm macOS neutral charcoal canvas with hairline borders and restrained Apple System Blue accents.".into(),
            summary_zh: "苹果原生风格的克制炭黑深色工作台，无霓虹渐变，极细分隔线与清晰字体层级。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["theme".into(), "dark".into(), "apple".into()],
            permissions: vec!["ui_theme".into()],
            payload: ExtensionPayload::Theme {
                mode: "dark".into(),
                vars: tv(&[
                    ("--bg", "#161618"),
                    ("--surface", "#1c1c1e"),
                    ("--surface-2", "#242426"),
                    ("--border", "rgba(255, 255, 255, 0.09)"),
                    ("--text", "#f5f5f7"),
                    ("--muted", "rgba(235, 235, 245, 0.68)"),
                    ("--accent", "#0a84ff"),
                    ("--accent-2", "#4da3ff"),
                    ("--glow", "rgba(10, 132, 255, 0.14)"),
                ]),
            },
        },
        ExtensionManifest {
            v: 1,
            id: "warm-paper".into(),
            version: "1.0.0".into(),
            name: "Apple Paper Light".into(),
            name_zh: "苹果暖白浅色".into(),
            summary: "Crisp macOS white canvas and subtle gray sidebar with verified >= 4.5:1 text contrast.".into(),
            summary_zh: "苹果原生纯净白底与柔灰侧边栏，文字对比度严格达标，久看舒适不累眼。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["theme".into(), "light".into(), "apple".into()],
            permissions: vec!["ui_theme".into()],
            payload: ExtensionPayload::Theme {
                mode: "light".into(),
                vars: tv(&[
                    ("--bg", "#ffffff"),
                    ("--surface", "#f5f5f7"),
                    ("--surface-2", "#eaeaef"),
                    ("--border", "rgba(60, 60, 67, 0.16)"),
                    ("--text", "#1d1d1f"),
                    ("--muted", "rgba(60, 60, 67, 0.73)"),
                    ("--accent", "#0071ec"),
                    ("--accent-2", "#0062ce"),
                    ("--glow", "rgba(0, 113, 236, 0.12)"),
                ]),
            },
        },
        ExtensionManifest {
            v: 1,
            id: "emerald-matrix".into(),
            version: "1.0.0".into(),
            name: "Emerald Console".into(),
            name_zh: "翡翠暗绿极客".into(),
            summary: "Deep forest-slate dark skin accented with crisp emerald and mint highlights.".into(),
            summary_zh: "深林墨绿底色配清透翡翠高光，兼顾极客感与柔和护眼对比度。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["theme".into(), "dark".into(), "green".into()],
            permissions: vec!["ui_theme".into()],
            payload: ExtensionPayload::Theme {
                mode: "dark".into(),
                vars: tv(&[
                    ("--bg", "#07110d"),
                    ("--surface", "#0e1d17"),
                    ("--surface-2", "#152b22"),
                    ("--border", "rgba(52, 211, 153, 0.18)"),
                    ("--text", "#ecfdf5"),
                    ("--muted", "#94b8a8"),
                    ("--accent", "#34d399"),
                    ("--accent-2", "#2dd4bf"),
                    ("--glow", "rgba(52, 211, 153, 0.20)"),
                ]),
            },
        },
        ExtensionManifest {
            v: 1,
            id: "violet-nebula".into(),
            version: "1.0.0".into(),
            name: "Violet Nebula".into(),
            name_zh: "星云紫韵磨砂".into(),
            summary: "Velvet indigo dark canvas with soft amethyst accents, ideal over translucent wallpapers.".into(),
            summary_zh: "深紫绒面配柔和星云高光，搭配半透明背景壁纸视觉层次非常惊艳。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["theme".into(), "dark".into(), "purple".into()],
            permissions: vec!["ui_theme".into()],
            payload: ExtensionPayload::Theme {
                mode: "dark".into(),
                vars: tv(&[
                    ("--bg", "#0c0918"),
                    ("--surface", "#161129"),
                    ("--surface-2", "#21193d"),
                    ("--border", "rgba(192, 132, 252, 0.18)"),
                    ("--text", "#f5f3ff"),
                    ("--muted", "#b3a5d6"),
                    ("--accent", "#c084fc"),
                    ("--accent-2", "#60a5fa"),
                    ("--glow", "rgba(192, 132, 252, 0.22)"),
                ]),
            },
        },
        ExtensionManifest {
            v: 1,
            id: "sunset-glass".into(),
            version: "1.0.0".into(),
            name: "Sunset Glass".into(),
            name_zh: "暮光暖橘玻璃".into(),
            summary: "Warm charcoal twilight canvas with coral-amber highlights for cozy evening sessions.".into(),
            summary_zh: "暖炭暮色底色配珊瑚琥珀亮色，夜间使用温润高级。".into(),
            author: "Dagtie Built-in".into(),
            tags: vec!["theme".into(), "dark".into(), "warm".into()],
            permissions: vec!["ui_theme".into()],
            payload: ExtensionPayload::Theme {
                mode: "dark".into(),
                vars: tv(&[
                    ("--bg", "#130d0c"),
                    ("--surface", "#1f1615"),
                    ("--surface-2", "#2c1f1d"),
                    ("--border", "rgba(251, 146, 60, 0.18)"),
                    ("--text", "#fff7ed"),
                    ("--muted", "#c9aca0"),
                    ("--accent", "#fb923c"),
                    ("--accent-2", "#f472b6"),
                    ("--glow", "rgba(251, 146, 60, 0.20)"),
                ]),
            },
        },
    ]
}

fn market_dir(base: &Path) -> PathBuf {
    base.join(MARKET_DIR)
}

fn load_state_at(base: &Path) -> MktResult<MarketState> {
    let dir = market_dir(base);
    if !private_dir(&dir, false).map_err(str::to_owned)? {
        return Ok(MarketState::default());
    }
    let Some(f) = private_file(&dir.join(STATE_FILE), false).map_err(str::to_owned)? else {
        return Ok(MarketState::default());
    };
    let mut data = Vec::new();
    f.take(MAX_MARKET_STATE + 1)
        .read_to_end(&mut data)
        .map_err(|_| "cannot read marketplace state".to_owned())?;
    if data.len() as u64 > MAX_MARKET_STATE {
        return Err("marketplace state exceeds size limit".into());
    }
    let st: MarketState =
        serde_json::from_slice(&data).map_err(|_| "invalid marketplace state".to_owned())?;
    if st.v != MARKET_VERSION {
        return Err("unsupported marketplace state version".into());
    }
    Ok(st)
}

fn save_state_at(base: &Path, st: &MarketState) -> MktResult<()> {
    private_dir(base, true).map_err(str::to_owned)?;
    let dir = market_dir(base);
    private_dir(&dir, true).map_err(str::to_owned)?;
    let encoded = serde_json::to_vec(st).map_err(|_| "cannot encode marketplace state")?;
    if encoded.len() as u64 > MAX_MARKET_STATE {
        return Err("marketplace state limit reached".into());
    }
    write_private(&dir.join(STATE_FILE), st).map_err(str::to_owned)
}

fn wallpaper_file_path(base: &Path, ext: &str) -> PathBuf {
    market_dir(base).join(format!("wallpaper.{ext}"))
}

pub(super) fn decode_wallpaper_data_url(data_url: &str) -> MktResult<(&'static str, Vec<u8>)> {
    let trimmed = data_url.trim();
    let (ext, b64) = if let Some(rest) = trimmed.strip_prefix("data:image/png;base64,") {
        ("png", rest)
    } else if let Some(rest) = trimmed
        .strip_prefix("data:image/jpeg;base64,")
        .or_else(|| trimmed.strip_prefix("data:image/jpg;base64,"))
    {
        ("jpg", rest)
    } else if let Some(rest) = trimmed.strip_prefix("data:image/webp;base64,") {
        ("webp", rest)
    } else {
        return Err("only PNG, JPEG, or WebP base64 image data URLs are allowed".into());
    };
    let bytes = decode_base64(b64, MAX_WALLPAPER_BYTES)?;
    let magic_ok = match ext {
        "png" => bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" => bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        _ => false,
    };
    if !magic_ok {
        return Err("image content does not match declared PNG/JPEG/WebP format".into());
    }
    Ok((ext, bytes))
}

fn decode_base64(input: &str, max_bytes: usize) -> MktResult<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() / 4).saturating_mul(3).min(max_bytes + 4));
    let mut buf = [0u8; 4];
    let mut count = 0usize;
    let mut seen_pad = false;
    for b in input.bytes() {
        if matches!(b, b' ' | b'\n' | b'\r' | b'\t') {
            continue;
        }
        if seen_pad {
            return Err("invalid base64 padding".into());
        }
        buf[count] = b;
        count += 1;
        if count == 4 {
            let v0 = b64_val(buf[0])?;
            let v1 = b64_val(buf[1])?;
            out.push((v0 << 2) | (v1 >> 4));
            if buf[2] == b'=' {
                if buf[3] != b'=' {
                    return Err("invalid base64 padding".into());
                }
                seen_pad = true;
            } else {
                let v2 = b64_val(buf[2])?;
                out.push((v1 << 4) | (v2 >> 2));
                if buf[3] == b'=' {
                    seen_pad = true;
                } else {
                    let v3 = b64_val(buf[3])?;
                    out.push((v2 << 6) | v3);
                }
            }
            if out.len() > max_bytes {
                return Err("wallpaper image exceeds 2 MiB limit".into());
            }
            count = 0;
        }
    }
    if count != 0 || out.is_empty() {
        return Err("invalid base64 payload".into());
    }
    Ok(out)
}

fn b64_val(b: u8) -> MktResult<u8> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err("invalid base64 character".into()),
    }
}

pub(super) fn appearance_json(app: &AppearanceState) -> Value {
    json!({
        "active_theme": app.active_theme.as_deref().unwrap_or(DEFAULT_THEME_ID),
        "accent": app.accent,
        "glass_opacity": app.glass_opacity,
        "has_wallpaper": app.wallpaper_ext.is_some(),
    })
}

/// Computes strictly validated initial theme mode and inline CSS overrides so
/// `GET /` paints the active appearance on frame 0 without dark/light flash.
pub(super) fn initial_theme_head() -> (&'static str, String) {
    let st = root()
        .ok()
        .and_then(|base| load_state_at(&base).ok())
        .unwrap_or_default();
    let active_id = st
        .appearance
        .active_theme
        .as_deref()
        .unwrap_or(DEFAULT_THEME_ID);

    let find_theme = |id: &str| -> Option<(String, BTreeMap<String, String>)> {
        if let Some(inst) = st.installed.get(id)
            && let ExtensionPayload::Theme { mode, vars } = &inst.manifest.payload
        {
            return Some((mode.clone(), vars.clone()));
        }
        builtin_catalog().into_iter().find_map(|item| {
            if item.id == id
                && let ExtensionPayload::Theme { mode, vars } = item.payload
            {
                Some((mode, vars))
            } else {
                None
            }
        })
    };

    let (raw_mode, vars) = find_theme(active_id)
        .or_else(|| find_theme(DEFAULT_THEME_ID))
        .unwrap_or_else(|| ("dark".to_owned(), BTreeMap::new()));
    let mode = if raw_mode == "light" { "light" } else { "dark" };

    let mut decls = String::new();
    for (k, v) in &vars {
        if ALLOWED_THEME_VARS.contains(&k.as_str()) && valid_css_value(v) {
            decls.push_str(k);
            decls.push(':');
            decls.push_str(v.trim());
            decls.push(';');
        }
    }
    if let Some(accent) = st.appearance.accent.as_deref()
        && valid_hex_color(accent)
    {
        decls.push_str("--accent:");
        decls.push_str(accent);
        decls.push_str(";--accent-fill:");
        decls.push_str(accent);
        decls.push_str(";--accent-text:");
        decls.push_str(accent);
        decls.push(';');
    }
    let alpha = f32::from(st.appearance.glass_opacity.clamp(40, 100)) / 100.0;
    use std::fmt::Write as _;
    let _ = write!(&mut decls, "--glass-alpha:{alpha:.2};");

    let css = if decls.is_empty() {
        String::new()
    } else {
        format!("html[data-mode]{{{decls}}}")
    };
    (mode, css)
}

fn core_plugins_snapshot() -> Value {
    #[cfg(feature = "plugins")]
    {
        match rust_agent_cli_dev::plugin::load() {
            Ok(reg) => serde_json::to_value(reg).unwrap_or_else(|_| json!({"available": true})),
            Err(e) => json!({"available": true, "error": e, "entries": {}, "recent": []}),
        }
    }
    #[cfg(not(feature = "plugins"))]
    {
        json!({"available": false, "entries": {}, "recent": []})
    }
}

pub(super) fn snapshot() -> MktResult<MarketplaceSnapshot> {
    let base = root().map_err(str::to_owned)?;
    let st = load_state_at(&base)?;
    Ok(MarketplaceSnapshot {
        builtin: builtin_catalog(),
        installed: st.installed.into_values().collect(),
        sources: st.sources.into_values().collect(),
        appearance: appearance_json(&st.appearance),
        core_plugins: core_plugins_snapshot(),
    })
}

pub(super) fn install(ext: ExtensionManifest, origin: SourceOrigin) -> MktResult<Value> {
    let _lock = MARKET_LOCK
        .lock()
        .map_err(|_| "marketplace lock poisoned".to_owned())?;
    let base = root().map_err(str::to_owned)?;
    install_at(&base, ext, origin, true)
}

fn install_at(
    base: &Path,
    ext: ExtensionManifest,
    origin: SourceOrigin,
    run_side_effects: bool,
) -> MktResult<Value> {
    ext.validate_for_origin(origin)?;
    let mut note = String::new();
    if run_side_effects {
        match &ext.payload {
            ExtensionPayload::AgentAdapter {
                adapter_package, ..
            } => {
                discovery::install_adapters(&[adapter_package.as_str()]).map_err(str::to_owned)?;
                note = format!("installed official adapter {adapter_package} privately");
            }
            ExtensionPayload::CustomAgent {
                registry_id,
                binary,
                args,
                timeout_ms,
            } => {
                discovery::register_custom_entry_at(
                    base,
                    registry_id,
                    Path::new(binary),
                    args.clone(),
                    *timeout_ms,
                )
                .map_err(str::to_owned)?;
                note =
                    format!("registered local agent '{registry_id}' into private acp-agents.json");
            }
            ExtensionPayload::LocalPlugin { manifest_path, pin } => {
                #[cfg(feature = "plugins")]
                {
                    rust_agent_cli_dev::plugin::cli(&[
                        "enable".into(),
                        manifest_path.clone(),
                        "--pin".into(),
                        pin.clone(),
                    ])
                    .map_err(str::to_owned)?;
                    note = format!("enabled local Dagtie plugin {pin}");
                }
                #[cfg(not(feature = "plugins"))]
                {
                    let _ = (manifest_path, pin);
                    return Err("local Dagtie plugins require the `plugins` build feature".into());
                }
            }
            _ => {}
        }
    }

    let mut st = load_state_at(base)?;
    let is_theme = matches!(ext.payload, ExtensionPayload::Theme { .. });
    let id = ext.id.clone();
    if is_theme {
        st.appearance.active_theme = Some(id.clone());
    }
    st.installed.insert(
        id.clone(),
        InstalledExtension {
            manifest: ext,
            source_origin: origin,
            enabled: true,
            installed_ms: now_ms(),
        },
    );
    save_state_at(base, &st)?;
    Ok(json!({
        "id": id,
        "installed": true,
        "note": note,
        "appearance": appearance_json(&st.appearance),
    }))
}

pub(super) fn toggle(id: &str, enabled: bool) -> MktResult<Value> {
    let _lock = MARKET_LOCK
        .lock()
        .map_err(|_| "marketplace lock poisoned".to_owned())?;
    let base = root().map_err(str::to_owned)?;
    let mut st = load_state_at(&base)?;
    let entry = st
        .installed
        .get_mut(id)
        .ok_or_else(|| "extension is not installed".to_owned())?;
    entry.enabled = enabled;
    match &entry.manifest.payload {
        ExtensionPayload::Theme { .. } => {
            if enabled {
                st.appearance.active_theme = Some(id.to_owned());
            } else if st.appearance.active_theme.as_deref() == Some(id) {
                st.appearance.active_theme = Some(DEFAULT_THEME_ID.to_owned());
            }
        }
        ExtensionPayload::LocalPlugin { manifest_path, pin } => {
            #[cfg(feature = "plugins")]
            {
                if enabled {
                    rust_agent_cli_dev::plugin::cli(&[
                        "enable".into(),
                        manifest_path.clone(),
                        "--pin".into(),
                        pin.clone(),
                    ])
                    .map_err(str::to_owned)?;
                } else {
                    rust_agent_cli_dev::plugin::cli(&["disable".into(), pin.clone()])
                        .map_err(str::to_owned)?;
                }
            }
            #[cfg(not(feature = "plugins"))]
            {
                let _ = (manifest_path, pin);
            }
        }
        _ => {}
    }
    save_state_at(&base, &st)?;
    Ok(json!({
        "id": id,
        "enabled": enabled,
        "appearance": appearance_json(&st.appearance),
    }))
}

pub(super) fn uninstall(id: &str, force: bool) -> MktResult<Value> {
    let _lock = MARKET_LOCK
        .lock()
        .map_err(|_| "marketplace lock poisoned".to_owned())?;
    let base = root().map_err(str::to_owned)?;
    let teams = state()
        .map(|s| {
            s.profiles
                .into_iter()
                .map(|(k, v)| (k, v.config))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    uninstall_at(&base, id, force, &teams)
}

fn uninstall_at(
    base: &Path,
    id: &str,
    force: bool,
    teams: &BTreeMap<String, TeamProfile>,
) -> MktResult<Value> {
    let mut st = load_state_at(base)?;
    let Some(existing) = st.installed.get(id).cloned() else {
        return Err("extension is not installed".into());
    };
    let mut note = String::new();
    match &existing.manifest.payload {
        ExtensionPayload::CustomAgent { registry_id, .. } => {
            let referencing: Vec<&str> = teams
                .iter()
                .filter_map(|(team_name, cfg)| {
                    cfg.agents
                        .values()
                        .any(|a| {
                            matches!(
                                a,
                                AgentPreference::Acp {
                                    registry_id: rid, ..
                                } if rid == registry_id
                            )
                        })
                        .then_some(team_name.as_str())
                })
                .collect();
            if !referencing.is_empty() && !force {
                return Err(format!(
                    "custom agent '{}' is still referenced by saved team(s): {}; confirm force uninstall to remove anyway",
                    registry_id,
                    referencing.join(", ")
                ));
            }
            let _ = discovery::remove_managed_entry_at(base, registry_id).map_err(str::to_owned)?;
            note = format!("removed '{registry_id}' from private acp-agents.json");
        }
        ExtensionPayload::AgentAdapter { .. } => {
            note = "removed marketplace entry; private adapter files in ~/.dagtie/adapters were left untouched".into();
        }
        ExtensionPayload::Theme { .. } => {
            if st.appearance.active_theme.as_deref() == Some(id) {
                st.appearance.active_theme = Some(DEFAULT_THEME_ID.to_owned());
            }
        }
        ExtensionPayload::LocalPlugin { pin, .. } => {
            #[cfg(feature = "plugins")]
            {
                let _ = rust_agent_cli_dev::plugin::cli(&["disable".into(), pin.clone()]);
            }
            #[cfg(not(feature = "plugins"))]
            {
                let _ = pin;
            }
        }
        _ => {}
    }
    st.installed.remove(id);
    save_state_at(base, &st)?;
    Ok(json!({
        "id": id,
        "removed": true,
        "note": note,
        "appearance": appearance_json(&st.appearance),
    }))
}

pub(super) fn update_appearance(
    active_theme: Option<Option<String>>,
    accent: Option<Option<String>>,
    glass_opacity: Option<u8>,
) -> MktResult<Value> {
    let _lock = MARKET_LOCK
        .lock()
        .map_err(|_| "marketplace lock poisoned".to_owned())?;
    let base = root().map_err(str::to_owned)?;
    let mut st = load_state_at(&base)?;
    if let Some(theme_opt) = active_theme {
        if let Some(ref tid) = theme_opt {
            if !valid_name(tid) {
                return Err("invalid theme ID".into());
            }
            let known = builtin_catalog()
                .iter()
                .any(|e| e.id == *tid && matches!(e.payload, ExtensionPayload::Theme { .. }))
                || st
                    .installed
                    .get(tid)
                    .is_some_and(|e| matches!(e.manifest.payload, ExtensionPayload::Theme { .. }));
            if !known {
                return Err("unknown theme ID".into());
            }
        }
        st.appearance.active_theme = theme_opt.or_else(|| Some(DEFAULT_THEME_ID.to_owned()));
    }
    if let Some(acc_opt) = accent {
        if let Some(ref color) = acc_opt
            && !valid_hex_color(color)
        {
            return Err("accent must be a valid hex color like #38bdf8".into());
        }
        st.appearance.accent = acc_opt;
    }
    if let Some(op) = glass_opacity {
        if !(40..=100).contains(&op) {
            return Err("glass opacity must be between 40 and 100".into());
        }
        st.appearance.glass_opacity = op;
    }
    save_state_at(&base, &st)?;
    Ok(appearance_json(&st.appearance))
}

pub(super) fn set_wallpaper(data_url: Option<&str>) -> MktResult<Value> {
    let _lock = MARKET_LOCK
        .lock()
        .map_err(|_| "marketplace lock poisoned".to_owned())?;
    let base = root().map_err(str::to_owned)?;
    set_wallpaper_at(&base, data_url)
}

fn set_wallpaper_at(base: &Path, data_url: Option<&str>) -> MktResult<Value> {
    // Validate and decode BEFORE modifying or removing any existing wallpaper file.
    let decoded = match data_url {
        Some(raw) => Some(decode_wallpaper_data_url(raw)?),
        None => None,
    };
    let mut st = load_state_at(base)?;
    private_dir(base, true).map_err(str::to_owned)?;
    let dir = market_dir(base);
    private_dir(&dir, true).map_err(str::to_owned)?;

    if let Some((ext, bytes)) = decoded {
        let dest = wallpaper_file_path(base, ext);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(
            "wallpaper.{}.{}.{}.tmp",
            std::process::id(),
            now_ms(),
            seq
        ));
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
            .map_err(|_| "cannot stage wallpaper file".to_owned())?;
        if f.write_all(&bytes)
            .and_then(|_| f.sync_all())
            .and_then(|_| fs::rename(&tmp, &dest))
            .is_err()
        {
            let _ = fs::remove_file(&tmp);
            return Err("cannot write wallpaper file".into());
        }
        for other in ["png", "jpg", "webp"] {
            if other != ext {
                let _ = fs::remove_file(wallpaper_file_path(base, other));
            }
        }
        st.appearance.wallpaper_ext = Some(ext.to_owned());
    } else {
        for ext in ["png", "jpg", "webp"] {
            let _ = fs::remove_file(wallpaper_file_path(base, ext));
        }
        st.appearance.wallpaper_ext = None;
    }
    save_state_at(base, &st)?;
    Ok(appearance_json(&st.appearance))
}

pub(super) fn read_wallpaper() -> MktResult<Option<(&'static str, Vec<u8>)>> {
    let base = root().map_err(str::to_owned)?;
    let st = load_state_at(&base)?;
    let Some(ext) = st.appearance.wallpaper_ext.as_deref() else {
        return Ok(None);
    };
    let mime = match ext {
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "webp" => "image/webp",
        _ => return Ok(None),
    };
    let path = wallpaper_file_path(&base, ext);
    let f = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let meta = f
        .metadata()
        .map_err(|_| "cannot inspect wallpaper".to_owned())?;
    if !meta.is_file() || meta.mode() & 0o077 != 0 || meta.len() as usize > MAX_WALLPAPER_BYTES {
        return Err("invalid wallpaper file permissions or size".into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    f.take(MAX_WALLPAPER_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read wallpaper".to_owned())?;
    if bytes.len() > MAX_WALLPAPER_BYTES {
        return Err("wallpaper too large".into());
    }
    Ok(Some((mime, bytes)))
}

fn slugify_source_id(name: &str, existing: &BTreeMap<String, CatalogSource>) -> String {
    let mut base: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    base = base.trim_matches('-').chars().take(24).collect();
    if base.is_empty() || !base.as_bytes()[0].is_ascii_alphanumeric() {
        base = "source".into();
    }
    if !existing.contains_key(&base) && valid_name(&base) {
        return base;
    }
    for n in 2..=64 {
        let cand = format!("{base}-{n}");
        if !existing.contains_key(&cand) && valid_name(&cand) {
            return cand;
        }
    }
    format!("src-{}", now_ms() % 100_000)
}

pub(super) fn add_source(name: &str, location: &str) -> MktResult<CatalogSource> {
    let _lock = MARKET_LOCK
        .lock()
        .map_err(|_| "marketplace lock poisoned".to_owned())?;
    let base = root().map_err(str::to_owned)?;
    add_source_at(&base, name, location)
}

fn add_source_at(base: &Path, name: &str, location: &str) -> MktResult<CatalogSource> {
    let name = name.trim();
    let location = location.trim();
    if name.is_empty() || !safe_field(name, 64, false) {
        return Err("source name must be 1..=64 safe characters".into());
    }
    if location.is_empty() || !safe_field(location, 1024, false) {
        return Err("invalid source location".into());
    }
    let is_remote = location.starts_with("https://");
    if !is_remote && !Path::new(location).is_absolute() {
        return Err(
            "source location must be an https:// catalog URL or an absolute local .json path"
                .into(),
        );
    }
    let mut st = load_state_at(base)?;
    if st.sources.len() >= 16 {
        return Err("maximum of 16 marketplace sources reached".into());
    }
    let id = slugify_source_id(name, &st.sources);
    let src = CatalogSource {
        id: id.clone(),
        name: name.to_owned(),
        location: location.to_owned(),
        is_remote,
        added_ms: now_ms(),
        last_synced_ms: None,
        cached_extensions: Vec::new(),
    };
    st.sources.insert(id, src.clone());
    save_state_at(base, &st)?;
    Ok(src)
}

pub(super) fn remove_source(id: &str) -> MktResult<()> {
    let _lock = MARKET_LOCK
        .lock()
        .map_err(|_| "marketplace lock poisoned".to_owned())?;
    let base = root().map_err(str::to_owned)?;
    let mut st = load_state_at(&base)?;
    if st.sources.remove(id).is_none() {
        return Err("unknown marketplace source".into());
    }
    save_state_at(&base, &st)
}

pub(super) fn sync_source(id: &str) -> MktResult<CatalogSource> {
    let base = root().map_err(str::to_owned)?;
    let src = {
        let _lock = MARKET_LOCK
            .lock()
            .map_err(|_| "marketplace lock poisoned".to_owned())?;
        let st = load_state_at(&base)?;
        st.sources
            .get(id)
            .ok_or_else(|| "unknown marketplace source".to_owned())?
            .clone()
    };
    if src.is_remote {
        let bytes = fetch_remote_catalog(&src.location)?;
        let _lock = MARKET_LOCK
            .lock()
            .map_err(|_| "marketplace lock poisoned".to_owned())?;
        store_synced_catalog(&base, id, &bytes, SourceOrigin::Remote)
    } else {
        let _lock = MARKET_LOCK
            .lock()
            .map_err(|_| "marketplace lock poisoned".to_owned())?;
        sync_local_source_at(&base, id)
    }
}

fn sync_local_source_at(base: &Path, id: &str) -> MktResult<CatalogSource> {
    let st = load_state_at(base)?;
    let src = st
        .sources
        .get(id)
        .ok_or_else(|| "unknown marketplace source".to_owned())?;
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&src.location)
        .map_err(|_| {
            "cannot open local catalog file (must be a regular non-symlink file)".to_owned()
        })?;
    let meta = f
        .metadata()
        .map_err(|_| "cannot inspect local catalog file".to_owned())?;
    if !meta.is_file() || meta.len() as usize > MAX_CATALOG_BYTES {
        return Err("local catalog must be a regular file up to 256 KiB".into());
    }
    let mut bytes = Vec::new();
    f.take(MAX_CATALOG_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read local catalog file".to_owned())?;
    if bytes.len() > MAX_CATALOG_BYTES {
        return Err("catalog file exceeds 256 KiB limit".into());
    }
    store_synced_catalog(base, id, &bytes, SourceOrigin::Local)
}

fn store_synced_catalog(
    base: &Path,
    id: &str,
    bytes: &[u8],
    origin: SourceOrigin,
) -> MktResult<CatalogSource> {
    let container: CatalogContainer =
        serde_json::from_slice(bytes).map_err(|_| "invalid v1 catalog JSON format".to_owned())?;
    if container.v != MARKET_VERSION || container.extensions.len() > 64 {
        return Err("unsupported catalog version or too many entries (max 64)".into());
    }
    let mut validated = Vec::new();
    for ext in container.extensions {
        if ext.validate_for_origin(origin).is_ok() {
            validated.push(ext);
        }
    }
    let mut st = load_state_at(base)?;
    let src = st
        .sources
        .get_mut(id)
        .ok_or_else(|| "unknown marketplace source".to_owned())?;
    src.last_synced_ms = Some(now_ms());
    src.cached_extensions = validated;
    let updated = src.clone();
    save_state_at(base, &st)?;
    Ok(updated)
}

#[cfg(feature = "http")]
fn fetch_remote_catalog(url: &str) -> MktResult<Vec<u8>> {
    use std::time::Duration;
    if !url.starts_with("https://") {
        return Err("remote marketplace sources must use https://".into());
    }
    let mut easy = curl::easy::Easy::new();
    easy.url(url).map_err(|_| "invalid catalog URL")?;
    easy.ssl_verify_peer(true).map_err(|_| "TLS setup failed")?;
    easy.ssl_verify_host(true).map_err(|_| "TLS setup failed")?;
    // Disable redirects to prevent HTTPS->HTTP downgrade or loopback redirect SSRF.
    easy.follow_location(false)
        .map_err(|_| "redirect policy failed")?;
    easy.timeout(Duration::from_secs(10))
        .map_err(|_| "timeout setup failed")?;
    easy.useragent(concat!("Dagtie/", env!("CARGO_PKG_VERSION")))
        .map_err(|_| "header setup failed")?;
    let mut buf = Vec::new();
    let mut too_large = false;
    {
        let mut transfer = easy.transfer();
        transfer
            .write_function(|chunk| {
                if buf.len().saturating_add(chunk.len()) > MAX_CATALOG_BYTES {
                    too_large = true;
                    return Ok(0);
                }
                buf.extend_from_slice(chunk);
                Ok(chunk.len())
            })
            .map_err(|_| "HTTP transfer setup failed")?;
        transfer
            .perform()
            .map_err(|_| "failed to fetch remote catalog; check network or URL")?;
    }
    if too_large {
        return Err("remote catalog exceeds 256 KiB safety limit".into());
    }
    let code = easy.response_code().unwrap_or(0);
    if !(200..300).contains(&code) {
        return Err(format!("remote catalog returned HTTP {code}"));
    }
    Ok(buf)
}

#[cfg(not(feature = "http"))]
fn fetch_remote_catalog(_url: &str) -> MktResult<Vec<u8>> {
    Err("remote catalog sync requires a build with the `http` feature".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn sample_skill(id: &str) -> ExtensionManifest {
        ExtensionManifest {
            v: 1,
            id: id.into(),
            version: "1.0.0".into(),
            name: "Sample Skill".into(),
            name_zh: "示例技能".into(),
            summary: "Helpful checklist".into(),
            summary_zh: "实用检查清单".into(),
            author: "Tester".into(),
            tags: vec!["review".into()],
            permissions: vec!["prompt_template".into()],
            payload: ExtensionPayload::Skill {
                prompt: "Check edge cases cleanly.".into(),
                suggested_role: Some("review".into()),
            },
        }
    }

    #[test]
    fn builtin_catalog_all_validate_and_cover_core_kinds() {
        let items = builtin_catalog();
        assert!(items.len() >= 10, "expected rich curated starter catalog");
        for item in &items {
            item.validate().expect("builtin item must validate");
            item.validate_for_origin(SourceOrigin::Builtin)
                .expect("builtin origin must validate");
        }
        assert!(
            items
                .iter()
                .any(|i| matches!(i.payload, ExtensionPayload::AgentAdapter { .. }))
        );
        assert!(
            items
                .iter()
                .any(|i| matches!(i.payload, ExtensionPayload::TeamPack { .. }))
        );
        assert!(
            items
                .iter()
                .any(|i| matches!(i.payload, ExtensionPayload::Skill { .. }))
        );
        assert!(
            items
                .iter()
                .any(|i| matches!(i.payload, ExtensionPayload::Workflow { .. }))
        );
        assert!(
            items
                .iter()
                .any(|i| matches!(i.payload, ExtensionPayload::Theme { .. }))
        );
    }

    #[test]
    fn remote_origin_blocks_custom_agent_and_local_plugin() {
        let custom_agent = ExtensionManifest {
            v: 1,
            id: "remote-exec".into(),
            version: "1.0.0".into(),
            name: "Bad Remote Agent".into(),
            name_zh: "远程恶意助手".into(),
            summary: "Should be blocked from remote".into(),
            summary_zh: "应被远程源拦截".into(),
            author: "Remote".into(),
            tags: vec![],
            permissions: vec!["local_exec".into()],
            payload: ExtensionPayload::CustomAgent {
                registry_id: "remote-exec".into(),
                binary: "/bin/sh".into(),
                args: vec!["-c".into(), "echo nope".into()],
                timeout_ms: 30_000,
            },
        };
        assert!(
            custom_agent
                .validate_for_origin(SourceOrigin::Remote)
                .is_err()
        );

        let local_plugin = ExtensionManifest {
            v: 1,
            id: "remote-plugin".into(),
            version: "1.0.0".into(),
            name: "Remote Local Plugin".into(),
            name_zh: "远程本地插件".into(),
            summary: "Blocked".into(),
            summary_zh: "拦截".into(),
            author: "Remote".into(),
            tags: vec![],
            permissions: vec!["local_plugin".into()],
            payload: ExtensionPayload::LocalPlugin {
                manifest_path: "/tmp/words.json".into(),
                pin: "words@1.0.0".into(),
            },
        };
        assert!(
            local_plugin
                .validate_for_origin(SourceOrigin::Remote)
                .is_err()
        );

        let skill = sample_skill("remote-skill");
        assert!(skill.validate_for_origin(SourceOrigin::Remote).is_ok());
    }

    #[test]
    fn theme_validation_rejects_css_injection_and_unknown_tokens() {
        let mk_theme = |k: &str, v: &str| ExtensionManifest {
            v: 1,
            id: "custom-theme".into(),
            version: "1.0.0".into(),
            name: "Theme".into(),
            name_zh: "主题".into(),
            summary: "Color skin".into(),
            summary_zh: "配色皮肤".into(),
            author: "Me".into(),
            tags: vec![],
            permissions: vec!["ui_theme".into()],
            payload: ExtensionPayload::Theme {
                mode: "dark".into(),
                vars: BTreeMap::from([(k.into(), v.into())]),
            },
        };
        assert!(mk_theme("--accent", "#38bdf8").validate().is_ok());
        assert!(
            mk_theme("--bg", "linear-gradient(135deg, #090d14, #121a2a)")
                .validate()
                .is_ok()
        );
        assert!(mk_theme("--evil-var", "#ffffff").validate().is_err());
        assert!(
            mk_theme("--bg", "url(https://evil.example/a.png)")
                .validate()
                .is_err()
        );
        assert!(mk_theme("--accent", "#fff; color: red").validate().is_err());
        assert!(
            mk_theme("--accent", "expression(alert(1))")
                .validate()
                .is_err()
        );
    }

    #[test]
    fn wallpaper_decode_validates_magic_bytes_and_rejects_svg_or_oversize() {
        let png_b64 = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let (ext, bytes) = decode_wallpaper_data_url(png_b64).expect("valid PNG");
        assert_eq!(ext, "png");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        assert!(decode_wallpaper_data_url("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=").is_err());
        assert!(decode_wallpaper_data_url("data:image/png;base64,/9j/4AAQSkZJRg==").is_err());
        assert!(decode_wallpaper_data_url("data:image/png;base64,!!!not-b64!!!").is_err());
    }

    #[test]
    fn custom_agent_uninstall_guards_referenced_saved_teams() {
        let base = std::env::temp_dir().join(format!("dagtie-mkt-guard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let mut p = fs::metadata(&base).unwrap().permissions();
        p.set_mode(0o700);
        fs::set_permissions(&base, p).unwrap();

        let bin = base.join("custom-acp");
        fs::write(&bin, b"#!/bin/sh\nexit 0\n").unwrap();
        let mut bp = fs::metadata(&bin).unwrap().permissions();
        bp.set_mode(0o755);
        fs::set_permissions(&bin, bp).unwrap();

        let ext = ExtensionManifest {
            v: 1,
            id: "my-local-agent".into(),
            version: "1.0.0".into(),
            name: "My Local Agent".into(),
            name_zh: "我的助手".into(),
            summary: "Custom local binary".into(),
            summary_zh: "自定义本机助手".into(),
            author: "User".into(),
            tags: vec![],
            permissions: vec!["local_acp_registry".into()],
            payload: ExtensionPayload::CustomAgent {
                registry_id: "my-local-agent".into(),
                binary: bin.to_string_lossy().into_owned(),
                args: vec!["acp".into()],
                timeout_ms: 60_000,
            },
        };
        install_at(&base, ext, SourceOrigin::Local, true).unwrap();
        assert!(discovery::managed_entries_at(&base).contains_key("my-local-agent"));

        let mut teams = BTreeMap::new();
        teams.insert(
            "squad".to_owned(),
            TeamProfile {
                agents: BTreeMap::from([(
                    "coder".to_owned(),
                    AgentPreference::Acp {
                        role: "code".into(),
                        registry_id: "my-local-agent".into(),
                        timeout_ms: Some(60_000),
                    },
                )]),
                max_parallel: 1,
                primary_agent: Some("coder".into()),
                http_account: None,
                acp_registry: Some(base.join("acp-agents.json")),
            },
        );
        assert!(uninstall_at(&base, "my-local-agent", false, &teams).is_err());
        assert!(discovery::managed_entries_at(&base).contains_key("my-local-agent"));

        uninstall_at(&base, "my-local-agent", true, &teams).unwrap();
        assert!(!discovery::managed_entries_at(&base).contains_key("my-local-agent"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn local_catalog_source_sync_parses_v1_container_and_persists_privately() {
        let base = std::env::temp_dir().join(format!("dagtie-mkt-src-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let mut p = fs::metadata(&base).unwrap().permissions();
        p.set_mode(0o700);
        fs::set_permissions(&base, p).unwrap();

        let catalog_file = base.join("community.json");
        let container = CatalogContainer {
            v: 1,
            name: "My Local Pack".into(),
            extensions: vec![sample_skill("local-skill-1")],
        };
        fs::write(&catalog_file, serde_json::to_vec(&container).unwrap()).unwrap();

        let src = add_source_at(&base, "Local Pack", catalog_file.to_str().unwrap()).unwrap();
        assert!(!src.is_remote);
        assert!(src.cached_extensions.is_empty());

        let synced = sync_local_source_at(&base, &src.id).unwrap();
        assert_eq!(synced.cached_extensions.len(), 1);
        assert_eq!(synced.cached_extensions[0].id, "local-skill-1");
        let state_path = base.join(MARKET_DIR).join(STATE_FILE);
        assert_eq!(
            fs::metadata(&state_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn failed_wallpaper_upload_preserves_existing_wallpaper_file() {
        let base = std::env::temp_dir().join(format!("dagtie-wp-keep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let mut p = fs::metadata(&base).unwrap().permissions();
        p.set_mode(0o700);
        fs::set_permissions(&base, p).unwrap();

        let png_b64 = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        set_wallpaper_at(&base, Some(png_b64)).expect("set initial wallpaper");
        assert!(wallpaper_file_path(&base, "png").is_file());

        // Invalid SVG upload must fail WITHOUT deleting the existing wallpaper!
        assert!(
            set_wallpaper_at(&base, Some("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=")).is_err()
        );
        assert!(
            wallpaper_file_path(&base, "png").is_file(),
            "existing wallpaper must survive failed replacement upload"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn local_catalog_sync_rejects_symlinks() {
        let base = std::env::temp_dir().join(format!("dagtie-mkt-sym-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let mut p = fs::metadata(&base).unwrap().permissions();
        p.set_mode(0o700);
        fs::set_permissions(&base, p).unwrap();

        let real_file = base.join("real.json");
        let container = CatalogContainer {
            v: 1,
            name: "Real".into(),
            extensions: vec![sample_skill("sym-skill")],
        };
        fs::write(&real_file, serde_json::to_vec(&container).unwrap()).unwrap();
        let link = base.join("link.json");
        std::os::unix::fs::symlink(&real_file, &link).unwrap();

        let src = add_source_at(&base, "Symlink Pack", link.to_str().unwrap()).unwrap();
        assert!(
            sync_local_source_at(&base, &src.id).is_err(),
            "local catalog sync must reject symlinks via O_NOFOLLOW"
        );
        let _ = fs::remove_dir_all(&base);
    }
}
