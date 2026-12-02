# APS 图形资源证据测试夹具

独立、可调试、无网络的自有测试 APK：`com.aps.memorygraphicsfixture`，最低 Android 12/API 31。不会改动原来的 `com.aps.memoryusagefixture`。一次运行从 APK 中解码固定 PNG，创建并挂接一个具名的 SurfaceControl / Surface，在同一窗口的 GLES 上下文上传纹理、绘制并提交一帧，持有约 3 秒后释放资源并摘除子层。只让夹具窗口亮屏并在锁屏上显示，不解锁设备。

## 构建与同轨迹采集

本机需要 JDK、Python 3、Android SDK 35 和 Build Tools 35.0.1，不需要 NDK。构建输出到私有临时目录，生成每次独立的短期测试签名，且不接触设备。设备须已通过 ADB 授权。选择明确的测试设备再运行；若已存在同包名应用，不要覆盖或卸载它。

```sh
fixture=tools/memory-graphics-fixture
package=com.aps.memorygraphicsfixture
APK=$(bash "$fixture/build.sh")
if adb -s "$SERIAL" shell pm path --user 0 "$package" | grep -q '^package:'; then
  printf 'Fixture package is already installed; not replacing it.\n' >&2
  exit 1
fi
adb -s "$SERIAL" install --user 0 "$APK"
trace=$(mktemp "${TMPDIR:-/tmp}/aps-graphics.XXXXXX")
adb -s "$SERIAL" shell -T perfetto --txt -c - -o - < "$fixture/trace.pbtxt" > "$trace" &
recording=$!
sleep 2
adb -s "$SERIAL" shell am instrument --user 0 -w -r "$package/$package.GraphicsSmoke"
wait "$recording"
printf 'Trace: %s\n' "$trace"
```

成功的 instrumentation 输出包含 `Completed graphics fixture: token=… pid=…` 和 `INSTRUMENTATION_CODE: -1`。如果未启用应用 trace 或窗口未就绪，测试会明确失败；不要把 stderr 的写入计数当作校验，使用 Trace Processor 打开实际文件并读取事件。为了核对源码构建，保留本次签名 APK（及其 SHA-256）与对应的不可变源码快照；随机的 trace token 只用于识别资源，不是 APK 身份或源代码认证。

`trace.pbtxt` 请求单次 12 秒采集，包含 ftrace 的应用事件、进程信息、SurfaceFlinger Layer 快照和 Transaction 数据源。即使数据源已写到配置，部分系统也不会提供相应数据，例如有快照却没有 Transactions。先核对 `adb -s "$SERIAL" shell perfetto --query --long`，再查实际记录；缺数据时只使用已经记录的应用/资源证据，不猜关联。Layer 快照可能包含同一设备上其他窗口；只在测试设备采集，不分享原始轨迹。测试结束后，**仅卸载本次安装的夹具**：

```sh
adb -s "$SERIAL" shell pm uninstall --user 0 "$package"
```

采集输出走主机私有临时文件，无需清理设备的 trace 文件或停止其他采集会话。需要一并清理 APK、临时签名或轨迹时，只删除本次生成的具体路径。

## 版本化事件与证据边界

[GraphicsActivity.java](src/com/aps/memorygraphicsfixture/GraphicsActivity.java) 在成功完成动作后写入一个事件，事件时长不等于调用耗时：

- `aps.gfx.v1:decode:<token>:decode_image`：解码 APK 自带的 PNG。
- `aps.gfx.v1:surface_create:<token>:create_surface`：创建初名为 `APS-Gfx-<token>` 的子层及 Surface。
- `aps.gfx.v1:texture_upload:<token>:upload_texture`：在该 Surface 的 EGL 窗口上下文上传真实 GLES 纹理并检查错误。
- `aps.gfx.v1:surface_submit:<token>:submit_frame`：绘制上传的纹理并成功调用 `eglSwapBuffers`。不证明 SurfaceFlinger latch、显示或 GPU 完成。
- `aps.gfx.v1:surface_destroy:<token>:destroy_surface`：在应用端释放 Surface 并提交摘除子层。不是释放时刻或释放字节数的证明。

`<token>` 为每个资源链随机生成的 16 位小写十六进制，只在这次上下文使用。SurfaceFlinger 可能在注册名称后加上本层 ID，形如 `APS-Gfx-<token>#<layer_id>`。不要仅凭时间接近、名字子串或 Linux PID 相同合并。应使用同一轨迹和时间窗，并结合进程实例、资源标记、Layer 所有者及可用的生命周期观测核对。解码图像、GLES 纹理和 SurfaceFlinger GraphicBuffer 是不同资源；上下游有关联不代表同一块内存，更不会把像素尺寸估算成 GPU 驻留字节。
