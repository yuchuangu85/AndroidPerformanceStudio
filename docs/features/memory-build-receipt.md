# Memory：校验构建凭证并定位持有字段

Memory 诊断会话中的「查看字段声明」会先核对抓堆时从目标设备观察到的已安装 APK 字节 SHA-256（包括所有 split APK），再查找构建凭证绑定的本地不可变源码快照。对应持有字段的**声明行**与**静态写入、清理候选**分别显示，不把任一行认作实际执行的位置、对象创建位置或已确认的泄漏根因。

## 准备凭证

1. 对同一构建的源码执行 Source Workspaces 的本地索引。索引结束后点击「复制源码快照标识」，获得 `sourceSnapshotId` 和 `sourceManifestSha256`。必须索引构建实际使用的源码；不能拿后来代码相同的局部片段代替。切换或重新索引时应核对所选的不可变快照身份。
2. 从受信任的本地/CI 构建流程取得实际安装的 APK SHA-256。单 APK 只要一条；split 安装列出实际安装的完整集合。可用 `shasum -a 256` 计算构建输出，不能用 APK 文件名、versionCode 或包名代替哈希。精确匹配依赖同一字节产物，不要求读取受保护的设备文件。
3. 保存如下 JSON（散列为格式示例，不可直接使用）。非混淆构建使用 `null`；有 R8/ProGuard 映射时填同一构建产生的 **原始 mapping.txt 字节**的 SHA-256。

```json
{
  "version": 1,
  "package": "com.example.memoryfixture",
  "apkSha256": ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
  "sourceSnapshotId": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "sourceManifestSha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
  "mappingFileSha256": null
}
```

JSON 是**用户显式选择的可信构建记录**，不是签名或 APK 自带的来源证明。请只选择由自己/可信构建流程生成并已核对的凭证；工具验证字节身份和内部一致性，不能验证有人错误声明的构建关系。凭证绑定当前桌面索引中的源码快照，不会按凭证提供的路径扫描、上传或重建项目。

## 使用和降级

- 从关联诊断会话的 HPROF 选择实例，在 GC Root 引用链中选具体持有字段，通过「查看字段声明」选取凭证。抓堆未取得可靠 APK 证据、离线堆无诊断绑定或缺声明者的边不能精确定位。
- 对混淆堆先按现有工具栏入口加载 mapping.txt，再在提示下选同一文件以验证它的原始字节摘要及当前堆分析使用的类映射。仅对确切且唯一的已记录字段映射定位；不推测重名、迁移或删除的成员。
- 对已验证的 Java 字段、Kotlin 直接 backing property/主构造器属性，源码页打开不可变声明行。匿名/局部类、合成字段、委托属性、不完整/歧义的索引和无法唯一还原的字段保持不可用。没有确定性位置时，原始 HPROF 证据仍可查看，不降级为猜测的精确跳转。
- 同一源码页按「写入候选」「清理候选」列出可点击的行。首版仅检查所证实声明者的类体：如字段初始化、直接赋值、置空，以及同一字段接收的 `clear()`、`close()`、`recycle()` 等调用；跳过可能被局部变量遮蔽的裸名及无法辨认的接收者。每类最多 12 行，超出时标记截断。不遍历跨类调用、别名、反射或异步控制流；没有候选不代表没有写入或清理。
