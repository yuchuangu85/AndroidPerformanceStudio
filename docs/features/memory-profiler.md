# Memory Profiler

## 功能定位

Memory Profiler 用于抓取或导入 Java HPROF，并在可用时关联 Native heap、ART runtime、Bitmap dump 和 LeakCanary/Shark 证据。它支持从类级别逐步深入到实例、字段、引用链、Dominator 和快照差异。

当前状态：

- **已接入**：HPROF 导入/转换、类直方图、实例列表、字段/引用展开、Dominator、retained size、快照 diff、导出和有界 AI/源码关联。
- **条件能力**：Native / ART / Bitmap 依赖设备数据源、Perfetto 或调试 Agent。离线 Shark 报告无需设备；实时 LeakCanary Agent 只支持主动接入的调试测试应用。
- **未完成验收**：大真实堆的 RSS/取消、真机 Native/ART/Bitmap 完整往返、实时 Agent 的桌面交互验收与开销基准仍开放。

## 功能点

- Dump Heap 或导入 `.hprof`；必要时使用宿主 `hprof-conv` 生成标准副本。
- Class List 展示对象数、shallow size、retained size、heap/来源和可用性。
- Instance List 保留快照内对象 ID；详情支持字段、引用、数组页和对象路径。
- Dominator tree 用于识别保留内存的支配对象和 retained size；可拖拽树和实例详情之间的分隔线调整两侧宽度。
- Reference path/nearest GC root 用于调查对象为何仍可达；未知边和缺失详情保持显式。
- Snapshot Diff 比较两个兼容快照的类、对象数和大小变化；不把不同来源混成同一快照。
- 实时内存对比可同时采样两台及以上设备；每台设备独立选择一个运行中的应用进程。当前数值和历史折线按设备区分颜色。
- Bitmap、Native Heap、ART GC/JIT/class loading 等属于独立证据通道，不伪装成 Java HPROF 对象图。
- 导出 CSV/JSON/Markdown/原始 artifact；报告会写入引擎、来源 digest、覆盖率和省略原因。

## 原理与数据流

```text
ADB dumpheap / imported HPROF
  -> bounded source probe and optional hprof-conv
  -> isolated memory worker
  -> parser/index/heap projection
  -> histogram / instance / reference / dominator queries
  -> snapshot diff / Shark adapter / exports
```

当前 Rust 入口：

- `rust-desktop/crates/aps-app/src/import/memory.rs` 及其子模块：workspace、任务、查询、导出和 UI 状态。
- `rust-desktop/crates/aps-memory`：隔离 worker、协议、快照和分页结果。
- `rust-desktop/crates/aps-hprof-engine`：HPROF 解析、索引和分析。
- `rust-desktop/crates/aps-app/src/import/memory/inspector.rs`：实例、字段、引用和路径交互。

原始 HPROF 不进入 UI 进程的 heap graph；worker 输出有界、类型化、不可变的快照投影。取消和关闭会释放源租约，避免 UI 直接持有任意堆对象。

## 使用方法

### 导航结构

顶部按调查任务分组，而不是把资源用途与内存区域作为同级分类：

导航选中状态标识当前页面，正文不再重复显示页面标题；内部指标、表格和面板标题保留。

- **堆对象调查**：概览、类列表、支配树、堆快照对比、泄漏分析；抓取堆与混淆映射在该组的操作区。
- **分配溯源**：Native 分配采样与 ART 分配采样；各自页面提供导入、导出和录制/取消。
- **图像排查**：现有 Bitmap 发现与图片抓取。图像资源可跨 Java、Native 和图形内存，不是独立互斥的第三种堆。
- **场景诊断**：原「诊断会话」，记录基线、复现、退出冷却与修复复测。
- **实时对比**：多个设备/进程的实时 meminfo 指标。
- **线上排查**：原「线上历史」，本地导入 Play 趋势与应用退出记录，不是已保存诊断列表。

「实时 Agent」只在「堆对象调查 → 泄漏分析」的来源切换中出现，不向任意 APK 注入。HPROF 快照页签只在堆对象调查中展示，不代表 Native/ART/图片证据归属于所选堆。AI 分析固定在顶部任务导航最右侧；当前证据不支持时保留入口但置灰且不可点击。

### HPROF

