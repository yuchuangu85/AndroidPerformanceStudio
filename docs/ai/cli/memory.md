# 内存诊断 CLI

[CLI 总览](README.md) · [Memory MCP](../mcp/memory.md) · [桌面内存分析](../../features/memory-profiler.md)

`aps memory` 读取宿主明确选定的本地诊断回执、实时监控记录或离线 Shark JSON。默认输出 JSON 到 stdout；加 `--out FILE` 可显式导出到尚不存在的新文件。下述离线命令不会连接设备、调用 AI、写回源目录，也不会代替 `aps analyze …hprof`。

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

## 实时监控记录（P2）

实时监控留档与诊断回执是两种独立证据：前者记录长期观测，后者仍使用既有
基线／复现／冷却及 `usage`、`compare_runs` 规则。不要把实时曲线或旧样本当作
新诊断基线，也不要用跨设备内存差值生成正式优化结论。

```sh
LIVE_ROOT=/absolute/path/to/memory-live-recordings
aps memory live-summary --root "$LIVE_ROOT" --run "$RECORDING_ID"
aps memory live-verify --root "$LIVE_ROOT" --run "$RECORDING_ID" --out ./live-evidence.json
```

两条命令均通过共享留档读取器校验清单和全部已提交分块的大小、SHA-256、
身份及时间顺序，再输出同一有界证据投影和 `evidenceId`。`live-verify` 不启动
新的录制或恢复设备操作；完整校验失败时不输出部分成功摘要。

- 界面滚动窗口与落盘记录时长分开；重开每目标只保留最近 120 秒／最多 121 次尝试及全程聚合，不一次加载全部样本。
- 单记录预算为 24 小时、256 MiB、100,000 次尝试、最多 16 个目标；分块最多 4 MiB／16 次尝试，最多 8,192 块，最多 4,096 种指标。达到预算会明确结束记录，不把截断称为完整采集。
- 有界投影最多保留 256 组标准指标汇总，厂商自定义标签和超限项计入省略数量；不以补零代替省略或未知。
- 未正常结束的记录仅显示已提交前缀，并保留中断／覆盖边界；未提交数据不算已记录。
- 摘要不包含原始 meminfo、设备序列号、包名、路径或场景文本。摘要不是匿名证明、
  签名认证、泄漏判定或正式复测结论；输出含已验证来源摘要和省略／预算信息。
- `--out` 仍只接受新文件，拒绝覆盖现有文件。读取不会修改源目录、连接设备或调用 AI。
- 长期观测的独立预算不改变现有诊断的十分钟和其它容量限制。

同一记录可用 [Memory MCP](../mcp/memory.md#实时监控记录模式p2) 在启动时冻结读取，
或在桌面重开；它们共用同一留档验证和证据投影。
