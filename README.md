# AgentOTel

Rust 进程内可观测组件。业务代码只负责记录发生了什么；每个 Adapter 决定接收哪些记录、写到哪里。**分流发生在 OTLP 编码之前**，不需要先把全量数据交给中心服务。

![AgentOTel 架构：各进程独立初始化，按订阅分发至三路输出](docs/architecture.png)

[API 指南](docs/api.md) · [运行手册](docs/operations.md) · [迁移与回滚](docs/migration.md) · [验收报告](docs/acceptance.md) · [发布流程](docs/releasing.md) · [Archify 源图](docs/architecture.archify.json)

## 显式上下文和 Topic 订阅（可选预览）

启用 `default-features = false, features = ["topics"]` 使用 `agent_otel::topics`。业务在自己的仓库声明 Trace、Span 和指标，初始化时注册订阅。没有内置消费方、队列或隐式当前 Span。**由业务在发布前脱敏**。下方的默认 Adapter API 继续兼容，两个入口不能在同一进程同时初始化。

`traces::RUN` 声明新 Trace 的根操作。`otel.new` 直接返回唯一的根 Span，无需再声明同名的 `SpanDef`。根和子操作都使用 `Span`。

```rust
let ctx = otel.new(traces::RUN)?;
ctx.log
    .attr("user", mask_user_name(user))
    .attr("account", mask_account(account))
    .info("用户登录");
let lookup = ctx.start(spans::LOOKUP)?;
lookup.end();
ctx.end();
```

**用户旅程与 AI 对话分开查询。** 本地 `journey_id` 与 `service_instance_id` 暂用同一个 UUID。宿主订阅方可用 [`topics::semconv`](src/topics/semconv.rs) 将实例标识写入 Resource 的 `service.instance.id`，将客户端旅程写入日志和 Span 的 `session.id`，把业务显式提供的 `conversation_id` 映射为 `gen_ai.conversation.id`。共享服务端可选择不输出 `session.id`。这些 ID 不会自动变成指标维度。见[代码与映射规则](docs/design/2026-12-29/context.md)。

[可执行示例](examples/topics.rs) · [声明、订阅与交付边界](docs/design/2026-12-29/topics.md) · [上下文](docs/design/2026-12-29/context.md) · [验证与待定项](docs/design/2026-12-29/verification.md)

```sh
cargo run --locked --no-default-features --features topics --example topics
```

## 默认 Adapter API：作为 Git 依赖接入

Cargo 包名 `agent-otel`，Rust 路径 `agent_otel`。这是独立的 `0.4.0` 接口，未发布到 crates.io。将下面的占位符替换为已验收的完整提交 SHA。同一进程中的宿主、库和 SDK 应使用完全相同的 Git URL 和 `rev`，避免加载多个运行时。

```toml
[dependencies]
agent-otel = { git = "https://github.com/commonrom/AgentOTel.git", rev = "<commit-sha>" }
```

- 默认启用 `local` 和 `otlp`。`local` 仅含文件输出，`otlp` 仅含远端输出，两者都包含 `runtime`。
- 只负责上下文传递的 SDK 可使用 `default-features = false, features = ["runtime"]`。SDK 使用宿主传入的 `&AgentOTel` 或 `global()`，不自行初始化导出器。
- 不启用任何 feature 时只保留声明目录和属性类型。用 `cargo run --locked --no-default-features --example catalog` 查看当前声明。

## 初始化与埋点

```rust
use agent_otel::{Attributes, InitOptions, ModelDims, ModelTier, metrics, spans, traces};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let otel = agent_otel::init(InitOptions::builder()
        .service_name("example-worker")
        .local_log("worker.jsonl")
        .build())?;
    otel.log.info("ready"); // 有 journey_id，没有虚构的 trace_id、span_id
    let turn = otel.trace.start_in_session(traces::AGENT_TURN, "example");
    let mut call = turn.start_span(spans::MODEL_CALL);
    call.set_attribute("model.name", "example-model");
    call.in_scope(|| {
        otel.log.info_with("done", Attributes::new().with("attempt", 1));
        otel.metric.gauge_with(metrics::MODEL_LATENCY, 240,
            ModelDims { tier: ModelTier::Fast, streaming: true });
    });
    call.end(); // 也可以让它离开作用域；两种方式都只结束一次
    turn.end();
    otel.shutdown()?;
    Ok(())
}
```

可执行的 [turn 示例](examples/turn.rs) 刻意关闭环境变量读取，运行 `cargo run --locked --example turn` 只会追加 `turn.jsonl`。

