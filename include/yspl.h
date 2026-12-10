/* libyspl.so 的 C ABI（给 NDK / C++ / Flutter FFI / Unity 使用；Kotlin/Java 请直接用 com.yspl.Yspl）。
 *
 * 全程进程内调用，不监听任何端口。请求会阻塞调用线程直到完成，请勿在 UI 线程调用。
 * URL 形如 "yspl://local/cctv1.m3u8"，播放列表里的分片地址同样是 "yspl://local/..."，
 * 播放器侧需要把 yspl:// 请求转给 yspl_request()。
 */
#ifndef YSPL_H
#define YSPL_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct YsplResult {
    int32_t status;      /* HTTP 状态码；503 表示未初始化/已停止 */
    char *headers;       /* "Key: Value\n" 逐行拼接，NUL 结尾 */
    uint8_t *body;
    size_t body_len;
} YsplResult;

/* data_dir：可写目录（如 context.filesDir）；options_json 可为 NULL。成功返回 0，失败 -1。幂等。 */
int32_t yspl_init(const char *data_dir, const char *options_json);

/* range 可为 NULL，例如 "bytes=0-1023"。返回值必须用 yspl_result_free 释放。 */
YsplResult *yspl_request(const char *url, const char *range);
void yspl_result_free(YsplResult *r);

void yspl_shutdown(void);

#ifdef __cplusplus
}
#endif

#endif /* YSPL_H */
