# AgentOTel 架构讨论备份 · 2026-12-30

**用途：从这一页恢复设计讨论。** 这是公开版决策摘要，不是聊天逐字稿，也不是已发布 API 的说明。本文补充 [12 月 29 日的设计快照](2026-12-29/README.md)；两者有差异时，以本文的「已确认」为准。示例均为虚构业务。

## 先读这里

- **已确认：** 业务声明操作和指标，AgentOTel 管理显式身份、Span 生命周期和 Topic 分发。通信 SDK 只透传通用元数据，具体订阅方在宿主侧实现。
- **已确认：** Trace 是整棵操作树，`traces::XXX` 声明它唯一的根 Span。`otel.new(traces::XXX)?` 直接返回 `Span`；已有父身份就用 `parent.start(spans::XXX)?`。没有需要单独结束的 Trace 对象。
- **已确认：** 一次进程运行和一次因果调用链是不同维度。即使 Span 可不断嵌套，也不把进程或会话做成覆盖所有操作的根 Span。
- **当前停在这里：** 如果 Journey 仅表示一次进程运行，是否用标准 Resource 属性 `service.instance.id` 表达，约定每次启动生成新 UUID？这是建议，**尚未决定更名或删除 `journey.id`**。
- **下一项架构讨论：** `Record` 的数据模型和 Span 的发布时间。先解决大边界，再讨论属性继承等细节。一次讨论一个问题，先讲用户场景，再讲业务 API 和 Rust 实现。

## 1. 为什么分成生产、传播和消费

生产者把记录放上「货架」，不需要知道最终有多少人取。这里的货架是**可发现的声明目录和实时发布入口**，不是保存所有历史事件、供以后拉取的数据库。分流发生在 OTLP 编码和网络发送之前。

```text
客户端业务 ── 提取 / 写入字段 ── 通信 SDK 透传元数据 ── 提取 / 写入字段 ── 服务端业务
    │                         W3C Trace Context                          │
    ▼                                                                    ▼
本进程 AgentOTel                                                  本进程 AgentOTel
    │                                                                    │
    └─ Topic 匹配 → Filter → 零个或多个 Subscriber                        └─ 独立订阅
                             ├─ 全量日志、指标和 Span → 远端 OTLP
                             ├─ 部分日志 → 本地 LOG / TXT / JSONL
                             └─ 部分指标 → 专项平台
```

| 组件 | 负责 | 不负责 |
|---|---|---|
| 宿主业务 | 定义 `TraceDef`、`SpanDef`、指标，选择父子关系，发布前按字段脱敏，启动时组装订阅 | 自制 ID 生成器或 W3C 解析算法 |
| AgentOTel | 类型、声明校验、独立运行时、Span 生命周期、显式上下文、W3C 编解码、Topic 和过滤器 | 业务目录、平台端点、具体 Subscriber、交付队列或重试策略 |
| 通信 SDK | 保留原有请求、流式事件和重连行为，必要时增强通用 Metadata 透传 | 依赖 AgentOTel、创建 Span、初始化 Exporter、推断当前链路 |
| 宿主的 Subscriber | 选择记录、格式、采样、缓冲、超时、重试、丢弃、排空和故障统计 | 反向影响生产者是否生成记录，或修改其他订阅方看到的记录 |

每个进程独立初始化一次，另一端未启动、退出或重启不妨碍本端记录。删除所有遥测框架依赖后，通信 SDK 应能独立构建、发布和运行。改变日志格式、平台端点或订阅范围，修改宿主的订阅代码即可，不要求发布新版 AgentOTel。

## 2. 用户旅程和标识边界

| 标识 | 回答的问题 | 归属 |
|---|---|---|
| Journey ID（当前称呼） | 哪一次进程运行？ | 本进程 Resource，重启更新，不由对端覆盖 |
| Session / Thread ID | 哪一场会话？ | 业务关联属性，可跨轮、跨进程、跨重启 |
| Turn ID | 哪一轮任务？ | 业务标识，不用它生成 Trace ID |
| Trace ID | 哪条因果调用链？ | 根操作创建，子操作和跨进程续接沿用 |
| Span ID / Parent Span ID | 哪个操作？谁直接引发它？ | 每个操作拥有自己的 Span ID，只有根无父节点 |

