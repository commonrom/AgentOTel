# 显式上下文与链路传播

[返回决策索引](README.md) · 以下是目标语义，不是可直接编译的 Rust 示例。

## 一次操作的身份

| 身份 | 何时变化 | 如何使用 |
|---|---|---|
| Journey ID | 进程启动时生成，重启后更新 | 本地进程关联；不以对端值覆盖 |
| Session ID | 由业务管理，可跨进程、跨多轮交互 | 业务关联属性，不作为父节点 |
| Trace ID | 每次独立交互生成，接续调用时保留 | 不把整场会话变成一条永不结束的链路 |
| Span ID | 每次具体操作生成 | 除根操作外，父节点来自显式传入的上下文 |

同一 Session 的两轮交互使用两条 Trace。一次交互可以横跨多个 Journey。独立后台任务另起 Trace；必要时用 Link 表达因果关系。

## 入口与所有权

| 意图 | 建议调用 | 产生的记录或权限 |
|---|---|---|
| 进程级日志 | `otel.log.info(...)` | 只有本地关联信息，不从环境补 Trace ID |
| 开始新链路 | `otel.trace.start(operation)` | 一个根 Span 和唯一结束权限 |
| 从外部恢复父上下文 | `otel.context.init(fields)` | 仅校验、绑定本地运行时；不创建 Span、不发记录 |
| 已有上下文 | 借用 `ctx` 或复制身份快照 | 不再次 `init`，不复制结束权限 |
| 创建子操作 | `ctx.span.start(operation)` | 新 Span ID，继承 Trace ID，以 `ctx` 所指操作为父 |
| 写关联日志 | `ctx.log.info_with(message, attributes)` | 在生成记录时固定身份，不等投递时再查询 |
| 观测数值 | `otel.metric.*` 或 `ctx.metric.*` | 维度仍受指标声明约束，不自动加入各种 ID |
| 结束本地操作 | `active.span.end()` | 一次完成；错误、取消和离开作用域由 Drop 兜底 |

建议把可传递的 `Context` 和持有写入、结束权限的 `ActiveContext` 分开。前者不能结束远端或别的任务的 Span。后者可以设置当前操作的状态和属性。结束父节点不强制结束子节点；保存的合法快照仍可用于后续工作，不需要为此延长根操作耗时。

```text
let turn = otel.trace.start(operations::INTERACTION);
let parent = turn.context();                     // 仅保存身份
let work = parent.span.start(operations::WORK);
work.log.info("work started");
work.span.end();
turn.span.end();                                 // 结束根 Span，不是结束 Trace
let save = parent.span.start(operations::SAVE);   // 与 work 同父，不是 work 的子操作
save.span.end();
```

不增加 `ctx.trace.end()`。也不使用 `ctx.trace.start()` 在同一 Trace 下生成另一个无父节点的 Span。需要平级操作时复用共同的父上下文。操作的 Internal、Client、Server 等角色应由声明表达，不为每种角色和传输协议增加一套创建方法。

## 谁处理 W3C 字段

发送端和接收端各自初始化本地运行时。只有传播数据跨越进程，不能把本地运行时句柄或结束权限传给对端。

```text
发送端活动操作 → propagation() → 标准字段 → 业务集成层写入载体
                     通信 SDK 原样传递通用元数据
接收端业务集成层取出字段 → otel.context.init(fields) → parent.span.start(...)
```

- **应用拿字段，框架解字段。** 应用知道字段位于哪个载体，但不拆分十六进制 ID、不自行解释版本与采样位。框架负责 `traceparent` 和可选 `tracestate` 的序列化、解析及校验。只给 Trace ID 不能恢复父节点。
- **通信与埋点相互独立。** 在调用方边界创建 Client 操作，在服务端边界创建 Server 操作。通信库不初始化运行时，不再创建重复的 Client 操作，也不保存全局“最近一次请求”。普通请求完成后，调用方仍持有父上下文就直接使用。
- **响应与事件需要单独约定。** 不假设对端必然返回传播字段。若需接续远端工作，接口约定返回位置及信任范围；应用按该响应或该事件提取字段。复用长连接不等于所有消息共用一条 Trace，重连也不应借用最后一条消息的身份。
- **缺失或无效时业务仍执行。** 限定可接受的来源，拒绝伪造、冲突和无效身份。对已有明确调用关系的响应校验预期链路。恢复失败不静默借用其他请求的身份；是否创建独立根操作由应用显式决定。

## 属性和数据边界

日志正文自由输入，属性设置大小与脱敏限制。Span 支持状态及业务属性。指标预声明种类、单位和有限维度；不默认把 Journey、Session、Trace、Span 或用户标识加入时序标签。需要关联时，不以放开所有指标维度代替专用关联机制。
