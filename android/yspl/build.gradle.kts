// 可选：把 Kotlin 封装做成独立 library 模块（也可以直接把 src/main/kotlin 拷进你自己的 app 模块）。
plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.yspl"
    compileSdk = 35
    defaultConfig {
        minSdk = 26                       // 与构建 so 时的 --platform 26 保持一致
        consumerProguardFiles("consumer-rules.pro")
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    packaging { jniLibs { useLegacyPackaging = false } }
}

dependencies {
    val media3 = "1.5.1"
    compileOnly("androidx.media3:media3-exoplayer:$media3")
    compileOnly("androidx.media3:media3-exoplayer-hls:$media3")
    compileOnly("androidx.media3:media3-datasource:$media3")
    compileOnly("androidx.media3:media3-common:$media3")
}