同一用户打开客户端，服务端独立运行，随后发生以下操作。表中短 ID 仅供示意，不是线上编码。

| 发生的事 | 进程运行 | 会话 | Trace |
|---|---|---|---|
| 客户端、服务端分别打印启动日志 | J1、J2 | — | 无，不伪造身份 |
| 第一轮输入 → 请求 → 服务端处理 → 模型与工具 | J1 → J2 | S1 | T1 |
| 同一会话第二轮独立输入 | J1 → J2 | S1 | T2 |
| 客户端独立切换主题 | J1 | — | T3，若该操作需要追踪 |
| 服务端独立后台清理 | J2 | — | T4 |
| 新会话第一轮输入 | J1 → J2 | S2 | T5 |
| 客户端退出，服务端继续工作 | 仍为 J2 | — | 按任务决定 |
| 服务端重启，恢复历史会话后收到独立请求 | J3 | S1 | T6 |

**J1 同时参与 T1、T2，T1 同时经过 J1、J2。** 这已经说明两个 ID 不能互换。Session 和 Turn 同样是关联维度，不是强制的 Span 层级。独立新一轮默认新建 Trace；收到有效上游身份且业务决定续接时，不能为了「每轮一个根」再造根。追加输入、重试和后台工作要先判断实际因果关系。

## 3. 已确认的根、子操作和显式上下文

声明时区分入口和子操作，运行时统一用 `Span`。`TraceDef` 包装根操作的 `SpanDef`，不需要为同一个根重复声明。`SpanKind` 表达 `Internal`、`Server`、`Client`、`Producer`、`Consumer` 等角色，不需要引入 `accept_http`、`start_client` 等协议专用入口。

以下为 `topics` 预览片段，省略导入、注册、业务函数及错误处理。两个宿主分别注册自己用到的声明。

```rust
mod traces {
    use agent_otel::topics::TraceDef;
    pub const CHAT_TURN: TraceDef = TraceDef::new("demo.chat.turn");
}
mod spans {
    use agent_otel::topics::{SpanDef, SpanKind};
    pub const REQUEST: SpanDef = SpanDef::new("demo.request").kind(SpanKind::Client);
    pub const HANDLE: SpanDef = SpanDef::new("demo.handle").kind(SpanKind::Server);
    pub const MODEL_CALL: SpanDef = SpanDef::new("demo.model.call");
}
```

```rust
// 客户端：新一轮独立交互。new 返回唯一的根 Span，立即可以打关联日志。
let turn = otel.new(traces::CHAT_TURN)?;
turn.log
    .attr("user", mask_user_name(user))
    .attr("account", mask_account(account))
    .info("用户登录");

let request = turn.start(spans::REQUEST)?;
let fields = request.propagation();
// 业务把 fields 放入通用元数据，经 SDK 发送，等待对应操作完成。
request.end();
turn.end();
```

```rust
// 服务端：业务取出字段，库负责解析。这里只展示成功恢复时的埋点。
if let Some(parent) = otel.context.init(&traceparent, tracestate.as_deref()) {
    let handle = parent.start(spans::HANDLE)?;
    let model = handle.start(spans::MODEL_CALL)?;
    model.log.info("开始调用模型");
    model.end();
    handle.end();
}
// 缺失或非法字段不能导致业务请求失败；不借用其他请求的身份。
```

```text
T1  demo.chat.turn   Span A，无父节点，客户端
    └─ demo.request  Span B，父 A，客户端
       └─ demo.handle  Span C，父 B，服务端
          └─ demo.model.call  Span D，父 C，服务端
```

