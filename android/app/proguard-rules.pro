# Keep general annotations/signatures for JNA, Compose, and serialization consumer rules.
-keepattributes Signature,InnerClasses,EnclosingMethod,RuntimeVisibleAnnotations,*Annotation*

# Rust JNI bootstrap (NativeContext.initializeNative <-> core/src/android.rs)
-keep class com.airloom.app.NativeContext { *; }

# UniFFI generated Kotlin bindings + callbacks + native library bridges
-keep class uniffi.airloom_core.** { *; }
-keep interface uniffi.airloom_core.** { *; }
-keepclassmembers class uniffi.airloom_core.** { *; }

# JNA runtime, structures, callbacks, and native loaders
-keep class com.sun.jna.** { *; }
-keep class * implements com.sun.jna.Structure { *; }
-keepclassmembers class * extends com.sun.jna.Structure {
    public <fields>;
    public <init>(...);
}
-keep interface * extends com.sun.jna.Callback { *; }
-keep class * implements com.sun.jna.Callback { *; }
-keep class * implements com.sun.jna.Library { *; }
-dontwarn com.sun.jna.**
-dontwarn java.awt.**

# AirLoom serialization models, data stores, and sync state holders
-keep class com.airloom.app.data.** { *; }
-keepclassmembers class com.airloom.app.data.** { *; }
-keep class com.airloom.app.sync.CoreHolder { *; }
-keep class com.airloom.app.sync.AppIconCache$Entry { *; }
-keep class com.airloom.app.sync.BluetoothNearby$Diagnostics { *; }
-keepclassmembers class * {
    @com.google.gson.annotations.SerializedName <fields>;
    @kotlinx.serialization.SerialName <fields>;
}

# Android Manifest components (Application, Activity, Service, NotificationListenerService, Receivers)
-keep class com.airloom.app.AirLoomApp { *; }
-keep class com.airloom.app.MainActivity { *; }
-keep class com.airloom.app.service.AirLoomService { *; }
-keep class com.airloom.app.service.AirLoomNotificationListener { *; }
-keep class com.airloom.app.service.ShareProxyActivity { *; }
-keep class com.airloom.app.service.BootReceiver { *; }
-keep class com.airloom.app.service.ServiceRestartReceiver { *; }
-keep class com.airloom.app.sync.BleScanReceiver { *; }
-keep class * extends android.service.notification.NotificationListenerService { *; }

# Shizuku IPC & hidden API bypass
-keep class rikka.shizuku.** { *; }
-dontwarn rikka.shizuku.**
-keep class org.lsposed.hiddenapibypass.** { *; }
-dontwarn org.lsposed.hiddenapibypass.**

-dontwarn javax.annotation.**
-dontwarn sun.misc.Unsafe
