package com.cibi.cdm.bridge

/** Thin JNI surface. Requests and replies use the versioned `core-api` serde JSON contract. */
object NativeCore {
    init {
        System.loadLibrary("cdm_android")
    }

    @JvmStatic external fun nativeStart(dataDir: String, outputDir: String): String

    @JvmStatic external fun nativeRequest(requestJson: String): String

    @JvmStatic external fun nativeTorrentRequest(requestJson: String): String

    @JvmStatic external fun nativeTorrentStream(torrentId: Int, fileId: Int): String

    @JvmStatic external fun nativeNextEvent(timeoutMs: Long): String

    @JvmStatic external fun nativeOutputDirectory(): String
}
