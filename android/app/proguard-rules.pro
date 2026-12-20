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
-keep class com.airloom.app.service.TaskRemovalWatchService { *; }
-keep class com.airloom.app.service.AirLoomNotificationListener { *; }
-keep class com.airloom.app.service.ShareProxyActivity { *; }
-keep class com.airloom.app.service.ClipboardTextProxyActivity { *; }
-keep class com.airloom.app.service.ClipboardTileActivity { *; }
-keep class com.airloom.app.service.ClipboardTileService { *; }
-keep class com.airloom.app.service.BootReceiver { *; }
-keep class com.airloom.app.service.BackgroundBootstrap { *; }
-keep class com.airloom.app.service.BackgroundWakeWorker { *; }
-keep class com.airloom.app.service.BackgroundPatrolWorker { *; }
-keep class com.airloom.app.service.ClipboardDeliveryWorker { *; }
-keep class com.airloom.app.service.ShareDelivery { *; }
-keep class com.airloom.app.service.ShareDeliveryWorker { *; }
-keep class com.airloom.app.sync.BleScanReceiver { *; }

# WorkManager's Room database is opened by androidx.startup.InitializationProvider before
# Application.onCreate. R8 was stripping the generated no-arg constructor of
# WorkDatabase_Impl, making every release build crash with:
#   NoSuchMethodException: androidx.work.impl.WorkDatabase_Impl.<init> []
-keep class androidx.work.impl.WorkDatabase_Impl { *; }
-keep class androidx.work.impl.WorkDatabase { *; }
-keep class * extends androidx.room.RoomDatabase { <init>(); }
-keep class * extends android.service.notification.NotificationListenerService { *; }

# ML Kit component registrars are instantiated reflectively from manifest metadata.
# Keep their no-arg constructors so R8 does not break ML Kit initialization (NoSuchMethodException).
-keep class com.google.mlkit.** implements com.google.firebase.components.ComponentRegistrar { *; }

-dontwarn javax.annotation.**
-dontwarn sun.misc.Unsafe
