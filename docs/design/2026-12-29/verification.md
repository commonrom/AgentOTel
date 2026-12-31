# 预览验证与未决问题

[返回决策索引](README.md) · 本页区分已实现的库内行为与未来的集成验收。

## 可复现的库内检查

```sh
cargo run --locked --no-default-features --features topics --example topics
cargo test --locked --no-default-features --features topics
cargo test --locked --no-default-features --features topics --test topics -- --exact one_root_across_processes
cargo test --locked --all-features --test topics --test local
cargo test --locked --all-features --test otlp -- --exact topics_client_identity_survives_otlp_http
```

- [topics.rs](../../../tests/topics.rs) 验证注册冲突、维度校验、无订阅传播、跨任务隔离、Span 生命周期、静态过滤、同一记录多方接收、失败隔离与最后句柄关闭。开启两套 feature 时检查运行时互斥。
- `one_root_across_processes` 启动真实子进程，用环境变量传递 W3C `traceparent`。接收端只注册子操作，校验共享 Trace ID 与远端父 Span ID。发送端检查实例不同、唯一根、根结束后新建的同级子操作、根角色及 Topic。此测试不涉及网络传输或外部接收端。
- `subscribers_separate_local_journey_conversation_and_metric_dimensions`、`mapped_attributes_do_not_duplicate_or_override_managed_ids` 验证客户端与共享服务的不同策略、未关联日志、两场对话、指标维度、字段冲突与原记录不变。
- [topics_client_identity_survives_otlp_http](../../../tests/otlp.rs) 用测试宿主将 `topics` 日志编码为 OTLP Protobuf，通过 HTTP 发给本机回环接收端，解码后分别检查 Resource、日志属性和链路原生字段。这是单条日志的线协议测试，不是内置导出器或外部平台验收。
- Rustdoc 反例检查 `TraceDef` 与 `SpanDef` 类型混用、重复使用子操作构建器、快照越权和重复 `end()`。默认 API 的[本地文件测试](../../../tests/local.rs)检查链式写法保留关联与原有脱敏规则。
- [示例](../../../examples/topics.rs)只向标准输出展示宿主收到的事件，不代表已接入外部平台、业务应用或通信 SDK。

## 后续集成验收清单（不是已完成项）

1. **独立性。** 在不引入 AgentOTel 的依赖环境中独立构建、测试和打包通信 SDK，检查依赖树与产物清单。用两个不同宿主传递相同的通用元数据，通信库不需修改。只有原有接口确实丢弃元数据时，才考虑增强通用能力。
2. **声明。** 在框架版本不变的情况下，宿主新增操作和指标并注册；确认目录可见、非法维度被拒绝、日志正文无需声明。再由宿主在初始化代码中增删订阅，不修改生产代码。
3. **上下文。** 无上下文先打日志，再发起两轮属于同一业务会话的交互。检查两轮 Trace ID 不同，客户端和服务端在同一轮共享 Trace ID，但 Journey ID 不同。重启一端只改变该进程的 Journey ID。无上下文日志不得生成或沿用上一轮的 Trace ID。
4. **异步。** 保存父身份后结束本地父 Span，再异步创建一个子操作。验证父子关系、结束恰好一次、异常返回能结束操作、只读上下文无权结束对端操作。交错两个客户端的结果与多条流式事件，模拟断线重连，验证无串链，原有重试、确认和取消行为不变。
5. **异常输入。** 覆盖合法字段、缺失字段、冲突字段、无效 ID 和不可信来源。记录关联失败不能使业务请求失败，不能以最后收到的事件替代当前事件上下文。
6. **分流。** 发送 INFO、WARN 各一条，一个 Span，一个命中的指标和一个未命中的指标。按[示例订阅](topics.md)检查分发入口：全量端 5 条、文件端 1 条、专项端 1 条。再对照本地文件和真实接收端的记录内容；指标聚合和网络批次数不能直接当成记录数。
7. **交付责任。** 注册一个完全不排队的订阅方、一个有界缓存并重试的订阅方、一个超时丢弃的订阅方。让一个目的地超时，确认仅它执行自身策略；后续匹配者仍收到记录，框架不代建队列、不重复投递。另测阻塞回调对发布延迟的影响，不能以有队列的测试代替无队列的测试。
8. **退出。** 先退出任意一个宿主，另一端继续输出。验证各 Subscriber 自己声明的排空或丢弃策略，区分接收、交付成功、拒收和超时丢弃。保留脱敏的文件、接收端记录和失败计数作为证据。

## 讨论记录：统一启动入口

**Q10 已确认：** `let root = otel.new(traces::RUN)?;` 直接创建新 Trace 的唯一根 Span。`root.log` 从第一条日志开始就有关联的 Trace ID 和 Span ID，不存在独立的、尚未启动根 Span 的 Trace 对象。

**Q12 已确认部分：** 根和子操作都用 `Span`，业务函数可借用 `&Span`，无须额外初始化上下文。已有父身份时，所有操作都用 `let child = ctx.start(spans::OPERATION)?;`。接收请求、发起调用、提交任务等角色由各自声明的 `SpanKind` 区分，不增加按协议或角色命名的启动函数。保存返回的句柄直到操作完成，否则 `Drop` 会提前结束计时。

## 待逐项确认（预览行为不等于最终决策）

| 编号 | 讨论问题 |
|---|---|
| Q12 · 剩余 | 异步任务及远端恢复使用的只读身份快照，最终如何命名？是否需要与 `Span` 共享公开抽象？ |
| Q11 | 从外部恢复父身份后直接记录日志，关联远端 Span、仅关联 Trace，还是先创建本地操作？ |
| Q13 | 如何独立表示成功、失败、取消与未知状态？显式结束和 Drop 分别承担什么？ |
| Q15 | 进程、上下文、Span、日志和指标之间哪些属性允许继承，如何显式选择？ |
| Q17 | 如何区分一次逻辑调用与底层多次网络尝试，同时保持通信库与遥测解耦？ |
| Q20 / Q21 | 原始测量与聚合结果如何区分？谁决定聚合、时间窗口和导出语义？ |
| Q23 | 业务声明如何收集并在启动时注册？是否需要模块目录或声明宏？ |
| Q03 | 无框架队列、无消费确认的前提下，如何界定移交完成和阻塞风险？ |
| 订阅范围 | 单条记录的过滤之外，是否还需要跨整条 Trace 的选择机制？ |