- **生命周期**：进程首次 `init` 生成 `journey_id`。可通过 `.instance_id(...)` 指定服务实例标识，默认生成 UUID。相同服务复用运行时；服务名或显式实例 ID 冲突则报错。首个初始化决定输出配置，之后不会热加载。最后一个 guard 释放时在预算内排空队列；显式 `shutdown()` 可检查错误，非最后一个调用返回 `Ok(None)`。
- **Trace**：一次交互一条 Trace，根 Span 表示整轮操作，模型、工具等操作用子 Span。Session 只是业务关联属性，多轮可以有相同的 Session。子 Span 借用父对象，不能比它活得更久。
- **Log**：`otel.log.debug/info/warn/error` 不需要声明；`*_with` 支持文本、整数、有限浮点数、布尔属性。`span.log.info(...)` 显式关联；`span.in_scope(|| ...)` 让普通日志自动关联。仅创建 Span 不会改变当前上下文。异步请用 `span.instrument(future).await`，不要用同步闭包包裹 future 的构造。新任务需要显式传递上下文。
- **Metric**：支持整数 Gauge、单调 Counter 和毫秒 Histogram。`otel.metric.gauge(metrics::QUEUE_DEPTH, 3)` 不传维度，`gauge_with` 只接受该声明绑定的维度类型。不把 Journey、Session、请求 ID 放进指标标签。

```rust
let dims = ModelDims { tier: ModelTier::Fast, streaming: true };
otel.metric.counter_with(metrics::MODEL_REQUESTS, 1, dims);
otel.metric.histogram_with(metrics::MODEL_DURATION, 12.5, dims);
let timer = otel.metric.start_timer_with(metrics::MODEL_DURATION, dims);
// 调用业务操作后，显式结束或让 timer 离开作用域。
timer.end();
let snapshot = otel.metric.snapshot();
```

Counter 接收非负增量，最大累计值为 `i64::MAX`；Histogram 使用固定毫秒桶，忽略负数与非有限值，也可调用 `record_duration` 传入 `Duration`。同一声明的不同维度分别累计，`snapshot()` 不重置数据，也不创建导出器。它不是原生 OTel Provider 的回调注册接口。

## 跨进程传递

每个进程独立调用 `init`，不同进程不共享运行时或队列。每个请求使用全新的载体，不能用一个全局变量存储“当前请求”。这里只展示传输边界，HTTP、SSE 连接和重连由调用方管理。

```rust
// 发送端：SDK 在真正发请求时创建 CLIENT Span，代入实际请求的 headers。
let request = turn.start_client(spans::SDK_REQUEST);
let mut headers = std::collections::HashMap::new();
request.inject(&mut headers);
// 保持 request 存活直到请求完成或失败。

// 接收端：从受信任请求中提取小写 header，创建 SERVER Span。
let server = otel.trace.accept(spans::HANDLE_REQUEST, &headers);
server.in_scope(|| otel.log.info("handling request"));
```

`inject`/`accept` 使用 OpenTelemetry 上下文类型传递 `traceparent` 和 `tracestate`。接收端使用真实 CLIENT Span ID 作为父 ID，保留自己的 Journey，并将 `x-codeagent-journey-id` 记为 `client.journey_id`。没有有效父上下文时开启新 Trace，不会意外接入同线程的其他请求。远端未采样时继续传递上下文，但不导出对应 Span。不要将外来标识用于鉴权。

`start_in_session` 或 `set_session_id` 让 `session_id` 关联本地子 Span 和作用域日志。它不会被写到传输头，接收端应从可信业务上下文自行绑定。`context()` 返回独立的快照；`otel.trace.start_from` 可从快照启动延迟任务。`add_link` 记录与其他操作的因果联系，不替换父节点。`set_status` 标记成功或失败。

使用 `http::HeaderMap` 时优先选择 `span.inject_http` 与 `otel.trace.accept_http`，而不是把重复头压平为字符串。每个逻辑流使用独立的 `RequestContextStore`。默认禁用；`scoped(turn.context())` 返回临时启用的独立副本。`begin_http` 创建真正的 CLIENT，`negotiate_sse` 添加可选协商头；收到响应后用 `update_from_headers`，收到已解析的 SSE data 后用 `update_from_payload` 验证并更新游标。不同 Trace 的事件不会覆盖该流，切换交互时应新建游标。服务端可用 `context().sse_metadata()` 构造协商后的 `metadata`。参见[跨进程测试](tests/two_process.rs)。

## 订阅与配置

