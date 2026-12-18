package app.pcphonic

import android.Manifest
import android.annotation.SuppressLint
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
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
import androidx.compose.ui.semantics.Role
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
 * Permissions are asked only after the user taps Start, one at a time, each right after its
 * one-line reason appears on the status line: microphone (required), notifications (Android 13+,
 * first session only, a "no" does not block) and local network (Android 17+, right before the
 * first search). Nothing is asked when the app opens.
 *
 * Long press on the status line opens the developer menu (input preset, frame size, counters).
 */
class MainActivity : ComponentActivity() {

    /** A permission sentence shown on the status line instead of the connection state. */
    private enum class Notice { MicReason, MicDenied, NotifReason, LocalNetworkReason, LocalNetworkDenied }

    private var notice by mutableStateOf<Notice?>(null)

    private val prefs by lazy { getSharedPreferences("pcphonic", MODE_PRIVATE) }

    private val askMic = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) {
            notice = null
            continueWithNotifications()
        } else {
            notice = Notice.MicDenied
        }
    }

    private val askNotifications =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) {
            // Either way: without notifications the voice still works, only the top-bar entry is lost.
            notice = null
            continueWithLocalNetwork()
        }

    private val askLocalNetwork =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (granted) {
                notice = null
                MicService.start(this)
            } else {
                notice = Notice.LocalNetworkDenied
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            PcphonicTheme {
                Screen(
                    notice = notice,
                    onStart = ::onStartTapped,
                    onStop = { MicService.stop(this) },
                )
            }
        }
    }

    private fun onStartTapped() {
        notice = null
        if (isGranted(Manifest.permission.RECORD_AUDIO)) {
            continueWithNotifications()
        } else {
            notice = Notice.MicReason
            request(Manifest.permission.RECORD_AUDIO, askMic)
        }
    }

    @SuppressLint("InlinedApi") // A constant string; only used on Android 13+.
    private fun continueWithNotifications() {
        val permission = Manifest.permission.POST_NOTIFICATIONS
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !isGranted(permission) && !wasAsked(permission)
        ) {
            notice = Notice.NotifReason
            request(permission, askNotifications)
        } else {
            continueWithLocalNetwork()
        }
    }

    @SuppressLint("InlinedApi") // A constant string; only used on Android 17+.
    private fun continueWithLocalNetwork() {
        // Android 17 (API 37) blocks the local network for apps targeting it until this is granted.
        val permission = Manifest.permission.ACCESS_LOCAL_NETWORK
        if (Build.VERSION.SDK_INT >= ANDROID_17 && !isGranted(permission)) {
            notice = Notice.LocalNetworkReason
            request(permission, askLocalNetwork)
        } else {
            MicService.start(this)
        }
    }

    /**
     * Shows the system dialog, or, when the user already said "don't ask again" (the system
     * would answer "no" without showing anything), opens this app's settings page instead.
     */
    private fun request(
        permission: String,
        launcher: androidx.activity.result.ActivityResultLauncher<String>,
    ) {
        if (wasAsked(permission) && !shouldShowRequestPermissionRationale(permission) &&
            permission != Manifest.permission.POST_NOTIFICATIONS
        ) {
            startActivity(
                Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null)),
            )
            return
        }
        prefs.edit { putBoolean("asked:$permission", true) }
        launcher.launch(permission)
    }

    private fun wasAsked(permission: String) = prefs.getBoolean("asked:$permission", false)

    private fun isGranted(permission: String) =
        ContextCompat.checkSelfPermission(this, permission) == PackageManager.PERMISSION_GRANTED

    private companion object {
        const val ANDROID_17 = 37
    }

    /** What the screen shows, derived from a notice or the engine. */
    @Composable
    private fun Screen(notice: Notice?, onStart: () -> Unit, onStop: () -> Unit) {
        var phase by remember { mutableStateOf(Engine.phase) }
        var stats by remember { mutableStateOf<EngineStats?>(null) }
        var devMenu by remember { mutableStateOf(false) }

        // Four times per second, only while the screen is in front.
        val lifecycle = LocalLifecycleOwner.current.lifecycle
        LaunchedEffect(lifecycle) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
                while (true) {
                    phase = Engine.phase
                    stats = withContext(Dispatchers.Default) { Engine.stats() }
                    delay(250)
                }
            }
        }

        val state = stats?.state ?: EngineState.STOPPED
        val active = phase == Engine.Phase.Starting ||
            (phase == Engine.Phase.Running && (state == EngineState.SEARCHING || state == EngineState.STREAMING))

        val status = when (notice) {
            Notice.MicReason -> R.string.mic_reason
            Notice.MicDenied -> R.string.mic_denied
            Notice.NotifReason -> R.string.notif_reason
            Notice.LocalNetworkReason, Notice.LocalNetworkDenied -> R.string.local_network_reason
            null -> when (phase) {
                Engine.Phase.Idle -> R.string.stopped
                Engine.Phase.Starting -> R.string.searching
                Engine.Phase.StartFailed -> R.string.failed
                Engine.Phase.Running -> when (state) {
                    EngineState.SEARCHING -> R.string.searching
                    EngineState.STREAMING -> R.string.connected
                    EngineState.FAILED -> R.string.failed
                    EngineState.STOPPED -> R.string.stopped
                }
            }
        }
        val denied = notice == Notice.MicDenied || notice == Notice.LocalNetworkDenied

        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            Column(
                modifier = Modifier.fillMaxSize().safeDrawingPadding().padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
            ) {
                Button(
                    onClick = if (active && !denied) onStop else onStart,
                    modifier = Modifier.size(200.dp),
                    shape = CircleShape,
                ) {
                    val label = when {
                        denied -> R.string.retry
                        active -> R.string.stop
                        else -> R.string.start
                    }
                    Text(stringResource(label), fontSize = 26.sp, textAlign = TextAlign.Center)
                }
                Spacer(Modifier.height(32.dp))
                Text(
                    text = stringResource(status),
                    style = MaterialTheme.typography.titleLarge,
                    textAlign = TextAlign.Center,
                    modifier = Modifier
                        .fillMaxWidth()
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
