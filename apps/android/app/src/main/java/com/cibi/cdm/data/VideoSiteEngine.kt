package com.cibi.cdm.data

import android.content.Context
import java.io.File

interface VideoSiteEngine {
    fun inspect(context: Context, url: String): VideoSiteInfo

    fun start(
        context: Context,
        url: String,
        outputTemplate: File,
        maxHeight: Int,
        onProgress: (Float, String) -> Unit
    ): VideoSiteJob
}

data class VideoSiteInfo(val title: String, val availableHeights: List<Int>)

interface VideoSiteJob {
    fun awaitSuccess(): Boolean
    fun cancel()
}

object VideoSiteEngineFactory {
    fun createOrNull(): VideoSiteEngine? = runCatching {
        Class.forName("com.cibi.cdm.video.VideoSiteEngineImpl")
            .getDeclaredConstructor()
            .newInstance() as VideoSiteEngine
    }.getOrNull()
}

enum class VideoDownloadStatus { QUEUED, RUNNING, PAUSED, COMPLETED, FAILED, CANCELLED }

data class VideoDownload(
    val id: Long,
    val url: String,
    val name: String,
    val status: VideoDownloadStatus,
    val progress: Float,
    val maxHeight: Int,
    val playbackRef: String? = null,
    val error: String? = null
)
