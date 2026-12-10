//! 进程内网关 API（取代原 axum HTTP 服务）。
//!
//! 原先由 axum 监听端口处理的所有路由，现在改为 [`Gateway::request`] 的函数调用：
//! 传入形如 `yspl://local/cctv1.m3u8` 的 URL（以及可选 Range），返回状态码 / 响应头 / 响应体。
//! 播放列表里改写出来的分片地址同样是 `yspl://local/...`，因此播放器只需要一个
//! 自定义 DataSource 把 `yspl://` 请求转给本库即可，全程不占用任何本地端口。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::constants::*;
use crate::error::YsptpError;
use crate::hls;
use crate::identity::playback_request_headers;
use crate::state::{AppState, Config, SharedChannel};
use crate::util::{header_value_clean, log, mono_now, now_f64};

/// 播放列表内 URL 的统一前缀。
pub const ORIGIN: &str = "yspl://local";

/// 一次请求的结果（等价于 HTTP 响应）。
#[derive(Debug, Clone, Default)]
pub struct ApiResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

fn send(code: u16, body: Vec<u8>, ctype: &str, extra: &[(String, String)]) -> ApiResponse {
    let mut headers = vec![
        ("Content-Type".to_string(), ctype.to_string()),
        ("Content-Length".to_string(), body.len().to_string()),
        ("Cache-Control".to_string(), "no-cache, no-store, max-age=0".to_string()),
    ];
    for (k, v) in extra {
        headers.push((k.clone(), header_value_clean(v)));
    }
    ApiResponse { status: code, headers, body }
}

fn text_response(code: u16, s: &str) -> ApiResponse {
    send(code, s.as_bytes().to_vec(), "text/plain; charset=utf-8", &[])
}

fn match_channel_path(path: &str) -> Option<String> {
    let slug = path.strip_prefix('/')?.strip_suffix(".m3u8")?;
    if slug.is_empty() || !slug.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    Some(slug.to_string())
}

/// 把 `yspl://local/xxx?query`（或直接 `/xxx?query`）拆成 `(path, query)`。
fn split_url(url: &str) -> (String, String) {
    let rest = match url.find("://") {
        Some(i) => {
            let after = &url[i + 3..];
            match after.find('/') {
                Some(p) => &after[p..],
                None => "/",
            }
        }
        None => url,
    };
    let rest = if rest.starts_with('/') { rest.to_string() } else { format!("/{rest}") };
    match rest.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (rest, String::new()),
    }
}

/// 网关：持有全部运行状态。通过 [`Gateway::start`] 创建，进程内只需要一个。
pub struct Gateway {
    app: Arc<AppState>,
    handle: tokio::runtime::Handle,
    /// 运行时所有权；`stop()` / Drop 时取出并 `shutdown_background()`，不阻塞等待后台任务。
    rt: parking_lot::Mutex<Option<tokio::runtime::Runtime>>,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Gateway {
    /// 启动：建立 tokio 运行时、加载/生成设备身份、启动后台协议初始化。
    pub fn start(cfg: Config) -> Result<Arc<Gateway>, String> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("yspl-rt")
            .enable_all()
            .build()
            .map_err(|e| format!("tokio runtime 创建失败: {e}"))?;
        let app = Arc::new(AppState::new(cfg.clone()));

        let data_dir = app.data_dir.clone();
        if !data_dir.exists() {
            let _ = std::fs::create_dir_all(&data_dir);
        }
        let test_file = data_dir.join(format!(".perm_test_{}", std::process::id()));
        match std::fs::write(&test_file, b"ok") {
            Ok(()) => {
                let _ = std::fs::remove_file(&test_file);
                log(format!("[系统] 持久化存储目录: {} (读写权限正常)", data_dir.display()), 0.0);
            }
            Err(e) => {
                log(format!("[系统] 警告: 持久化目录 {} 写入受限 ({e})，状态将保持内存模式", data_dir.display()), 0.0);
            }
        }

        let (_, jce_from_disk) = crate::jce_identity::init_jce_identity(&data_dir);
        log(
            format!(
                "[系统] JCE 1080p 身份就绪: iOS 50001 ({}, 窗口复用 14m)",
                if jce_from_disk { "已加载持久化状态" } else { "已生成新设备状态" }
            ),
            0.0,
        );
        log(format!(
            "[系统] 高码率模式: {}",
            if cfg.no_4k {
                "已禁用 (no_4k)，全频道走 1080p JCE/bkliveinfo".to_string()
            } else if cfg.only_4k || crate::constants::env_only_4k() {
                "仅 4K/8K 频道走设备协议 (其余走 1080p JCE/bkliveinfo)".to_string()
            } else {
                format!("全部 {} 个高码率频道走单设备并发池", app.active_backend.len())
            }
        ), 0.0);

        let resolver = {
            // Resolver::new / start_background 内部会 tokio::spawn，需要在运行时上下文内调用
            let _guard = rt.enter();
            let resolver = crate::resolver::Resolver::new(app.clone()).map_err(|e| e.to_string())?;
            *app.resolver.write() = Some(resolver.clone());
            if !cfg.no_4k {
                resolver.start_background();
            }
            resolver
        };
        let _ = resolver;
        if !cfg.no_engine {
            rt.spawn_blocking(crate::web_engine::prewarm);
        }
        log(format!(
            "ysp-live {} 就绪: {} 个独立频道 (央视 {} 路, 卫视 {} 路)；进程内模式，未监听任何端口",
            VERSION,
            app.directory.count(),
            app.directory.count_cctv(),
            app.directory.count_weishi()
        ), 0.0);
        let handle = rt.handle().clone();
        Ok(Arc::new(Gateway { app, handle, rt: parking_lot::Mutex::new(Some(rt)) }))
    }

