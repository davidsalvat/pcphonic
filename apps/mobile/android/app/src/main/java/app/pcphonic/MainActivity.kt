package app.pcphonic

import android.Manifest
import android.annotation.SuppressLint
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.core.content.edit
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import uniffi.pcphonic_mobile.EngineState
import uniffi.pcphonic_mobile.EngineStats
import uniffi.pcphonic_mobile.InputPreset


/**
 * The only screen: one big Start/Stop button and one status line.
 *
 * Permissions are asked only after the user taps Start, one at a time, and always in two steps:
 * first the one-line reason on the status line with a "Continue" button, then (on that tap) the
 * system dialog. Microphone (required), notifications (Android 13+, first session only, a "no"
 * does not block) and local network (Android 17+, right before the first search). Nothing is
 * asked when the app opens.
 *
 * Long press on the status line opens the developer menu (input preset, frame size, counters).
 */
class MainActivity : ComponentActivity() {

    /** A permission sentence shown on the status line instead of the connection state. */
    @SuppressLint("InlinedApi") // Constant strings; each is only requested on the Android version that has it.
    private enum class Notice(val permission: String?) {
        MicReason(Manifest.permission.RECORD_AUDIO),
        MicDenied(null),

        NotifReason(Manifest.permission.POST_NOTIFICATIONS),

        LocalNetworkReason(Manifest.permission.ACCESS_LOCAL_NETWORK),
        LocalNetworkDenied(null),
    }

    private var notice by mutableStateOf<Notice?>(null)

    private val prefs by lazy { getSharedPreferences("pcphonic", MODE_PRIVATE) }

    /** When the last system dialog was launched, to tell "no dialog was shown at all". */
    private var launchedAt = 0L

    /** The permission whose system dialog is open; its answer, not onResume, takes the next step. */
    private var pendingPermission: String? = null

