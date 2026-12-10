plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
    id("org.jlleitschuh.gradle.ktlint")
}

ktlint {
    version.set("1.7.1")
    android.set(true)
}

val repoRoot = rootProject.projectDir.resolve("../..").canonicalFile
val rustJniOutput = layout.buildDirectory.dir("rustJniLibs")
val releaseStoreFile = System.getenv("CDM_ANDROID_KEYSTORE")
val releaseStorePassword = System.getenv("CDM_ANDROID_STORE_PASSWORD")
val releaseKeyAlias = System.getenv("CDM_ANDROID_KEY_ALIAS")
val releaseKeyPassword = System.getenv("CDM_ANDROID_KEY_PASSWORD")
val hasReleaseSigning = listOf(releaseStoreFile, releaseStorePassword, releaseKeyAlias, releaseKeyPassword)
    .all { !it.isNullOrBlank() }
val buildRustJni by tasks.registering(Exec::class) {
    group = "build"
    description = "Build the shared Rust core for Android ARM64."
    workingDir = repoRoot
    val output = rustJniOutput.get().asFile
    outputs.dir(output)
    inputs.files(repoRoot.resolve("Cargo.toml"), repoRoot.resolve("Cargo.lock"))
    inputs.files(
        fileTree(repoRoot.resolve("crates")) {
            include("**/*.rs", "**/Cargo.toml")
        }
    )
    commandLine(
        "cargo",
        "ndk",
        "-t",
        "arm64-v8a",
        "-o",
        output.absolutePath,
        "build",
        "--release",
        "-p",
        "bridge_android"
    )
    environment("ANDROID_NDK_HOME", android.sdkDirectory.resolve("ndk/27.2.12479018").absolutePath)
    if (System.getProperty("os.name").startsWith("Windows")) {
        environment("RUSTUP_TOOLCHAIN", "1.100.0-x86_64-pc-windows-gnu")
    }
}

android {
    namespace = "com.cibi.cdm"
    compileSdk = 36

    flavorDimensions += "distribution"
    productFlavors {
        create("standard") {
            dimension = "distribution"
            manifestPlaceholders["appLabel"] = "Cdm"
            buildConfigField("boolean", "VIDEO_SITE_SUPPORT", "false")
            buildConfigField("String", "YTDLP_ANDROID_VERSION", "\"not-included\"")
            buildConfigField("String", "FFMPEG_ANDROID_VERSION", "\"not-included\"")
        }
        create("video") {
            dimension = "distribution"
            applicationIdSuffix = ".video"
            versionNameSuffix = "-video"
            manifestPlaceholders["appLabel"] = "Cdm Video"
            buildConfigField("boolean", "VIDEO_SITE_SUPPORT", "true")
            buildConfigField("String", "YTDLP_ANDROID_VERSION", "\"2.0.2\"")
            buildConfigField("String", "FFMPEG_ANDROID_VERSION", "\"8.1.7\"")
        }
    }

    defaultConfig {
        applicationId = "com.cibi.cdm"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += "arm64-v8a" }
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
        getByName("release") {
            if (hasReleaseSigning) signingConfig = signingConfigs.getByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    packaging { jniLibs { useLegacyPackaging = true } }

    sourceSets.getByName("main").jniLibs.srcDir(rustJniOutput)
}

tasks.named("preBuild").configure { dependsOn(buildRustJni) }

kotlin {
    compilerOptions { jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17) }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2025.10.00")
    implementation(composeBom)
    implementation("androidx.activity:activity-compose:1.11.0")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.9.4")
    implementation("androidx.lifecycle:lifecycle-service:2.9.4")
    implementation("androidx.work:work-runtime-ktx:2.12.0")
    implementation("androidx.core:core-ktx:1.17.0")
    implementation("androidx.documentfile:documentfile:1.1.0")
    implementation("androidx.media3:media3-exoplayer:1.11.1")
    implementation("androidx.media3:media3-ui:1.11.1")
    add("videoImplementation", "dev.ffmpegkit-maintained:yt-dlp-android:2.0.2")
    add("videoImplementation", "dev.ffmpegkit-maintained:ffmpeg-kit-full:8.1.7")
    debugImplementation("androidx.compose.ui:ui-tooling")
}
