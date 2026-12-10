//! 对外接口：JNI（Kotlin/Java）与 C ABI（NDK / FFI）。
//!
//! JNI 入口对应 Kotlin 类 `com.yspl.Yspl` 与 `com.yspl.YsplResponse`（见 `android/` 目录）。
//! 若要换包名，同时修改 Kotlin 类所在包，并把本文件里的 `Java_com_yspl_Yspl_` 前缀和
//! `RESPONSE_CLASS` 常量改成对应的包名（`.` → `_` / `/`）。

use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use jni::objects::{JClass, JObject, JString, JValue};
use jni::sys::{jobject, jstring};
use jni::JNIEnv;
use parking_lot::Mutex;

use crate::api::{ApiResponse, Gateway};
use crate::state::Config;

const RESPONSE_CLASS: &str = "com/yspl/YsplResponse";

static GATEWAY: Mutex<Option<Arc<Gateway>>> = Mutex::new(None);

/// 初始化（幂等）：已初始化则直接返回成功。成功返回空串，失败返回错误信息。
pub fn init(data_dir: &str, options_json: &str) -> Result<(), String> {
    let mut g = GATEWAY.lock();
    if g.is_some() {
        return Ok(());
    }
    let mut cfg: Config = if options_json.trim().is_empty() {
        Config::default()
    } else {
        serde_json::from_str(options_json).map_err(|e| format!("options JSON 解析失败: {e}"))?
    };
    if !data_dir.is_empty() {
        cfg.data_dir = data_dir.to_string();
    }
    if cfg.data_dir.is_empty() {
        return Err("data_dir 不能为空（请传入 context.filesDir 下的目录）".into());
    }
    *g = Some(Gateway::start(cfg)?);
    Ok(())
}

pub fn shutdown() {
    if let Some(gw) = GATEWAY.lock().take() {
        gw.stop();
    }
}

fn gateway() -> Option<Arc<Gateway>> {
    GATEWAY.lock().clone()
}

pub fn request(url: &str, range: Option<&str>) -> ApiResponse {
    match gateway() {
        Some(gw) => gw.request(url, range),
        None => ApiResponse {
            status: 503,
            headers: vec![("Content-Type".into(), "text/plain; charset=utf-8".into())],
            body: b"yspl not initialized\n".to_vec(),
        },
    }
}

pub fn channels_json() -> String {
    gateway().map(|g| g.channels_json()).unwrap_or_else(|| "[]".to_string())
}

// ---------------------------------------------------------------------------
// JNI
// ---------------------------------------------------------------------------

fn jstr(env: &mut JNIEnv, s: &JString) -> String {
    if s.as_raw().is_null() {
        return String::new();
    }
    env.get_string(s).map(|v| v.into()).unwrap_or_default()
}

fn new_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|j| j.into_raw()).unwrap_or(std::ptr::null_mut())
}

/// `external fun nativeInit(dataDir: String, optionsJson: String): String` — 成功返回 ""。
#[no_mangle]
pub extern "system" fn Java_com_yspl_Yspl_nativeInit<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    data_dir: JString<'l>,
    options: JString<'l>,
) -> jstring {
    let dir = jstr(&mut env, &data_dir);
    let opt = jstr(&mut env, &options);
    let res = catch_unwind(AssertUnwindSafe(|| init(&dir, &opt)))
        .unwrap_or_else(|_| Err("yspl init panic".to_string()));
    new_jstring(&mut env, &res.err().unwrap_or_default())
}

/// `external fun nativeRequest(url: String, range: String?): YsplResponse?`
#[no_mangle]
pub extern "system" fn Java_com_yspl_Yspl_nativeRequest<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    url: JString<'l>,
    range: JString<'l>,
) -> jobject {
    let url = jstr(&mut env, &url);
    let range = if range.as_raw().is_null() { None } else { Some(jstr(&mut env, &range)) };
    let resp = catch_unwind(AssertUnwindSafe(|| request(&url, range.as_deref())))
        .unwrap_or_else(|_| ApiResponse {
            status: 500,
            headers: Vec::new(),
            body: b"yspl panic\n".to_vec(),
        });
    build_response(&mut env, &resp).unwrap_or(std::ptr::null_mut())
}

