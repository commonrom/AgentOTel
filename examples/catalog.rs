//! Inspect the catalog without starting a runtime or contacting any destination.
use agent_otel::{metrics, spans, traces};

fn main() {
    for metric in metrics::ALL {
        println!(
            "{:?}  {} [{}]  {}",
            metric.kind(),
            metric.name(),
            metric.unit(),
            metric.dimension_keys().join(", ")
        );
    }
    for trace in traces::ALL {
        println!("trace  {}", trace.name());
    }
    for span in spans::ALL {
        println!("span   {}", span.name());
    }
}
