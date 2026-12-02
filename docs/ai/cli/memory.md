# 内存诊断 CLI

[CLI 总览](README.md) · [Memory MCP](../mcp/memory.md) · [桌面内存分析](../../features/memory-profiler.md)

`aps memory` 读取宿主明确选定的本地诊断回执或离线 Shark JSON。默认输出 JSON 到 stdout；加 `--out FILE` 可显式导出到尚不存在的新文件。下述离线命令不会连接设备、调用 AI、写回源目录，也不会代替 `aps analyze …hprof`。

```sh
cd rust-desktop
cargo build --locked -p aps-cli -p aps-memory
export PATH="$PWD/target/debug:$PATH"
aps memory --help

ROOT=/absolute/path/to/memory-diagnoses
# 从已保存诊断中取回执 ID（run-<ID>.json 中的 ID）。
aps memory summary --root "$ROOT" --run "$ID"
aps memory verify --root "$ROOT" --run "$ID"
aps memory compare --root "$ROOT" --before "$A" --after "$B" --out ./comparison.json
aps memory shark-summary --report /absolute/path/to/shark-report.json
```

- **summary**：阶段、成功样本数、最后一条成功样本的 PSS/RSS 及已记载的堆观测；不重新解析堆。尚未正常结束的回执按中断前缀只读查看。
- **verify**：校验回执和归档 HPROF 的大小及实际 SHA-256，输出已校验堆数量。数量为零表示无堆可校验。它不重跑 HPROF 分析，不校验安装 APK 或源码，也不认证报告真实性。
- **compare**：每侧 1–32 轮，重复使用 `--before`、`--after` 选择。需要同设备、目标、场景和采集配置的独立完成轮次；同一轮、重复进程实例或重复堆不能充当另一轮。按各轮的「退出冷却 − 基线」汇总后再对比两侧分布，带符号整数用十进制字符串表示。缺指标保留 `null`。这是只读复测比较，不使用或执行 AndroidX Macrobenchmark 的设备流程。
- **shark-summary**：校验并读取 [APS Shark v1](../../features/memory-shark-report.md)，输出第三方生产者声明和覆盖。报告声称绑定 HPROF 不代表已经校验活动快照。

`schema` 为 `aps-memory-diagnosis-evidence-v1`。结果含 `kind`、`observed`、`limitations` 和基于投影内容的 `evidenceId`。同一投影的数据在 CLI、MCP 与桌面 AI 预检一致。ID 不包含原始 meminfo、目标身份、场景文本、路径或第三方链文本，也不是签名、源对象身份或泄漏结论。需要验证归档字节时应明确运行 `verify`。

测试：`cargo test --locked --offline -p aps-cli --test memory_evidence`。


## 线上历史

使用 `aps memory play-history` 显式发起只读 Play 查询，或使用
`aps memory history-verify --report FILE` 离线校验 Play 与 Android 退出历史报告。
这两个入口与诊断 receipts 和 MCP 分开，详见 [权限、参数和指标边界](../../features/memory-production-history.md)。

## 场景分类用量

`aps memory usage-summary --root DIR --run ID` 与 `aps memory usage-compare --root DIR --before A --after B` 生成 [分类 PSS 摘要和复测](../../features/memory-usage.md)，独立于现有诊断摘要、AI 和 MCP 契约。