    /// 停止后台任务；之后所有请求返回 503。运行时随 `Gateway` 一起释放。
    pub fn stop(&self) {
        if self.app.stopped.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        if let Some(rt) = self.rt.lock().take() {
            rt.shutdown_background();
        }
        log("[系统] 网关已停止", 0.0);
    }

    pub fn app(&self) -> &Arc<AppState> {
        &self.app
    }

    /// 同步请求（阻塞调用线程，请勿在主线程调用）。
    ///
    /// `url` 形如 `yspl://local/cctv1.m3u8`；`range` 为可选的 HTTP Range 头（仅对分片有意义）。
    pub fn request(&self, url: &str, range: Option<&str>) -> ApiResponse {
        if self.app.is_stopped() {
            return text_response(503, "gateway stopped\n");
        }
        let app = self.app.clone();
        let url = url.to_string();
        let range = range.map(|s| s.to_string());
        // 在运行时线程上执行并 join，运行时内部 panic 只会得到 500，不会跨 FFI 传播。
        let task = self.handle.spawn(async move { handle(app, &url, range).await });
        match self.handle.block_on(task) {
            Ok(r) => r,
            Err(e) => text_response(500, &format!("internal error: {e}\n")),
        }
    }

    /// 频道列表 JSON：`[{slug,name,group,logo,tvg_id,timeshift,url}]`。
    pub fn channels_json(&self) -> String {
        let list: Vec<serde_json::Value> = self
            .app
            .directory
            .unique_channels()
            .into_iter()
            .map(|m| {
                serde_json::json!({
                    "slug": m.slug,
                    "name": m.name,
                    "group": m.group,
                    "logo": m.logo,
                    "tvg_id": m.tvg_id,
                    "timeshift": crate::channels::supports_timeshift(&m.slug),
                    "url": format!("{ORIGIN}/{}.m3u8", m.slug),
                })
            })
            .collect();
        serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string())
    }
}

async fn handle(app: Arc<AppState>, url: &str, range: Option<String>) -> ApiResponse {
    let (path, query) = split_url(url);
    let full_path = if query.is_empty() { path.clone() } else { format!("{path}?{query}") };

    if path == "/" || path == "/index.html" {
        return text_response(200, "yspl in-process gateway (no network listener)\n");
    }
    if path == "/health" {
        return health_response(&app);
    }
    if path == "/all.m3u" {
        let qs: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let only_4k = matches!(qs.get("k4").map(|s| s.to_lowercase()).as_deref(), Some("1" | "true" | "yes"));
        let body = hls::build_all_m3u(&app, ORIGIN, qs.get("group").map(|s| s.as_str()), only_4k);
        return send(200, body.into_bytes(), "application/vnd.apple.mpegurl", &[]);
    }
    if path == "/diag" {
        return diag_response(&app);
    }
    if path == "/proxy.ts" || path == "/proxy" {
        return proxy_ts(&app, range, &full_path).await;
    }
    if path == "/engine_proxy" {
        return engine_proxy(&app, &query).await;
    }
    if let Some(raw_slug) = match_channel_path(&path) {
        return channel_playlist(&app, ORIGIN, &raw_slug, &query).await;
    }
    text_response(404, "not found\n")
}

