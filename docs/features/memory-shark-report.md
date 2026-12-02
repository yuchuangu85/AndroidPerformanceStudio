# 离线 LeakCanary / Shark 报告

在 **内存分析 → 泄漏分析 → 离线 LeakCanary / Shark → 导入报告** 中打开 JSON。无需连接设备，也无需先打开 HPROF。APS HPROF 规则与外部报告分开显示；外部发现项不合入 APS 疑点计数。导入新报告失败会保留上一份报告。

## 报告格式：`aps-shark-report` v1

使用固定字段的 UTF-8 JSON，最大 1 MiB。完整示例见 [report-v1.json](../../tools/memory-shark-fixture/report-v1.json)（合成数据，不是真实泄漏结论）。APS 不解析 LeakCanary 分享文本、数据库或 JVM 序列化对象，不附加或运行实时 LeakCanary Agent。已主动接入的测试 APK 可通过[实时 Agent](memory-profiler.md#实时-leakcanary-agent测试-apk)冻结报告，再进入同一个离线视图。

| 字段 | 类型 / 约束 |
| --- | --- |
| `format` / `schemaVersion` | 固定为 `"aps-shark-report"` / `1`。 |
| `producer` / `producerVersion` | `"LeakCanary"` 或 `"Shark"`，加实际分析器版本字符串（最多 80 UTF-8 字节）。 |
| `hprofSha256` | 可省略或为 `null`；如提供，须是分析器**实际读取的 HPROF 字节**的 64 位十六进制 SHA-256。 |
| `coverage.findingsTotal` / `findingsIncluded` | 分别为导出前的发现项数和报告所含条目数。后者必须与数组长度一致，不得超过前者。覆盖是导出边界，不代表堆中所有泄漏。 |
| `coverage.chainsTruncated` | 布尔值；存在至少一条引用链省略节点时为 `true`。 |
| `findings[]` | 最多 200 项；每项为一个 producer trace，保留原有顺序。 |
| `findings[].signature` / `className` | 原有分组签名或指纹，与被报告对象类名。多个 trace 可以用同一签名。 |
| `findings[].retainedBytes` | 可省略或为 `null`，未知不填 0；仅展示生产方保留大小，不视为修复后可释放的字节数。 |
| `findings[].objectId` | 可省略或为 `null`；仅当导出器持有实际 HPROF 对象 ID 时提供非零 `"0x…"`（最多 16 个十六进制字符）。禁止用类名、行号、路径索引或 LeakCanary 分组签名代替。使用字符串避免无符号 64 位 ID 经 JSON 中转时舍入。 |
| `findings[].chain[]` | 最多 16 项，按生产方的根到目标顺序；每项有 `className`、`nodeKind` 和可选 `fieldName`。该字段表示如何持有本节点，即从上一节点指向此节点的字段或数组边；起点没有入边。 |

文本字段需要非空，除版本外最大 512 UTF-8 字节，不接受控制字符或双向文本覆盖字符。未知字段和无效版本不做猜测性导入。APS 计算并展示整个 JSON 文件的 SHA-256；此值不同于其中声明的 HPROF SHA-256。

## 从已有工具导出

在已有 LeakCanary 的分析结果回调或自己控制的 Shark 离线分析代码中，从**成功的** `HeapAnalysisSuccess` 取应用和库泄漏的 trace；每条 trace 独立导出。使用当前依赖版本的公开 API 获取分组签名/指纹、泄漏对象类名、保留大小及引用路径。以 Shark 2.14 为例，遍历 `HeapAnalysisSuccess.allLeaks`，用 `Leak.signature` 作为组签名，并对每个 `Leak.leakTraces` 条目取 `leakingObject.className`、`retainedHeapByteSize`、`gcRootType` 和 `referencePath`。在转换引用路径时，`LeakTraceReference.referenceName` 是从当前 `originObject` 发出的边，放到输出的下一节点。具体 API 可能随版本变化，参见 [v2.14 结果结构](https://github.com/square/leakcanary/blob/v2.14/shark/src/main/java/shark/HeapAnalysis.kt) 和 [v2.14 trace 定义](https://github.com/square/leakcanary/blob/v2.14/shark/src/main/java/shark/LeakTrace.kt)。如果当前 API 未暴露实际对象 ID，留空；分析失败不能伪装成零发现的成功报告。

如果把某份堆文件转换、脱敏或重写后才交给 Shark，应计算**变换后**实际分析文件的摘要。APS 仅在报告摘要绑定与当前已打开 HPROF 的内容摘要完全一致时提供对象跳转，随后从堆读取对象；即便匹配，APS 也不验证外部工具对原因的判断。没有绑定、没有活动快照、文件不同或缺少对象 ID 时，报告仍可独立查看。