默认没有远端地址、凭据或文件路径。初始化从环境读取配置；`.without_env()` 可禁用读取。启用远端需 `CODEAGENT_OTEL_ENABLED=true`，并指定至少一个**完整**信号 URL，不自动追加路径。

| 适配器 | 匹配规则 | 目的地 |
|---|---|---|
| `FullOtlpAdapter` | 所有已配置的信号，缺少端点的信号不入队 | `CODEAGENT_OTEL_LOGS_ENDPOINT`、`CODEAGENT_OTEL_TRACES_ENDPOINT`、`CODEAGENT_OTEL_METRICS_ENDPOINT` |
| `LocalLogAdapter` | 默认 INFO、WARN、ERROR | `.local_log(path)` 优先于 `CODEAGENT_OTEL_LOCAL_LOG`，独立于远端开关 |
| `MetricOtlpAdapter` | 只收 `model.latency`、`model.tokens` | `CODEAGENT_OTEL_MODEL_METRICS_ENDPOINT` |

例如，INFO 同时写本地和全量端点；模型指标同时发送至两处；队列深度不发往模型平台。订阅不是互斥的，当前也不提供历史回放。

- 文件按 `.log`、`.txt`、`.jsonl` 选择带时间和级别的日志、正文加制表符和元数据、单行 JSON。父目录应已存在，每个进程指定独立文件。元数据包含服务、时间、属性及有效的关联 ID。Unix 新建文件权限上限为 `0600`。
- OTLP/HTTP Protobuf，默认要求 HTTPS，只有数字回环地址允许不带认证和自定义头的 HTTP。不跟随重定向。`OTEL_SERVICE_NAME` 可覆盖宿主名（启用 `otlp` 时），请避免不同进程无意中使用相同的名字。
- 全量平台可设置 `CODEAGENT_OTEL_HEADERS`（JSON 字符串映射）或 `CODEAGENT_OTEL_HEADERS_FILE`，以及 `CODEAGENT_OTEL_AUTH_TOKEN`（Bearer）、`CODEAGENT_OTEL_CA_FILE`（PEM）。全量平台的三个信号共用上述设置，请只配置同一信任域内的地址。模型平台使用独立的 `CODEAGENT_OTEL_MODEL_` 前缀，不继承全量平台的凭据。
- 结构化属性与日志正文会遮盖常见凭据模式。**自由文本、资源名称和任意业务字段不保证脱敏**；不要传入密钥、原始请求或用户内容。

## 查看本地订阅

`metrics::ALL`、`traces::ALL` 和 `spans::ALL` 是声明目录。`subscribers_for` 对示例执行与真实投递相同的只读匹配，**不入队、写文件或发起网络请求**。未安装的 Adapter 不会出现在结果中；匹配不代表最终投递成功。

```rust
use agent_otel::{Item, Level};
let attrs = Attributes::new();
for metric in metrics::ALL {
    println!("{} → {:?}", metric.name(), otel.subscribers_for(Item::Metric(*metric), &attrs));
}
let info = Item::Log { level: Level::Info, message: "ready" };
println!("INFO → {:?}", otel.subscribers_for(info, &attrs));
```

## 扩展与验证

1. 在 [catalog.rs](src/catalog.rs) 声明 Metric、Trace 或 Span；宏生成常量及 `metrics::ALL`、`traces::ALL`、`spans::ALL`。日志不经过目录。
2. 在 [adapters](src/runtime/adapters/) 内实现 `Adapter` 并在 `install` 注册。`subscription()` 返回轻量筛选策略，`deliver()` 在该路工作线程执行 I/O。仅添加文件格式时修改 [格式策略](src/runtime/adapters/log_format.rs)。业务方无需更改埋点。
3. `AgentOTel` 是 Facade；[Dispatcher](src/runtime/dispatcher.rs) 按 Observer 方式通知所有命中的订阅者；策略和输出适配分别由 Strategy 与 Adapter 承担。每路队列默认容量 128，满时只拒绝该路新记录。`diagnostics()` 返回各路成功、失败与丢弃计数。

这是尽力投递，不是持久消息队列。支持批量、指数退避重试、限速、队列背压、文件轮转、关闭截止时间和可选的 `tracing` 事件桥接。配置范围、脱敏边界、投递与错误语义见[运行手册](docs/operations.md)。

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

可用 `python3 scripts/verify_git.py <完整提交SHA>` 从公开远端构建两个独立 Rust 消费项目。测试用本机回环接收并独立解码 OTLP 请求，验证订阅重叠、上下文隔离、父子关系、文件输出和禁用端点。测试不需要生产 Collector。
