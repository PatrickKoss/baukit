package dev.baukit.recentapps

import android.app.Activity
import android.os.Build
import android.view.WindowManager
import expo.modules.kotlin.functions.Queues
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition

/** Lets JavaScript keep the content of the app out of the list of recent apps. */
class RecentAppsPictureModule : Module() {
    override fun definition() =
        ModuleDefinition {
            Name("RecentAppsPicture")

            AsyncFunction("setHidden") { hidden: Boolean ->
                appContext.throwingActivity.setPictureHidden(hidden)
            }.runOnQueue(Queues.MAIN)
        }
}

private fun Activity.setPictureHidden(hidden: Boolean) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        setRecentsScreenshotEnabled(!hidden)
    } else if (hidden) {
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
    } else {
        window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
    }
}