fn build_response(env: &mut JNIEnv, resp: &ApiResponse) -> jni::errors::Result<jobject> {
    let string_class = env.find_class("java/lang/String")?;
    let headers = env.new_object_array((resp.headers.len() * 2) as i32, &string_class, JObject::null())?;
    for (i, (k, v)) in resp.headers.iter().enumerate() {
        let jk = env.new_string(k)?;
        let jv = env.new_string(v)?;
        env.set_object_array_element(&headers, (i * 2) as i32, jk)?;
        env.set_object_array_element(&headers, (i * 2 + 1) as i32, jv)?;
    }
    let body = env.byte_array_from_slice(&resp.body)?;
    let obj = env.new_object(
        RESPONSE_CLASS,
        "(I[Ljava/lang/String;[B)V",
        &[
            JValue::Int(resp.status as i32),
            JValue::Object(&headers),
            JValue::Object(&body),
        ],
    )?;
    Ok(obj.into_raw())
}

/// `external fun nativeChannels(): String` — 频道列表 JSON。
#[no_mangle]
pub extern "system" fn Java_com_yspl_Yspl_nativeChannels<'l>(mut env: JNIEnv<'l>, _class: JClass<'l>) -> jstring {
    let s = catch_unwind(AssertUnwindSafe(channels_json)).unwrap_or_else(|_| "[]".to_string());
    new_jstring(&mut env, &s)
}

/// `external fun nativeShutdown()`
#[no_mangle]
pub extern "system" fn Java_com_yspl_Yspl_nativeShutdown<'l>(_env: JNIEnv<'l>, _class: JClass<'l>) {
    let _ = catch_unwind(shutdown);
}

// ---------------------------------------------------------------------------
// C ABI（见 include/yspl.h）
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct YsplResult {
    pub status: i32,
    /// "Key: Value\n" 逐行拼接，以 NUL 结尾；用 `yspl_result_free` 释放。
    pub headers: *mut c_char,
    pub body: *mut u8,
    pub body_len: usize,
}

unsafe fn cstr_opt(p: *const c_char) -> Option<String> {
    if p.is_null() {
        None
    } else {
        Some(CStr::from_ptr(p).to_string_lossy().into_owned())
    }
}

/// # Safety
/// `data_dir` / `options_json` 必须为 NUL 结尾的有效 C 字符串（`options_json` 可为 NULL）。
/// 成功返回 0，失败返回 -1。
#[no_mangle]
pub unsafe extern "C" fn yspl_init(data_dir: *const c_char, options_json: *const c_char) -> i32 {
    let dir = cstr_opt(data_dir).unwrap_or_default();
    let opt = cstr_opt(options_json).unwrap_or_default();
    match catch_unwind(AssertUnwindSafe(|| init(&dir, &opt))) {
        Ok(Ok(())) => 0,
        _ => -1,
    }
}

/// # Safety
/// `url` 必须是有效 C 字符串，`range` 可为 NULL。返回值需用 `yspl_result_free` 释放。
#[no_mangle]
pub unsafe extern "C" fn yspl_request(url: *const c_char, range: *const c_char) -> *mut YsplResult {
    let url = cstr_opt(url).unwrap_or_default();
    let range = cstr_opt(range);
    let resp = catch_unwind(AssertUnwindSafe(|| request(&url, range.as_deref())))
        .unwrap_or_else(|_| ApiResponse { status: 500, headers: Vec::new(), body: Vec::new() });
    let header_text: String = resp
        .headers
        .iter()
        .map(|(k, v)| format!("{k}: {}\n", v.replace(['\r', '\n', '\0'], " ")))
        .collect();
    let headers = CString::new(header_text).unwrap_or_default().into_raw();
    let mut body = resp.body.into_boxed_slice();
    let body_len = body.len();
    let body_ptr = body.as_mut_ptr();
    std::mem::forget(body);
    Box::into_raw(Box::new(YsplResult { status: resp.status as i32, headers, body: body_ptr, body_len }))
}

/// # Safety
/// `r` 必须是 `yspl_request` 的返回值，且只能释放一次。
#[no_mangle]
pub unsafe extern "C" fn yspl_result_free(r: *mut YsplResult) {
    if r.is_null() {
        return;
    }
    let r = Box::from_raw(r);
    if !r.headers.is_null() {
        drop(CString::from_raw(r.headers));
    }
    if !r.body.is_null() {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(r.body, r.body_len)));
    }
}

#[no_mangle]
pub extern "C" fn yspl_shutdown() {
    let _ = catch_unwind(shutdown);
}