- `otel.new(spans::MODEL_CALL)` 和 `turn.start(traces::CHAT_TURN)` 应在编译期失败。此前的 `otel.new(trace).start(span)` 两段式入口已被替代。
- 普通函数借用 `&Span` 即可。日志用 `otel.log.info/warn/error` 或 `span.log.attr(...).info(...)`，指标在 `otel.metric.*` / `span.metric.*` 下。日志自由打印，指标先声明并校验维度；不自动把各类 ID 塞进指标标签。
- `otel.log` 不自动借用线程或异步任务中的「当前 Span」。`span.log` 明确关联这个操作的 Trace ID 和 Span ID。链式日志以 `info` 等终结方法发布，未完成的链不发布。
- `end(self)` 消耗唯一结束权限，忘记显式结束时由 Rust `Drop` 兜底。结束根不关闭整条 Trace，不强制结束子操作。已结束的 Span 不再允许修改；提前取得的只读身份仍能创建子操作。
- 异步延迟工作显式保存 `let parent = turn.context();`，之后可以 `parent.start(spans::REQUEST)?`。需要平级操作就复用共同父身份。快照可复制，不可结束原操作。已有本地身份不再次 `init`。
- `otel.context.init` 仅恢复可信的外部父身份，不创建本地 Span。仅有 Trace ID 不足以恢复父节点。响应或流事件是否接续远端、沿用先前父身份或另起操作由业务决定；不能用连接上「最后一次收到的身份」替代逐请求关联。

## 4. Topic、Filter 与交付责任

**已确认：** 非竞争发布订阅。启动时用代码显式注册，`init` 后不动态增删、不热更新。先匹配 Topic，再执行订阅方的过滤器，支持 AND、OR、NOT 和短路。相同命名空间、名称和定义可幂等注册，不兼容声明明确报错。

- Topic 是路由标识，不是队列。框架不建单一总队列、按三类信号的队列，也不为每个订阅方建队列。
- 例如 99 种记录可按 50/30/19 互斥分配，也可以有 20 种同时命中三方。命中多个订阅时共享同一不可变记录，不发生「第一个消费者拿走」的现象。
- 发布不等于目标平台已收到。生产者不等待消费 ACK，不替订阅方选择采样、重放或超时策略。零订阅不影响显式上下文的生成和传播。业务在发布前脱敏，不能依赖某个下游替其他订阅方兜底。
- 宿主可在 Subscriber 内组合 Adapter / Formatter。框架不预设一定存在 OTLP、文件或专项平台三种实现。

**当前预览，不等于最终契约：** `Subscriber::accept(&self, Arc<Record>)` 同步移交、无返回值。订阅方要异步消费就接管记录并快速返回。阻塞的 Filter 或 `accept` 仍会拖慢发布线程和后续订阅方，不能把「不等 ACK」说成「一定不阻塞」。最后一个发布句柄释放时通知 `shutdown()`，不承诺排空。

根和子操作结束时都发布 `Signal::Span` 到 `spans.<name>`，不另发 Trace 事件。判断根看 `parent_id`，不能看 `Record.trace`：后者仅为本地已知的根声明，远端续接不伪造业务声明。是否需要开始事件仍待讨论。

## 5. Codex 参考：区分观察结果和本项目的选择

参考的是公开的 OpenAI Codex 源码快照 `cfbdbdcc`，不是对所有版本、所有客户端或后端行为的推断。

