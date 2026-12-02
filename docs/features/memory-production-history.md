# 内存分析：线上历史

「内存分析 → 线上历史」有两个独立的数据源。不要求连接设备，也不需要先导入 HPROF：
**Play 聚合趋势**帮助选择版本、系统版本和机型来复现；**应用退出记录**帮助理解 Android 对某次进程退出的观测。两者不自动关联，不推断泄漏、GC Root、分配栈或源码行。

## Play 聚合趋势：不用改 APK

1. 为有权查看该应用的主体启用 **Google Play Developer Reporting API**，并在 Play Console 授予目标应用所需的只读权限。通过自己的 OAuth 客户端或受管凭据流程取得带 `https://www.googleapis.com/auth/playdeveloperreporting` scope 的短期访问令牌。不要将令牌写进命令行、报告、项目配置或仓库。
2. 将令牌通过宿主的安全环境注入方式传给 CLI，再执行下面的查询。每次仅查询一个指标集。示例包名、日期仅作演示。

```sh
# 当前 shell 已由宿主安全注入 APS_PLAY_REPORTING_TOKEN
aps memory play-history --package com.example.app \
  --start 2026-11-01 --end 2026-11-15 --metric lmk \
  --dimension versionCode --dimension apiLevel --dimension deviceModel \
  --out ./play-lmk.json
```

3. 在「线上历史」点击「导入历史 JSON」，按日期、版本代码或机型筛选。需要时结合各行 `distinctUsers` 判断覆盖。不要累加跨日或重叠分组的去重用户，也不要把某个高分位归因给单次退出。

指标集：

- `lmk`：用户感知低内存杀进程率、7/28 日滚动用户加权率及该分组去重用户数。
- `anon-rss-swap`：匿名 RSS 与 Swap 用量的 P50/P75/P90/P95/P99，以及去重用户数。不是本地 PSS。
- `bitmap`：Bitmap 内存用量的相同分位数及去重用户数。不是 APK 或 P2 Bitmap 图像文件大小。

日期是 `America/Los_Angeles` 的自然日，开始包含、结束不包含，最多 31 天；固定 `OS_PUBLIC`。不指定维度时按 `versionCode`。单次允许组合 `versionCode`、`apiLevel`、`deviceModel` 和 `deviceRamBucket`；维度越多，分组越细，也更容易缺记录或达到查询上限。指标保持 Play Decimal 的原始值，不猜单位比例，不把缺日期、缺指标或空结果补成零。

CLI 只对固定的 Google HTTPS 地址发出读取查询（API 使用 POST），不跟随重定向，不接受替代地址，不配置长期凭据。权限、限额、分页或校验失败时不发布半份报告。无 `--out` 时输出到 stdout；指定时只能写新文件。桌面和 MCP 均不会加载这项凭据或发出查询。可用 [Play API 文档](https://developers.google.com/play/developer/reporting/reference/rest) 核对权限及指标定义。

## 应用退出记录：应用主动接入

Android 11+ 的自有应用可以显式读取本应用的 [ApplicationExitInfo](https://developer.android.com/reference/android/app/ApplicationExitInfo)。[调试测试 APK](../../tools/memory-live-agent/README.md#exit-history-android-11)提供参考实现：在复现场景里手动标记当前进程，再在后续进程中显式导出最多 32 条系统保留的退出历史到本地 JSON。它不会主动杀进程、读取退出栈、采集原始日志或上传任何数据。普通外部 APK 不能由 APS 代为植入该能力。

- **导出版本**是运行导出代码的 APK；**已记录版本、场景和候选计数**来自退出进程先前显式写入的标记，未知就保持空。标记不是实时轨迹，也不是退出瞬间的场景。
- **PSS / RSS** 为系统最后可用的 KiB 采样，不能当作退出时内存；尚未采到的 0 转为未知。系统理由码与 status 分开显示。部分设备不直接上报 LMK，单凭 `SIGKILL` 不改写为 LMK。
- **覆盖**：系统留存和导出都有上限；空结果不证明没有退出。候选数不是确认的泄漏数。
- 可选「附加日志 / bugreport 指纹」只读取显式选择的本地 `.log`、`.txt` 或 `.zip`（上限 256 MiB）并记录类型、大小和 SHA-256。不解压、不读取 ZIP 条目、不保存或显示正文、不与某次退出自动匹配；它只是人工核对用的旁证。换一份退出报告时会清除旧关联。

## 离线验证

```sh
aps memory history-verify --report ./play-lmk.json
aps memory history-verify --report ./aps-memory-exit-history.json
```

两个 v1 JSON 类型（`aps-memory-play-history` 与 `aps-memory-exit-history`）由同一套有界解析器校验。校验输出文件 SHA-256 和记录数，不认证生产者身份或记录结论。没有 OAuth 或设备时，可用[合成 Play 样例](../../tools/memory-history-fixtures/play-lmk.json)和[合成退出样例](../../tools/memory-history-fixtures/exit-history.json)检查导入。这两个样例不是线上测量。
