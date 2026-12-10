package com.cibi.cdm

import android.app.Application
import androidx.work.Constraints
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import com.cibi.cdm.data.CoreRecoveryWorker
import com.cibi.cdm.data.CoreRepository
import java.util.concurrent.TimeUnit

class CdmApplication : Application() {
    val repository: CoreRepository by lazy { CoreRepository(this) }

    override fun onCreate() {
        super.onCreate()
        val constraints = Constraints.Builder()
            .setRequiredNetworkType(NetworkType.CONNECTED)
            .setRequiresBatteryNotLow(true)
            .build()
        val recovery = PeriodicWorkRequestBuilder<CoreRecoveryWorker>(15, TimeUnit.MINUTES)
            .setConstraints(constraints)
            .build()
        WorkManager.getInstance(this).enqueueUniquePeriodicWork(
            "cdm-download-recovery",
            ExistingPeriodicWorkPolicy.KEEP,
            recovery
        )
    }
}