1. 选择设备和可调试进程，在「堆对象调查」点击「抓取堆」；已有 `.hprof` 时，可直接通过「文件 → 导入 → Java 堆…」离线打开。
2. 等待来源校验、可选转换、解析、索引和摘要完成。
3. 从 Class List 找到可疑类，进入实例列表和对象详情。
4. 用 Fields/References、nearest GC root 和 Dominator 追查保留路径。
5. 导入匹配的 `mapping.txt`（如有），再导出报告或保存会话。

### Diff

1. 打开两个来源兼容的快照。
2. 选择 baseline/current，检查源 digest、时间、引擎和能力差异。
3. 按类、对象数、shallow/retained size 查看变化。
4. 对变化最大的类回到实例/引用路径，避免只根据聚合数字下结论。

### 单设备 Java/Kotlin 泄漏诊断

1. 在顶部选择一台设备和运行中的应用进程，打开「场景诊断」，输入可重复的操作场景后开始记录。无需第二台设备。
2. 预热后记录基线、按需抓取 HPROF，再标记「复现」；重复操作并退出界面后，标记「退出冷却」，在相同条件下再抓取一份堆。转储期间暂停普通 meminfo 探测；缺失值不当作零。进程重启或身份不可核验时结束当前会话，不自动绑定新 PID。
3. 停止并保存。从「已保存诊断」重开会话、查看阶段和归档堆。在「差异」选择 A/B 后可按侧进入类，再选实例；泄漏疑点有代表对象时直接打开它和最近的 GC Root 路径，不会猜一个同类实例。
4. 在引用链区域选择已观测的持有字段并[校验构建凭证](memory-build-receipt.md)。安装 APK、不可变源码和适用映射一致时，打开字段声明并列出同一声明类中的静态写入和清理候选。候选不是运行时事件，单次堆转储也不证明泄漏。
5. 修复后重启测试进程，重复完全相同的场景。打开已完成的会话，分到「优化前」和「优化后」。报告按独立轮次比较「退出冷却 − 基线」，分别列出 PSS/RSS、堆对象/保留指标、泄漏候选及代表持有字段；缺证据或独立轮次不足时只做探索性对照。「未报告」不表示字段或对象一定消失。

诊断会话保存到当前应用数据目录的 `memory-diagnoses`，包含原始 meminfo 与归档堆。重新打开已中断的会话不会恢复设备操作。可从 [CLI](../ai/cli/memory.md) 导出有界证据 JSON，避免直接转发含原始应用数据的目录。

### 场景内存用量诊断

在单设备诊断会话的[分类用量](memory-usage.md)中，按 Java、Native、Graphics 等查看基线、场景观测峰值、稳定平台和退出冷却。Graphics 冲高而冷却回到基线附近时，优先排查峰值资源，不报告泄漏；有符合条件的 Perfetto 分配采样时，另列采样分配速率。

