use rust_agent_cli_dev::{
    billing::{Budget, Report, Totals, UsageSource},
    context::Tokenizer,
    team::Run,
    view::{self, JournalView},
    workspace::Result,
};

pub const TABS: [&str; 4] = ["概览", "模型", "上下文", "任务 / 工具"];
pub struct Dashboard {
    pub tabs: [&'static str; 4],
    pub state: String,
    pub title: &'static str,
    pub pages: [Vec<String>; 4],
}

fn meter(counter: Tokenizer) -> &'static str {
    match counter {
        Tokenizer::Estimate => "上下文估算",
        Tokenizer::Cl100k => "本地 cl100k_base",
        Tokenizer::O200k => "本地 o200k_base",
    }
}

fn label(s: &str) -> String {
    s.chars()
        .take(100)
        .map(|c| match c {
            '\u{061c}'
            | '\u{200e}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => '?',
            c if c.is_control() => '?',
            c => c,
        })
        .collect()
}

fn number(value: Option<u64>) -> String {
    value.map_or_else(|| "未知".into(), |n| n.to_string())
}

fn cost(t: &Totals, cap: Option<u64>) -> String {
    let mut line = format!("估算费用 {} nUSD", number(t.cost_nusd));
    if t.reserved_nusd > 0 {
        line += &format!("  预留 {} nUSD", t.reserved_nusd);
    }
    if let Some(limit) = cap {
        let left = t
            .cost_nusd
            .map(|n| limit.saturating_sub(n).saturating_sub(t.reserved_nusd));
        line += &format!("  上限 {limit}  剩余 {}", number(left));
        if t.cost_nusd.is_some_and(|n| n > limit) {
            line += "  超限";
        }
    } else {
        line += "  未设上限";
    }
    line
}

fn usage(t: &Totals, source: UsageSource) -> String {
    let label = if source == UsageSource::Http {
        "HTTP 返回用量"
    } else {
        "模拟用量"
    };
    if t.calls == 0 {
        return "尚无调用记录".into();
    }
    if t.calls == t.unknown_usage {
        return format!("{label}未知  缺用量 {} 次", t.unknown_usage);
    }
    let cache = (t.unknown_usage == 0 && t.unknown_cache == 0).then_some(t.cached);
    format!(
        "{label}  已知输入 {}  输出 {}  缓存 {}  推理 {}  缺用量 {} 次",
        t.input,
        t.output,
        number(cache),
        number((t.unknown_usage == 0 && t.unknown_reasoning == 0).then_some(t.reasoning)),
        t.unknown_usage
    )
}

fn ms(us: u64) -> String {
    if us.is_multiple_of(1000) {
        format!("{} ms", us / 1000)
    } else {
        format!("{}.{:03} ms", us / 1000, us % 1000)
    }
}

impl Dashboard {
    fn new(state: &str, r: &Report, b: &Budget, worker: Option<&str>) -> Self {
        let p = &r.project;
        let mut overview = vec![
            format!(
                "本地实测  墙钟 {}  累计工作 {}",
                ms(r.wall_us),
                ms(p.work_us)
            ),
            cost(p, b.project_nusd),
            usage(p, r.source),
            format!(
                "调用 {}  重试 {}  失败或中断 {}  在途预留 {}",
                p.calls, p.retries, p.failures, p.reserved
            ),
        ];
        if r.summaries.calls > 0 {
            overview.push(format!(
                "其中摘要 {} 次  估算费用 {} nUSD",
                r.summaries.calls,
                number(r.summaries.cost_nusd)
            ));
        }
        let mut models = vec!["仅累计已记录的工作时间，含模拟执行及相关开销".into()];
        for (name, t) in &r.models {
            let time = match worker {
                Some(id) if id != name => "未知（摘要）".into(),
                _ => ms(t.work_us),
            };
            models.extend([
                format!(
                    "{}  累计工作 {}  调用 {}  重试 {}",
                    label(name),
                    time,
                    t.calls,
                    t.retries
                ),
                usage(t, r.source),
                cost(t, b.model_nusd.get(name).copied()),
            ]);
        }
        Self {
            tabs: TABS,
            title: if r.source == UsageSource::Http {
                "HTTP 记录只读"
            } else {
                "离线只读"
            },
            state: state.into(),
            pages: [overview, models, vec![], vec![]],
        }
    }

