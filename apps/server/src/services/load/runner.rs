use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};

use reqwest::Client;

use super::stats::{Sample, Tally, summarize};
use super::{finish, is_running, save};
use crate::compat::{head, text};
use crate::error::{Error, Result};
use crate::models::{Id, RunStatus};
use crate::schemas::{LoadSettings, LoadSummary};
use crate::services::background::lock;
use crate::services::execution::Variables;
use crate::services::execution::send::SharedToken;
use crate::services::execution::templating::set_built_ins;
use crate::services::http::client;
use crate::services::runs::plan::{PlannedCase, PlannedStep, RunPlan};
use crate::services::runs::runner::Target;
use crate::services::runs::step::{Attempt, Shared, attempt, step_timeout};

const CONNECT_ATTEMPTS: usize = 20;
const NAP: Duration = Duration::from_millis(50);
const POLL: Duration = Duration::from_millis(250);
const PAUSE_AFTER_NO_RESPONSE: Duration = Duration::from_millis(100);
const MAX_ERROR_LENGTH: usize = 300;

pub struct Load {
    pub id: Id,
    pub target: Target,
    pub plan: RunPlan,
    pub step_names: Vec<String>,
    pub settings: LoadSettings,
}

struct Control {
    stop: AtomicBool,
    started: Instant,
    deadline: Instant,
    connected: AtomicBool,
    refused: AtomicUsize,
    problem: Mutex<Option<String>>,
    next_slot: Mutex<Instant>,
    interval: Option<Duration>,
}

impl Control {
    fn is_over(&self) -> bool {
        self.stop.load(Relaxed) || Instant::now() >= self.deadline
    }

    fn give_up(&self, problem: String) {
        lock(&self.problem).get_or_insert(problem);
        self.stop.store(true, Relaxed);
    }

    fn sleep_until(&self, moment: Instant) -> bool {
        loop {
            if self.is_over() {
                return false;
            }
            let left = moment.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            thread::sleep(left.min(NAP));
        }
    }

    fn wait_for_slot(&self) -> bool {
        let Some(interval) = self.interval else {
            return !self.is_over();
        };
        let slot = {
            let mut next = lock(&self.next_slot);
            let slot = (*next).max(Instant::now());
            *next = slot + interval;
            slot
        };
        self.sleep_until(slot)
    }
}

type Clients = HashMap<Duration, Client>;

fn clients(plan: &RunPlan) -> Result<Clients> {
    let steps = plan.tests.iter().flat_map(|case| &case.steps);
    let mut clients = Clients::new();
    for step in steps {
        let timeout = step_timeout(step);
        if let Entry::Vacant(place) = clients.entry(timeout) {
            let made = client(timeout, 0).map_err(|error| Error::Internal(error.to_string()))?;
            place.insert(made);
        }
    }
    Ok(clients)
}

struct Users<'a> {
    load: &'a Load,
    control: &'a Control,
    clients: &'a Clients,
    token: &'a SharedToken,
    variables: &'a Variables,
}

impl Users<'_> {
    fn send<'s>(&self, step: &'s PlannedStep, variables: &mut Variables) -> Result<Attempt<'s>> {
        let shared = Shared {
            client: self.clients.get(&step_timeout(step)),
            token: Some(self.token),
            is_stopped: None,
        };
        attempt(&self.load.target, step, variables, &shared)
    }

    fn note_connection(&self, attempt: &Attempt<'_>) {
        if attempt.status_code().is_some() {
            self.control.connected.store(true, Relaxed);
        } else if !self.control.connected.load(Relaxed)
            && self.control.refused.fetch_add(1, Relaxed) + 1 >= CONNECT_ATTEMPTS
        {
            self.control.give_up(format!(
                "Stopped early: the first {CONNECT_ATTEMPTS} requests got no response"
            ));
        }
    }

    fn iterate(&self, case: &PlannedCase, tally: &mut Tally) -> Result<()> {
        let mut variables = self.variables.clone();
        set_built_ins(&mut variables);
        for (index, step) in case.steps.iter().enumerate() {
            if !self.control.wait_for_slot() {
                return Ok(());
            }
            let mut attempt = self.send(step, &mut variables)?;
            let name = &self.load.step_names[index];
            if !attempt.was_sent() {
                let reason = attempt.explain().unwrap_or_default();
                self.control
                    .give_up(format!("{name} could not be sent: {reason}"));
                return Ok(());
            }
            tally.samples.push(Sample {
                step: index,
                ended_at: self.control.started.elapsed().as_secs_f64(),
                latency_ms: attempt.latency_ms(),
                status: attempt.status_code(),
                passed: attempt.passed,
                conversation: attempt.take_timing(),
            });
            self.note_connection(&attempt);
            if let Some(reason) = attempt.explain() {
                let message = format!("{name}: {reason}");
                tally.add_error(head(&message, MAX_ERROR_LENGTH).to_string(), 1);
                if attempt.status_code().is_none() {
                    self.control
                        .sleep_until(Instant::now() + PAUSE_AFTER_NO_RESPONSE);
                }
                return Ok(());
            }
        }
        tally.iterations_passed += 1;
        Ok(())
    }

    fn run(&self, index: usize) -> Result<Tally> {
        let settings = &self.load.settings;
        let share = index as f64 / settings.virtual_users as f64;
        let delay = Duration::from_secs_f64(settings.ramp_up_seconds * share);
        let mut tally = Tally::default();
        if self.control.sleep_until(self.control.started + delay) {
            while !self.control.is_over() {
                for case in &self.load.plan.tests {
                    if let Err(error) = self.iterate(case, &mut tally) {
                        self.control.stop.store(true, Relaxed);
                        return Err(error);
                    }
                }
            }
        }
        Ok(tally)
    }
}

