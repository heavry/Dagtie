//! Single-choice Chat Completions SSE for replay and incremental HTTP bodies.
use crate::protocol::{Failure, Usage};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    io::BufRead,
};

pub const MAX_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_CALLS: usize = 16;

#[derive(Debug, Default)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug)]
pub struct Reply {
    pub text: String,
    pub calls: Vec<Call>,
    pub usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Chunk {
    model: Option<String>,
    error: Option<serde_json::Value>,
    choices: Vec<Choice>,
    usage: Option<Counts>,
}
#[derive(Deserialize)]
struct Choice {
    index: usize,
    delta: Delta,
    finish_reason: Option<String>,
}
#[derive(Deserialize)]
struct Delta {
    content: Option<String>,
    tool_calls: Option<Vec<Fragment>>,
}
#[derive(Deserialize)]
struct Fragment {
    index: usize,
    id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    function: Function,
}
#[derive(Deserialize)]
struct Function {
    name: Option<String>,
    arguments: Option<String>,
}
#[derive(Deserialize)]
struct Counts {
    prompt_tokens: u64,
    completion_tokens: u64,
    prompt_cache_hit_tokens: Option<u64>,
    prompt_tokens_details: Option<Prompt>,
    completion_tokens_details: Option<Completion>,
}
#[derive(Deserialize)]
struct Prompt {
    cached_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct Completion {
    reasoning_tokens: Option<u64>,
}

impl Counts {
    fn validate(self) -> Result<Usage, Failure> {
        let nested = self.prompt_tokens_details.and_then(|p| p.cached_tokens);
        let direct = self.prompt_cache_hit_tokens;
        if nested.zip(direct).is_some_and(|(a, b)| a != b) {
            return Err(Failure::Stream);
        }
        let cached = nested.or(direct);
        let reasoning = self
            .completion_tokens_details
            .and_then(|c| c.reasoning_tokens);
        if cached.is_some_and(|n| n > self.prompt_tokens)
            || reasoning.is_some_and(|n| n > self.completion_tokens)
        {
            return Err(Failure::Stream);
        }
        Ok(Usage {
            input: self.prompt_tokens,
            output: self.completion_tokens,
            cached,
            reasoning,
        })
    }
}

fn append(calls: &mut BTreeMap<usize, Call>, f: Fragment) -> Result<(), Failure> {
    if f.index >= MAX_CALLS || f.kind.as_deref().is_some_and(|k| k != "function") {
        return Err(Failure::Stream);
    }
    let call = calls.entry(f.index).or_default();
    if let Some(id) = f.id {
        if !call.id.is_empty() || id.trim().is_empty() {
            return Err(Failure::Stream);
        }
        call.id = id;
    }
    if let Some(name) = f.function.name {
        call.name.push_str(&name);
    }
    if let Some(args) = f.function.arguments {
        call.arguments.push_str(&args);
    }
    Ok(())
}

#[derive(Default)]
pub struct Decoder {
    line: Vec<u8>,
    payload: String,
    bytes: usize,
    calls: BTreeMap<usize, Call>,
    text: String,
    usage: Option<Usage>,
    finished: bool,
}

impl Decoder {
    // Consume one wire line at a time so replay can retain the next turn after [DONE].
    pub fn feed(
        &mut self,
        bytes: &[u8],
        expected_model: Option<&str>,
        emit: &mut dyn FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Option<Reply>, Failure> {
        for part in bytes.split_inclusive(|&b| b == b'\n') {
            self.bytes += part.len();
            if self.bytes > MAX_BYTES {
                return Err(Failure::Limit);
            }
            self.line.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }
            let s = std::str::from_utf8(&self.line)
                .map_err(|_| Failure::Stream)?
                .trim_end_matches(['\r', '\n']);
            if s.is_empty() && !self.payload.is_empty() {
                let data = std::mem::take(&mut self.payload);
                if data.trim() == "[DONE]" {
                    return self.finish().map(Some);
                }
                self.chunk(&data, expected_model, emit)?;
            } else if let Some(data) = s.strip_prefix("data:") {
                self.payload.push_str(data.trim_start());
                self.payload.push('\n');
            } else if !(s.is_empty()
                || s.starts_with(':')
                || s.strip_prefix("event:")
                    .is_some_and(|v| v.trim() == "message")
                || s.starts_with("id:"))
            {
                return Err(Failure::Stream);
            }
            self.line.clear();
        }
        Ok(None)
    }

    fn chunk(
        &mut self,
        data: &str,
        expected_model: Option<&str>,
        emit: &mut dyn FnMut(&str) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let mut chunk: Chunk = serde_json::from_str(data).map_err(|_| Failure::Stream)?;
        if chunk.error.is_some()
            || expected_model
                .zip(chunk.model.as_deref())
                .is_some_and(|(a, b)| a != b)
        {
            return Err(Failure::Stream);
        }
        if let Some(counts) = chunk.usage {
            if self.usage.is_some() {
                return Err(Failure::Stream);
            }
            self.usage = Some(counts.validate()?);
            if self.finished && chunk.choices.is_empty() {
                return Ok(());
            }
        }
        if self.finished || chunk.choices.len() != 1 {
            return Err(Failure::Stream);
        }
        let choice = chunk.choices.pop().ok_or(Failure::Stream)?;
        if self.usage.is_some() && choice.finish_reason.is_none() {
            return Err(Failure::Stream);
        }
        if choice.index != 0 {
            return Err(Failure::Stream);
        }
        if let Some(part) = choice.delta.content.filter(|s| !s.is_empty()) {
            emit(&part)?;
            self.text.push_str(&part);
        }
        for f in choice.delta.tool_calls.unwrap_or_default() {
            append(&mut self.calls, f)?;
        }
        if let Some(reason) = choice.finish_reason {
            let expected = if self.calls.is_empty() {
                "stop"
            } else {
                "tool_calls"
            };
            if reason != expected {
                return Err(Failure::Stream);
            }
            self.finished = true;
        }

        Ok(())
    }

    // Untrusted partial tool arguments must never reach the permission layer.
    fn finish(&mut self) -> Result<Reply, Failure> {
        if !self.finished {
            return Err(Failure::Stream);
        }
        let mut ids = HashSet::new();
        for (n, (index, call)) in self.calls.iter().enumerate() {
            if n != *index
                || call.id.is_empty()
                || !ids.insert(&call.id)
                || call.name.is_empty()
                || !serde_json::from_str::<serde_json::Value>(&call.arguments)
                    .is_ok_and(|v| v.is_object())
            {
                return Err(Failure::Stream);
            }
        }
        Ok(Reply {
            text: std::mem::take(&mut self.text),
            calls: std::mem::take(&mut self.calls).into_values().collect(),
            usage: self.usage,
        })
    }
}

pub fn decode(
    reader: &mut dyn BufRead,
    emit: &mut dyn FnMut(&str) -> Result<(), Failure>,
) -> Result<Reply, Failure> {
    let mut state = Decoder::default();
    loop {
        let input = reader.fill_buf().map_err(|_| Failure::Stream)?;
        if input.is_empty() {
            return Err(Failure::Stream);
        }
        let len = input
            .iter()
            .position(|&b| b == b'\n')
            .map_or(input.len(), |i| i + 1);
        let reply = state.feed(&input[..len], None, emit)?;
        reader.consume(len);
        if let Some(reply) = reply {
            return Ok(reply);
        }
    }
}