[按问题类型复测](memory-usage.md#按问题类型复测收益)：大缓存看稳定平台，大图和缓冲看场景峰值并核对画质与帧耗时，频繁创建分别看采样分配速率、GC 和实际帧耗时。同设备、同场景使用新进程独立复跑；不同口径不能相加或互换。

### 多设备实时内存对比

1. 通过 ADB 连接并授权至少两台 Android 设备，在桌面端打开 **内存 → 实时对比**。
2. 在各设备下搜索并选择运行中的应用进程。可以选择相同包名，也可以选择不同包名或 `包名:子进程`；只采样已选设备。
3. 点击 **开始对比**。正常情况下每台设备约每秒独立采样一次，保留最近约两分钟曲线。各设备使用同一个会话时间轴；同一个指标图内使用统一的 Y 轴量程。
4. 顶部实时显示各设备 Total PSS、Total RSS、Swap PSS 数值。在分类页签查看 Java / Native 堆、代码、栈、图形、系统、堆 Size/Alloc/Free、映射/Dalvik 细分、SQLite 和内存预算等实际提供的指标，曲线每行三张；Objects（Views、Activities、Binder、Parcel、WebViews 等）只显示实时数值对比表，不绘图。HTML 报告沿用三列曲线与 Objects 数值表布局。未上报的值显示为不可用，显式的 0 仍显示为 0。数据库、资源和厂商扩展等原始明细可在各设备的报告中查看或复制。
5. 点击 **停止** 冻结本次曲线。若进程重启或设备掉线，该设备的采样会显示错误，其他设备可继续；要对比新 PID，请停止、刷新目标并重新开始。
6. 有采样记录后，点击 **导出 HTML 报告** 并选择新文件名。直接用浏览器离线打开即可查看所有已记录分类和指标的曲线，不限于当前页签。报告左侧为固定功能列表（应用摘要、内存明细、对象、SQL、预算、最新原始 meminfo），点击后在右侧显示对应内容，右侧独立上下滚动。报告保存点击导出时保留的滚动窗口（最近约两分钟），导出不会停止实时采样。“最新原始 meminfo”按设备横向并排且默认展开，使用等宽字体保留原始列对齐；窄屏或更多设备时横向滚动，原始文本不改写单位。

采样通过只读 `adb -s <序列号> shell dumpsys meminfo -a <PID>` 执行，不导出 HPROF，也不跟随包名自动切换 PID。离开实时对比页不会自动停止采样；请在不再需要时点击停止。跨 Android 版本可能有不同字段；原始数据和折线不填充设备未上报的值。

### Native/ART/Bitmap

先确认目标设备和采集能力，再分别打开对应页面。Native allocation、ART runtime slice 和 Bitmap dump 不是 HPROF 的同一对象空间，比较时必须保留各自的时间、heap、来源和覆盖率。

**定位分配点（ART / Native）：**导入或录制 Perfetto 堆采样轨迹，按 UPID（轨迹中的进程实例）及轨迹纳秒范围筛选，展开调用点可按根到叶或叶到根查看。不同调用链不会因叶帧重名合并。时间窗选择的是采样转储的观测时间，不是每次分配的发生时间。ART 先检查现场采集的 APK 和匹配构建，再核对实际记录的帧；缺少可靠位置只到方法，不推测源码行、释放或对象存活。Native 先核对真实进程 ABI、GNU build-id、映射范围和模块内地址，再显示校验后的函数；仅当受支持的 DWARF 行表与[不可变源码](memory-native-source.md)均匹配时才到行。证据不足时保留原始模块或帧，不猜源码。

**观察系统影响：**在诊断会话的「轨迹系统影响」打开已有 Perfetto 轨迹或录制 10 秒；也可从分配调用点进入同一条轨迹及当前 UPID、时间窗。已保存诊断可关联并重开本地轨迹。统一时间轴上分开显示 GC、直接/系统回收、缺页、主线程调度和等待，并保留 I/O、锁和未知等待的证据。没有记录与轨迹缺少证据分别显示；系统事件只作背景。录制可能受设备探针能力限制，轨迹时钟不与宿主 P0 阶段标记自动拼接，时间重叠也不证明因果。

### Bitmap 对比

同一活跃诊断中，采集两轮 Bitmap 快照。比较前检查设备、应用/进程、PID、boot ID、启动 tick、诊断阶段和采集配置；缺少身份、跨阶段或配置不一致均不做 A/B。内容按 PNG 的 SHA-256 匹配，同尺寸不代表相同内容，重复内容按份数统计。只在缺失的一侧覆盖完整时报告内容新增或移除；否则写「本次未观测」。重复份数和总量差值要求两侧覆盖完整，内容移除也不等于内存已释放。PNG 文件大小、像素内存估算和 PSS 是不同量。

### Surface / GraphicBuffer 生命周期

打开「诊断会话 → 轨迹系统影响」，导入 Perfetto 轨迹，选择时间窗并输入 Layer 所有者 UID。Layers 和 Transactions 均可用时，报表区分创建/销毁、边界处仍在场、Layer ID 复用以及已观测的 GraphicBuffer 提交。不把事务提交者当 Layer 所有者，也不从提交或销毁推断分配、释放或泄漏。

[图形测试 APK](../../tools/memory-graphics-fixture/README.md)在同一轨迹记录解码、Surface 和 EGL/GL 操作，并用资源 token 与 Layer 名精确匹配。没有事务时，满足进程、UID、token 和时间窗约束的证据最多到已观测快照；资源歧义或数据丢失时不关联。测试操作站点不是源码行，纹理上传更不是 GPU 驻留量。常规系统影响录制不保证包含 Winscope 图形数据源。

### 离线 LeakCanary / Shark

打开「泄漏分析 → 离线 LeakCanary / Shark」，导入 [APS Shark v1 JSON](memory-shark-report.md)。来源、生产者版本、覆盖率和引用链与 APS HPROF 候选分开显示；没有 HPROF 也可读报告，只有报告内 SHA-256 与当前已验证的 HPROF 一致才开放相应对象跳转。原始 LeakCanary 分享文本和 JVM 序列化文件不在该入口的支持范围内。

### 实时 LeakCanary Agent（测试 APK）

1. 构建并启动[主动接入的调试测试 APK](../../tools/memory-live-agent/README.md)。在 APS 选择设备和正在运行的测试进程，打开「内存分析 → 堆对象调查 → 泄漏分析 → 实时 Agent → 连接」。首版只支持 Android 主用户中的可调试应用；普通安装包、工作资料和未接入的 APK 不支持。
2. 界面显示已验证的最新状态：观察中、发现滞留候选、分析中、报告就绪或失败。APS 只读轮询应用私有状态文件；需要同一进程实例中两次递增的心跳才发布数据。断开、切换目标或离开页面会停止读取，不会跟随重启后的进程。轮询可能跳过短暂状态，不是完整事件日志。
3. 先在测试 APK 内复现，再在 APK 内显式点击「Capture and analyze heap」。桌面不注入、不启动 APK、不主动请求抓堆，也不接收原始堆。应用内抓堆可能造成暂停；停止桌面订阅不会取消应用自己开始的分析。
4. 报告就绪后，点击「打开冻结报告」进入现有离线 Shark 视图，或保存原始 Shark v1 JSON。实时计数只是候选，不是泄漏结论。该测试 APK 不导出对象 ID 或绑定的 HPROF，不能从实时报告跳转到堆对象。实时状态不会直接给 AI；冻结报告可按现有离线摘要规则使用。

### 可复现证据：AI、CLI、MCP

诊断页在停止记录后可对当前回执做 AI 分析，若已算出复测对比则使用对比；离线 Shark 页只使用外部报告的覆盖摘要。点击 AI 只绑定证据；在 AI 页发送问题即授权向所选 Provider 发送，通过预检后没有第二次确认。请求不附加源代码、原始 meminfo、堆、报告名称或链文本，也不授予工具调用；保留堆或报告 SHA-256，因此不是匿名数据。可通过 [CLI](../ai/cli/memory.md) 或 [Memory MCP](../ai/mcp/memory.md#离线诊断与-shark-模式) 查询相同证据投影，核对 `evidenceId`。自动化对比与桌面复测共用规则，不把 PSS 下降判为修复，也不会运行场景或操作设备。Bitmap 和图形原始观测留在各自桌面页面。

### 线上历史

[线上历史](memory-production-history.md) 分开显示 Play 只读聚合趋势和应用显式导出的退出记录。前者用版本、系统版本和机型缩小复现范围，后者保留系统退出理由和最后一次可用内存采样。两者均不能事后还原对象图、调用栈或源码行。

### JVMTI 部分录制实验

[APS JVMTI Lab](../../tools/memory-jvmti-fixture/README.md) 是独立的自有调试 APK：对照关闭录制、分配、分配加栈与对象标签，分别核对四条受控分配路径、标签回收、GC、丢失和开销。只在测试进程内主动附加；不改变桌面 ART 采样，不提供通用 Full 或 Release 附加入口。

## 输出与证据边界

- Java HPROF 对象 ID 只在单个快照内稳定，不能跨快照直接当作身份。
- retained size、Dominator 和 LeakCanary/Shark 是不同分析模型；Shark 候选不是 LeakCanary 运行时证明。
- HPROF 成功不证明 Native Heap、ART、Bitmap 或 Agent 已在真机完成。
- 缺失 mapping、截断字段、未知引用、分页省略和 worker 失败必须保持可见。
- 真实设备、注入、签名、重启恢复和大堆性能属于独立验收门槛。

## 故障排查

- HPROF 无法解析：检查文件是否完整、是否为目标 Android 版本格式、是否需要 `hprof-conv`，以及 source digest 是否稳定。
- 内存高或取消慢：确认是否使用隔离 worker、输入是否超预算、是否同时运行多个导入；不要用旧 worker 进程判断新任务状态。
- 没有泄漏链：可能没有 Shark/LeakCanary 证据、mapping 缺失或对象边界不可用；显示不可用不等于没有泄漏。
- Diff 不可比：检查快照来源、引擎、heap/能力、digest 和采集时刻。
