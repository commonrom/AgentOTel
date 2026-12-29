# 显式上下文与链路传播

[返回决策索引](README.md) · 以下为 `topics` 预览用法。完整示例见 [examples/topics.rs](../../../examples/topics.rs)。

## 一次操作的身份

| 身份 | 何时变化 | 如何使用 |
|---|---|---|
| Journey ID | 进程启动时生成，重启后更新 | 本地进程关联；不以对端值覆盖 |
| Session ID | 由业务管理，可跨进程、跨多轮交互 | 业务关联属性，不作为父节点 |
| Trace ID | 每次独立交互生成，接续调用时保留 | 不把整场会话变成一条永不结束的链路 |
| Span ID | 每次具体操作生成 | 除根操作外，父节点来自显式传入的上下文 |

同一 Session 的两轮交互使用两条 Trace。一次交互可以横跨多个 Journey。独立后台任务另起 Trace；必要时用 Link 表达因果关系。

## 一条 Trace，一个根 Span

按 OpenTelemetry [Span Creation](https://opentelemetry.io/docs/specs/otel/trace/api/#span-creation)，Trace 是按父子关系组织的 Span 树。每条 Trace 只有一个无父节点的根 Span。新根生成新的 Trace ID；子节点沿用父节点的 Trace ID，生成自己的 Span ID。唯一性针对整条 Trace，不是每个服务各有一个根。

`traces::RUN` 是应用用 `TraceDef` 声明的根操作。调用 `otel.new(traces::RUN)?` 立即得到可以打日志的 `Span`，无需再调用一次 `start` 或重复注册一个根 `SpanDef`。再次调用 `new` 则是另一条 Trace。根和子操作在运行时都是 `Span`，普通业务函数可以接收 `&Span`。

```text
demo.run       根，进程 A，无父节点
└─ demo.lookup 子，进程 A，父节点是 demo.run
   └─ demo.handle 子，进程 B，父节点是 demo.lookup
```

进程 B 从合法的传播字段恢复 `demo.lookup` 的身份，再创建 `demo.handle`。它不需要注册 `traces::RUN`，也不调用 `otel.new`。即使某个订阅方只收到 `demo.handle`，它也不是根。

## 入口与所有权

| 意图 | 建议调用 | 产生的记录或权限 |
|---|---|---|
| 进程级日志 | `otel.log.info(...)` | 只有本地关联信息，不从环境补 Trace ID |
| 开始新链路 | `otel.new(traces::RUN)?` | 新 Trace ID、根 Span ID 和根操作的唯一结束权限 |
| 从外部恢复父上下文 | `otel.context.init(&traceparent, state)` | 仅校验、绑定本地运行时；不创建 Span、不发记录 |
| 已有上下文 | 借用 `ctx` 或复制身份快照 | 不再次 `init`，不复制结束权限 |
| 创建子操作 | `ctx.start(spans::LOOKUP)?` | 新 Span ID，继承 Trace ID，以 `ctx` 所指操作为父 |
| 写关联日志 | `ctx.log.attr("key", value).info(message)` | 在生成记录时固定身份，不等投递时再查询 |
| 观测数值 | `otel.metric.*` 或 `ctx.metric.*` | 维度仍受指标声明约束，不自动加入各种 ID |
| 结束本地操作 | `ctx.end()` | 一次完成；错误、取消和离开作用域由 Drop 兜底 |

`Span` 拥有本地操作的写入和结束权限；`ctx.context()` 返回可复制的 `Context`，没有 `end` 或 `set_attribute`。按 [End](https://opentelemetry.io/docs/specs/otel/trace/api/#end) 语义，结束父操作不会结束子操作。`Context` 持有发布器，可在父节点结束后交给异步任务使用；只需跨进程传递身份时改用 `propagation()`，避免持有运行时。`new`、`start` 和指标调用返回的错误仅涉及声明或数据校验，不表示消费失败。

```rust
let mut ctx = otel.new(traces::RUN)?;
ctx.set_attribute("batch", 7);
ctx.log.info("run started");
let parent = ctx.context();
let work = ctx.attr("attempt", 1).start(spans::LOOKUP)?;
work.log.info("work started");
work.end();
ctx.end();                                     // 结束根 Span，不是结束 Trace
let later = parent.start(spans::LOOKUP)?;      // 与 work 同父
later.end();
```

不增加 `ctx.trace.end()`。也不使用 `ctx.trace.start()` 在同一 Trace 下生成另一个无父节点的 Span。需要平级操作时复用共同的父上下文。操作的 Internal、Client、Server 等角色应由声明表达，不为每种角色和传输协议增加一套创建方法。

## 谁处理 W3C 字段

发送端和接收端各自初始化本地运行时。只有传播数据跨越进程，不能把本地运行时句柄或结束权限传给对端。

```text
发送端活动操作 → propagation() → 标准字段 → 业务集成层写入载体
                     通信 SDK 原样传递通用元数据
接收端业务集成层取出字段 → otel.context.init(&traceparent, state) → parent.start(...)
```

- **应用拿字段，框架解字段。** 应用知道字段位于哪个载体，但不拆分十六进制 ID、不自行解释版本与采样位。框架负责 `traceparent` 和可选 `tracestate` 的序列化、解析及校验。只给 Trace ID 不能恢复父节点。
- **通信与埋点相互独立。** 在调用方边界创建 Client 操作，在服务端边界创建 Server 操作。通信库不初始化运行时，不再创建重复的 Client 操作，也不保存全局“最近一次请求”。普通请求完成后，调用方仍持有父上下文就直接使用。
- **响应与事件需要单独约定。** 不假设对端必然返回传播字段。若需接续远端工作，接口约定返回位置及信任范围；应用按该响应或该事件提取字段。复用长连接不等于所有消息共用一条 Trace，重连也不应借用最后一条消息的身份。
- **缺失或无效时业务仍执行。** 限定可接受的来源，拒绝伪造、冲突和无效身份。对已有明确调用关系的响应校验预期链路。恢复失败不静默借用其他请求的身份；是否创建独立根操作由应用显式决定。

## 属性和数据边界

`ctx.log.attr(k, v).info(message)` 只在调用 `info` 时发布；丢弃未完成的链不会发布。`ctx.attr(k, v).start(def)` 给即将创建的子操作加属性，`ctx.set_attribute(k, v)` 修改当前仍存活的本地操作。业务在传入正文和属性前完成脱敏。预览不自动复制父属性，不对最终继承策略作约定。

`ctx.metric.attr("result", "ok").counter(metric::CALLS, 1)?` 校验声明的维度键，维度值的基数由业务控制。Trace / Span 关联信息独立于维度；不把 Journey、Session、Trace、Span ID 自动用作标签。
