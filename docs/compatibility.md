# Capability baseline and migration gates

> Historical comparison only. For the 0.4.0 API, remaining blockers and executable cutover checks, see [migration and rollback](migration.md).

This is a **behavioral** contract, not a source-compatible re-export of 0.2.6. Baseline: standalone 0.3.0 at `057e88b`. Keep the old dependency pinned until its used capabilities have passed a replacement gate. Do not copy application code into this library.

| Capability in 0.2.6 | Standalone baseline | Required migration check |
|---|---|---|
| `init`, guards, `global`, process Journey, service identity | Shared leases; `global()` now returns a lease and the final `shutdown` returns counts or errors. No public raw provider. | Single crate source per process. Reject conflicting identities. Shut down producers before draining the last lease. |
| Task and request context, HTTP, SSE, background work | W3C injection, server/client spans and per-poll scoping. No per-connection state, response or reconnect helpers yet. | Independent request stores, opt-in and temporary scopes, validated fields, local journey retained, concurrent and deferred work tested across processes. |
| Structured turns, cancellation, model/tool outcomes, links | Catalog roots and children, `Drop`, log/trace attributes. Domain observation builders are not API-compatible. | Map host outcomes to typed declarations; validate statuses, links, cancellation and parentage, not just exported counts. No Session parent. |
| SDK instruments, snapshots and callbacks | Integer gauges only. No raw provider or snapshot reader. | Add typed counters, histograms and timing. Preserve pull consumers until snapshot values, temporality and callback behavior are validated separately. |
| Local-only roles, subscriber layers, target directives, terminal diagnostics, retention | Direct calls, three append formats, bounded per-output queues. No automatic subscriber installation. | Prove local-only mode does not contact remote endpoints. Validate bridge, target filtering, source/error fields, retention, terminal ownership and legacy reader schemas before removing old layers. |
| Unified endpoint, header/file, token and CA configuration | Opt-in full signal URLs, HTTPS, numeric loopback only for unauthenticated tests. Independent model destination. | Verify resource environment, capture/redaction policy, versions and service override; translate old aliases explicitly. Never silently enable unsafe HTTP. |
| HTTP and gRPC providers, sampling, batching, retries, diagnostics | HTTP protobuf only, one request per record. Inbound sampled bit, route counters. | Test partial rejects, failures, recovery, bounded memory and shutdown. Sites requiring gRPC, a custom sampler or provider API must retain their current version until parity or a validated transport change. |
| `runtime`, `local`, `otlp`, `directives`, `diagnostics`, `snapshots` | First three available; `otlp` no longer implies `local`; defaults include both. No empty feature aliases. | Resolve one pinned revision across hosts and dependencies. Test each required feature set; never equate a feature name with provider compatibility. |

## Ownership

The host supplies operation boundaries, optional session correlation, safe fields, and transport trust. Its transport chooses where to put metadata and when to reconnect. The SDK must not replace the host's runtime. The library owns declarations, scopes, signal normalization, nonexclusive matching, output policy and lifecycle. Log bodies are free-form; metrics and operations are not. New adapters subscribe before encoding; no central forwarder is required.

## Cutover order

1. Inventory all manifests, signal producers, local readers, network sinks, config aliases, telemetry middleware, snapshots and packaging rules. Record the last working lockfiles and test traces without payloads.
2. Exercise replacement controls with synthetic data. Reject unsupported modes rather than silently losing signals. Preserve the previous version for consumers with unproven requirements.
3. Pin the same library Git source in the host and transport SDK, then refresh consumers through the normal packaging pipeline. Never run two exporters for the same signal during cutover.
4. Check cold start, two turns, concurrency, failures, reconnection, offline use, shutdown and restart. Compare decoded records, field types, parent IDs, sample flags, resource identities, redaction and local query behavior.
5. Retire old producers only after acceptance. Roll back as a set: host revision, SDK artifact, lockfile, environment and reader schema; re-run the baseline on the restored build.

The repository-level floor is executable: `cargo test --locked`, `cargo test --locked --no-default-features --features runtime`, and `cargo test --locked --no-default-features --features local`. A passing floor does **not** attest to host migration.
