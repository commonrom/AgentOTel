# API 接入指南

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

## 长生命周期宿主（0.5）

- 需要在初始化前记录启动身份时调用 `process_journey_id()`，再用 `InitOptions::builder().process_journey()` 绑定同一进程身份。默认模式仍是每次重新创建运行时生成新身份。任何一种都不把远端 Journey 当成本进程身份。
- 事件循环可以从 `global()` 获取额外租约，消费它的 `into_trace` 或 `into_span` 得到可跨任务持有的句柄。明确结果后 `set_status`，再 `end` 或释放；不要把取消、panic 或未完成一律标记为成功。最后一个持有者释放才排空。仅传播时使用 `RequestContext::instrument` / `in_scope` / `apply_headers`，不需要保留运行时。
- `native`：使用 `native_metrics()` 接入已有原生仪表，显式 `collect()` 读出累计快照，包括回调、浮点分布和 exemplar。克隆不会注册第二条管线。`native::tracer` 默认只提供原生上下文，不能当作自动导出器。不要把一个读数同时用原生和类型目录记录两次。
- `directives` 的 `capture_layer` 只供可信宿主适配现有本地格式。原始字段**未脱敏**，在回调内按宿主策略处理，不要原样上传。`local` 的 `storage::Segment` 管理独占文件的整条写入与按容量换段；路径、跨进程锁、索引和删除政策由文件所有者决定。不要让两个 writer 打开同一个段。
- `otlp` 的 `acknowledged::Destination` 用于已有持久化队列。接收完成策略处理的 OTLP Protobuf 信封，返回拒收数量或明确的重试/拒绝结果，不做内部重放。一个信封只交给一个投递入口。仅同源 HTTPS 或无自定义头的数字回环 HTTP；禁止重定向。默认内存 Adapter 仍使用自己的独立队列与重试策略。

本地执行 `bash scripts/verify_features.sh` 验证九种特性组合，包含原生仪表单独和与所有输出组合的测试。

### 已有本地归档格式

`local` 下可在首次初始化时增加 `log_archive(capacity, write)`。它只订阅日志，容量范围为 1–65536 条，与普通文件和远端队列独立。回调只负责宿主独有的字段布局、文件命名或索引，可与 `storage::Segment` 组合。不需要再安装第二个日志订阅器或排队线程。

回调在独立线程顺序接收 `LogEntry`。消息和属性已执行组件脱敏，仍须在埋点处避免敏感内容。使用条目携带的时间和关联字段，不能在消费线程读取当前上下文。只有已知本地操作能提供其父 ID；远程上下文不能推导出祖先。回调不得持有宿主租约、回调组件、递归记录或无限等待。单条失败不重试、不阻断其他出口；监控 `diagnostics()` 中 `log-archive` 的丢弃和失败数，检查最后一份租约的 `shutdown()` 结果。
