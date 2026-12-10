# yspl-android：央视频直播网关 · Android `.so` 版

原 `yspl-rs`（Rust 重写版央视频网关）的改造版：**不再提供任何网页/HTTP 服务**，
编译成 `libyspl.so`，直接内置在 APK 里，由 App 通过 JNI 进程内调用。

- 没有 axum、没有监听端口（含原来的 8767 主端口和 8787 内嵌引擎端口），
  仓库里有测试会检查进程不持有任何 LISTEN 状态的 socket。
- 原来的 HTTP 路由全部变成函数调用：`Yspl.request("yspl://local/cctv1.m3u8")`。
- 播放列表里的分片地址改写成 `yspl://local/...`，ExoPlayer 通过自带的 `YsplDataSource`
  把这些请求直接交给 so，不走 socket。
- 协议、状态机、持久化文件名（`device-state-rs.json` 等）与原版一致，取流逻辑未改。

## 目录

```
src/api.rs          进程内网关：原 server.rs 的全部路由，改为 Gateway::request(url, range)
src/jni_api.rs      JNI 入口 + C ABI（include/yspl.h）
src/web_engine.rs   内嵌 WASM 引擎（wasmi）：去掉 HTTP 服务，改为函数调用
android/yspl/       Kotlin 封装：Yspl / YsplResponse / YsplDataSource(Media3) + consumer-rules.pro
scripts/build-android.sh   一键构建 arm64-v8a / x86_64 的 libyspl.so
.github/workflows/android.yml   CI：测试 + 构建 so 并上传
```

## 构建 so

前置：Rust stable、Android NDK r27+（设置 `ANDROID_NDK_HOME`）、`cargo install cargo-ndk`，
`rustup target add aarch64-linux-android x86_64-linux-android`。

```bash
scripts/build-android.sh                 # 输出到 android/yspl/src/main/jniLibs/{arm64-v8a,x86_64}/libyspl.so
```

不想本地装 NDK：把仓库推到 GitHub，跑 `Android so` 工作流，下载 artifact `yspl-android-so`
（里面是 `jniLibs/` 目录和 `yspl.h`）。

> 默认只出 `arm64-v8a`（真机）和 `x86_64`（模拟器）。内嵌引擎已从 wasmtime 换成 **wasmi**
> （纯 Rust 解释器），不再有“不支持 32 位 ARM”的限制；需要时用
> `YSPL_ABIS="arm64-v8a armeabi-v7a x86_64" scripts/build-android.sh`
> （armeabi-v7a 尚未实测，需先 `rustup target add armv7-linux-androideabi`）。

## 集成到 App

1. 把 `jniLibs/` 拷到 app 的 `src/main/jniLibs/`；把 `android/yspl/src/main/kotlin/com/yspl/`
   三个 Kotlin 文件拷进工程（或直接把 `android/yspl` 当 library 模块引入），
   `consumer-rules.pro` 的内容并入你的 ProGuard 规则（JNI 按类名查找，**不能被混淆**）。
2. 依赖 Media3（`media3-exoplayer`、`media3-exoplayer-hls`），`minSdk >= 26`。
3. 使用：

```kotlin
// Application.onCreate 或首次使用前，后台线程也可以（很快，协议握手在 so 内后台进行）
Yspl.init(applicationContext, YsplOptions(cacheMb = 48))

// 频道列表（内存操作，可在任意线程调用）
val channels = Yspl.channels()          // slug / name / group / logo / timeshift / url

// 播放：不经过任何端口
val player = ExoPlayer.Builder(context).build()
player.setMediaSource(Yspl.channelMediaSource("cctv1"))
player.prepare(); player.play()

// 时移回看（channel.timeshift == true 的频道），北京时间 yyyyMMddHHmmss
player.setMediaSource(Yspl.mediaSourceFor(Yspl.catchupUrl("cctv1", "20261210190000", "20261210200000")))
```

`Yspl.request()` 会**阻塞调用线程**，不要在主线程调用；ExoPlayer 的加载线程里没问题。
设备身份保存在 `filesDir/yspl/`，清除应用数据会重新生成设备。

### 路由（均为进程内，`yspl://local` 为前缀）

| URL | 说明 |
|---|---|
| `/<slug>.m3u8` | 直播 HLS（`?playseek=起-止` 为时移回看） |
| `/proxy.ts?=<token>` | 分片代理（播放列表里自动出现，支持 Range） |
| `/engine_proxy?url=` | 内嵌引擎兜底的分片（仅白名单域名） |
| `/all.m3u` | 全频道 M3U（`?group=`、`?k4=1`） |
| `/health`、`/diag` | 状态 JSON / 诊断文本（含最近日志） |

日志同时写入 logcat，tag 为 `yspl`。

### 配置项（`YsplOptions`，对应 Rust `Config`）

`cacheMb`（默认 48，手机别设太大）、`no4k`、`only4k`、`linksPerDevice`、`zapDebounce`、`timeout`、
`noEngine`（关闭内嵌 WASM 引擎兜底，省内存和启动时的 WASM 编译开销）。
原先的 `--port` / `--bind` / `--engine-port` 已删除。

### 非 Kotlin / 非 ExoPlayer 场景

C ABI 见 `include/yspl.h`（`yspl_init` / `yspl_request` / `yspl_result_free` / `yspl_shutdown`），
可用于 C++、Flutter FFI、Unity 等。其他播放器（VLC、系统 MediaPlayer 等）
不认识 `yspl://`，需要为它们写等价的自定义数据源；这也是“不开端口”的代价。

### 换包名

JNI 符号固定为 `Java_com_yspl_Yspl_*`，响应类为 `com/yspl/YsplResponse`。
如需改包名，同步修改 Kotlin 文件的 `package`，以及 `src/jni_api.rs` 里的函数名前缀和 `RESPONSE_CLASS` 常量。

## 相对原版删除/改变的行为

- 删除：HTTP 服务、`/` 首页、`/favicon.ico`、HEAD 支持、CORS 头、命令行参数、`main.rs`、
  Docker/musl 二进制 CI。
- 删除：内嵌引擎的 `/replay-segment.ts` 与时间窗回看转发（原本需要外部 Python 网关，单独使用时本来就不可用）。
  时移回看仍走主链路（JCE 签名 URL）。
- 内嵌引擎：原先“主服务 → 回环 HTTP → 引擎端口 → 上游”变为进程内直接调用，
  分片仍使用 Web 端 UA / Referer 请求。
- WASM 运行时由 wasmtime 换成 wasmi（解释器：无 JIT、不抢 SIGSEGV 信号、不预留大块虚拟地址、体积小得多）。
  对 keygen / ticket 的输出与原 wasmtime 实现逐字节一致（`tests/golden_wasm.txt` 黄金文件校验）。
- 数据目录必须由调用方提供（Android 上没有“可执行文件所在目录”可写）。

## 测试

```bash
cargo test      # 单元 + 端到端（init → all.m3u → channels → health → 无监听端口 → shutdown/重启）
cargo clippy --all-targets -- -D warnings
```

## 声明

本项目仅为原版 yspl 的语言迁移与形态改造，用途与授权范围同原版；取流稳定性取决于上游协议与风控。