fn health_response(app: &AppState) -> ApiResponse {
    let now = now_f64();
    let (sess_valid, heartbeat_count, guid, active_slots) = {
        let r = app.resolver.read();
        if let Some(r) = r.as_ref() {
            let st = r.state.lock();
            let slots = st.sessions.values().filter(|s| r.session_fresh(s.lock().created_at)).count();
            let sess = st.sessions.get(&0).cloned();
            drop(st);
            if let Some(s) = sess {
                let s = s.lock();
                (r.session_fresh(s.created_at), s.heartbeat_count, s.cloud_guid.clone(), slots)
            } else {
                (false, 0, String::new(), slots)
            }
        } else {
            (false, 0, String::new(), 0)
        }
    };
    // Python 20261125：新增 jce 段（协议标识 / 活跃窗口缓存数 / 门控统计）
    let (gate_in_flight, gate_waiting, gate_cooldown_ms) = crate::jce_gate::global_jce_gate().stats();
    let jce_cached = app
        .channel_map
        .read()
        .values()
        .filter(|c| {
            let g = c.lock();
            !g.jce_m3u8_url.is_empty() && now_f64() < g.jce_url_hard_expire
        })
        .count();
    let health = serde_json::json!({
        "ok": true,
        "version": VERSION,
        "jce": {
            "protocol": "ios-50001",
            "cached_live_windows": jce_cached,
            "in_flight": gate_in_flight,
            "waiting": gate_waiting,
            "cooldown_rem_ms": gate_cooldown_ms,
        },
        "uptime_sec": (now - app.server_start_time) as i64,
        "engine": {
            "ready": app.ready(),
            "active_device_slots": active_slots,
            "session_valid": sess_valid,
            "heartbeat_count": heartbeat_count,
            "guid": guid,
        },
        "channels": app.directory.count(),
        "ts_cache": app.ts_cache.stats(),
        "routes": ["/", "/all.m3u", "/diag", "/health", "/<channel>.m3u8", "/proxy.ts"],
    });
    let body = serde_json::to_string_pretty(&health).unwrap_or_default();
    send(200, format!("{body}\n").into_bytes(), "application/json; charset=utf-8", &[])
}

