# 从内嵌实现迁到独立 Git 组件

**适用范围**：0.2.6 行为基线 → 0.4.0 接口。不是源码兼容升级。本文是一份切换前的检查表，不代表任何真实应用已切换。有关旧行为与最初版本的差距，见[历史基线](compatibility.md)。

## 1. 先冻结每个宿主的基线

- 记录宿主、SDK、打包脚本的提交，已部署制品校验值，根及单独工作区的锁文件，配置版本和只读查询工具版本。保存可运行的旧二进制和配置引用，不在报告中复制凭据或原始遥测。
- 用合成请求记录冷启动、两轮交互、两个并发流、取消、重连、服务端错误、离线、退出再启动。逐条建立「旧名称与类型 → 新声明 → 单位和维度 → 订阅方 → 解码或查询断言」清单，含不应收到的记录。未知依赖按**阻断**处理。
- 业务只负责真实边界、值和可信的元数据。声明、归一化、隐私处理、分发、文件写入及网络输出只在本库演进。不要在宿主再封装一份分发器、指标目录或文件写入器。

## 2. 兼容性与放行条件

| 旧依赖或行为 | 目标调用 | 放行条件 |
|---|---|---|
| `init`、进程身份、全局句柄、角色 | 主入口持有 `ObservationGuard`；库借用 `&AgentOTel` 或短期 `global()` 租约 | 重复初始化不安装第二个输出；服务/实例冲突报错；最后租约排空；重启新 Journey。没有可供替换的原始 provider 句柄。 |
| 轮次、会话、操作、取消与链接 | `trace.start_in_session`、`start_span`、`start_client`、`set_status`、`add_link`、`end` 或 Drop | Session 不是父级。结束前明确记录业务结果，Drop 不推断成功或取消。未声明的操作先扩充公共目录并审查，禁止用动态名称代替。 |
| 当前上下文、延迟工作、跨线程任务 | `in_scope` / `instrument`；派发前 `context()`，执行时 `trace.start_from` | 两个任务交错与失败退出后，日志只关联实际活跃 Span。任务不得保留工作线程的当前上下文或跨 `await` 持有同步 scope。 |
| 请求游标、弱引用、隐式共享、显式请求覆盖 | 每条逻辑流独占 `RequestContextStore`；`snapshot()` 返回 `Option`；显式上下文用 `scoped` 临时副本 | Clone 是独立副本，不是共享更新。无 `RequestContextWeak` 等价句柄；重构流所有权或先验证替代。禁用态不注入，显式覆盖不得污染其它流。 |
| HTTP、SSE、重连 | `begin_http` → `inject_http`；服务端 `accept_http`；`negotiate_sse` → `sse_metadata` → `update_from_headers` / `update_from_payload` | 请求用新 HeaderMap；只信任允许的对端。验证实际 CLIENT → SERVER 父 ID、采样、重复头、错误 Trace、无协商、断开和恢复。流解析器在构造 JSON Value 前拒绝重复键。Session 不通过此协议发送；不把远端 Journey 用作本地身份。 |
| 动态仪表、Provider 回调、拉取快照 | `metric.gauge[_with]`、`counter[_with]`、`histogram[_with]`、`start_timer[_with]` 和 `snapshot()` | 整数 Gauge、单调增量、累计毫秒分布；快照不重置。浮点 Gauge、负增量、回调、exemplar、自定义桶或增量时态不能假定等价，存在依赖时先补齐或验证转换。 |
| 自由日志、旧订阅层、终端渲染 | `log.info/warn/error` 等，或开启 `directives` 与宿主已有 subscriber 组合 `log_layer` | 同一事件只走一条入口；桥接按 target 过滤，不安装全局 subscriber，也不承担终端 UI、panic 安全写、会话索引或旧过滤语法。 |
| 本地文件、历史段、查询与清理 | `LocalLogAdapter` + 独立私有目录；机器读取选 `.jsonl` | 见下方字段检查。按字节和历史文件数轮转不等同于跨进程保留、存活检测、按会话回收或归档。依赖上述功能时不能删除旧路径。 |
| 自定义 exporter、gRPC、采样与内容采集 | 完整信号 URL，OTLP/HTTP Protobuf，默认不启用；入站遵循采样位 | gRPC、自定义采样器、动态 provider、原始内容捕获不是支持模式。不能降级为静默丢弃。先在隔离环境验证替代协议、隐私策略、查询和故障语义。 |

### 配置、协议与文件检查

