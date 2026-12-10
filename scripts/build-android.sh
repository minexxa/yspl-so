#!/usr/bin/env bash
# 构建 libyspl.so 并放进 jniLibs。
# 前置：Rust stable、Android NDK（r27+，设置 ANDROID_NDK_HOME）、cargo-ndk（cargo install cargo-ndk）
#   rustup target add aarch64-linux-android x86_64-linux-android
#
# 用法：scripts/build-android.sh [输出目录，默认 android/yspl/src/main/jniLibs]
set -euo pipefail
cd "$(dirname "$0")/.."

OUT="${1:-android/yspl/src/main/jniLibs}"
: "${ANDROID_NDK_HOME:?请先设置 ANDROID_NDK_HOME 指向 NDK 目录}"

# NDK r23+ 缺 libgcc.a，而 wasmtime 等依赖的链接会用到它：用 libunwind 顶替
find "$ANDROID_NDK_HOME" -name libunwind.a -print0 | while IFS= read -r -d '' f; do
  d=$(dirname "$f")
  [ -f "$d/libgcc.a" ] || echo "INPUT(-lunwind)" > "$d/libgcc.a"
done

# 注意：不构建 armeabi-v7a —— wasmtime 的 Cranelift 后端不支持 32 位 ARM。
cargo ndk -t arm64-v8a -t x86_64 --platform 26 -o "$OUT" build --release

echo
find "$OUT" -name 'libyspl.so' -exec ls -lh {} \;
