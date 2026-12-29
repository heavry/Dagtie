use crate::{
    billing::{Budget, Ledger, Report},
    protocol::{Data, Event, Failure, Outcome, Tool, Usage},
    summary::Audit,
    workspace::Result,
};
use serde::Serialize;

#[derive(Serialize)]
pub struct ToolView {
    pub index: usize,
    pub tool: Tool,
    pub outcome: Outcome,
    pub at_ms: u64,
    pub duration_ms: Option<u64>,
}
#[derive(Serialize)]
pub struct TurnView {
    pub turn: u32,
    pub start_ms: u64,
    pub first_text_ms: Option<u64>,
    pub tokens: Option<Usage>,
    pub retries: Vec<Failure>,
    pub context: Option<Box<Audit>>,
    pub counter: Option<crate::context::Tokenizer>,
    pub sources: Vec<usize>,
    pub generation: Option<u64>,
    pub tools: Vec<ToolView>,
}

#[derive(Serialize)]
pub struct JournalView {
    pub v: u8,
    pub run: String,
    pub state: &'static str,
    pub failure: Option<Failure>,
    pub partial_tail: bool,
    pub event_count: usize,
    pub usage: Report,
    pub turns: Vec<TurnView>,
    pub remaining_nusd: Option<u64>,
}

fn events(bytes: &[u8]) -> Result<(Vec<Event>, bool)> {
    let mut events = vec![];
    for record in bytes.split_inclusive(|&b| b == b'\n') {
        if record.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice::<Event>(record) {
            Ok(e) => events.push(e),
            Err(e) if e.is_eof() && !record.ends_with(b"\n") => return Ok((events, true)),
            Err(_) => return Err("invalid journal record"),
        }
    }
    Ok((events, false))
}

pub fn journal(bytes: &[u8], model: &str, summary: &str, budget: &Budget) -> Result<JournalView> {
    journal_with_ledger(bytes, model, summary, budget).map(|(view, _)| view)
}

pub(crate) fn journal_with_ledger(
    bytes: &[u8],
    model: &str,
    summary: &str,
    budget: &Budget,
) -> Result<(JournalView, Ledger)> {
    let (mut events, partial_tail) = events(bytes)?;
    let run = events.first().ok_or("no complete events")?.run.clone();
    let mut state = "incomplete";
    let mut failure = None;
    let mut turns: Vec<TurnView> = vec![];
    for e in &mut events {
        match &mut e.data {
            Data::Started | Data::HttpStarted if e.seq == 1 => {}
            Data::Started | Data::HttpStarted => return Err("duplicate start"),
            Data::Completed => state = "completed",
            Data::Failed { code } => {
                failure = Some(*code);
                state = "failed";
            }
            Data::Turn { turn } => {
                if *turn as usize != turns.len() + 1 {
                    return Err("turn order mismatch");
                }
                turns.push(TurnView {
                    turn: *turn,
                    start_ms: e.elapsed_ms,
                    first_text_ms: None,
                    tokens: None,
                    retries: vec![],
                    context: None,
                    counter: None,
                    sources: vec![],
                    generation: None,
                    tools: vec![],
                });
            }
            data => {
                let t = turns.last_mut().ok_or("missing turn")?;
                match data {
                    Data::Context {
                        counter,
                        turn,
                        audit,
                        sources,
                        generation,
                    } if *turn == t.turn && t.context.is_none() => {
                        t.context = Some(audit.clone());
                        t.counter = Some(*counter);
                        t.sources = std::mem::take(sources);
                        t.generation = *generation;
                    }
                    Data::FirstText { turn } if *turn == t.turn && t.first_text_ms.is_none() => {
                        t.first_text_ms = Some(
                            e.elapsed_ms
                                .checked_sub(t.start_ms)
                                .ok_or("clock regression")?,
                        );
                    }
                    Data::Retry { turn, code } if *turn == t.turn && t.first_text_ms.is_none() => {
                        t.retries.push(*code)
                    }
                    Data::Usage { turn, tokens } if *turn == t.turn => t.tokens = *tokens,
                    Data::SummaryFailed { turn, .. } if *turn == t.turn => {}
                    Data::Tool {
                        turn,
                        index,
                        tool,
                        outcome,
                    } if *turn == t.turn => {
                        if matches!(outcome, Outcome::Approved | Outcome::Denied) {
                            // Batch validation logs only the first denial, before any approvals.
                            let valid = match outcome {
                                Outcome::Denied => t.tools.is_empty(),
                                _ => *index == t.tools.len(),
                            };
                            if !valid || *index >= crate::stream::MAX_CALLS {
                                return Err("invalid tool index");
                            }
                            t.tools.push(ToolView {
                                index: *index,
                                tool: *tool,
                                outcome: *outcome,
                                at_ms: e.elapsed_ms,
                                duration_ms: None,
                            });
                        } else {
                            let row = t
                                .tools
                                .get_mut(*index)
                                .ok_or("tool result without approval")?;
                            if row.tool != *tool || row.outcome != Outcome::Approved {
                                return Err("tool mismatch");
                            }
                            row.outcome = *outcome;
                            row.duration_ms = Some(
                                e.elapsed_ms
                                    .checked_sub(row.at_ms)
                                    .ok_or("clock regression")?,
                            );
                        }
                    }
                    _ => return Err("event outside current turn"),
                }
            }
        }
    }
    if partial_tail && state != "incomplete" {
        return Err("data after terminal event");
    }
    let event_count = events.len();
    let ledger = Ledger::from_events(events, model, summary)?;
    let usage = ledger.report(budget)?;
    let remaining_nusd = budget
        .project_nusd
        .zip(usage.project.cost_nusd)
        .map(|(cap, cost)| cap.saturating_sub(cost));
    Ok((
        JournalView {
            v: 1,
            run,
            state,
            failure,
            partial_tail,
            event_count,
            usage,
            turns,
            remaining_nusd,
        },
        ledger,
    ))
}