fn diag_response(app: &AppState) -> ApiResponse {
    let now = now_f64();
    let mut info = vec![
        "====================================================".to_string(),
        format!("ysp-live {VERSION} 诊断报告 (运行时间: {}s)", (now - app.server_start_time) as i64),
        "====================================================".to_string(),
    ];
    let engine_status = if app.ready() { "就绪" } else { "未就绪(1080p自动回退)" };
    let (valid, occupied, hb, guid, hb_err) = {
        let r = app.resolver.read();
        if let Some(r) = r.as_ref() {
            if let Some(sess) = r.state.lock().sessions.get(&0).cloned() {
                r.evict_idle_links(&sess, LINK_IDLE_TIMEOUT);
                let s = sess.lock();
                (r.session_fresh(s.created_at), s.linked_channels.len(), s.heartbeat_count,
                 s.cloud_guid.clone(), s.last_heartbeat_error.clone())
            } else {
                (false, 0, 0, String::new(), String::new())
            }
        } else {
            (false, 0, 0, String::new(), String::new())
        }
    };
    let cfg_links = app.args.links_per_device;
    info.push(format!("单设备并发池状态: {engine_status}"));
    info.push(format!(
        "高码率设备状态 ({} 路共用): {}, 占用={}/{}, 心跳={}, GUID={}",
        app.active_backend.len(), if valid { "有效" } else { "未就绪" }, occupied, cfg_links, hb,
        if guid.is_empty() { "无" } else { &guid }
    ));
    if !hb_err.is_empty() {
        info.push(format!("Slot 0 心跳日志: {hb_err}"));
    }
    // Python 20261125：JCE 1080p 通道状态行
    let (gate_in_flight, gate_waiting, gate_cooldown_ms) = crate::jce_gate::global_jce_gate().stats();
    let jce_cached = app
        .channel_map
        .read()
        .values()
        .filter(|c| {
            let g = c.lock();
            !g.jce_m3u8_url.is_empty() && now_f64() < g.jce_url_hard_expire
        })
        .count();
    info.push(format!(
        "JCE 1080p 通道: 协议=iOS-50001, 活跃窗口缓存={jce_cached}路, 排队={gate_waiting}, 冷却剩余={gate_cooldown_ms}ms, 在飞={gate_in_flight}"
    ));
    let c = app.ts_cache.stats();
    info.push(format!(
        "分片内存缓存: 条目={}, 占用={}MB, 命中率={} (命中:{}/未中:{})",
        c["count"], c["size_mb"], c["hit_rate"], c["hits"], c["misses"]
    ));
    info.push("--- 频道状态列表 ---".to_string());
    for meta in app.directory.unique_channels() {
        let (age, mode, err) = {
            let ch = app.get_or_create_channel(&meta.slug);
            if let Some(ch) = ch {
                let c = ch.lock();
                let age = if c.last_ok > 0.0 {
                    format!("{}s前", (now - c.last_ok) as i64)
                } else {
                    "从未拉取".to_string()
                };
                // Python 20261125：来源优先用 timeline.source
                let mode = if app.active_backend.contains(&meta.slug) {
                    match c.timeline.source.clone() {
                        Some(s) if s == "device" => "4K/高码率".to_string(),
                        Some(s) => s,
                        None => {
                            if c.last_ok > 0.0 { c.mode.clone() } else { "idle".to_string() }
                        }
                    }
                } else if c.last_ok > 0.0 {
                    c.mode.clone()
                } else {
                    "idle".to_string()
                };
                (age, mode, c.last_error.clone())
            } else {
                ("从未拉取".to_string(), "idle".to_string(), String::new())
            }
        };
        let mut cooldown = String::new();
        let r = app.resolver.read();
        if let Some(r) = r.as_ref() {
            if r.is_channel_in_cooldown(&meta.slug) {
                if let Some((failed_at, _, cnt)) = r.get_channel_failure_info(&meta.slug) {
                    let cd = crate::resolver::Resolver::cooldown_seconds(cnt);
                    let rem = (cd - (now - failed_at)).max(0.0) as i64;
                    cooldown = format!(" [高码冷却剩{rem}s]");
                }
            }
        }
        info.push(format!(
            "{} ({}) 模式={}{} 上次刷新={} 错误={}",
            meta.slug, meta.name, mode, cooldown, age, if err.is_empty() { "无" } else { &err }
        ));
    }
    let logs = crate::util::recent_logs(30);
    if !logs.is_empty() {
        info.push("--- 最近运行事件 (最新 30 条) ---".to_string());
        info.extend(logs);
    }
    text_response(200, &format!("{}\n", info.join("\n")))
}

