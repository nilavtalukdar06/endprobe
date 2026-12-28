use std::collections::{BTreeMap, HashMap};

use crate::compat::round1;
use crate::schemas::{
    Latency, LoadError, LoadPoint, LoadStep, LoadSummary, LoadThresholds, ThresholdResult,
    WebSocketLatency,
};

use crate::services::execution::websocket::Timing;

const MAX_POINTS: f64 = 30.0;
const MAX_KINDS_OF_ERROR: usize = 100;
const TOP_ERRORS: usize = 5;
const OTHER: &str = "other errors";

pub struct Sample {
    pub step: usize,
    pub ended_at: f64,
    pub latency_ms: Option<f64>,
    pub status: Option<i64>,
    pub passed: bool,
    pub conversation: Option<Timing>,
}

#[derive(Default)]
pub struct Tally {
    pub samples: Vec<Sample>,
    pub errors: HashMap<String, usize>,
    pub iterations_passed: usize,
}

impl Tally {
    pub fn add_error(&mut self, message: String, count: usize) {
        let is_new = !self.errors.contains_key(&message);
        let message = if is_new && self.errors.len() >= MAX_KINDS_OF_ERROR {
            OTHER.to_string()
        } else {
            message
        };
        *self.errors.entry(message).or_default() += count;
    }

    pub fn merge(&mut self, other: Tally) {
        self.samples.extend(other.samples);
        self.iterations_passed += other.iterations_passed;
        for (message, count) in other.errors {
            self.add_error(message, count);
        }
    }
}

fn percentile(sorted: &[f64], percent: f64) -> f64 {
    let rank = (percent / 100.0 * sorted.len() as f64).ceil() as usize;
    round1(sorted[rank.clamp(1, sorted.len()) - 1])
}

fn latencies<'a>(samples: impl Iterator<Item = &'a Sample>) -> Vec<f64> {
    let mut found: Vec<_> = samples.filter_map(|sample| sample.latency_ms).collect();
    found.sort_by(f64::total_cmp);
    found
}

fn conversations<'a>(samples: impl Iterator<Item = &'a Sample>) -> Option<WebSocketLatency> {
    let timings: Vec<_> = samples.filter_map(|s| s.conversation.as_ref()).collect();
    if timings.is_empty() {
        return None;
    }
    let mut connect: Vec<_> = timings.iter().map(|timing| timing.connect_ms).collect();
    let mut replies: Vec<_> = timings
        .iter()
        .flat_map(|timing| timing.reply_ms.iter().copied())
        .collect();
    connect.sort_by(f64::total_cmp);
    replies.sort_by(f64::total_cmp);
    Some(WebSocketLatency {
        connect_ms: latency(&connect),
        reply_ms: latency(&replies),
        replies: replies.len(),
    })
}

fn latency(sorted: &[f64]) -> Option<Latency> {
    let (min, max) = (*sorted.first()?, *sorted.last()?);
    Some(Latency {
        average: round1(sorted.iter().sum::<f64>() / sorted.len() as f64),
        min: round1(min),
        p50: percentile(sorted, 50.0),
        p90: percentile(sorted, 90.0),
        p95: percentile(sorted, 95.0),
        p99: percentile(sorted, 99.0),
        max: round1(max),
    })
}

fn timeline(samples: &[Sample], elapsed: f64) -> Vec<LoadPoint> {
    let width = (elapsed / MAX_POINTS).ceil().max(1.0);
    let mut buckets: BTreeMap<usize, Vec<&Sample>> = BTreeMap::new();
    let last = ((elapsed / width).ceil() as usize).max(1) - 1;
    for sample in samples {
        let index = ((sample.ended_at / width) as usize).min(last);
        buckets.entry(index).or_default().push(sample);
    }
    let points = (0..=last).map(|index| {
        let found = buckets.remove(&index).unwrap_or_default();
        let sorted = latencies(found.iter().copied());
        LoadPoint {
            second: index * width as usize,
            requests: found.len(),
            failed: found.iter().filter(|sample| !sample.passed).count(),
            p95_ms: (!sorted.is_empty()).then(|| percentile(&sorted, 95.0)),
        }
    });
    points.collect()
}

fn check(
    limits: &LoadThresholds,
    latency: Option<&Latency>,
    error_rate: Option<f64>,
    rate: f64,
) -> Vec<ThresholdResult> {
    let most = |name: &str, limit: Option<f64>, actual: Option<f64>| {
        limit.map(|limit| ThresholdResult {
            name: name.into(),
            limit,
            actual,
            passed: actual.is_some_and(|actual| actual <= limit),
        })
    };
    let results = [
        most("p95_ms", limits.p95_ms, latency.map(|l| l.p95)),
        most("p99_ms", limits.p99_ms, latency.map(|l| l.p99)),
        most("max_error_rate", limits.max_error_rate, error_rate),
        limits.min_requests_per_second.map(|limit| ThresholdResult {
            name: "min_requests_per_second".into(),
            limit,
            actual: Some(rate),
            passed: rate >= limit,
        }),
    ];
    results.into_iter().flatten().collect()
}

