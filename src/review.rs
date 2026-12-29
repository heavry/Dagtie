//! Integration is opt-in. Only the isolated review branch is ever merged.
use crate::{
    scheduler::{Graph, Status},
    team::Run,
    worker::{label, read_private, write_private},
    workspace::{Repo, Result, oid},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Debug, Serialize, Deserialize)]
pub struct Integration {
    pub order: Vec<String>,
    pub merged: Vec<String>,
    pub attempted: Option<String>,
    pub conflict: Vec<String>,
    pub branch: String,
    pub head: String,
    pub verified: bool,
}

impl Run {
    pub fn integrate(&self, repo: &Repo, order: &[String]) -> Result<Integration> {
        if self.states.len() != order.len() || self.states.iter().any(|s| *s != Status::Succeeded) {
            return Err("provide every successful task in explicit dependency order");
        }
        let graph = Graph::new(&self.spec.plan)?;
        let mut accepted = HashSet::new();
        let mut tasks = Vec::new();
        for id in order {
            let i = self.index(id)?;
            if !graph.parents(i).iter().all(|p| accepted.contains(p)) || !accepted.insert(i) {
                return Err("duplicate task or incorrect dependency order");
            }
            let receipt = self.verify(repo, i)?;
            let expected = self.expected(i, &receipt)?;
            tasks.push((receipt.handoff, expected));
        }
        let path = repo.storage.join("integration.json");
        if path.exists() {
            return Err("integration already started, inspect with team review");
        }
        let tree = repo.add("review", &self.base)?;
        let mut report = Integration {
            order: order.to_vec(),
            merged: vec![],
            attempted: None,
            conflict: vec![],
            branch: tree.branch.clone(),
            head: self.base.clone(),
            verified: false,
        };
        for (h, _) in &tasks {
            report.attempted = Some(h.task.clone());
            write_private(&path, &report)?;
            tree.verify(&report.head)?;
            if !tree.merge(&h.commit)? {
                report.conflict = tree.conflicts()?;
                write_private(&path, &report)?;
                return Ok(report);
            }
            report.head = tree.head()?;
            report.merged.push(h.task.clone());
            report.attempted = None;
            write_private(&path, &report)?;
        }
        tree.verify(&report.head)?;
        for (h, text) in &tasks {
            if tree.committed_text(&h.file)? != *text {
                return Err("integrated output differs, inspect review branch");
            }
        }
        report.verified = true;
        write_private(&path, &report)?;
        Ok(report)
    }

    pub fn review(&self, repo: &Repo, task: Option<&str>) -> Result<Value> {
        let (tree, base, expected, report) = if let Some(id) = task {
            let i = self.index(id)?;
            let tree = repo.tree(&label(i, self.attempts[i]))?;
            match self.states[i] {
                Status::Succeeded => {
                    let h = self.receipt(repo, i)?.handoff;
                    (tree, h.parent, h.commit, Value::Null)
                }
                Status::Conflict | Status::Failed | Status::Cancelled => {
                    (tree, self.base.clone(), self.base.clone(), Value::Null)
                }
                _ => return Err("task not ready for review"),
            }
        } else {
            let integration: Integration = read_private(&repo.storage.join("integration.json"))?;
            (
                repo.tree("review")?,
                self.base.clone(),
                integration.head.clone(),
                json!(integration),
            )
        };
        let head = tree.head()?;
        Ok(
            json!({"branch":tree.branch,"base":base,"head":head,"expected":expected,
            "unchanged":tree.verify(&expected).is_ok(),"integration":report,
            "patch":repo.diff(&base,&head)?,"pending_patch":tree.pending_diff()?,"conflicts":tree.conflicts()?}),
        )
    }

    /// Create a new checkout at a recorded SHA without resetting any branch.
    pub fn restore(&self, repo: &Repo, sha: &str) -> Result<Value> {
        if !oid(sha)
            || !(sha == self.base
                || self
                    .results
                    .iter()
                    .flatten()
                    .filter_map(|o| o.handoff.as_ref())
                    .any(|h| h.commit == sha || h.parent == sha))
        {
            return Err("select a recorded task commit, parent or base");
        }
        let tree = repo.add(&format!("restore-{}", &sha[..12]), sha)?;
        Ok(json!({"branch":tree.branch,"head":tree.head()?}))
    }
}