async fn proxy_ts(app: &Arc<AppState>, range_header: Option<String>, full_path: &str) -> ApiResponse {
    let Some(token) = hls::proxy_ts_token(full_path) else {
        return text_response(400, "missing proxy ts token\n");
    };
    let real_url = match hls::decode_proxy_ts_url(&token) {
        Ok(u) => u,
        Err(e) => return text_response(400, &format!("{e}\n")),
    };
    if range_header.is_none() {
        if let Some((data, headers)) = app.ts_cache.get(&real_url) {
            let mut out: Vec<(String, String)> = headers
                .into_iter()
                .filter(|(k, _)| !k.eq_ignore_ascii_case("content-length"))
                .collect();
            out.push(("Content-Length".into(), data.len().to_string()));
            out.push(("X-Cache".into(), "HIT-RAM".into()));
            return ApiResponse { status: 200, headers: out, body: data };
        }
    }
    let playback_headers = {
        let r = app.resolver.read();
        match r.as_ref() {
            Some(r) => match r.playback_headers_for_ts_url(&real_url) {
                Ok(h) => h,
                Err(e) => return text_response(500, &format!("{e}\n")),
            },
            None => HashMap::new(),
        }
    };
    let parsed = match url::Url::parse(&real_url) {
        Ok(u) => u,
        Err(_) => return text_response(400, "invalid ts host\n"),
    };
    let host = parsed.host_str().unwrap_or("").to_string();
    if host.is_empty() {
        return text_response(400, "invalid ts host\n");
    }
    let host_header_val = match parsed.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.clone(),
    };
    let mut extra_pairs: Vec<(String, String)> = Vec::new();
    if let Some(r) = &range_header {
        extra_pairs.push(("Range".into(), header_value_clean(r)));
    }
    let mut headers = playback_request_headers(&playback_headers, Some(&extra_pairs));
    headers.push(("Host".into(), host_header_val));
    let raw = hls::client().raw_client();
    let response = raw
        .get(&real_url)
        .headers(to_header_map(&headers))
        .timeout(Duration::from_secs(30))
        .send()
        .await;
    let resp = match response {
        Ok(r) => r,
        Err(e) => return text_response(502, &format!("Upstream CDN error: {e}\n")),
    };
    let status = resp.status().as_u16();
    let pass: Vec<(String, String)> = resp
        .headers()
        .iter()
        .filter(|(k, _)| {
            matches!(k.as_str(), "content-type" | "content-range" | "accept-ranges" | "content-length" | "location")
        })
        .filter_map(|(k, v)| v.to_str().ok().map(|s| (k.to_string(), s.to_string())))
        .collect();
    let expected_len = pass.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok());
    let is_oversized = expected_len.map(|n| n > TS_MAX_BYTES).unwrap_or(false);
    let body_bytes = resp.bytes().await.map(|b| b.to_vec()).unwrap_or_default();
    if status == 200 && range_header.is_none() && !is_oversized && !body_bytes.is_empty()
        && expected_len.map(|n| n == body_bytes.len()).unwrap_or(true) && body_bytes.len() <= TS_MAX_BYTES {
            app.ts_cache.set(&real_url, body_bytes.clone(), pass.clone());
        }
    let mut out: Vec<(String, String)> = pass
        .into_iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("content-length"))
        .collect();
    out.push(("Content-Length".into(), body_bytes.len().to_string()));
    out.push(("X-Cache".into(), "MISS-UPSTREAM".into()));
    ApiResponse { status, headers: out, body: body_bytes }
}

fn to_header_map(headers: &[(String, String)]) -> reqwest::header::HeaderMap {
    let mut map = reqwest::header::HeaderMap::new();
    for (k, v) in headers {
        if let (Ok(n), Ok(val)) = (
            k.parse::<reqwest::header::HeaderName>(),
            reqwest::header::HeaderValue::from_str(v),
        ) {
            map.insert(n, val);
        }
    }
    map
}

/// 内嵌引擎分片（原 `/engine_proxy` → 引擎 `/segment` 两跳，现为进程内单跳）。
async fn engine_proxy(app: &Arc<AppState>, query: &str) -> ApiResponse {
    let qs: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let target = qs.get("url").cloned().unwrap_or_default();
    if target.is_empty() {
        return text_response(400, "missing url\n");
    }
    if !hls::is_safe_engine_proxy_url(app, &target) {
        return text_response(403, "forbidden url\n");
    }
    match crate::web_engine::fetch_segment(&target).await {
        Ok((status, ctype, body)) => {
            if body.len() > TS_MAX_BYTES {
                return text_response(502, "upstream segment too large\n");
            }
            send(status, body, &ctype, &[])
        }
        Err((code, msg)) => text_response(code, &format!("{msg}\n")),
    }
}

/// RAII 客户端注册（对齐 Python `ch.register_client` / `unregister_client`）：
/// handler future 因客户端断开被 drop 时自动注销。
struct LiveClientGuard {
    ch: SharedChannel,
}

impl Drop for LiveClientGuard {
    fn drop(&mut self) {
        self.ch.lock().unregister_client();
    }
}

/// 单次直播播放列表发送请求参数。
struct LiveSend<'a> {
    origin: &'a str,
    source: &'a str,
    playlist: String,
    started: f64,
    cached: bool,
}

