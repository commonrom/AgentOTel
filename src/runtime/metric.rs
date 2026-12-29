use super::{Attributes, MetricDef, Record, Signal, dispatcher::Dispatcher, now_ns};
use crate::{Counter, Gauge, Histogram};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Upper inclusive boundaries, followed by one implicit overflow bucket.
pub const DURATION_BOUNDS_MS: [f64; 9] = [1., 5., 10., 25., 50., 100., 500., 1000., 5000.];

#[derive(Clone, Debug, PartialEq)]
pub struct Distribution {
    pub count: u64,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
    pub bucket_counts: [u64; DURATION_BOUNDS_MS.len() + 1],
}

#[derive(Clone, Debug, PartialEq)]
pub enum MetricValue {
    Gauge(i64),
    Counter(i64),
    Histogram(Distribution),
}

/// Owned copy of the last gauge or a process-cumulative sum/distribution.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub metric: MetricDef,
    pub dimensions: Attributes,
    pub value: MetricValue,
    pub start_ns: u64,
    pub time_ns: u64,
}

enum Sample {
    Gauge(i64),
    Counter(u64),
    Milliseconds(f64),
}

impl Sample {
    fn initial(&self) -> MetricValue {
        match self {
            Self::Gauge(_) => MetricValue::Gauge(0),
            Self::Counter(_) => MetricValue::Counter(0),
            Self::Milliseconds(x) => MetricValue::Histogram(Distribution {
                count: 0,
                sum: 0.,
                min: *x,
                max: *x,
                bucket_counts: [0; DURATION_BOUNDS_MS.len() + 1],
            }),
        }
    }

    fn apply(self, target: &mut MetricValue) {
        match (self, target) {
            (Self::Gauge(x), MetricValue::Gauge(n)) => *n = x,
            (Self::Counter(x), MetricValue::Counter(n)) => *n = n.saturating_add_unsigned(x),
            (Self::Milliseconds(x), MetricValue::Histogram(d)) => {
                let slot = DURATION_BOUNDS_MS.partition_point(|upper| *upper < x);
                d.count += 1;
                d.bucket_counts[slot] += 1;
                d.min = d.min.min(x);
                d.max = d.max.max(x);
                d.sum = (d.sum + x).min(f64::MAX);
            }
            _ => unreachable!("catalog bound to a different metric type"),
        }
    }
}

/// Series cardinality is bounded by the static catalog and its finite dimension types.
pub struct Metrics {
    dispatcher: Arc<Dispatcher>,
    series: Mutex<Vec<Snapshot>>,
}

impl Metrics {
    pub(super) fn new(dispatcher: Arc<Dispatcher>) -> Self {
        Self {
            dispatcher,
            series: Mutex::default(),
        }
    }

    /// The catalog supplies the instrument name and unit.
    /// ```compile_fail
    /// # fn example(otel: &agent_otel::AgentOTel) {
    /// otel.metric.gauge("undeclared.metric", 7);
    /// # }
    /// ```
    /// ```compile_fail
    /// let forged = agent_otel::Gauge("undeclared.metric", "ms");
    /// ```
    pub fn gauge<D>(&self, metric: Gauge<D>, value: i64) {
        self.update(metric.def, Sample::Gauge(value), Attributes::new());
    }

    /// Arbitrary log/span attributes and another metric's dimensions cannot be passed here.
    /// ```compile_fail
    /// # use agent_otel::{AgentOTel, Attributes, metrics};
    /// # fn example(otel: &AgentOTel) {
    /// otel.metric.gauge_with(metrics::MODEL_LATENCY, 240, Attributes::new().with("user.id", "u-123"));
    /// # }
    /// ```
    /// ```compile_fail
    /// # use agent_otel::{AgentOTel, QueueKind, metrics};
    /// # fn example(otel: &AgentOTel) {
    /// otel.metric.gauge_with(metrics::MODEL_TOKENS, 10, QueueKind::Render);
    /// # }
    /// ```
    pub fn gauge_with<D>(&self, metric: Gauge<D>, value: i64, dimensions: D) {
        self.update(
            metric.def,
            Sample::Gauge(value),
            (metric.encode)(dimensions),
        );
    }

