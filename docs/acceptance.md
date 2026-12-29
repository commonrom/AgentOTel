# AgentOTel 0.4.0 组件验收报告

**范围：** Rust 组件、Git 消费样例、回环接收端与迁移准备。结果不代表原有应用已切换，不代表生产 Collector、真实凭据、外网性能或长期稳定性已验收。验收环境：Linux、Rust 1.98.0、Python 3.11+。日期：2026-12-29。

| 阶段 | 可复核证据 | 观测结果 |
|---|---|---|
| 1 · 对齐 `e245b73` | [兼容性矩阵](compatibility.md)、`cargo test --locked --test contract` | 记录旧版与独立基线差异，校验目录唯一性、单位、维度、空闲运行时。后续所有兼容缺口保留为迁移条件。 |
| 2 · API `b88640b` | `cargo test --locked --all-features --doc` 及 `--test metrics --test otlp` | 11 个预期编译失败用例；并发累计、早退结束、重复结束防护。回环解码 Counter 4→7、Histogram 总和 5→11，分桶与累计时态正确。 |
| 3 · 上下文 `00068c2` | `cargo test --locked --all-features --test lifecycle --test propagation --test two_process` | 两个进程、两条并发流，各重连一次。Journey 独立，每条流内 Trace 保持，四次实际请求的父子 ID 一一对应。无作用域的启动日志没有虚构 ID。 |
| 4 · 分发 `622db12` | `cargo test --locked --all-features --lib` 及 `--test local` | 用测试订阅者逐条比较 99 个不同事件。互斥 50/30/19；重叠场景 A/B/C 分别收到 99/50/20，交集 20。预览不投递；堵塞与异常不阻止其它路。三种真实文件格式通过。 |
| 5 · 故障 `cd022ed` | `cargo test --locked --all-features --test resilience --test rotation --test bridge -- --nocapture` | 覆盖批量、限速、429/503、部分拒收、永久错误、畸形响应、离线恢复、脱敏、轮转和饱和关闭。三次专门断连演练中每次 4 次尝试，3 次重试后均确认 1 条。 |
| 6 · 交付 `2b41457` | [首次远端 CI](https://github.com/commonrom/AgentOTel/actions/runs/52443843147)、[独立项目脚本](../scripts/verify_git.py)、[架构图](architecture.png) | 两份 Git 锁文件与两个进程。全量路收到 4 条日志、5 条指标、4 个 Span；文件 3 条 INFO；专项路 2 条模型 Gauge。独立 Protobuf 解码校验了四层同 Trace 和不同 Journey。Archify 的 validate、deliver、check、browser-check 均通过。 |
| 7 · 迁移准备 | [迁移与回滚](migration.md)、[锁检查](../scripts/check_pin.py)、[演练脚本](../scripts/verify_migration.py) | 运行历史公共提交→交付候选→离线恢复。宿主和 SDK 共用一个运行时，重复初始化不创建第二个文件，SDK 只写一条带上下文的 JSONL。异源双版本及旧日志包两种真实 Cargo 锁均被拒绝。 |

## 压力结果如何解释

故意阻塞第一个请求，另用 8 个线程提交 50,000 条。等待队列容量 32，32 条入队，49,968 条被拒且计数；加上先前阻塞的 1 条，共 33 条未完成。三轮 RSS 端点差为 +544、+600、+588 KiB，100 ms 关闭预算分别在约 100.29、100.64、100.48 ms 返回预期错误。这验证的是**过载有界和失败可见**，不是成功投递吞吐量、峰值内存上界或无损保证。

## 重跑与上线边界

在已推送且干净的本库检出中执行：

```sh
set -eu
cargo fmt --check
rustfmt --edition 2024 --check scripts/consumers/*.rs
python3 scripts/check_version.py
for features in '' runtime local directives otlp local,otlp local,otlp,directives; do
  cargo clippy --locked --all-targets --no-default-features --features "$features" -- -D warnings
  cargo test --locked --no-default-features --features "$features"
done
RUSTDOCFLAGS=-Dwarnings cargo doc --locked --no-deps --all-features
REV=$(git rev-parse HEAD)
python3 scripts/verify_git.py "$REV"
python3 scripts/verify_migration.py "$REV"
```

[每次主分支推送的记录](https://github.com/commonrom/AgentOTel/actions/workflows/ci.yml)以对应 SHA 为准。Git 验证需要访问公开仓和依赖源；两个回环接收端是测试进程，不是生产平台。版本检查接受 `v0.4.0`、拒绝与 manifest 不符的标签；没有以发布正式版本代替验收。

**尚未放行的场景**：老式 provider 和动态回调、gRPC、自定义采样、旧日志读取与保留约定、隐式共享上下文、仅支持标准 `.crate` 的分发链路。须在对应宿主通过替代验证后再迁移。HTTP 重试可能重复、断电或满队列可能丢失；文件无跨进程锁。工作线程和实例预算详见[运行手册](operations.md)。