fn run_once(
    load: &Load,
    cases: &[PlannedCase],
    variables: &mut Variables,
    may_stop: bool,
) -> Result<Option<String>> {
    let mut problem = None;
    for case in cases {
        set_built_ins(variables);
        for step in &case.steps {
            if may_stop && !is_running(load.id)? {
                return Ok(problem);
            }
            let attempt = attempt(&load.target, step, variables, &Shared::default())?;
            if let Some(reason) = attempt.explain() {
                let request = text(&step.request["method"]) + " " + &text(&step.request["url"]);
                problem.get_or_insert(format!("{request}: {reason}"));
                break;
            }
        }
        if may_stop && problem.is_some() {
            break;
        }
    }
    Ok(problem)
}

fn send_load(load: &Load, variables: &Variables) -> Result<(LoadSummary, Option<String>)> {
    let started = Instant::now();
    let settings = &load.settings;
    let control = Control {
        stop: AtomicBool::new(false),
        started,
        deadline: started + Duration::from_secs_f64(settings.duration_seconds),
        connected: AtomicBool::new(false),
        refused: AtomicUsize::new(0),
        problem: Mutex::new(None),
        next_slot: Mutex::new(started),
        interval: settings
            .max_requests_per_second
            .map(|rate| Duration::from_secs_f64(1.0 / rate)),
    };
    let users = Users {
        load,
        control: &control,
        clients: &clients(&load.plan)?,
        token: &SharedToken::default(),
        variables,
    };
    let mut tally = Tally::default();
    thread::scope(|scope| {
        let workers: Vec<_> = (0..settings.virtual_users)
            .map(|index| {
                let users = &users;
                scope.spawn(move || users.run(index))
            })
            .collect();
        let mut checked = Instant::now();
        while !control.is_over() {
            thread::sleep(NAP);
            if checked.elapsed() >= POLL {
                checked = Instant::now();
                if !is_running(load.id).unwrap_or(true) {
                    control.stop.store(true, Relaxed);
                }
            }
        }
        for worker in workers {
            let result = worker
                .join()
                .unwrap_or_else(|_| Err(Error::Internal("a virtual user panicked".into())));
            tally.merge(result?);
        }
        Ok::<_, Error>(())
    })?;
    let elapsed = started.elapsed().as_secs_f64();
    let problem = lock(&control.problem).take();
    let summary = summarize(
        tally,
        &load.step_names,
        elapsed,
        &settings.thresholds,
        Vec::new(),
    );
    Ok((summary, problem))
}

pub fn run(load: &Load) -> Result<()> {
    let mut variables = Variables::new();
    let mut summary = None;
    let mut problem = run_once(load, &load.plan.setup, &mut variables, true)?
        .map(|problem| format!("Setup failed, so no load was sent. {problem}"));
    let mut result = Ok(());
    if problem.is_none() && is_running(load.id)? {
        match send_load(load, &variables) {
            Ok((made, stopped)) => {
                summary = Some(made);
                problem = stopped;
            }
            Err(error) => result = Err(error),
        }
    }
    let unclean = run_once(load, &load.plan.cleanup, &mut variables, false)?;
    result?;
    if let (Some(unclean), Some(summary)) = (unclean, &mut summary) {
        summary.notes.push(format!("Cleanup failed. {unclean}"));
    }
    save(load.id, summary.as_ref(), problem.as_deref())?;
    let status = if problem.is_some() {
        RunStatus::Failed
    } else {
        RunStatus::Completed
    };
    finish(load.id, status)?;
    Ok(())
}
