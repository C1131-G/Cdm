package com.cibi.cdm.data

import java.io.File

enum class DownloadState {
    QUEUED,
    RUNNING,
    PAUSED,
    COMPLETED,
    FAILED,
    CANCELLED
}

data class DownloadTask(
    val id: Long,
    val name: String,
    val url: String,
    val destination: String,
    val state: DownloadState,
    val error: String?,
    val sizeBytes: Long?,
    val doneBytes: Long,
    val rateBytesPerSecond: Double = 0.0,
    val createdAt: Long
) {
    val fraction: Float
        get() = if (sizeBytes == null ||
            sizeBytes <= 0
        ) {
            0f
        } else {
            (doneBytes.toDouble() / sizeBytes).toFloat().coerceIn(0f, 1f)
        }

    val partialFile: File
        get() = File(destination, "$name.cdmpart")

    val completedFile: File
        get() = File(destination, name)
}