#[derive(Serialize)]
pub struct TaskView<'a> {
    pub id: &'a str,
    pub agent: &'a str,
    pub model: &'a str,
    pub dependencies: &'a [String],
    pub state: crate::scheduler::Status,
    pub attempts: u32,
    pub context: Option<&'a crate::preflight::Measurement>,
    pub started_us: Option<u64>,
    pub finished_us: Option<u64>,
}

#[derive(Serialize)]
pub struct TeamView<'a> {
    pub v: u8,
    pub state: &'static str,
    pub max_parallel: usize,
    pub peak: usize,
    pub active_at_checkpoint: usize,
    pub budget_paused: Option<&'a str>,
    pub remaining_nusd: Option<u64>,
    pub usage: Report,
    pub tasks: Vec<TaskView<'a>>,
}

pub fn team(run: &crate::team::Run) -> Result<TeamView<'_>> {
    use crate::scheduler::{Graph, Status};
    let plan = &run.spec.plan;
    Graph::new(plan)?.check(&run.states)?;
    let usage = run.ledger.report(&run.spec.budget)?;
    let active = run.states.iter().filter(|&&s| s == Status::Running).count();
    let state = if active != 0 || usage.summaries.reserved > 0 {
        "in_progress_or_interrupted"
    } else if run.budget_paused.is_some() {
        "budget_paused"
    } else if run.states.iter().any(|s| s.unsuccessful())
        || run.ledger.entries.iter().any(|e| {
            e.kind == crate::billing::Kind::Summary
                && matches!(
                    e.charge,
                    crate::billing::Charge::Interrupted
                        | crate::billing::Charge::NotSent
                        | crate::billing::Charge::Cancelled
                )
        })
    {
        "unsuccessful"
    } else if run.states.contains(&Status::Pending) {
        "paused"
    } else {
        "completed"
    };
    let mut tasks = Vec::new();
    for (i, t) in plan.tasks.iter().enumerate() {
        let result = run
            .results
            .get(i)
            .ok_or("missing task result slot")?
            .as_ref();
        let agent = plan
            .agents
            .iter()
            .find(|a| a.id == t.agent_id)
            .ok_or("unknown agent")?;
        let model = run
            .ledger
            .entries
            .iter()
            .rev()
            .find(|e| e.task == t.id)
            .map_or(agent.model.as_str(), |e| e.model.as_str());
        tasks.push(TaskView {
            id: &t.id,
            agent: &agent.id,
            model,
            dependencies: &t.depends_on,
            state: run.states[i],
            context: result.and_then(|r| r.context.as_ref()),
            attempts: *run.attempts.get(i).ok_or("missing attempt count")?,
            started_us: result.map(|r| r.started_us),
            finished_us: result.map(|r| r.finished_us),
        });
    }
    Ok(TeamView {
        v: 1,
        state,
        max_parallel: plan.max_parallel,
        peak: run.peak,
        active_at_checkpoint: active,
        budget_paused: run.budget_paused.as_deref(),
        remaining_nusd: run
            .spec
            .budget
            .project_nusd
            .zip(usage.project.cost_nusd)
            .map(|(cap, cost)| {
                cap.saturating_sub(cost)
                    .saturating_sub(usage.project.reserved_nusd)
            }),
        usage,
        tasks,
    })
}
