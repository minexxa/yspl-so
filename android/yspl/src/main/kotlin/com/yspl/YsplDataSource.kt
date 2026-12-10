package com.yspl

import android.net.Uri
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.BaseDataSource
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.HttpDataSource
import androidx.media3.exoplayer.hls.HlsMediaSource
import androidx.media3.exoplayer.source.MediaSource
import java.io.IOException

/**
 * Media3 / ExoPlayer 的 DataSource：把 `yspl://local/...` 请求直接转给 libyspl.so，
 * 不经过任何本地 HTTP 端口。
 *
 * 每次 [open] 会阻塞加载线程直到数据取回（分片整段读入内存），这与 ExoPlayer 的加载模型相符。
 */
@UnstableApi
class YsplDataSource : BaseDataSource(/* isNetwork = */ true) {

    private var uri: Uri? = null
    private var body: ByteArray = EMPTY
    private var readPos = 0
    private var endPos = 0
    private var responseHeaders: Map<String, List<String>> = emptyMap()
    private var opened = false

    @Throws(IOException::class)
    override fun open(dataSpec: DataSpec): Long {
        uri = dataSpec.uri
        transferInitializing(dataSpec)

        val hasRange = dataSpec.position > 0 || dataSpec.length != C.LENGTH_UNSET.toLong()
        val range = if (hasRange) {
            val last = if (dataSpec.length != C.LENGTH_UNSET.toLong())
                (dataSpec.position + dataSpec.length - 1).toString() else ""
            "bytes=${dataSpec.position}-$last"
        } else null

        val resp = try {
            Yspl.request(dataSpec.uri.toString(), range)
        } catch (e: UnsatisfiedLinkError) {
            throw IOException("libyspl.so 不可用", e)
        }
        responseHeaders = resp.headers
        if (!resp.isSuccessful) {
            throw HttpDataSource.InvalidResponseCodeException(
                resp.status, null, null, responseHeaders, dataSpec, resp.body
            )
        }

        // 状态 200 且请求了 Range：上游忽略了 Range，自己跳过前面的字节
        var start = 0
        if (hasRange && resp.status == 200) {
            start = minOf(dataSpec.position, resp.body.size.toLong()).toInt()
        }
        body = resp.body
        readPos = start
        endPos = body.size
        if (dataSpec.length != C.LENGTH_UNSET.toLong()) {
            endPos = minOf(endPos.toLong(), start + dataSpec.length).toInt()
        }
        opened = true
        transferStarted(dataSpec)
        return (endPos - readPos).toLong()
    }

    override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
        if (length == 0) return 0
        val remaining = endPos - readPos
        if (remaining <= 0) return C.RESULT_END_OF_INPUT
        val n = minOf(length, remaining)
        System.arraycopy(body, readPos, buffer, offset, n)
        readPos += n
        bytesTransferred(n)
        return n
    }

    override fun getUri(): Uri? = uri

    override fun getResponseHeaders(): Map<String, List<String>> = responseHeaders

    override fun close() {
        body = EMPTY
        readPos = 0
        endPos = 0
        uri = null
        if (opened) {
            opened = false
            transferEnded()
        }
    }

    class Factory : DataSource.Factory {
        override fun createDataSource(): DataSource = YsplDataSource()
    }

    private companion object {
        val EMPTY = ByteArray(0)
    }
}

/** 直接得到某个频道的 HLS MediaSource：`player.setMediaSource(yspl.channelMediaSource("cctv1"))`。 */
@UnstableApi
fun Yspl.channelMediaSource(slug: String): MediaSource =
    mediaSourceFor(channelUrl(slug))

/** 任意 `yspl://local/...` 地址（含时移）的 HLS MediaSource。 */
@UnstableApi
fun Yspl.mediaSourceFor(url: String): MediaSource =
    HlsMediaSource.Factory(YsplDataSource.Factory())
        .createMediaSource(
            MediaItem.Builder().setUri(url).setMimeType(MimeTypes.APPLICATION_M3U8).build()
        )
