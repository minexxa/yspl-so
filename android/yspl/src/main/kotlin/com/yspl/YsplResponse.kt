package com.yspl

/**
 * 一次请求的结果（由 native 层直接构造，构造函数签名 `(I[Ljava/lang/String;[B)V` 不要改）。
 *
 * @param headerPairs 响应头，扁平的 `[k0, v0, k1, v1, ...]`
 */
class YsplResponse(
    @JvmField val status: Int,
    private val headerPairs: Array<String>,
    @JvmField val body: ByteArray,
) {
    /** 响应头；同名多值按顺序合并到同一个 key 下（key 保持原始大小写）。 */
    val headers: Map<String, List<String>> by lazy {
        val m = LinkedHashMap<String, MutableList<String>>()
        var i = 0
        while (i + 1 < headerPairs.size) {
            m.getOrPut(headerPairs[i]) { mutableListOf() }.add(headerPairs[i + 1])
            i += 2
        }
        m
    }

    fun header(name: String): String? =
        headers.entries.firstOrNull { it.key.equals(name, ignoreCase = true) }?.value?.firstOrNull()

    val isSuccessful: Boolean get() = status in 200..299

    fun bodyAsString(): String = String(body, Charsets.UTF_8)
}
