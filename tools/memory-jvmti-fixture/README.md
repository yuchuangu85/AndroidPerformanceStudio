# APS JVMTI Lab（仅调试测试 APK）

独立实验，**不为桌面开启 Full 模式，也不替换现有 Perfetto/heapprofd ART 采样**。夹具只通过 Android 的 `Debug.attachJvmtiAgent` 在自己的 `debuggable` 进程加载 APK 内的固定本机库。不注入第三方 APK、不使用 root、不连接远程服务。Android 9+ 只是 API 前提，不是设备兼容承诺。普通 `profileable` Release 不在范围内。

## 构建与运行

需要 JDK、Android SDK platform 35 / build-tools 35.0.1、NDK 28.0.12433566。构建输出到私有临时目录，每次构建生成新的夹具签名。只在授权测试设备安装；若目标上已有同包名 APK，不要覆盖或清除不属于本次实验的应用。

```sh
APK=$(bash tools/memory-jvmti-fixture/build.sh)
adb -s "$SERIAL" install --no-incremental --user 0 "$APK"
python3 -B tools/memory-jvmti-fixture/run.py \
  --serial "$SERIAL" --apk "$APK" --out "$NEW_PRIVATE_DIR"
python3 -B tools/memory-jvmti-fixture/run.py --verify "$NEW_PRIVATE_DIR"
```

默认 arm64-v8a；可用 `APS_JVMTI_ABI=x86_64` 交叉构建（构建通过不等于运行兼容）。运行器固定目标 `com.aps.jvmti.fixture`，不安装/卸载、不接受任意组件或命令。它校验所选 APK 与设备已安装字节的 SHA-256，并核对设备 boot ID、系统构建、ABI、运行随机数及 PID/启动 tick。每种模式默认 3 个独立进程，交错轮次；本地原始回执和摘要可离线重算。结果含设备身份与进程信息，分享前需审阅。运行完成后可只卸载本次安装的夹具。

默认无头，不唤醒或解锁设备，帧数据为 `null`。在已解锁的专用测试设备或新建模拟器显式传入 `--frames`，由夹具可见窗口在帧回调中运行同一工作负载，记 Android `Window.FrameMetrics.TOTAL_DURATION`、回调丢失和 P50/P95；记录的是实际收到的窗口帧，不拿 CPU 或工作负载用时冒充帧耗时。可见模式和无头模式是两个独立实验，不能混成一个对照。也可直接打开夹具手动选择一个模式，使用「Stop」结束；重跑需新进程。

## 指标与边界

- **off**：相同工作负载（含 JNI 操作），但不附加、不注册回调。
- **allocations**：记录受控分配的计数与浅层字节，不采集调用栈、不为对象打标签；独立探测并记录 GC。
- **stacks-tags**：记录分配，尝试采样每个已接收分配的有界方法栈和标签；只保存每条分配路径的首个示例栈，不持久化逐对象时间线。ObjectFree 仅统计窗口内已打标签并被 GC 回收的对象。没有 ObjectFree 不证明对象仍存活；这也不是 Native free。

只对四条明确分母实验：普通 Java `new`、对象数组、反射构造、JNI `AllocObject`。窗口前/后各执行同类控制分配但不计入窗口；不会补录冷启动或用采样补缺。按路径分别列出已看到、已记录、已知缺失、预算丢失、栈截断/错误和打标签失败；递归回调仅记为未分类，不猜它属于哪条路径。GC 启停回调与请求次数独立，GC 次数不是对象回收计数。CPU、PSS/RSS 快照、工作负载墙钟、回收等待及帧时间独立展示，不复用量纲。停止时禁用并排空回调、释放本次拥有的 JVMTI 环境，再测试同一进程的主线程和控制分配；不声称卸载了库。

故意验证预算不足：

```sh
python3 -B tools/memory-jvmti-fixture/run.py \
  --serial "$SERIAL" --apk "$APK" --out "$NEW_BUDGET_DIR" \
  --batches 10 --per-batch 32 --budget 100
```

**放行判定：** 本工具即使四条受控路径计数全匹配，也只生成 `partial-experimental-recording`。这些结果不覆盖进程所有类、所有线程、编译/运行态、历史分配或其他版本/设备。未通过上述覆盖与健康验证的组合不开放产品录制入口。不把通过签名、附加成功、交叉编译或模拟器帧数据当作真机 Full 放行。

参考：[AOSP ART TI](https://source.android.com/docs/core/runtime/art-ti)、[JVMTI ObjectFree](https://docs.oracle.com/en/java/javase/17/docs/specs/jvmti.html#ObjectFree)。

## 本轮实测

同一 APK 字节、arm64-v8a；每个场景三种模式各 3 轮。标准负载每轮各路径
5,120 次，共 20,480 次受控分配。以下值按 off / allocations / stacks-tags 排列，
是三轮中位数，不是生产采集开销承诺。

- **Android 15 真机，无头**：工作负载墙钟 **12.56 / 47.28 / 96.65 ms**；
  进程 CPU **24 / 93 / 189 ms**；工作后相对工作前的 VmRSS 快照差
  **+964 / +1,252 / +3,296 KiB**。锁屏不测帧。
- **Android 17（API 37）模拟器，可见窗口**：实际 FrameMetrics P95
  **19.70 / 20.78 / 21.22 ms**；每模式帧数中位数 39，未报告回调丢失。
  只验证帧链路，不用于替代真机帧开销。
- **覆盖**：两个标准场景的已启用模式均观察到每条路径预期的 5,120 次分配，
  无预算丢失。栈与标签模式每轮观察到 20,480 次已标记对象回收；
  真机/模拟器另分别有 12/16 次未分类重入回调。各启用轮观察到 GC
  start/finish 6/6，与工作后主动请求 GC 3 次分别记录。
- **低预算真机对照**：预算 100 时，每个启用轮观察 1,280 次、记录 100 次、
  明确丢弃 1,180 次。标准场景和低预算对照共 27 轮停止后健康检查通过。
- **权限负例**：同一测试 APK 仅改为非 debuggable、允许 shell profiling
  后，在临时模拟器被实验入口拒绝，未出具录制报告。

放行结论仍为 **部分实验录制**：没有全进程分母、真机帧开销或跨 API/ABI 的覆盖证据。
