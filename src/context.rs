//! Context accounting is independent of cumulative provider usage.
use crate::protocol::Capabilities;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Tokenizer {
    #[default]
    Estimate,
    #[serde(rename = "cl100k_base")]
    Cl100k,
    #[serde(rename = "o200k_base")]
    O200k,
}

impl Tokenizer {
    fn is_estimate(&self) -> bool {
        *self == Self::Estimate
    }

    pub fn check(self) -> Result<(), &'static str> {
        if self.is_estimate() || cfg!(feature = "tokenizers") {
            Ok(())
        } else {
            Err("rebuild with --features tokenizers")
        }
    }

    pub fn count(self, text: &str) -> Result<u64, &'static str> {
        let n = match self {
            Self::Estimate => text.chars().count().div_ceil(4),
            #[cfg(feature = "tokenizers")]
            Self::Cl100k => tiktoken_rs::cl100k_base_singleton().count_ordinary(text),
            #[cfg(feature = "tokenizers")]
            Self::O200k => tiktoken_rs::o200k_base_singleton().count_ordinary(text),
            #[cfg(not(feature = "tokenizers"))]
            _ => return Err("rebuild with --features tokenizers"),
        };
        Ok(n as u64)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Thresholds {
    pub prune: u8,
    pub summarize: u8,
    pub target: u8,
}
impl Default for Thresholds {
    fn default() -> Self {
        Self {
            prune: 70,
            summarize: 85,
            target: 55,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub model: String,
    // Old private snapshots checksum the serialized profile without this field.
    #[serde(default, skip_serializing_if = "Tokenizer::is_estimate")]
    pub tokenizer: Tokenizer,
    pub window_tokens: Option<u64>,
    pub input_limit: Option<u64>,
    pub context_k: Option<u32>,
    pub output: u64,
    pub margin: u64,
    #[serde(default)]
    pub thresholds: Thresholds,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Counts {
    pub system: u64,
    pub user: u64,
    pub tools: u64,
    pub summary: u64,
    pub history: u64,
    pub observations: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Pressure {
    Normal,
    Prune,
    Summarize,
    Over,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub counts: Counts,
    pub output: u64,
    pub margin: u64,
    pub used: u64,
    pub available: Option<u64>,
    pub target: Option<u64>,
    pub pressure: Pressure,
}

impl Profile {
    pub fn service_input_limit(&self) -> Result<u64, &'static str> {
        let window = self
            .window_tokens
            .ok_or("HTTP budget needs a known model window")?;
        Ok(window.min(self.input_limit.unwrap_or(window)))
    }
    pub fn measure(&self, counts: Counts) -> Result<Report, &'static str> {
        let t = &self.thresholds;
        if self.model.trim().is_empty()
            || self.context_k == Some(0)
            || self.output == 0
            || !(0 < t.target && t.target < t.prune && t.prune < t.summarize && t.summarize <= 100)
        {
            return Err("invalid context profile");
        }
        let caps = Capabilities {
            streaming: true,
            tools: true,
            usage: false,
            window_tokens: self.window_tokens,
            input_limit: self.input_limit,
        };
        let reserve = self
            .margin
            .checked_add(counts.tools)
            .ok_or("reserve overflow")?;
        let available = match self.window_tokens {
            None => None,
            Some(_) => Some(
                caps.input_budget(self.context_k, self.output, reserve)
                    .ok_or("no usable input space")?,
            ),
        };
        let used = [
            counts.system,
            counts.user,
            counts.summary,
            counts.history,
            counts.observations,
        ]
        .into_iter()
        .try_fold(0u64, u64::checked_add)
        .ok_or("count overflow")?;
        let at =
            |n: u64, percent: u8| u128::from(used) * 100 >= u128::from(n) * u128::from(percent);
        let pressure = match available {
            None => Pressure::Unknown,
            Some(n) if used > n => Pressure::Over,
            Some(n) if at(n, t.summarize) => Pressure::Summarize,
            Some(n) if at(n, t.prune) => Pressure::Prune,
            Some(_) => Pressure::Normal,
        };
        let target = available.map(|n| (u128::from(n) * u128::from(t.target) / 100) as u64);
        Ok(Report {
            counts,
            output: self.output,
            margin: self.margin,
            used,
            available,
            target,
            pressure,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetRequest {
    pub profile: Profile,
    pub counts: Counts,
}
