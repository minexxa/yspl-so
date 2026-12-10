# JNI 按类名/方法名查找，必须保留
-keep class com.yspl.** { *; }
-keepclasseswithmembernames class * { native <methods>; }
