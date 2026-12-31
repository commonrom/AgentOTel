# API 接入指南

`topics` 预览版见 [示例](../examples/topics.rs) 和 [设计说明](design/2026-12-29/README.md)。两套 API 的 Logger 都支持以下写法；只有最后的级别方法才发布，属性不影响下一条日志。默认 API 的原有 `*_with` 和脱敏规则不变。

```rust
ctx.log
    .attr("user", mask_user_name(user))
    .attr("account", mask_account(account))
    .info("用户登录");
```

## `topics` 预览：订阅方选择标准属性

只需 `default-features = false, features = ["topics"]`。`semconv` 返回 `Vec<opentelemetry::KeyValue>`，不初始化 Exporter，不改变其他订阅方收到的 `Record`。

```rust
use agent_otel::topics::{Builder, Filter, Record, TraceDef,
    semconv::{self, CONVERSATION_ID, SessionSource}};
use std::sync::Arc;

let mut builder = Builder::new("demo");
const TURN: TraceDef = TraceDef::new("demo.turn");
builder.register(TURN)?;
builder.subscribe("*", Filter::all(), |r: Arc<Record>| {
    let resource = semconv::resource_attributes(&r.resource);
    let attrs = semconv::record_attributes(&r, SessionSource::LocalJourney);
    // 仅演示。由宿主编码和交付；共享服务端用 SessionSource::Omit。
    println!("{resource:?} {} {attrs:?}", r.topic);
})?;
let otel = builder.init()?;
let mut turn = otel.new(TURN)?;
turn.set_attribute(CONVERSATION_ID, "chat-a");
turn.log.attr(CONVERSATION_ID, "chat-a").info("收到输入");
turn.end();
```

`CONVERSATION_ID` 对应输入键 `conversation_id`。如果业务已有表示 AI 对话的 Session ID，把其值传给这个键；不要把它写成 `session.id`。对话属性不自动从父 Span 复制到日志或子操作。完整规则见[身份映射](design/2026-12-29/context.md)，OTLP 编码示例见[回环测试](../tests/otlp.rs)。以下默认 Adapter API 不经过此映射，旧的 `session_id` 等字段不变。

## 默认 Adapter API

先运行 `cargo doc --locked --all-features --no-deps --open` 查看完整类型和方法签名。下面列出调用顺序与生命周期。

| 责任 | 入口 | 约束 |
|---|---|---|
| 宿主 | `init(InitOptions::builder()...build())` | 一个主 guard 持有整个进程的输出；多个相同身份的租约不会重复安装 Adapter |
| 业务库 | `&AgentOTel`、`global()` | 优先借用，`global()` 只查询，不初始化；返回的也是租约 |
| 日志 | `otel.log.{debug,info,warn,error}`、对应 `*_with` | 正文无需注册；`Attributes` 仅接收文本、i64、有限 f64、bool |
| 指标 | `gauge`、`counter`、`histogram`、`record_duration`、`start_timer` | 通过 `otel.metric` 调用；每项都有 `*_with` 版本；`snapshot()` 拉取最新的累计快照 |
| 交互 | `otel.trace.start`、`start_with`、`start_in_session` | 每次调用启动新的 Trace，Session 只是本地关联字段 |
| 操作 | `start_span`、`start_span_with`、`start_client` | 子操作借用父操作；`set_attribute` 设置当前字段，`set_status` 标记结果，`add_link` 最多 32 个不同关联 |
| 作用域 | `span.in_scope`、`span.instrument`、`span.log` | 同步作用域自动恢复，异步每次 poll 单独挂载。新建任务需 `context()` 捕获后 `trace.start_from`，不能依赖线程固定 |
| 上下文 | `RequestContext`、`RequestContextStore` | 每条逻辑流独有；不把服务端 Journey 覆盖到客户端。仅接受可信对端的关联信息 |
| 输出 | `subscribers_for`、`diagnostics`、`guard.shutdown()` | 分别表示订阅意愿、当前计数和最终排空结果。Drop 不返回错误 |

## 示例

- [只读目录](../examples/catalog.rs)：`cargo run --locked --no-default-features --example catalog`，不初始化任何输出。
- [一轮操作](../examples/turn.rs)：`cargo run --locked --example turn`，只追加本地 `turn.jsonl`，演示三种指标、作用域日志以及结束顺序。
- [异步与重连](../tests/two_process.rs)：并行请求 → HTTP 响应头 → SSE 事件 → 新的 CLIENT Span。跨请求不会共享可写游标。
- [接入 tracing](../tests/bridge.rs)：仅桥接指定应用 target，保留结构化类型和当前作用域，避免重复安装。
- [独立 Git 消费者](../scripts/consumers/)：不依赖本地工作树中的库实现，业务端与服务端各自初始化。

## 新增商品或订阅

在 `src/catalog.rs` 使用 `instruments!`、`operations!` 同时声明常量与目录项。指标维度类型必须是有限集合，禁止任意字符串。Gauge 保留最后值，Counter 参数是增量，Histogram 声明当前都使用毫秒。改变名称、单位、桶边界或维度前先评估旧查询的兼容性。

在 `src/runtime/adapters` 内实现 `Adapter`（非公开注册接口），`subscription` 返回纯匹配函数，只读 `Item` 和 `Attributes`。在 `install` 注册唯一 ID 和有限队列。`deliver` 只在本路工作线程调用，按实际接受数量返回；网络 I/O 必须遵守 `Control` 的预算。为新增订阅同时测试命中、未命中、重叠、关闭与失败隔离。

## 生成架构图

源文件是 Archify 3.4.0 验证的架构规格，不含业务环境数据。使用已经安装的 CLI：

```sh
archify finalize architecture docs/architecture.archify.json agentotel.html --quality showcase
```

交互图内置跨进程 Trace、日志双投、指标双投等视图。README 引用静态 PNG，不需要运行 JavaScript。
