package com.yspl

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/** 初始化选项，字段与 Rust 侧 `Config` 一一对应。 */
data class YsplOptions(
    /** 分片内存缓存上限（MB）。手机建议 32~64。 */
    val cacheMb: Int = 48,
    /** 禁用高码率设备协议，全频道走 1080p。 */
    val no4k: Boolean = false,
    /** 仅 4K/8K 频道走设备协议。 */
    val only4k: Boolean = false,
    val linksPerDevice: Int = 6,
    val zapDebounce: Double = 10.0,
    /** 控制面请求超时（秒）。 */
    val timeout: Double = 10.0,
    /** 关闭内嵌 Web WASM 引擎兜底（省内存/CPU）。 */
    val noEngine: Boolean = false,
) {
    internal fun toJson(): String = JSONObject()
        .put("cache_mb", cacheMb)
        .put("no_4k", no4k)
        .put("only_4k", only4k)
        .put("links_per_device", linksPerDevice)
        .put("zap_debounce", zapDebounce)
        .put("timeout", timeout)
        .put("no_engine", noEngine)
        .toString()
}

data class YsplChannel(
    val slug: String,
    val name: String,
    val group: String,
    val logo: String,
    val tvgId: String,
    val timeshift: Boolean,
    /** 可直接交给播放器的地址，如 `yspl://local/cctv1.m3u8`。 */
    val url: String,
)

/**
 * libyspl.so 的 Kotlin 入口。全部为进程内调用，不监听端口。
 *
 * 注意：[request] 会阻塞调用线程，不要在主线程调用（ExoPlayer 的加载线程里调用是 OK 的）。
 */
object Yspl {
    /** 播放列表内所有 URL 的统一前缀；播放器需把此 scheme 交给 [YsplDataSource]。 */
    const val ORIGIN = "yspl://local"
    const val SCHEME = "yspl"

    init {
        System.loadLibrary("yspl")
    }

    // ---- JNI：函数名固定，勿改（对应 Rust 侧 Java_com_yspl_Yspl_*） ----
    @JvmStatic external fun nativeInit(dataDir: String, optionsJson: String): String
    @JvmStatic external fun nativeRequest(url: String, range: String?): YsplResponse?
    @JvmStatic external fun nativeChannels(): String
    @JvmStatic external fun nativeShutdown()

    /**
     * 初始化（幂等）。设备身份等状态保存在 `filesDir/yspl`，请勿清除，否则会重新生成设备。
     * 初始化本身很快；高码率协议的握手在后台进行，期间先走 1080p。
     *
     * @throws IllegalStateException 初始化失败
     */
    @JvmStatic
    @JvmOverloads
    fun init(context: Context, options: YsplOptions = YsplOptions()) {
        val dir = File(context.applicationContext.filesDir, "yspl").apply { mkdirs() }
        val err = nativeInit(dir.absolutePath, options.toJson())
        check(err.isEmpty()) { "yspl init failed: $err" }
    }

    /** 同步请求；`url` 形如 `yspl://local/cctv1.m3u8`。 */
    @JvmStatic
    @JvmOverloads
    fun request(url: String, range: String? = null): YsplResponse =
        nativeRequest(url, range)
            ?: YsplResponse(500, arrayOf("Content-Type", "text/plain"), ByteArray(0))

    /** 频道列表。 */
    @JvmStatic
    fun channels(): List<YsplChannel> {
        val arr = JSONArray(nativeChannels())
        return List(arr.length()) { i ->
            val o = arr.getJSONObject(i)
            YsplChannel(
                slug = o.getString("slug"),
                name = o.getString("name"),
                group = o.optString("group"),
                logo = o.optString("logo"),
                tvgId = o.optString("tvg_id"),
                timeshift = o.optBoolean("timeshift"),
                url = o.getString("url"),
            )
        }
    }

    /** 某个频道的播放地址。 */
    @JvmStatic
    fun channelUrl(slug: String): String = "$ORIGIN/$slug.m3u8"

    /** 时移回看地址（仅部分频道支持，见 [YsplChannel.timeshift]）；时间格式 `yyyyMMddHHmmss`（北京时间）。 */
    @JvmStatic
    fun catchupUrl(slug: String, start: String, end: String): String =
        "$ORIGIN/$slug.m3u8?playseek=$start-$end"

    /** 完整 M3U 文本（给需要自己解析 M3U 的场景）。 */
    @JvmStatic
    fun allM3u(group: String? = null, only4k: Boolean = false): String {
        val q = buildList {
            if (group != null) add("group=" + java.net.URLEncoder.encode(group, "UTF-8"))
            if (only4k) add("k4=1")
        }.joinToString("&")
        return request("$ORIGIN/all.m3u" + if (q.isEmpty()) "" else "?$q").bodyAsString()
    }

    /** 诊断文本（含最近运行事件），排查问题时展示/上传。 */
    @JvmStatic
    fun diag(): String = request("$ORIGIN/diag").bodyAsString()

    @JvmStatic
    fun health(): String = request("$ORIGIN/health").bodyAsString()

    /** 停止后台任务。之后可再次 [init]。通常不需要调用。 */
    @JvmStatic
    fun shutdown() = nativeShutdown()
}
