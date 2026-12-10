package com.cibi.cdm.video

import android.content.Context
import com.arthenica.ffmpegkit.FFmpegKit
import com.arthenica.ffmpegkit.ReturnCode
import com.cibi.cdm.data.VideoSiteEngine
import com.cibi.cdm.data.VideoSiteInfo
import com.cibi.cdm.data.VideoSiteJob
import dev.ffmpegkit_maintained.ytdlp.DownloadProgressCallback
import dev.ffmpegkit_maintained.ytdlp.YtDlp
import dev.ffmpegkit_maintained.ytdlp.YtDlpRequest
import dev.ffmpegkit_maintained.ytdlp.YtDlpResponse
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import java.util.concurrent.atomic.AtomicReference
import org.json.JSONObject

class VideoSiteEngineImpl : VideoSiteEngine {
    override fun inspect(context: Context, url: String): VideoSiteInfo {
        require(url.startsWith("https://") || url.startsWith("http://")) { "Open an http or https page first." }
        YtDlp.init(context.applicationContext)
        val request = YtDlpRequest(url)
            .addOption("--dump-single-json")
            .addOption("--skip-download")
            .addOption("--no-playlist")
            .addOption("--no-warnings")
        val extraction = YtDlp.executeAsync(request, DownloadProgressCallback { _, _, _ -> })
        val response = try {
            extraction.get(20, TimeUnit.SECONDS)
        } catch (timeout: TimeoutException) {
            extraction.cancel(true)
            error("Video detection timed out. Try again or open another page.")
        }
        check(response.isSuccess) {
            response.errorOutput.ifBlank { "The page did not expose a supported downloadable video." }
        }
        val output = response.output
        val jsonStart = output.indexOf('{')
        val jsonEnd = output.lastIndexOf('}')
        check(jsonStart >= 0 && jsonEnd >= jsonStart) { "The site returned no video metadata." }
        val json = output.substring(jsonStart, jsonEnd + 1)
        val metadata = JSONObject(json)
        val heights = buildSet {
            val formats = metadata.optJSONArray("formats") ?: return@buildSet
            for (index in 0 until formats.length()) {
                val format = formats.optJSONObject(index) ?: continue
                val codec = format.optString("vcodec")
                val extension = format.optString("ext")
                val hasVideo =
                    (codec.isNotBlank() && codec != "none") || extension in setOf("mp4", "m4v", "webm", "mov", "mkv")
                val height = format.optInt("height")
                if (hasVideo && height > 0) add(height)
            }
        }.sorted()
        val formats = metadata.optJSONArray("formats")
        check(
            formats != null && (0 until formats.length()).any { index ->
                val format = formats.optJSONObject(index) ?: return@any false
                val codec = format.optString("vcodec")
                (codec.isNotBlank() && codec != "none") ||
                    format.optString("ext") in setOf("mp4", "m4v", "webm", "mov", "mkv")
            }
        ) { "No downloadable video stream was found." }
        return VideoSiteInfo(metadata.optString("title").ifBlank { "Video" }, heights)
    }

    override fun start(
        context: Context,
        url: String,
        outputTemplate: File,
        maxHeight: Int,
        onProgress: (Float, String) -> Unit
    ): VideoSiteJob {
        YtDlp.init(context.applicationContext)
        val folder = outputTemplate.parentFile ?: error("The video output folder is missing.")
        val video = File(folder, "video.%(ext)s")
        val audio = File(folder, "audio.%(ext)s")
        val merged = File(folder, "video.mkv")
        val currentYtDlpCall = AtomicReference<Future<YtDlpResponse>?>(null)
        val work = worker.submit<Boolean> {
            val videoResult =
                execute(url, video, "bestvideo[height<=$maxHeight]", currentYtDlpCall) { progress, line ->
                    onProgress(progress * 0.48f, line)
                }
            if (!videoResult) return@submit false
            val audioResult = execute(url, audio, "bestaudio", currentYtDlpCall) { progress, line ->
                onProgress(0.48f + progress * 0.47f, line)
            }
            if (!audioResult) return@submit false

            val videoFile = folder.listFiles()?.firstOrNull { it.name.startsWith("video.") && it.isFile }
                ?: error("yt-dlp did not create the video stream.")
            val audioFile = folder.listFiles()?.firstOrNull { it.name.startsWith("audio.") && it.isFile }
                ?: error("yt-dlp did not create the audio stream.")
            onProgress(0.96f, "Merging audio and video")
            val session = FFmpegKit.executeWithArguments(
                arrayOf(
                    "-y",
                    "-i",
                    videoFile.absolutePath,
                    "-i",
                    audioFile.absolutePath,
                    "-c",
                    "copy",
                    merged.absolutePath
                )
            )
            check(ReturnCode.isSuccess(session.returnCode)) { "FFmpeg could not merge the video streams." }
            videoFile.delete()
            audioFile.delete()
            onProgress(1f, merged.name)
            true
        }
        return FutureVideoJob(work, currentYtDlpCall)
    }

    private fun execute(
        url: String,
        outputTemplate: File,
        format: String,
        activeCall: AtomicReference<Future<YtDlpResponse>?>,
        onProgress: (Float, String) -> Unit
    ): Boolean {
        val request = YtDlpRequest(url)
            .setOutputTemplate(outputTemplate.absolutePath)
            .addOption("-f", format)
            .addOption("--no-playlist")
        val call = YtDlp.executeAsync(
            request,
            DownloadProgressCallback { progress, _, line ->
                onProgress((progress / 100f).coerceIn(0f, 1f), line)
            }
        )
        activeCall.set(call)
        return try {
            call.get().isSuccess
        } finally {
            activeCall.compareAndSet(call, null)
        }
    }

    private class FutureVideoJob(
        private val future: Future<Boolean>,
        private val activeCall: AtomicReference<Future<YtDlpResponse>?>
    ) : VideoSiteJob {
        override fun awaitSuccess(): Boolean = future.get()

        override fun cancel() {
            activeCall.get()?.cancel(true)
            future.cancel(true)
        }
    }

    companion object {
        private val worker = Executors.newCachedThreadPool { runnable -> Thread(runnable, "cdm-ytdlp-video") }
    }
}