    /// Adds a non-negative increment. Cumulative values saturate at OTLP's i64::MAX.
    /// ```compile_fail
    /// # fn ex(otel: &agent_otel::AgentOTel) {
    /// otel.metric.counter(agent_otel::metrics::MODEL_TOKENS, 1);
    /// # }
    /// ```
    /// ```compile_fail
    /// # fn ex(otel: &agent_otel::AgentOTel) {
    /// otel.metric.counter(agent_otel::metrics::MODEL_REQUESTS, -1);
    /// # }
    /// ```
    pub fn counter<D>(&self, metric: Counter<D>, delta: u64) {
        self.update(metric.def, Sample::Counter(delta), Attributes::new());
    }
    pub fn counter_with<D>(&self, metric: Counter<D>, delta: u64, dimensions: D) {
        self.update(
            metric.def,
            Sample::Counter(delta),
            (metric.encode)(dimensions),
        );
    }

    /// Record a non-negative duration in milliseconds. Non-finite/negative values are ignored.
    /// ```compile_fail
    /// # fn ex(otel: &agent_otel::AgentOTel) {
    /// otel.metric.histogram("unregistered", 1.0);
    /// # }
    /// ```
    pub fn histogram<D>(&self, metric: Histogram<D>, ms: f64) {
        self.update(metric.def, Sample::Milliseconds(ms), Attributes::new());
    }
    pub fn histogram_with<D>(&self, metric: Histogram<D>, ms: f64, dimensions: D) {
        self.update(
            metric.def,
            Sample::Milliseconds(ms),
            (metric.encode)(dimensions),
        );
    }
    pub fn record_duration<D>(&self, metric: Histogram<D>, elapsed: Duration) {
        self.histogram(metric, elapsed.as_secs_f64() * 1000.);
    }
    pub fn record_duration_with<D>(&self, metric: Histogram<D>, elapsed: Duration, dimensions: D) {
        self.histogram_with(metric, elapsed.as_secs_f64() * 1000., dimensions);
    }
    /// ```compile_fail
    /// # fn ex(otel: &agent_otel::AgentOTel) {
    /// otel.metric.start_timer(agent_otel::metrics::MODEL_LATENCY);
    /// # }
    /// ```
    pub fn start_timer<D>(&self, metric: Histogram<D>) -> Timer<'_> {
        Timer {
            owner: self,
            metric: metric.def,
            attributes: Attributes::new(),
            started: Instant::now(),
        }
    }
    pub fn start_timer_with<D>(&self, metric: Histogram<D>, dimensions: D) -> Timer<'_> {
        Timer {
            owner: self,
            metric: metric.def,
            attributes: (metric.encode)(dimensions),
            started: Instant::now(),
        }
    }

    /// Pull without resetting the series or installing a second exporter.
    pub fn snapshot(&self) -> Vec<Snapshot> {
        self.series
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn update(&self, metric: MetricDef, sample: Sample, attributes: Attributes) {
        if matches!(sample,Sample::Milliseconds(x) if !x.is_finite() || x < 0.) {
            return;
        }
        // Serialize snapshot creation and nonblocking dispatch together. A concurrent
        // writer cannot enqueue an older cumulative value after a newer one.
        let mut series = self.series.lock().unwrap_or_else(|e| e.into_inner());
        let time_ns = now_ns();
        let entry = match series
            .iter_mut()
            .find(|s| s.metric == metric && s.dimensions == attributes)
        {
            Some(found) => found,
            None => {
                series.push(Snapshot {
                    metric,
                    dimensions: attributes.clone(),
                    value: sample.initial(),
                    start_ns: time_ns.saturating_sub(1),
                    time_ns: 0,
                });
                series.last_mut().expect("inserted series")
            }
        };
        entry.time_ns = time_ns.max(entry.time_ns.saturating_add(1));
        sample.apply(&mut entry.value);
        self.dispatcher.publish(Record {
            time_ns: entry.time_ns,
            signal: Signal::Metric {
                metric,
                value: entry.value.clone(),
                start_ns: entry.start_ns,
            },
            attributes,
        });
    }
}

/// A monotonic timer. Explicit end and ordinary scope exit share one recording path.
#[must_use = "keep the timer alive until the operation finishes"]
pub struct Timer<'a> {
    owner: &'a Metrics,
    metric: MetricDef,
    attributes: Attributes,
    started: Instant,
}
impl Timer<'_> {
    pub fn end(self) {
        drop(self);
    }
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}
impl Drop for Timer<'_> {
    fn drop(&mut self) {
        self.owner.update(
            self.metric,
            Sample::Milliseconds(self.elapsed().as_secs_f64() * 1000.),
            std::mem::take(&mut self.attributes),
        );
    }
}
