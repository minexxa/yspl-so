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

# NDK r23+ 缺 libgcc.a，而 Rust 在 Android 上链接时仍会用到它：用 libunwind 顶替
find "$ANDROID_NDK_HOME" -name libunwind.a -print0 | while IFS= read -r -d '' f; do
  d=$(dirname "$f")
  [ -f "$d/libgcc.a" ] || echo "INPUT(-lunwind)" > "$d/libgcc.a"
done

# 默认只出 arm64-v8a（真机）和 x86_64（模拟器）。
# 需要 32 位 ARM 时：YSPL_ABIS="arm64-v8a armeabi-v7a x86_64" scripts/build-android.sh
# （内嵌引擎已改用 wasmi，不再有 32 位限制；armeabi-v7a 尚未实测，需先 rustup target add armv7-linux-androideabi）
ABIS="${YSPL_ABIS:-arm64-v8a armeabi-v7a}"
targets=()
for a in $ABIS; do targets+=(-t "$a"); done
cargo ndk "${targets[@]}" --platform 26 -o "$OUT" build --release

echo
find "$OUT" -name 'libyspl.so' -exec ls -lh {} \;