/// 对齐 Python `Handler.send_live_playlist`：
/// 高码率频道经 LiveTimeline 发布（跨源时间轴连续性），带 X-YSP-Source / X-SWR 头。
fn send_live_playlist(app: &AppState, ch: &SharedChannel, req: LiveSend<'_>) -> ApiResponse {
    let mut source_out = req.source.to_string();
    let mut playlist_out = req.playlist;
    let slug = { ch.lock().slug.clone() };
    if app.active_backend.contains(&slug) {
        let (src, pl, upgraded) = {
            let mut c = ch.lock();
            let previous = c.timeline.source.clone();
            let out = c.timeline.publish(req.source, &playlist_out, req.started, req.origin);
            let upgraded = matches!(previous.as_deref(), Some("jce" | "bk" | "engine"))
                && out.source == "device";
            (out.source, out.playlist, upgraded)
        };
        source_out = src;
        playlist_out = pl;
        if upgraded {
            log(format!("[{slug}] 直播播放列表已自动切换到高码率"), 2.0);
        }
    }
    let mut extra: Vec<(String, String)> = Vec::new();
    if req.cached {
        extra.push(("X-SWR".into(), "HIT".into()));
    }
    extra.push(("X-YSP-Source".into(), source_out));
    send(
        200,
        playlist_out.into_bytes(),
        "application/vnd.apple.mpegurl",
        &extra,
    )
}