- 旧统一地址、信号掩码和令牌别名不自动迁移。逐项生成 `CODEAGENT_OTEL_ENABLED` 及 `{LOGS,TRACES,METRICS}_ENDPOINT`（同一前缀），不启用的信号不配置 URL。模型指标用独立 `CODEAGENT_OTEL_MODEL_METRICS_ENDPOINT` 与独立凭据。核对 HTTPS、头文件互斥、CA、资源属性及 `OTEL_SERVICE_NAME` 覆盖。配置只在首次初始化生效；换配置需排空后重启。详见[运行手册](operations.md)。
- 新 JSONL 的顶层为 `timestamp`（UTC 毫秒）、`service`、`level`、`message`、可选 `trace_id` / `span_id` 和 `attributes`。`journey_id`、可选 `session_id` 位于属性内。旧的进程来源、业务事件、模块、文件行号、错误类型、运行 ID 等不是默认字段。明确哪些可安全显式传入、哪些不能重建。不要从文本猜 ID，也不要按新格式原地覆盖旧段。
- 查询端先实现版本识别与双读；旧目录只读，新目录单写。分别验证时间范围、级别、来源、会话、转义、损坏尾行、分页、轮转与权限。等旧数据保留期结束，再按策略退役旧读取器。**双读不等于双写**。

## 3. 统一依赖和 SDK 打包

宿主在 `[workspace.dependencies]` 指定唯一 Git URL 和完整 `rev`，关闭默认 feature，各 crate 通过 `workspace = true` 选择需要的能力。独立工作区的 SDK 也必须锁同一 URL、同一 SHA，不能引用宿主目录。示意：

```toml
[workspace.dependencies]
agent-otel = { git = "https://github.com/commonrom/AgentOTel.git", rev = "<full-sha>", default-features = false }
```

| 构建角色 | 显式 feature | 需要排除的误解 |
|---|---|---|
| 纯目录 / SDK | 无 / `runtime` | SDK 不启动输出；宿主链接后 Cargo 可能合并 feature，仍只有宿主负责初始化。 |
| 仅文件 / 桥接 | `local` / `directives` | `directives` 包含 `local`，不再隐式开启 `otlp`。 |
| 仅远端 / 两者 | `otlp` / `local,otlp` | `otlp` 不包含 `local`；默认两者都编译，但配置决定是否安装。 |
| 旧 `diagnostics` / `snapshots` | 没有同名 feature | 审查 `diagnostics()`、`metric.snapshot()` 的消费者。不能只删 feature 名。 |

Git 源码依赖与标准 `.crate` 打包不是同一交付方式。仅含 Git 地址的依赖不能直接用 `cargo package` 打包；加 `version` 后标准打包会移除 Git 来源，而本组件没有发布至 crates.io。若必须保留 Git，交付经审核的 **SDK 源码归档**，保留独立 `Cargo.toml` 和锁文件，在全新目录解包验证。不得把组件或本地日志实现复制进 SDK。若下游必须保留原 `.crate` 流程，在另行验证兼容的分发方案前禁止切换。

在每个工作区执行 `cargo check --locked --workspace --all-targets`、`cargo test --locked --workspace` 与 `cargo tree --locked -e features -i agent-otel`。从本仓对所有**消费者**锁文件执行以下检查（不要传本库自身的路径锁文件）：

```sh
python3 scripts/check_pin.py "$REV" "$HOST_LOCK" "$SDK_LOCK"
python3 scripts/verify_git.py "$REV"
python3 scripts/verify_migration.py "$REV"
```

第一个脚本保守检查整个锁文件：必须只有一份指定 Git 组件且没有 `local-log`；它不能检测手写的重复文件层、动态库或未纳入锁文件的进程。第二个脚本独立解码回环 OTLP。第三个脚本用真实 Git 依赖演练宿主和 SDK 一起升级、拒绝异源锁和旧文件层、离线恢复两个 manifest 和锁文件。演练使用公共历史提交，**不是**业务制品回滚证明。

## 4. 放量、退出和回滚

1. **依赖前置**：审批 Git 来源、验证干净环境构建与离线缓存，完成 SDK 两种交付变体及历史查询兼容。未达标的宿主保留旧版本。
2. **隔离演练**：旧、新二进制分开回放同一组合成数据，使用独立文件和接收端。对比字段、父子链、取消、按维度累计、敏感值、样本数和不应出现的记录。矩阵覆盖新旧两端交叉；无法互通则原子换组，不混用。
3. **小范围切换**：先停接新请求，等待任务和 Span 结束，释放库租约，读取诊断，主 guard 最后 `shutdown()`，检查错误和未完成量。单进程只保留一个写入者。用版本化目录启动新实例，逐步扩展；核对预先批准的丢弃率、资源占用和退出预算。
4. **回滚触发**：发现串链、未授权输出、泄漏、重复或缺失必要信号、查询错误或超预算立即停止扩展。隔离异常输出；按同一顺序停新实例、记录已确认和未知投递量。成组恢复旧宿主、SDK、两个工作区的锁、配置、查询工具和旧目录；不把新文件写进旧目录，不自动重放未知批次。验证冷启动、两轮跨进程交互、并发重连、文件查询、离线及退出。
5. **退役**：经过约定观察期和回滚演练后，再移除旧 crate、重复写入层、旧打包项和冗余配置，检查产物、锁文件与运行时输出；保留可回退的旧制品，不保留第二套在研实现。