    pub fn journal(log: &JournalView, b: &Budget, worker: &str) -> Self {
        let mut d = Self::new(log.state, &log.usage, b, Some(worker));
        if log.partial_tail {
            d.state += " · 末行未写完";
        }
        if let Some(code) = log.failure {
            d.state += &format!(" · {code:?}");
        }
        let [overview, _, context, tasks] = &mut d.pages;
        overview.push(format!(
            "单 Agent  {} 轮  {} 条事件",
            log.turns.len(),
            log.event_count
        ));
        for t in log.turns.iter().rev() {
            tasks.push(format!(
                "第 {} 轮  起点 {} ms  首文本 {} ms",
                t.turn,
                t.start_ms,
                number(t.first_text_ms)
            ));
            for code in &t.retries {
                tasks.push(format!("  重试  {code:?}"));
            }
            for tool in &t.tools {
                tasks.push(format!(
                    "  #{}  {:?}  {:?}  {} ms",
                    tool.index + 1,
                    tool.tool,
                    tool.outcome,
                    number(tool.duration_ms)
                ));
            }
            let Some(a) = &t.context else { continue };
            let r = &a.after;
            let c = r.counts;
            let meter = meter(t.counter.unwrap_or_default());
            let window = format!(
                "第 {} 轮  {meter} {} / {}  {:?}",
                t.turn,
                r.used,
                number(r.available),
                r.pressure
            );
            if t.turn == log.turns.len() as u32 {
                overview.push(window.clone());
            }
            context.extend([
                window,
                format!(
                    "  系统 {}  用户 {}  历史 {}  观测 {}  摘要 {}",
                    c.system, c.user, c.history, c.observations, c.summary
                ),
                format!(
                    "  预留  工具 {}  输出 {}  余量 {}",
                    c.tools, r.output, r.margin
                ),
                format!(
                    "  原始 {}  剪枝 {}  最终 {}  摘要版本 {}",
                    a.before.used, a.pruned.used, r.used, a.revision
                ),
                format!("  来源组 {:?}  快照 {}", t.sources, number(t.generation)),
            ]);
        }
        if context.is_empty() {
            context.push("未记录上下文计量".into());
        }
        d
    }

    pub fn team(run: &Run) -> Result<Self> {
        let v = view::team(run)?;
        let mut d = Self::new(v.state, &v.usage, &run.spec.budget, None);
        let [overview, _, context, tasks] = &mut d.pages;
        overview.insert(
            0,
            format!(
                "团队  {} 项任务  检查点运行 {} / {}  峰值 {}",
                v.tasks.len(),
                v.active_at_checkpoint,
                v.max_parallel,
                v.peak
            ),
        );
        if let Some(reason) = v.budget_paused {
            overview.insert(0, format!("预算暂停  {}", label(reason)));
        }
        context.push("主模型配置 · 每个任务显示最近一次本地计量".into());
        for agent in &run.spec.plan.agents {
            let limit = agent
                .context_k
                .map_or_else(|| "未设置".into(), |n| format!("{n}K"));
            context.push(format!(
                "{}  {}  上限 {}",
                label(&agent.id),
                label(&agent.model),
                limit
            ));
        }
        tasks.push("DAG  任务 <- 前置任务  ·  仅显示检查点状态".into());
        for t in v.tasks {
            let deps = t.dependencies.iter().map(|s| label(s)).collect::<Vec<_>>();
            let id = label(t.id);
            if let Some(m) = t.context {
                context.push(format!(
                    "{id}  {}  {}  {} -> {} / {}  {:?}",
                    label(t.model),
                    meter(m.counter),
                    m.before,
                    m.after.used,
                    number(m.after.available),
                    m.after.pressure
                ));
            }
            let parents = if deps.is_empty() {
                "起点".into()
            } else {
                deps.join(", ")
            };
            tasks.push(format!("{id} <- {parents}  {:?}", t.state));
            tasks.push(format!(
                "  {}  {}  尝试 {}",
                label(t.agent),
                label(t.model),
                t.attempts
            ));
            if let Some(totals) = v.usage.tasks.get(t.id) {
                tasks.push(format!(
                    "  累计工作 {}  估算费用 {} nUSD",
                    ms(totals.work_us),
                    number(totals.cost_nusd)
                ));
            }
        }
        Ok(d)
    }

    #[cfg(feature = "plugins")]
    pub fn plugins(registry: rust_agent_cli_dev::plugin::Registry) -> Self {
        let mut d = Self {
            tabs: ["概览", "能力", "Agent", "审计"],
            title: "本地插件 · 只读",
            state: format!("{} 个固定版本", registry.entries.len()),
            pages: Default::default(),
        };
        let [overview, capabilities, agents, events] = &mut d.pages;
        overview.push("仅显式选择后可调用 · 无 OS 沙箱".into());
        let state = |on| if on { "启用" } else { "禁用" };
        for (pin, entry) in registry.entries {
            overview.push(format!(
                "{pin}  项目{}  {} 项覆盖",
                state(entry.project),
                entry.agents.len()
            ));
            capabilities.push(format!(
                "{pin}  ABI {}  {:?}",
                entry.manifest.abi, entry.manifest.capabilities
            ));
            for (agent, on) in entry.agents {
                agents.push(format!("{pin}  {agent}  {}", state(on)));
            }
        }
        if agents.is_empty() {
            agents.push("无覆盖项，继承项目设置".into())
        }
        for event in registry.recent.iter().rev() {
            events.push(format!(
                "{}  {}  {}  {:?}  {:?}",
                event.at_ms,
                event.pin,
                event.agent.as_deref().unwrap_or("项目"),
                event.action,
                event.status
            ));
        }
        d
    }

    pub fn plain(&self) -> String {
        let mut text = format!("{} · {}\n", self.title, self.state);
        for (title, rows) in self.tabs.iter().zip(&self.pages) {
            text += &format!("\n[{title}]\n{}\n", rows.join("\n"));
        }
        text
    }
}