async fn channel_playlist(
    app: &Arc<AppState>,
    origin: &str,
    raw_slug: &str,
    query: &str,
) -> ApiResponse {
    let canonical = crate::channels::canonical(raw_slug);
    let Some(ch) = app.get_or_create_channel(&canonical) else {
        return text_response(404, "未知频道\n");
    };
    // 对齐 Python：live_request_started（单调时钟，用于 timeline 乱序保护）
    let live_request_started = mono_now();

    // ---- 时移回看：走签名 URL 缓存 + CDN 回退 + 门控取消 ----
    if let Some((start, end)) = hls::parse_catchup_query(query) {
        if crate::channels::supports_timeshift(&canonical) {
            match hls::fetch_jce_catchup_playlist(&ch, start, end).await {
                Ok(pl) => return send(200, pl.into_bytes(), "application/vnd.apple.mpegurl", &[]),
                Err(e) if e.is_jce_disconnected() => return text_response(200, ""),
                Err(e) => log(format!("[{canonical}] 时移获取失败: {e}，回退直播"), 10.0),
            }
        }
    }

    // ---- 高码率 device 路径（Python 20261125：删除单客户端高码率锁）----
    let resolver = app.resolver.read().clone();
    if app.active_backend.contains(&canonical) && app.ready() {
        if let Some(r) = &resolver {
            if !r.is_channel_in_cooldown(&canonical) {
                match r.fetch_channel_playlist(&canonical, origin).await {
                    Ok(Some(pl))
                        if pl.contains("#EXTM3U")
                            && (pl.contains("#EXTINF:") || pl.contains("#EXT-X-STREAM-INF:")) =>
                    {
                        return send_live_playlist(app, &ch, LiveSend { origin, source: "device", playlist: pl, started: live_request_started, cached: false });
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => {}
                    Err(e) => {
                        record_high_failure(r, &canonical, &e);
                    }
                }
            }
        }
    }

    // ---- 缓存路径：5s 内且刷新线程存活且最近成功 → SWR HIT ----
    let now_ts = now_f64();
    ch.lock().last_access = now_ts;
    let (cached_pl, cached_source, cached_age, refresh_thread_alive, refresh_recent) = {
        let c = ch.lock();
        let recent = c.last_ok > 0.0 && now_ts - c.last_ok <= 10.0f64.max(REFRESH_INTERVAL * 2.5);
        (
            c.last_built_playlist.clone(),
            c.last_built_source.clone(),
            now_ts - c.last_built_time,
            c.thread_alive,
            recent,
        )
    };
    if !cached_pl.is_empty() && cached_age < 5.0 && refresh_thread_alive && refresh_recent
        && cached_pl.contains("#EXTM3U")
    {
        return send_live_playlist(app, &ch, LiveSend { origin, source: &cached_source, playlist: cached_pl, started: live_request_started, cached: true });
    }

    // ---- 注册客户端 + 前台刷新 ----
    {
        ch.lock().register_client();
    }
    let _client_guard = LiveClientGuard { ch: ch.clone() };
    hls::ensure_channel(app, &ch).await;
    let _ = hls::build_playlist(&ch, true);
    let (source, pl) = {
        let c = ch.lock();
        (c.last_built_source.clone(), c.last_built_playlist.clone())
    };
    if pl.contains("#EXTM3U") {
        return send_live_playlist(app, &ch, LiveSend { origin, source: &source, playlist: pl, started: live_request_started, cached: false });
    }
    // （客户端断开时 handler future 已被 drop，无需显式探测，等价于 Python 的
    //  _is_socket_closed 检查。）

    // ---- engine 兜底 ----
    if let Some(upstream_pl) = hls::fetch_upstream_engine_playlist(app, &canonical, origin).await {
        if upstream_pl.contains("#EXTM3U") {
            return send_live_playlist(app, &ch, LiveSend { origin, source: "engine", playlist: upstream_pl, started: live_request_started, cached: false });
        }
    }
    let (name, err) = {
        let c = ch.lock();
        (c.name.clone(), c.last_error.clone())
    };
    text_response(503, &format!("频道 {name} 暂无数据 ({}), 请稍后重试\n", if err.is_empty() { "拉取中" } else { &err }))
}

fn record_high_failure(r: &Arc<crate::resolver::Resolver>, canonical: &str, e: &YsptpError) {
    {
        let mut st = r.state.lock();
        st.cache.remove(canonical);
        st.playlist_cache.remove(canonical);
        let cnt = st.channel_failures.get(canonical).map(|x| x.2 + 1).unwrap_or(1);
        st.channel_failures.insert(canonical.to_string(), (now_f64(), e.message().to_string(), cnt));
    }
    let fail_cnt = r.get_channel_failure_info(canonical).map(|x| x.2).unwrap_or(1);
    let cd_sec = crate::resolver::Resolver::cooldown_seconds(fail_cnt) as i64;
    log(format!(
        "[{canonical}] 高码率播放暂时受限 ({})，平滑回退 1080p (冷却 {cd_sec}s)",
        e.message().trim()
    ), 5.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app() -> Arc<AppState> {
        let cfg = Config {
            data_dir: std::env::temp_dir().join("yspl-test").to_string_lossy().into_owned(),
            no_4k: true,
            no_engine: true,
            ..Config::default()
        };
        Arc::new(AppState::new(cfg))
    }

    #[test]
    fn split_url_variants() {
        assert_eq!(split_url("yspl://local/cctv1.m3u8"), ("/cctv1.m3u8".into(), String::new()));
        assert_eq!(
            split_url("yspl://local/cctv1.m3u8?playseek=1-2"),
            ("/cctv1.m3u8".into(), "playseek=1-2".into())
        );
        assert_eq!(split_url("yspl://local"), ("/".into(), String::new()));
        assert_eq!(split_url("/proxy.ts?=abc"), ("/proxy.ts".into(), "=abc".into()));
        assert_eq!(split_url("health"), ("/health".into(), String::new()));
    }

    #[test]
    fn channel_path_matching() {
        assert_eq!(match_channel_path("/cctv1.m3u8").as_deref(), Some("cctv1"));
        assert!(match_channel_path("/../etc.m3u8").is_none());
        assert!(match_channel_path("/.m3u8").is_none());
        assert!(match_channel_path("/a/b.m3u8").is_none());
    }

    #[tokio::test]
    async fn all_m3u_uses_in_process_scheme() {
        let app = test_app();
        let r = handle(app.clone(), "yspl://local/all.m3u", None).await;
        assert_eq!(r.status, 200);
        let body = String::from_utf8(r.body).unwrap();
        assert!(body.starts_with("#EXTM3U"));
        assert!(body.contains("\nyspl://local/cctv1.m3u8\n"), "频道地址应为 yspl://local/...");
        assert!(!body.contains("http://127.0.0.1") && !body.contains("http://localhost"));
    }

    #[tokio::test]
    async fn unknown_and_bad_routes() {
        let app = test_app();
        assert_eq!(handle(app.clone(), "yspl://local/nope.txt", None).await.status, 404);
        assert_eq!(handle(app.clone(), "yspl://local/proxy.ts", None).await.status, 400);
        assert_eq!(handle(app.clone(), "yspl://local/engine_proxy", None).await.status, 400);
        // 非白名单域名一律拒绝，不发起任何网络请求
        let r = handle(app, "yspl://local/engine_proxy?url=https%3A%2F%2Fexample.com%2Fa.ts", None).await;
        assert_eq!(r.status, 403);
    }

    #[tokio::test]
    async fn health_is_json() {
        let r = handle(test_app(), "yspl://local/health", None).await;
        assert_eq!(r.status, 200);
        let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(v["ok"], true);
    }
}
