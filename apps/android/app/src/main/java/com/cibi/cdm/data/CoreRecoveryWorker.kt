package com.cibi.cdm.data

import android.content.Context
import androidx.work.CoroutineWorker
import androidx.work.WorkerParameters
import com.cibi.cdm.CoreForegroundService

class CoreRecoveryWorker(context: Context, params: WorkerParameters) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result = runCatching {
        CoreForegroundService.start(applicationContext)
        Result.success()
    }.getOrElse { Result.retry() }
}