pub fn summarize(
    tally: Tally,
    step_names: &[String],
    elapsed: f64,
    limits: &LoadThresholds,
    notes: Vec<String>,
) -> LoadSummary {
    let Tally {
        samples,
        errors,
        iterations_passed,
    } = tally;
    let requests = samples.len();
    let failed = samples.iter().filter(|sample| !sample.passed).count();
    let error_rate = (requests > 0).then_some(failed as f64 / requests as f64);
    let rate = round1(requests as f64 / elapsed.max(0.001));
    let latency_ms = latency(&latencies(samples.iter()));

    let mut statuses: BTreeMap<String, usize> = BTreeMap::new();
    for sample in &samples {
        let status = sample
            .status
            .map_or("no response".to_string(), |status| status.to_string());
        *statuses.entry(status).or_default() += 1;
    }
    let steps = step_names.iter().enumerate().map(|(index, name)| {
        let own = || samples.iter().filter(move |sample| sample.step == index);
        LoadStep {
            name: name.clone(),
            requests: own().count(),
            failed: own().filter(|sample| !sample.passed).count(),
            latency_ms: latency(&latencies(own())),
            websocket: conversations(own()),
        }
    });
    let mut top_errors: Vec<_> = errors
        .into_iter()
        .map(|(message, count)| LoadError { message, count })
        .collect();
    top_errors.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.message.cmp(&b.message))
    });
    top_errors.truncate(TOP_ERRORS);

    LoadSummary {
        elapsed_seconds: round1(elapsed),
        requests,
        failed,
        error_rate: (error_rate.unwrap_or_default() * 10_000.0).round() / 10_000.0,
        requests_per_second: rate,
        iterations_passed,
        thresholds: check(limits, latency_ms.as_ref(), error_rate, rate),
        latency_ms,
        status_counts: statuses.into_iter().collect(),
        steps: steps.collect(),
        timeline: timeline(&samples, elapsed),
        top_errors,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(ended_at: f64, latency_ms: Option<f64>, passed: bool) -> Sample {
        Sample {
            step: 0,
            ended_at,
            latency_ms,
            status: latency_ms.map(|_| if passed { 200 } else { 500 }),
            passed,
            conversation: None,
        }
    }

    #[test]
    fn samples_are_summarized() {
        let mut tally = Tally::default();
        for i in 1..=100 {
            tally
                .samples
                .push(sample(f64::from(i) * 0.6, Some(f64::from(i)), i != 100));
        }
        tally.samples.push(sample(60.5, None, false));
        tally.add_error("a".into(), 1);
        tally.add_error("b".into(), 3);
        let limits = LoadThresholds {
            p95_ms: Some(95.0),
            p99_ms: Some(98.0),
            max_error_rate: Some(0.01),
            min_requests_per_second: Some(1.0),
        };
        let done = summarize(tally, &["one".into(), "two".into()], 61.0, &limits, vec![]);
        let latency = done.latency_ms.unwrap();
        assert_eq!(
            (
                latency.min,
                latency.p50,
                latency.p95,
                latency.p99,
                latency.max
            ),
            (1.0, 50.0, 95.0, 99.0, 100.0)
        );
        assert_eq!(
            (done.requests, done.failed, done.error_rate),
            (101, 2, 0.0198)
        );
        assert_eq!(done.requests_per_second, 1.7);
        let passed: Vec<_> = done.thresholds.iter().map(|t| t.passed).collect();
        assert_eq!(passed, [true, false, false, true]);
        assert_eq!(done.top_errors[0].message, "b");
        assert_eq!(done.status_counts["no response"], 1);
        assert!(done.timeline.len() <= 30, "{}", done.timeline.len());
        assert_eq!(done.timeline.iter().map(|p| p.requests).sum::<usize>(), 101);
        assert!(done.steps[1].latency_ms.is_none());
    }

    #[test]
    fn nothing_sent_passes_no_latency_threshold() {
        let limits = LoadThresholds {
            p95_ms: Some(1.0),
            max_error_rate: Some(1.0),
            ..LoadThresholds::default()
        };
        let done = summarize(Tally::default(), &[], 0.0, &limits, vec![]);
        assert!(done.thresholds.iter().all(|threshold| !threshold.passed));
    }

    #[test]
    fn kinds_of_errors_are_limited() {
        let mut tally = Tally::default();
        for i in 0..500 {
            tally.add_error(format!("error {i}"), 1);
        }
        assert_eq!(tally.errors.len(), MAX_KINDS_OF_ERROR + 1);
        assert_eq!(tally.errors.values().sum::<usize>(), 500);
    }
}
