# Topic 发布订阅：路由不是交付

[返回决策索引](README.md) · ADR-10 至 ADR-13

**AgentOTel 负责把一条记录交给匹配的订阅方；Subscriber 决定接下来怎么办。** 不存在由框架统一维护的发布队列、按信号分类的三条队列，或按订阅方分配的 N 条队列。

## 四件不同的事

| 概念 | 回答的问题 | 例子 |
|---|---|---|
| Catalog | 可以产生哪些记录？ | 已注册的计数器、耗时分布、操作定义；日志不要求逐条声明 |
| Topic | 这条记录发布到哪里？ | `logs`、`spans.demo.lookup`、`metrics.demo.calls`，不对应物理队列 |
| Subscription | 哪些记录要交给我？ | 只取 WARN 及以上，或只取某两个指标 |
| Subscriber | 收到后如何处理？ | 直接写入、批量发送、超时丢弃、保存后重试 |

`Builder::register` 接收应用声明的 `TraceDef`、`SpanDef`、`Counter`、`Gauge`、`Histogram`。使用点分命名空间，例如 `demo.calls`。同一个声明命名空间、同一个限定名的相同声明注册多次只保留一份；角色、类型、单位或维度键列表冲突则报错。`otel.catalog().iter()` 可查看已注册声明。

`TraceDef` 声明根 Span，`SpanDef` 声明子 Span。两者在注册时分开，在发布时都是 `Signal::Span`，使用 `spans.<name>`，不额外发布 Trace 事件。例如 `TraceDef::new("demo.run")` 对应 `spans.demo.run`。判断根节点看 `parent_id` 是否为空，不看 `Record.trace`：后者只是已知的本地根声明，本地子操作也可能携带它，跨进程恢复不会推测它。

初始化前通过 `builder.subscribe(topic, filter, subscriber)?` 注册。`*` 订阅全部，`logs` 匹配日志，`spans.*`、`metrics.demo.*` 按完整段前缀匹配，`metrics.demo.calls` 精确匹配。`init` 消耗 Builder，之后没有注册、撤销、自动发现或热更新入口。

```rust
let warn = Filter::new(|r| matches!(r.signal, Signal::Log { level: Level::Warn, .. }));
let error = Filter::new(|r| matches!(r.signal, Signal::Log { level: Level::Error, .. }));
let muted = Filter::new(|r| r.attributes.contains_key("muted"));
builder.subscribe("logs", warn.or(error).and(!muted), alerts)?;
```

先匹配 Topic；未命中不执行 Filter。一条订阅的组合谓词按表达式短路求值，命中只移交一次。预览中多次显式注册是不同订阅；同一目的地有多个条件时使用一条组合规则。

```text
                发布一次：logs / WARN
                         │
                 按 Topic 和条件匹配
                    ┌────┴────┐
                    ▼         ▼
                  全量端     文件端       指标端（不匹配）
                    │         │
               自行决定缓冲   可以直接写
                    │         │
                   OTLP      JSONL
```

上图是**同一记录交给两个独立订阅方**，不是两个消费者从共享队列争抢一条数据。一条记录可以无人接收，也可以被多方接收。生产者无需知道端点的数量。Topic 不是持久存储；后加入的订阅方不因此获得历史记录。

## 示例：三个宿主自定义订阅方

下表是应用可以实现的示例，不是框架预置能力。

| 订阅方 | 关心哪些记录 | 收到后的选择 | 交付方式 |
|---|---|---|---|
| 全量平台 | 全部日志、Span、指标 | 自行维护有界批次，超时后按平台要求重试 | OTLP |
| 本地文件 | WARN、ERROR | 可选择不排队，或使用自己的写入线程 | 文件 + LOG、TXT 或 JSONL 格式 |
| 专项指标平台 | 两个已声明的指标 | 可在超时后丢弃过期批次并计数 | OTLP |

一条 WARN 日志交给全量和文件端，一条命中的指标交给全量和专项端。改变专项端的过滤条件不改全量端，也不改指标的生产代码。增加端点、协议或格式只修改宿主的订阅实现和初始化代码。

## 责任边界

**框架负责：** 注册 Topic 和订阅关系，校验声明，保留显式上下文快照；在序列化及远端上传前匹配，将同一不可变记录交给匹配者。不允许一个订阅方改写另一方收到的记录。未命中不执行目标端编码。

**框架不负责：** 替业务脱敏、自动建队列或后台任务、替订阅方保留记录、决定超时后丢弃还是重试、代订阅方重放、承诺全局顺序或恰好交付一次。

**订阅方负责：** 选择直接处理还是转交自己的执行器，决定容量、批次、超时、限流、重试、丢弃、落盘、排空和故障统计。交给订阅方不等于远端已经接受。若异步持有记录，订阅方须取得有效快照或共享所有权，不得借用发布栈上的临时对象。

## 移交和关闭

预览的 `Subscriber::accept(&self, Arc<Record>)` 是同步、无返回值的移交点。可以直接传入满足相同要求的闭包。发布器不等待消费确认，不重试。没有内置任务或队列，阻塞的 Filter 或 `accept` 会拖慢生产线程及后续订阅方。要异步消费，应在 `accept` 内由订阅方接管记录并快速返回。可展开的 panic 在每次匹配/移交边界隔离，不保证隔离进程中止或永久阻塞。

最后一个发布句柄释放时通知 `Subscriber::shutdown()`。通知本身也在调用线程执行，不保证队列排空。订阅方决定是否等待、等待多久以及如何处理剩余数据。持有 `Arc<Record>` 不会延长运行时；订阅方不要反向持有发布器或上下文造成循环引用。
