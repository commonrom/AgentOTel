# Git 版本交付

本包通过 Git 发布，不上传 crates.io。`main` 是演进分支，不是业务依赖的版本选择器。

1. 变更公共声明、属性约束、配置或输出格式前审查迁移清单。`0.x` 阶段不兼容变更升级次版本；兼容修补升级修订号。同步 `Cargo.toml`、`Cargo.lock` 与 README，运行 `python3 scripts/check_version.py`。
2. 提交并推送后等待 `Validate AgentOTel` 成功。CI 校验格式、七种 feature 组合、Clippy、运行时、编译失败用例、文档，以及 `push` 时从 GitHub 拉取本次提交的两个独立消费者和[升级/撤回演练](migration.md)。PR 不拉取尚未合入的外部 Git 提交。
3. 发布负责人确认拟发布 SHA 和版本。使用 `python3 scripts/check_version.py vX.Y.Z` 校验标签，在该提交创建并推送签名标签 `git tag -s vX.Y.Z <sha> -m 'AgentOTel vX.Y.Z'`、`git push origin refs/tags/vX.Y.Z`。只有 `v*` 标签推送且所有校验通过才创建 GitHub **草稿**。CI 校验只读；单独的草稿 job 才有写权限，不执行仓库脚本。
4. 人工复核版本说明、兼容性、回滚 SHA 和校验记录，再决定是否发布草稿。不要移动已发布标签。业务仓共同锁定 Git URL、完整 `rev` 和锁文件。回退时还原上一组锁定版本与配套配置。

本地重跑：`python3 scripts/verify_git.py <已推送的完整 SHA>`。需要 Rust stable、Python 3.11+、Git、可访问 GitHub 和 crates.io 的网络以及本机回环权限。脚本在临时目录创建两个独立 manifest，分别核对锁文件、运行进程并独立解码三类 OTLP Protobuf；没有本地 path 覆盖，不使用生产端点。
