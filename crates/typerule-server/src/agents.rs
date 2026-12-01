//! The on-premise agents of a tenant (`typerule agent`), as the server sees them: the jobs
//! waiting for each, the answers awaited, and who was seen when.
//!
//! An agent only ever opens connections to the server, never the other way: it asks for its
//! jobs (`GET /v1/agent/jobs`, held open until there is one or `wait` passes) and sends what
//! came of them (`POST /v1/agent/results`). A job is given to one agent and answered once; a
//! job not answered within its time is said to have failed, to be tried again. Revoking an
//! agent drops what it waits for at once: it receives nothing more.

use crate::transport::{Failed, Job, Outcome};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Notify};

/// How long an agent unseen still counts as connected (it asks again within `wait`).
const ALIVE: Duration = Duration::from_secs(60);
/// How long a job waits for its answer.
const ANSWER: Duration = Duration::from_secs(600);
/// How long a job waits for an agent not connected now (its tenant just woke: the agent asks
/// again within the time the router told it, 20 s).
const ARRIVE: Duration = Duration::from_secs(45);

#[derive(Default)]
struct State {
    next: u64,
    /// per agent, the jobs not taken yet
    queued: HashMap<String, VecDeque<(u64, Job)>>,
    /// the jobs given (or queued), waiting for their answer: (agent, its answer)
    waiting: HashMap<u64, (String, oneshot::Sender<Outcome>)>,
    /// per agent: when it last asked, and its version
    seen: HashMap<String, (Instant, String)>,
    /// agents revoked since the server started (the database says it too)
    revoked: Vec<String>,
}

/// The agents of one tenant.
#[derive(Default)]
pub struct Agents {
    state: Mutex<State>,
    /// one per agent: a job for it, or it was revoked
    bell: Mutex<HashMap<String, std::sync::Arc<Notify>>>,
    /// one per agent: it asked for its jobs
    arrived: Mutex<HashMap<String, std::sync::Arc<Notify>>>,
}

/// An agent as the studio shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub name: String,
    pub version: String,
    pub ago: Duration,
    pub connected: bool,
}

impl Agents {
    fn bell(&self, name: &str) -> std::sync::Arc<Notify> {
        self.bell
            .lock()
            .unwrap()
            .entry(name.to_string())
            .or_default()
            .clone()
    }

    fn alive(&self, name: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .seen
            .get(name)
            .is_some_and(|(at, _)| at.elapsed() < ALIVE)
    }

    /// Runs `job` on the agent `name`: queued for it, and its answer awaited. An agent not
    /// connected now is waited for a little (it may be on its way: the tenant just woke).
    pub async fn run(&self, name: &str, job: &Job) -> Outcome {
        if self.state.lock().unwrap().revoked.iter().any(|r| r == name) {
            return Outcome::Failed(Failed::Waiting(format!(
                "the agent `{name}` was revoked: register another one (`typerule agent add {name}`)"
            )));
        }
        if !self.alive(name) {
            let arrived = self
                .arrived
                .lock()
                .unwrap()
                .entry(name.to_string())
                .or_default()
                .clone();
            let until = tokio::time::Instant::now() + ARRIVE;
            while !self.alive(name) {
                let left = until.saturating_duration_since(tokio::time::Instant::now());
                if left.is_zero() {
                    break;
                }
                let _ = tokio::time::timeout(left.min(Duration::from_secs(1)), arrived.notified())
                    .await;
            }
        }
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut s = self.state.lock().unwrap();
            if s.revoked.iter().any(|r| r == name) {
                return Outcome::Failed(Failed::Waiting(format!(
                    "the agent `{name}` was revoked: register another one (`typerule agent add {name}`)"
                )));
            }
            let alive = s.seen.get(name).is_some_and(|(at, _)| at.elapsed() < ALIVE);
            if !alive {
                return Outcome::Failed(Failed::Again(format!(
                    "the agent `{name}` is not connected"
                )));
            }
            s.next += 1;
            let id = s.next;
            s.queued
                .entry(name.to_string())
                .or_default()
                .push_back((id, job.clone()));
            s.waiting.insert(id, (name.to_string(), tx));
            id
        };
        self.bell(name).notify_one();
        match tokio::time::timeout(ANSWER, rx).await {
            Ok(Ok(o)) => o,
            Ok(Err(_)) => Outcome::Failed(Failed::Again(format!(
                "the agent `{name}` went away before answering"
            ))),
            Err(_) => {
                self.forget(id);
                Outcome::Failed(Failed::Again(format!(
                    "no answer from the agent `{name}` within {} s",
                    ANSWER.as_secs()
                )))
            }
        }
    }

    fn forget(&self, id: u64) {
        let mut s = self.state.lock().unwrap();
        s.waiting.remove(&id);
        for q in s.queued.values_mut() {
            q.retain(|(i, _)| *i != id);
        }
    }

    /// The jobs of the agent `name`, waiting up to `wait` for one. None: it was revoked.
    pub async fn take(&self, name: &str, version: &str, wait: Duration) -> Option<Vec<(u64, Job)>> {
        let bell = self.bell(name);
        let until = Instant::now() + wait;
        loop {
            {
                let mut s = self.state.lock().unwrap();
                if s.revoked.iter().any(|r| r == name) {
                    return None;
                }
                s.seen
                    .insert(name.to_string(), (Instant::now(), version.to_string()));
                if let Some(a) = self.arrived.lock().unwrap().get(name) {
                    a.notify_waiters();
                }
                if let Some(q) = s.queued.get_mut(name) {
                    if !q.is_empty() {
                        return Some(q.drain(..).collect());
                    }
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Some(Vec::new());
            }
            let _ = tokio::time::timeout(left, bell.notified()).await;
        }
    }

    /// What came of job `id`, from the agent `name` (a job of another agent is ignored).
    pub fn answer(&self, name: &str, id: u64, outcome: Outcome) -> bool {
        let mut s = self.state.lock().unwrap();
        match s.waiting.get(&id) {
            Some((a, _)) if a == name => {
                let (_, tx) = s.waiting.remove(&id).unwrap();
                let _ = tx.send(outcome);
                true
            }
            _ => false,
        }
    }

    /// The agent `name` revoked: its jobs fail, and what it waits for ends now.
    pub fn revoke(&self, name: &str) {
        {
            let mut s = self.state.lock().unwrap();
            if !s.revoked.iter().any(|r| r == name) {
                s.revoked.push(name.to_string());
            }
            s.queued.remove(name);
            s.seen.remove(name);
            let ids: Vec<u64> = s
                .waiting
                .iter()
                .filter(|(_, (a, _))| a == name)
                .map(|(i, _)| *i)
                .collect();
            for id in ids {
                if let Some((_, tx)) = s.waiting.remove(&id) {
                    let _ = tx.send(Outcome::Failed(Failed::Waiting(format!(
                        "the agent `{name}` was revoked"
                    ))));
                }
            }
        }
        self.bell(name).notify_waiters();
    }

    /// An agent registered again under a revoked name.
    pub fn restore(&self, name: &str) {
        self.state.lock().unwrap().revoked.retain(|r| r != name);
    }

    /// The agents seen since the server started.
    pub fn seen(&self) -> Vec<Seen> {
        let s = self.state.lock().unwrap();
        let mut out: Vec<Seen> = s
            .seen
            .iter()
            .map(|(n, (at, v))| Seen {
                name: n.clone(),
                version: v.clone(),
                ago: at.elapsed(),
                connected: at.elapsed() < ALIVE,
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-server/src/agents.tests.rs"]
mod tests;
