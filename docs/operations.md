# 运行参数与故障语义

`init` 首次读取环境变量。下表后缀均加 `CODEAGENT_OTEL_` 前缀。显式 `.delivery(Delivery { .. })` 作为一组替换这十个环境变量，仍读取输出地址等其他设置。`.without_env()` 则完全关闭环境读取。非法数值使初始化失败，不回退为无界队列。

| 后缀 | 默认值 | 范围和含义 |
|---|---:|---|
| `QUEUE_CAPACITY` | 128 | 每路等待队列 1–65536 条，不含工作线程当前批次 |
| `BATCH_SIZE` | 32 | 远端每批 1–512 条；本地逐条写 |
| `BATCH_WAIT_MS` | 10 | 首条后最多收集 0–5000 ms；关闭发送端会唤醒接收方 |
| `REQUEST_TIMEOUT_MS` | 2000 | 每次 HTTP 尝试 10–60000 ms |
| `SHUTDOWN_TIMEOUT_MS` | 5000 | 所有输出共享的关闭预算 10–120000 ms |
| `MAX_RETRIES` | 3 | 初始请求后另试 0–8 次，0 禁用重试 |
| `RETRY_BASE_MS` | 50 | 1–5000 ms；指数退避上限 10 秒并加入随机抖动 |
| `REQUESTS_PER_SECOND` | 100 | 每个远端 Adapter 1–100000 次/秒；重试也消耗配额 |
| `ROTATE_BYTES` | 10485760 | 1 字节至 1 TiB；写入将超限时先轮转，单条大记录不拆分 |
| `KEEP_FILES` | 5 | 1–100 个历史文件，不含当前文件 |

## 投递结果

- 生产线程逐个匹配每路订阅，非阻塞入队。满队列拒绝本路最新记录。每路一个线程；同一批内按连续的相同信号拆分请求，保留顺序。一个平台的三个端点共用其线程、限速和队列；遇到慢端点时其他两个信号也会受到影响，其他 Adapter 不受其队列阻塞。
- 只重试连接/请求/超时错误及 HTTP 429、502、503、504。尊重秒数或 HTTP 日期形式的 `Retry-After`，若要求等待超过 30 秒则放弃当前批次。HTTP 200 的部分拒收不重试；只累计接收端确认的成功数量。400、超大或畸形响应会报错，不输出响应正文、头或完整地址。
- `diagnostics()` 返回每路的 `delivered`、`failed`、`dropped`、`pending`（含在途）、`batches`、`attempts` 和 `retries`。这些是并发快照，不是事务性账本。诊断不走自身日志通道。请在关闭前读取；最终 `shutdown()` 才能报告投递失败、超时或队列溢出。此前释放的租约返回 `None`，隐式 Drop 不能返回错误。
- 关闭先断开所有发送端，再并行排空。达到截止时间后不再启动新请求；在途阻塞 I/O 可能在 `shutdown()` 返回后才结束。不要在信号处理器或事件循环关键路径做同步关闭。没有磁盘重放或恰好一次保证：网络错误重试可能重复，积压、崩溃或耗尽重试可能丢失记录。

## 数据边界与文件

- `OTEL_RESOURCE_ATTRIBUTES` 是逗号分隔的 `key=value`，不支持值中的逗号。`OTEL_SERVICE_VERSION`、`OTEL_DEPLOYMENT_ENVIRONMENT` 分别设置 `service.version`、`deployment.environment.name`，优先于通用标签；`service.name` 和 `service.instance.id` 由运行时身份控制。OTLP 仅支持 HTTP/protobuf，显式配置其他 `OTEL_EXPORTER_OTLP_PROTOCOL` 会在启动时报错。
- 最多 48 个业务属性，键长 128 字节，文本值 1024 字节，日志正文 8192 字节，过长文本按 UTF-8 边界截断。保留关联字段。常见凭据键、敏感内容键、Bearer/Basic、明文凭据赋值和 URL 用户信息在交给 Adapter 前遮盖。它不是任意隐私内容的检测器；不要记录凭据、用户输入或敏感标识，尤其不要放入键名、Session ID 或 W3C 状态。
- `CODEAGENT_OTEL_LOCAL_LEVEL` 选择 DEBUG、INFO、WARN、ERROR 下限（默认 INFO）。每个进程使用单独的、受信任的私有目录。轮转保留 `name.jsonl.1` 到 `.N`，`.1` 最新；这些文件名由组件独占，不得与其它程序共用。历史文件和当前文件都需是普通文件；新文件 Unix 权限上限 `0600`，不会修复已有文件权限。没有跨进程锁或逐条 fsync。
- `directives` 开启可选的 `tracing` 事件桥接：将 `guard.log_layer("app=info,app::io=warn")?` 组合进宿主已有的 `tracing_subscriber::registry().with(...)`，只选择自有 target，不用全局通配。该层持有弱引用，不安装全局 Subscriber，不把任意 tracing span 转为未声明操作，不替代宿主终端 UI。避免直接调用和桥接同一事件两次。

## 可执行验证

```sh
cargo test --locked --all-features --test resilience -- --nocapture
cargo test --locked --all-features --test rotation --test bridge --test two_process
```

故障测试创建隔离子进程，用真实回环 HTTP 验证批量、429/503、部分拒收、畸形响应、离线恢复、限速和截止时间。压力场景故意不响应首个请求：8 个线程提交 50,000 条日志，验证有限积压和计数守恒，Linux 另读进程 RSS。该场景用于测量饱和行为，不是可持续吞吐量承诺。