- [App Server 的 Thread / Turn / Item](https://developers.openai.com/codex/app-server/) 是业务概念。`turn/steer` 可以向正在运行的轮次追加输入，不一定开启新 Turn。
- [请求 Span 及父上下文](https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/app-server/src/app_server_tracing.rs#L94-L142) 和 [跨层传播测试](https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/app-server/src/message_processor_tracing_tests.rs#L668-L750) 表明，`turn/start` 可以接续外部 Trace，Core 操作可以是它的后代。
- [Turn 任务 Span](https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/core/src/tasks/mod.rs#L424-L450) 记录线程、轮次和模型等信息，任务可在调度操作结束后继续执行。[追加输入](https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/core/src/session/turn_input.rs#L1272-L1279) 还可通过 Span Link 表达关联。

**借鉴的原则：** 业务 ID 与追踪 ID 分离，因果关联不必全部强行变成父子关系。「独立新一轮默认新 Trace」是宿主策略，不是 Codex 或 OpenTelemetry 强制 Turn 与 Trace 一一对应。Span Link 是参考能力，不代表本预览已实现。

标准依据：[OpenTelemetry Span Creation](https://opentelemetry.io/docs/specs/otel/trace/api/#span-creation)、[End](https://opentelemetry.io/docs/specs/otel/trace/api/#end)、[Service Resource](https://opentelemetry.io/docs/specs/semconv/resource/service/)。`service.instance.id` 标识实例，「每次进程启动换 UUID」是拟议的本项目约定，不是所有部署的强制规则。

## 6. 恢复讨论时的待决清单

| 顺序 | 需要决定的事 | 不能误读为已确认的部分 |
|---|---|---|
| 当前 | Journey 与 `service.instance.id` 是否合并？ | 先确认实例身份是否允许跨重启稳定、是否仍有独立 Journey 需求以及旧字段的消费者 |
| P0-2 | `Record` 的结构与 Span 发布时机 | 仅结束时发、开始与结束各发一次，还是区分不同类型的事件？如何避免重复计数？ |
| P0-3 · Q20/21 | Metric 测量与聚合边界 | 预览发布原始测量；谁决定聚合、窗口、temporality 和导出语义未定 |
| P0-4 · Q03 | Publisher 向 Subscriber 的移交契约 | 不要求确认消费，但同步阻塞、故障隔离和异步接管的保证需明确 |
| P0-5 | Runtime 的生命周期 | 最后句柄释放、关闭通知、截止时间和订阅方失败边界 |
| P0-6 | 多个宿主如何共享具体 Subscriber | 不把私有实现或具体端点放回公共基础库 |

另外保留：Q11 只有远端身份时本地日志如何关联；Q12 只读快照是否需要独立公开类型；Q13 成功、失败、取消与未知状态如何映射；Q17 逻辑调用和多次网络尝试如何区分；Q23 声明收集是否需要宏；是否需要跨整条 Trace 过滤。

**Q15 属性问题暂缓。** `client.version` 等进程信息、可能变化的 `model.name`、根与子操作的属性、单条日志的属性应分开讨论。预览中 `span.set_attribute` 修改当前操作，`span.attr(...).start(...)` 为新子操作设置属性，`span.log.attr(...).info(...)` 只影响该条日志。不自动全量复制父属性；显式共享字段与订阅方按需投影的取舍、同名覆盖和删除尚未决定。

## 7. 代码和验收记录

本文是**纯文档备份**。以下提交标识用于找回独立的本地 `feat/explicit-topics-20261229` 预览工作，不能据此假设远端已有代码、默认 API 已切换或业务集成已完成。

| 本地提交 | 要点 |
|---|---|
| `e26ac43` | `topics` 可选预览、显式 Span、链式日志、宿主自定义订阅 |
| `14b119e` | 根操作声明、`new` 直接返回唯一根 Span、真实子进程续接检查 |

可在**包含上述预览代码的版本**复验，不要在仅含备份的分支运行：

```sh
cargo run --locked --no-default-features --features topics --example topics
cargo test --locked --no-default-features --features topics --test topics -- --exact one_root_across_processes
cargo test --locked --no-default-features --features topics
cargo test --locked --all-features
```

当时的本地检查：`topics` 单独启用时 7 项集成测试通过；全特性下同一测试文件 8 项通过，包含新旧运行时互斥检查。完整测试、Clippy、格式与文档检查通过。跨进程用例通过环境变量传递 W3C `traceparent`，校验接收端订阅记录的 Trace ID 和父 Span ID，且接收端不需要注册根操作。**这不是实际网络、远端 OTLP 或业务系统端到端验收。**

后续集成仍要用真实接收数据覆盖两轮对话、新会话、并发、流式重连、单端退出与重启，验证独立运行、无串链、过滤分流及不重复上报。
