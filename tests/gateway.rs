//! 端到端：通过公开的 init/request 接口走完整的进程内路径，并确认进程没有监听任何 TCP 端口。

use yspl::jni_api;

#[test]
fn in_process_gateway_roundtrip_and_no_listener() {
    let dir = std::env::temp_dir().join(format!("yspl-it-{}", std::process::id()));
    // no_4k + no_engine：不启动任何后台网络任务，测试可离线运行
    jni_api::init(dir.to_str().unwrap(), r#"{"no_4k":true,"no_engine":true,"cache_mb":8}"#)
        .expect("init");
    // 幂等
    jni_api::init(dir.to_str().unwrap(), "").expect("re-init");

    let r = jni_api::request("yspl://local/all.m3u", None);
    assert_eq!(r.status, 200);
    let m3u = String::from_utf8(r.body).unwrap();
    assert!(m3u.contains("yspl://local/cctv1.m3u8"));

    let channels: serde_json::Value = serde_json::from_str(&jni_api::channels_json()).unwrap();
    let arr = channels.as_array().unwrap();
    assert!(arr.len() >= 60, "频道数 {}", arr.len());
    assert!(arr.iter().any(|c| c["slug"] == "cctv1" && c["url"] == "yspl://local/cctv1.m3u8"));

    let h = jni_api::request("yspl://local/health", None);
    assert_eq!(h.status, 200);

    #[cfg(target_os = "linux")]
    assert_no_listening_sockets();

    jni_api::shutdown();
    assert_eq!(jni_api::request("yspl://local/health", None).status, 503);
    // 停止后可重新初始化
    jni_api::init(dir.to_str().unwrap(), r#"{"no_4k":true,"no_engine":true}"#).expect("restart");
    assert_eq!(jni_api::request("yspl://local/health", None).status, 200);
    jni_api::shutdown();
}

/// 本进程持有的 socket inode 与系统 LISTEN 状态的 TCP socket 取交集，应为空。
#[cfg(target_os = "linux")]
fn assert_no_listening_sockets() {
    use std::collections::HashSet;
    let mut mine = HashSet::new();
    for e in std::fs::read_dir("/proc/self/fd").unwrap().flatten() {
        if let Ok(t) = std::fs::read_link(e.path()) {
            let t = t.to_string_lossy().into_owned();
            if let Some(i) = t.strip_prefix("socket:[").and_then(|s| s.strip_suffix(']')) {
                mine.insert(i.to_string());
            }
        }
    }
    for f in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        for line in text.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() > 9 && cols[3] == "0A" {
                assert!(!mine.contains(cols[9]), "进程监听了端口: {line}");
            }
        }
    }
}
