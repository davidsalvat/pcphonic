package app.pcphonic

import android.app.Activity
import android.util.Log
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import com.google.android.gms.common.moduleinstall.InstallStatusListener
import com.google.android.gms.common.moduleinstall.ModuleInstall
import com.google.android.gms.common.moduleinstall.ModuleInstallRequest
import com.google.android.gms.common.moduleinstall.ModuleInstallStatusUpdate
import com.google.android.gms.tasks.Task
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import kotlin.coroutines.resume
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull

/** What the code scanner returned. */
sealed interface ScanResult {
    /** The text of a QR code (not checked yet: `parse_pairing_link` does that). Never logged. */
    data class Code(val raw: String) : ScanResult

    /** The user closed the scanner: back to the previous screen, nothing said. */
    data object Cancelled : ScanResult

    /** No Google Play services scanner on this phone: the system camera opens the code's link. */
    data object Unavailable : ScanResult
}

/**
 * Reads the computer's QR code with the Google Play services scanner (spec §7.1): its own screen,
 * so this app needs no camera permission. The scanner part is downloaded by Play services the
 * first time; meanwhile [onPreparing] runs (the screen shows `scanner_preparing`).
 */
suspend fun scanCode(activity: Activity, onPreparing: () -> Unit): ScanResult {
    if (GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(activity) != ConnectionResult.SUCCESS) {
        return ScanResult.Unavailable
    }
    val options = GmsBarcodeScannerOptions.Builder()
        .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
        .enableAutoZoom()
        .build()
    val scanner = GmsBarcodeScanning.getClient(activity, options)
    if (!ensureModule(activity, scanner, onPreparing)) return ScanResult.Unavailable
    return suspendCancellableCoroutine { cont ->
        scanner.startScan()
            .addOnSuccessListener { barcode ->
                val raw = barcode.rawValue
                cont.resume(if (raw.isNullOrEmpty()) ScanResult.Cancelled else ScanResult.Code(raw))
            }
            .addOnCanceledListener { cont.resume(ScanResult.Cancelled) }
            .addOnFailureListener { e ->
                Log.w(TAG, "code scanner failed: ${e.javaClass.simpleName}")
                cont.resume(ScanResult.Unavailable)
            }
    }
}

/** Makes sure the scanner module is installed, downloading it if needed. False if it cannot be. */
private suspend fun ensureModule(
    activity: Activity,
    scanner: com.google.android.gms.common.api.OptionalModuleApi,
    onPreparing: () -> Unit,
): Boolean {
    val client = ModuleInstall.getClient(activity)
    val available = awaitOrNull(client.areModulesAvailable(scanner)) ?: return false
    if (available.areModulesAvailable()) return true

    onPreparing()
    val finished = CompletableDeferred<Boolean>()
    val listener = InstallStatusListener { update ->
        when (update.installState) {
            ModuleInstallStatusUpdate.InstallState.STATE_COMPLETED -> finished.complete(true)
            ModuleInstallStatusUpdate.InstallState.STATE_FAILED,
            ModuleInstallStatusUpdate.InstallState.STATE_CANCELED,
            -> finished.complete(false)
            else -> Unit
        }
    }
    val request = ModuleInstallRequest.newBuilder()
        .addApi(scanner)
        .setListener(listener)
        .build()
    return try {
        val response = awaitOrNull(client.installModules(request)) ?: return false
        // A download stuck (e.g. Play waiting for a network) falls back to the camera text.
        response.areModulesAlreadyInstalled() || (withTimeoutOrNull(MODULE_TIMEOUT_MS) { finished.await() } ?: false)
    } finally {
        client.unregisterListener(listener)
    }
}

/** The task's result, or null if it failed or was cancelled. */
private suspend fun <T> awaitOrNull(task: Task<T>): T? = suspendCancellableCoroutine { cont ->
    task.addOnCompleteListener { t ->
        cont.resume(if (t.isSuccessful) t.result else null)
    }
}

private const val TAG = "pcphonic"

/** How long the scanner download may take before the camera fallback is offered. */
private const val MODULE_TIMEOUT_MS = 60_000L
