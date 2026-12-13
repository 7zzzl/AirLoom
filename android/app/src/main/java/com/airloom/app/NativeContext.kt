package com.airloom.app

import android.content.Context

/**
 * Publishes the Android JVM + Application context to the Rust core before iroh
 * starts. iroh's DNS resolver reads the system nameservers through JNI and
 * panics with "android context was not initialized" when this is missing.
 */
object NativeContext {
    @Volatile
    private var ready = false

    fun initialize(context: Context) {
        if (ready) return
        synchronized(this) {
            if (ready) return
            System.loadLibrary("airloom_core")
            initializeNative(context.applicationContext)
            ready = true
        }
    }

    private external fun initializeNative(context: Context)
}
