# APS 分类内存诊断测试夹具

可调试、无界面、无网络的专用 Android 28+ 安装包，包名为 `com.aps.memoryusagefixture`。只在夹具自身进程内制造可解释的**内存用量**，不模拟泄漏，不自动抓堆或录制轨迹。需本机 JDK、Android SDK 35、Build Tools 35.0.1 和 Android NDK 28.0.12433566；默认 arm64-v8a，可用 `APS_USAGE_ABI=x86_64` 交叉构建。

```sh
APK=$(bash tools/memory-usage-fixture/build.sh)
adb -s "$SERIAL" install --user 0 "$APK"
adb -s "$SERIAL" shell am instrument --user 0 -w -r \
  -e scenario java -e mode before -e stageMs 20000 \
  com.aps.memoryusagefixture/com.aps.memoryusagefixture.UsageSmoke
```

每轮用 Android instrumentation 新起一个进程。同一场景的独立两轮分别传 `before`、`after`；夹具的参数变化用于验证方向，**不是两个生产 APK 的构建/修复证据**。每阶段默认 10 秒，可传 3000–60000 ms；手工使用桌面需要足够时间选择设备和 PID、启动诊断及打标。构建和安装不会启动场景；构建为当前临时产物生成自签名，不要覆盖同包名的已有应用。

Instrumentation 以 `stage=baseline|reproduce|cooldown` 输出当前 PID、设备单调时间 `elapsedRealtimeMs` 和夹具有效载荷大小 `fixturePayloadBytes`。场景分配后才报告 `reproduce`；冷却标记前解除 Java 引用、释放 C 内存或回收测试 Bitmap。冷却前的 GC 请求不证明对象已经回收，分配器也可能保留页。设备单调时间**不能直接等同**桌面诊断的主机时间；以开始、复现、冷却标记或经核实的同步方式对齐。

## 场景和代码入口

- **`java`**：常驻缓存持有 32 MiB / 8 MiB 的实际触碰字节数组。HPROF 应能看到 `LargeJavaCache`、`byte[]` 以及静态 `UsageSmoke.retainedCache`；容器与对象头为额外开销。[Java 缓存与持有字段](src/com/aps/memoryusagefixture/UsageSmoke.java)。
- **`native`**：`malloc` 并触碰 32 MiB / 8 MiB 的页。录制 Native 分配时在 `baseline` 阶段开始，覆盖后续分配动作；ELF 构建 ID 及 ABI 必须匹配。构建保留 APK 同目录 `lib/<ABI>/libapsusage.so` 的未剥离原件，可分析函数 `allocate_fixture_native_pages`。把本夹具目录作为源码索引根，可用[凭证](../../docs/features/memory-native-source.md)验证 [C 分配与释放函数](native/usage.c)。
- **`bitmap`**：3072×2048 / 1536×1024 的软件 ARGB_8888 位图，调用 `eraseColor` 填充像素并持有；通常为 24 MiB / 6 MiB 像素存储，夹具报告系统的 `getAllocationByteCount()`。使用可用的 Bitmap 转储来比对图像；**不上传至 GPU、不创建 Surface，不会证明 Graphics PSS 必须增长**。软件 Bitmap 像素可计入 Native 等其他进程分类，取决于运行时。[Bitmap 创建与回收](src/com/aps/memoryusagefixture/UsageSmoke.java)。

用同一应用、同一设备、同一动作名和采样配置对比阶段分类 PSS；夹具 payload、PSS 分摊、HPROF 浅层/保留字节、Native 采样和 Bitmap 估算是不同证据，不保证数值相等。原始堆可能包含进程内用户数据；请按工具授权流程，避免转发原始文件。

## 回放 Native 源码定位

保留该夹具的 PID 定向 Native 轨迹、从同一进程可读的 ELF header 和同一构建的未剥离 ELF。在 `rust-desktop/` 运行下列测试；它解析实际轨迹、验证采样帧，再用临时源码索引及凭证读取不可变快照，不重新访问设备。

```sh
APS_NATIVE_FIXTURE_TRACE="$TRACE" APS_NATIVE_FIXTURE_EXE_HEADER="$EXE_HEADER" \
APS_NATIVE_FIXTURE_ELF="$UNSTRIPPED_ELF" \
cargo test --locked -p aps-app --bin aps-app native_device_fixture_handoff -- --ignored --nocapture
```

夹具的分配栈应包含 `allocate_fixture_native_pages`，源码应定位到 `native/usage.c` 的 `malloc` 调用。此测试不操作原生界面的文件选择器；不把 32 MiB 的采样分配视为 32 MiB 的 PSS。

验证结束，如需清理，只卸载本次确知安装的 `com.aps.memoryusagefixture`。
