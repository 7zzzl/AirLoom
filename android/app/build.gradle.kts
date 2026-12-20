import java.io.FileInputStream
import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

// Release signing is local-only. `android/keystore.properties` is gitignored;
// CI may supply the same values through QINGLUO_RELEASE_* environment variables.
// Debug and beta builds keep their existing debug signing.
val releaseKeystoreProperties = Properties()
val releaseKeystorePropertiesFile = rootProject.file("keystore.properties")
if (releaseKeystorePropertiesFile.exists()) {
    FileInputStream(releaseKeystorePropertiesFile).use { releaseKeystoreProperties.load(it) }
}
fun releaseSigningValue(propertyName: String, environmentName: String): String? =
    releaseKeystoreProperties.getProperty(propertyName)?.takeIf { it.isNotBlank() }
        ?: System.getenv(environmentName)?.takeIf { it.isNotBlank() }
val releaseStoreFile = releaseSigningValue("storeFile", "QINGLUO_RELEASE_STORE_FILE")
val releaseStorePassword = releaseSigningValue("storePassword", "QINGLUO_RELEASE_STORE_PASSWORD")
val releaseKeyAlias = releaseSigningValue("keyAlias", "QINGLUO_RELEASE_KEY_ALIAS")
val releaseKeyPassword = releaseSigningValue("keyPassword", "QINGLUO_RELEASE_KEY_PASSWORD")
val hasReleaseSigning = listOf(
    releaseStoreFile,
    releaseStorePassword,
    releaseKeyAlias,
    releaseKeyPassword,
).all { !it.isNullOrBlank() }

android {
    namespace = "com.airloom.app"
    compileSdk = 35
    ndkVersion = "27.0.12077973"

    defaultConfig {
        applicationId = "com.airloom.app"
        minSdk = 28
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        ndk {
            // The Rust core is only cross-compiled for arm64-v8a.
            abiFilters.clear()
            abiFilters += listOf("arm64-v8a")
        }
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = file(releaseStoreFile!!)
                storePassword = releaseStorePassword
                keyAlias = releaseKeyAlias
                keyPassword = releaseKeyPassword
            }
        }
    }

    buildTypes {
        debug {
            resValue("string", "app_name", "轻络")
            resValue("string", "share_target_category", "com.airloom.app.SHARE_TARGET")
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            isDebuggable = false
            isJniDebuggable = false
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            }
            resValue("string", "app_name", "轻络")
            resValue("string", "share_target_category", "com.airloom.app.SHARE_TARGET")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
        create("beta") {
            isMinifyEnabled = true
            isShrinkResources = true
            isDebuggable = false
            isJniDebuggable = false
            signingConfig = signingConfigs.getByName("debug")
            applicationIdSuffix = ".beta"
            resValue("string", "app_name", "轻络 测试版")
            resValue("string", "share_target_category", "com.airloom.app.beta.SHARE_TARGET")
            matchingFallbacks += listOf("release")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
        buildConfig = true
        resValues = true
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }
}

// ---------------------------------------------------------------------------
// Rust core integration: cargo-ndk builds libairloom_core.so for arm64-v8a,
// and the host build of the same crate feeds uniffi-bindgen.
// ---------------------------------------------------------------------------
val repoRoot = rootProject.projectDir.parentFile
val coreDir = File(repoRoot, "core")
val jniRoot = File(projectDir, "src/main/jniLibs")
val bindingsOut = File(projectDir, "src/main/java")
val hostLibName = if (System.getProperty("os.name").lowercase().contains("win")) "airloom_core.dll" else "libairloom_core.so"
val hostLib = File(repoRoot, "target/debug/$hostLibName")
val androidNdk = File(androidComponents.sdkComponents.sdkDirectory.get().asFile, "ndk/${android.ndkVersion}")

tasks.register<Exec>("buildRustHostLib") {
    group = "rust"
    description = "Builds the host flavor of airloom-core (for UniFFI bindings)."
    workingDir = coreDir
    commandLine("cargo", "build", "--features", "cli")
}

tasks.register<Exec>("generateUniffiBindings") {
    group = "rust"
    description = "Generates Kotlin UniFFI bindings from the host library."
    dependsOn("buildRustHostLib")
    workingDir = coreDir
    commandLine(
        "cargo", "run", "--features", "cli", "--bin", "uniffi-bindgen", "--",
        "generate", "--library", hostLib.absolutePath,
        "--language", "kotlin", "--out-dir", bindingsOut.absolutePath,
    )
}

tasks.register<Exec>("buildRustJni") {
    group = "rust"
    description = "Cross-compiles airloom-core for Android arm64-v8a via cargo-ndk."
    workingDir = coreDir
    environment("ANDROID_NDK_HOME", androidNdk.absolutePath)
    commandLine(
        "cargo", "ndk", "-t", "arm64-v8a", "-o", jniRoot.absolutePath,
        "build", "--release",
    )
}

tasks.named("preBuild") {
    dependsOn("generateUniffiBindings", "buildRustJni")
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2024.12.01"))
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("androidx.lifecycle:lifecycle-service:2.8.7")
    implementation("androidx.work:work-runtime-ktx:2.10.0")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")

    // iroh core bridge: generated UniFFI bindings + JNA loader.
    implementation("net.java.dev.jna:jna:5.15.0@aar")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.9.0")
    testImplementation("junit:junit:4.13.2")

    // CameraX + ML Kit QR scanning.
    implementation("androidx.camera:camera-core:1.4.1")
    implementation("androidx.camera:camera-camera2:1.4.1")
    implementation("androidx.camera:camera-lifecycle:1.4.1")
    implementation("androidx.camera:camera-view:1.4.1")
    implementation("com.google.mlkit:barcode-scanning:17.3.0")
    implementation("com.google.zxing:core:3.5.3")

    debugImplementation("androidx.compose.ui:ui-tooling")
}
