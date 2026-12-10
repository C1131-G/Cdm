package com.cibi.cdm.data

data class TorrentEntry(
    val id: Int,
    val name: String,
    val progressBytes: Long,
    val totalBytes: Long,
    val paused: Boolean,
    val finished: Boolean,
    val files: List<TorrentFileEntry>
) {
    val fraction: Float
        get() = if (totalBytes <= 0) 0f else (progressBytes.toDouble() / totalBytes).toFloat().coerceIn(0f, 1f)

    val playableFile: TorrentFileEntry?
        get() = files.firstOrNull {
            it.path.substringAfterLast('.', "").lowercase() in
                setOf("mp4", "m4v", "mkv", "webm", "mov", "mp3", "m4a", "aac", "flac", "ogg", "wav")
        }
}

data class TorrentFileEntry(val index: Int, val path: String, val size: Long)