    private val askMic = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        recordResult(Manifest.permission.RECORD_AUDIO, granted)
        if (granted) continueWithNotifications() else notice = Notice.MicDenied
    }

    private val askNotifications =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                recordResult(Manifest.permission.POST_NOTIFICATIONS, granted)
            }
            // Either way: without notifications the voice still works, only the top-bar entry is lost.
            continueWithLocalNetwork()
        }

    private val askLocalNetwork =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (Build.VERSION.SDK_INT >= ANDROID_17) {
                recordResult(Manifest.permission.ACCESS_LOCAL_NETWORK, granted)
            }
            if (granted) startService() else notice = Notice.LocalNetworkDenied
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            PcphonicTheme {
                Screen(
                    notice = notice,
                    onStart = ::onStartTapped,
                    onContinue = ::onContinueTapped,
                    onStop = { MicService.stop(this) },
                )
            }
        }
    }

    /** Start (or "Try again"): walks the permissions; each missing one first shows its reason. */
    private fun onStartTapped() {
        notice = null
        if (isGranted(Manifest.permission.RECORD_AUDIO)) {
            continueWithNotifications()
        } else {
            notice = Notice.MicReason
        }
    }

    private fun continueWithNotifications() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !isGranted(Manifest.permission.POST_NOTIFICATIONS) &&
            !prefs.getBoolean(NOTIF_ASKED, false)
        ) {
            notice = Notice.NotifReason
        } else {
            continueWithLocalNetwork()
        }
    }

    private fun continueWithLocalNetwork() {
        // Android 17 (API 37) blocks the local network for apps targeting it until this is granted.
        if (Build.VERSION.SDK_INT >= ANDROID_17 && !isGranted(Notice.LocalNetworkReason.permission!!)) {
            notice = Notice.LocalNetworkReason
        } else {
            startService()
        }
    }

    private fun startService() {
        notice = null
        MicService.start(this)
    }

    override fun onResume() {
        super.onResume()
        // Back from the settings page (or the permission changed elsewhere): no need to tap again.
        if (pendingPermission != null) return
        val current = notice ?: return
        when (current) {
            Notice.MicDenied -> if (isGranted(Manifest.permission.RECORD_AUDIO)) notice = null
            Notice.LocalNetworkDenied ->
                if (isGranted(Notice.LocalNetworkReason.permission!!)) notice = null
            else -> {
                val permission = current.permission ?: return
                if (isGranted(permission)) advancePast(current, permission)
            }
        }
    }

    /** The permission behind [current] is granted: forget any "blocked" mark and take the next step. */
    private fun advancePast(current: Notice, permission: String) {
        prefs.edit {
            remove(blockedKey(permission))
            remove(denialsKey(permission))
        }
        when (current) {
            Notice.MicReason -> continueWithNotifications()
            Notice.NotifReason -> continueWithLocalNetwork()
            Notice.LocalNetworkReason -> startService()
            else -> notice = null
        }
    }

    /** "Continue" under a reason line: now the system dialog, or this app's settings page. */
    private fun onContinueTapped() {
        val current = notice ?: return
        val permission = current.permission ?: return
        if (isGranted(permission)) {
            advancePast(current, permission)
            return
        }
        val launcher = when (current) {
            Notice.MicReason -> askMic
            Notice.NotifReason -> askNotifications
            Notice.LocalNetworkReason -> askLocalNetwork
            else -> return
        }
        if (current == Notice.NotifReason) prefs.edit { putBoolean(NOTIF_ASKED, true) }
        if (prefs.getBoolean(blockedKey(permission), false)) {
            // The system would answer "no" without showing anything: send the user where it can be changed.
            if (current == Notice.NotifReason) {
                continueWithLocalNetwork()
            } else {
                startActivity(
                    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null)),
                )
            }
            return
        }
        prefs.edit { putBoolean(rationaleKey(permission), shouldShowRequestPermissionRationale(permission)) }
        launchedAt = SystemClock.elapsedRealtime()
        pendingPermission = permission
        launcher.launch(permission)
    }

    /**
     * Remembers whether the system will no longer show the dialog for [permission]. Decided here,
     * from the answer: a dismissed dialog (back, tap outside) leaves the rationale flag unchanged,
     * so it never counts. Blocked means a denial that turned the rationale flag off ("don't ask
     * again", or the second "no" on Android 11+), a denial so fast that no dialog was shown, or
     * two denials in a row with the rationale flag off after both (some OEM builds, e.g. HyperOS,
     * may never turn it on).
     */
    private fun recordResult(permission: String, granted: Boolean) {
        pendingPermission = null
        val rationaleBefore = prefs.getBoolean(rationaleKey(permission), false)
        val rationaleAfter = shouldShowRequestPermissionRationale(permission)
        val noDialog = launchedAt != 0L && SystemClock.elapsedRealtime() - launchedAt < NO_DIALOG_MS
        val denials = if (!granted && !rationaleAfter) prefs.getInt(denialsKey(permission), 0) + 1 else 0
        val blocked = !granted && !rationaleAfter && (rationaleBefore || noDialog || denials >= 2)
        prefs.edit {
            putInt(denialsKey(permission), denials)
            putBoolean(blockedKey(permission), blocked)
        }
    }

    private fun isGranted(permission: String) =
        ContextCompat.checkSelfPermission(this, permission) == PackageManager.PERMISSION_GRANTED

    private companion object {
        const val ANDROID_17 = 37
        const val NOTIF_ASKED = "asked:notifications"

        /** An answer faster than this means the system said "no" without showing a dialog. */
        const val NO_DIALOG_MS = 600L

        fun blockedKey(permission: String) = "blocked:$permission"
        fun rationaleKey(permission: String) = "rationale:$permission"
        fun denialsKey(permission: String) = "denials:$permission"
    }

    /** What the screen shows, derived from a notice, the service and the engine. */
    @Composable
    private fun Screen(notice: Notice?, onStart: () -> Unit, onContinue: () -> Unit, onStop: () -> Unit) {
        var phase by remember { mutableStateOf(Engine.phase) }
        var serviceRunning by remember { mutableStateOf(MicService.running) }
        var stats by remember { mutableStateOf<EngineStats?>(null) }
        var devMenu by remember { mutableStateOf(false) }

        // Four times per second, only while the screen is in front.
        val lifecycle = LocalLifecycleOwner.current.lifecycle
        LaunchedEffect(lifecycle) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
                while (true) {
                    phase = Engine.phase
                    serviceRunning = MicService.running
                    stats = withContext(Dispatchers.Default) { Engine.stats() }
                    delay(250)
                }
            }
        }

        val state = stats?.state ?: EngineState.STOPPED
        // Stop stays available for as long as the service (and its notification) is alive.
        val active = serviceRunning || phase == Engine.Phase.Starting

        val status = when (notice) {
            Notice.MicReason -> R.string.mic_reason
            Notice.MicDenied -> R.string.mic_denied
            Notice.NotifReason -> R.string.notif_reason
            Notice.LocalNetworkReason -> R.string.local_network_reason
            Notice.LocalNetworkDenied -> R.string.local_network_denied
            null -> when (phase) {
                Engine.Phase.Idle -> R.string.stopped
                Engine.Phase.Starting -> R.string.searching
                Engine.Phase.Failed -> R.string.failed
                Engine.Phase.Running -> when (state) {
                    EngineState.SEARCHING -> R.string.searching
                    EngineState.STREAMING -> R.string.connected
                    EngineState.FAILED -> R.string.failed
                    EngineState.STOPPED -> R.string.stopped
                }
            }
        }
        val (label, onClick) = when (notice) {
            Notice.MicReason, Notice.NotifReason, Notice.LocalNetworkReason -> R.string.continue_ to onContinue
            Notice.MicDenied, Notice.LocalNetworkDenied -> R.string.retry to onStart
            null -> if (active) R.string.stop to onStop else R.string.start to onStart
        }

        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            Column(
                modifier = Modifier.fillMaxSize().safeDrawingPadding().padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
            ) {
                Button(
                    onClick = onClick,
                    modifier = Modifier.size(200.dp),
                    shape = CircleShape,
                ) {
                    Text(stringResource(label), fontSize = 26.sp, textAlign = TextAlign.Center)
                }
                Spacer(Modifier.height(32.dp))
                Text(
                    text = stringResource(status),
                    style = MaterialTheme.typography.titleLarge,
                    textAlign = TextAlign.Center,
                    modifier = Modifier
                        .fillMaxWidth()
                        // Announced by screen readers as soon as it changes (e.g. a permission reason).
                        .semantics { liveRegion = LiveRegionMode.Polite }
                        .pointerInput(Unit) { detectTapGestures(onLongPress = { devMenu = true }) },
                )
            }
        }

        if (devMenu) DeveloperMenu(stats, onClose = { devMenu = false })
    }


    /** The "Advanced" view: technical text and numbers are allowed only here. */
    @Composable
    private fun DeveloperMenu(stats: EngineStats?, onClose: () -> Unit) {
        var preset by remember { mutableStateOf(Engine.inputPreset) }
        AlertDialog(
            onDismissRequest = onClose,
            confirmButton = { TextButton(onClick = onClose) { Text(stringResource(R.string.dev_close)) } },
            title = { Text(stringResource(R.string.dev_title)) },
            text = {
                Column {
                    Text(stringResource(R.string.dev_input_preset), style = MaterialTheme.typography.labelLarge)
                    listOf(
                        InputPreset.VOICE_COMMUNICATION to R.string.dev_preset_voice,
                        InputPreset.UNPROCESSED to R.string.dev_preset_raw,
                    ).forEach { (value, label) ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier
                                .fillMaxWidth()
                                .selectable(
                                    selected = preset == value,
                                    role = Role.RadioButton,
                                    onClick = {
                                        preset = value
                                        Engine.inputPreset = value
                                    },
                                ),
                        ) {
                            RadioButton(selected = preset == value, onClick = null)
                            Text(stringResource(label))
                        }
                    }
                    Spacer(Modifier.height(8.dp))
                    Text(stringResource(R.string.dev_frame))
                    Spacer(Modifier.height(8.dp))
                    val s = stats
                    if (s != null) {
                        Text(
                            stringResource(
                                R.string.dev_stats,
                                s.state.name,
                                s.framesSent.toString(),
                                s.overruns.toString(),
                                s.exclusiveGranted.toString(),
                                s.burstFrames.toString(),
                                s.timestampFallbacks.toString(),
                            ),
                        )
                    }
                }
            },
        )
    }
}

@Composable
private fun PcphonicTheme(content: @Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val context = LocalContext.current
    val colors = when {
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ->
            if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
        dark -> darkColorScheme()
        else -> lightColorScheme()
    }
    MaterialTheme(colorScheme = colors, content = content)
}
