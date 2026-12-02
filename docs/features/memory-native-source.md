# Native 分配热点定位到 C/C++ 源码

在「内存分析 → Native 堆」打开已录制的分配热点调用栈，再加载对应构建的未剥离 ELF。工具先核对**采集时观测的进程 ABI、该帧的 ELF build-id 和模块地址**，匹配才给出函数及偏移。只有支持的 DWARF 4 行表能唯一解出行号时，才提供「校验并打开源码」。无采集 ABI 证据的离线轨迹不能单靠用户选中的 ELF 证明 ABI。

## 绑定编译产物和源快照

1. 在 Source Workspaces 索引**这次构建实际使用的**本地 C/C++ 源码，索引完成后「复制源码快照标识」获取快照 ID 和清单 SHA-256。
2. 由受信任的构建流程生成或核对以下 JSON。每份凭证绑定一个确切的 ELF；`elfSha256` 是你会在工具里加载的 ELF 文件字节摘要，不是 build-id。`files` 的键完整照录 APS 展示的 DWARF 编译器路径（含 `./`，如有）；值中的 `path` 是相对索引根的文件路径，`sha256` 是编译实际使用的源码文件字节摘要。可用 `shasum -a 256 <文件>` 计算。以下摘要仅演示格式。

```json
{
  "schema": "aps-native-source-receipt-v1",
  "elfSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "sourceSnapshotId": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "sourceManifestSha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
  "files": {
    "./native/usage.c": {
      "path": "native/usage.c",
      "sha256": "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
    }
  }
}
```

3. 在目标帧选择「校验并打开源码」，选取这份 JSON。通过校验后，从对应的**不可变快照**打开行号；工作文件修改后也不会套用旧行号。校验失败时留在原内存分析，不按文件名找替代源码，也不读取编译器路径。

凭证是显式信任的构建记录，不是签名或对编译关系的独立证明。工具检查所选 ELF、快照清单、关联源码字节和行号范围。行表不支持、缺资料，或同一路径出现在多个 DWARF 文件条目中时，会保留较低层级证据。该行是**采样调用栈中这一帧**的源码位置，未必是最终所有者、泄漏原因或唯一值得优化的位置；用同一场景复跑对比用量、分配和性能副作用。
