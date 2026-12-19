package app.pcphonic

import android.Manifest
import android.annotation.SuppressLint
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioManager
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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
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
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.pcphonic_mobile.DevCongestion
import uniffi.pcphonic_mobile.DevTransport
import uniffi.pcphonic_mobile.Diagnostic
import uniffi.pcphonic_mobile.EngineState
import uniffi.pcphonic_mobile.EngineStats
import uniffi.pcphonic_mobile.InputPreset

/**
 * The only screen: one big button and one status line (plus, when useful, a hint line and the
 * cable guidance).
 *
 * First open, no computer saved: "Connect to your computer" opens the Google Play services code
 * scanner (no camera permission); the computer's code can also arrive as an App Link (the system
 * camera, or any app): a link first asks "Connect this phone to your computer?" and waits for the
 * tap (the scanner is already the user's choice). Then: "Connecting…" → local network permission if
 * needed → pairing (in [PairingFlow], so a rotation loses nothing) → "Done!" with Start. The voice
 * never starts by itself: Start is always a tap with the screen in front.
 *
 * Permissions are asked only after the user taps, one at a time, and always in two steps: first
 * the one-line reason on the status line with a "Continue" button, then (on that tap) the system
 * dialog. Microphone (required), notifications (Android 13+, first session only, a "no" does not
 * block) and local network (Android 17+, right before the first connection or search). Nothing is
 * asked when the app opens.
 *
 * Long press on the status line opens the developer menu.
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

    /** What to do once the local network permission is settled. */
    private enum class Next { Start, Pair }

    private var notice by mutableStateOf<Notice?>(null)

    /** The system refused to start the voice service (app not in front): say so, never crash. */
    private var startFailed by mutableStateOf(false)
    private var afterLocalNetwork = Next.Start
    private var scanJob: Job? = null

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
            continueWithLocalNetwork(Next.Start)
        }

    private val askLocalNetwork =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (Build.VERSION.SDK_INT >= ANDROID_17) {
                recordResult(Manifest.permission.ACCESS_LOCAL_NETWORK, granted)
            }
            if (granted) proceed(afterLocalNetwork) else notice = Notice.LocalNetworkDenied
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            PcphonicTheme {
                Screen(
                    notice = notice,
                    pairing = PairingFlow.state,
                    startFailed = startFailed,
                    onStart = ::onStartTapped,
                    onConnect = ::onConnectTapped,
                    onConfirmLink = ::onPairConfirmed,
                    onCancelLink = ::onPairCancelled,
                    onContinue = ::onContinueTapped,
                    onRetry = ::onRetryTapped,
                    onStop = { MicService.stop(this) },
                )
            }
        }
        // A recreated screen (rotation) already handled its link.
        if (savedInstanceState == null) handleLink(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleLink(intent)
    }

    /**
     * The computer's code opened as a link (system camera, or any other app). Never pairs by
     * itself: it asks first (spec §7.3 ruling). Ignored while a pairing is in progress. The link
     * is never logged.
     */
    private fun handleLink(intent: Intent?) {
        val uri = intent?.data ?: return
        if (!isPairingLink(intent.action, uri.scheme, uri.host, uri.path)) return
        // Single use: do not keep it in the activity's intent.
        setIntent(Intent(this, MainActivity::class.java))
        if (PairingFlow.busy) return
        onCodeRead(uri.toString(), CodeSource.Link)
    }

    /** "Connect to your computer" / "Connect again": opens the code scanner. */
    private fun onConnectTapped() {
        notice = null
        startFailed = false
        if (scanJob?.isActive == true || PairingFlow.busy) return
        PairingFlow.clear()
        scanJob = lifecycleScope.launch {
            when (val result = scanCode(this@MainActivity) { PairingFlow.state = PairState.Preparing }) {
                is ScanResult.Code -> onCodeRead(result.raw, CodeSource.Scanner)
                ScanResult.Cancelled -> PairingFlow.state = null
                ScanResult.Unavailable -> PairingFlow.state = PairState.Ended(R.string.scanner_unavailable)
            }
        }
    }

    /** A read code: check it, then connect (a link first asks the user). */
    private fun onCodeRead(raw: String, source: CodeSource) {
        notice = null
        val link = Engine.parseLink(raw)
        when (val step = codeStep(source, link)) {
            is CodeStep.Show -> {
                PairingFlow.pendingLink = null
                PairingFlow.state = PairState.Ended(step.text)
            }
            CodeStep.Confirm -> {
                PairingFlow.pendingLink = (link as Engine.Link.Ok).link
                PairingFlow.state = PairState.ConfirmLink
            }
            CodeStep.Connect -> {
                PairingFlow.pendingLink = (link as Engine.Link.Ok).link
                // Shown again if the permission step is interrupted (e.g. rotation): one tap goes on.
                PairingFlow.state = PairState.ConfirmLink
                onPairConfirmed()
            }
        }
    }

    /**
     * The user chose to connect (scanner, or "Connect" under a link): local network, then pair.
     * The state turns to Connecting only inside [PairingFlow.pair], so a permission step that is
     * interrupted (rotation, a denial) leaves an actionable screen.
     */
    private fun onPairConfirmed() {
        if (PairingFlow.pendingLink == null) return
        continueWithLocalNetwork(Next.Pair)
    }

    /** "Cancel" under a link: forget it. */
    private fun onPairCancelled() {
        PairingFlow.clear()
    }

    /** Pairs in the application-wide [PairingFlow]: a rotation or a closed screen loses nothing. */
    private fun pair() {
        notice = null
        // A session with another (or the same) computer would compete with this one.
        if (MicService.running) MicService.stop(this)
        PairingFlow.pair(this)
    }

    /** Start (or "Try again"): walks the permissions; each missing one first shows its reason. */
    private fun onStartTapped() {
        notice = null
        startFailed = false
        PairingFlow.clear()
        MicService.clearProblems()
        if (isGranted(Manifest.permission.RECORD_AUDIO)) {
            continueWithNotifications()
        } else {
            notice = Notice.MicReason
        }
    }

    /** "Try again" after a denied permission: back to what the user was doing. */
    private fun onRetryTapped() {
        if (notice == Notice.LocalNetworkDenied && PairingFlow.pendingLink != null) {
            notice = null
            continueWithLocalNetwork(Next.Pair)
        } else {
            onStartTapped()
        }
    }

    private fun continueWithNotifications() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !isGranted(Manifest.permission.POST_NOTIFICATIONS) &&
            !prefs.getBoolean(NOTIF_ASKED, false)
        ) {
            notice = Notice.NotifReason
        } else {
            continueWithLocalNetwork(Next.Start)
        }
    }

    private fun continueWithLocalNetwork(next: Next) {
        afterLocalNetwork = next
        // Android 17 (API 37) blocks the local network for apps targeting it until this is granted.
        if (Build.VERSION.SDK_INT >= ANDROID_17 && !isGranted(Notice.LocalNetworkReason.permission!!)) {
            notice = Notice.LocalNetworkReason
        } else {
            proceed(next)
        }
    }

    private fun proceed(next: Next) = when (next) {
        Next.Start -> startService()
        Next.Pair -> pair()
    }

    private fun startService() {
        notice = null
        // Always from a tap with the screen in front; if the system still refuses, say so.
        startFailed = !MicService.start(this)
    }

    override fun onResume() {
        super.onResume()
        // Back from the settings page (or the permission changed elsewhere): no need to tap again.
        if (pendingPermission != null) return
        val current = notice ?: return
        when (current) {
            Notice.MicDenied -> if (isGranted(Manifest.permission.RECORD_AUDIO)) notice = null
            Notice.LocalNetworkDenied ->
                when (afterLocalNetworkDenied(isGranted(Notice.LocalNetworkReason.permission!!), PairingFlow.pendingLink != null)) {
                    DeniedResume.KeepNotice -> Unit
                    DeniedResume.ClearNotice -> notice = null
                    DeniedResume.ResumePairing -> proceed(Next.Pair)
                }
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
            Notice.NotifReason -> continueWithLocalNetwork(Next.Start)
            Notice.LocalNetworkReason -> proceed(afterLocalNetwork)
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
                continueWithLocalNetwork(Next.Start)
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

    /** What the screen shows, derived from a notice, the pairing, the service and the engine. */
    @Composable
    private fun Screen(
        notice: Notice?,
        pairing: PairState?,
        startFailed: Boolean,
        onStart: () -> Unit,
        onConnect: () -> Unit,
        onConfirmLink: () -> Unit,
        onCancelLink: () -> Unit,
        onContinue: () -> Unit,
        onRetry: () -> Unit,
        onStop: () -> Unit,
    ) {
        var phase by remember { mutableStateOf(Engine.phase) }
        var serviceRunning by remember { mutableStateOf(MicService.running) }
        var outcome by remember { mutableStateOf(MicService.outcome) }
        var identityProblem by remember { mutableStateOf(MicService.identityProblem) }
        var cableWarning by remember { mutableStateOf(MicService.cableDataWarning) }
        var stats by remember { mutableStateOf<EngineStats?>(null) }
        var computer by remember { mutableStateOf<SavedComputer?>(null) }
        var devMenu by remember { mutableStateOf(false) }
        var cableHelp by remember { mutableStateOf(false) }
        val context = LocalContext.current

        // Four times per second, only while the screen is in front.
        val lifecycle = LocalLifecycleOwner.current.lifecycle
        LaunchedEffect(lifecycle) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
                while (true) {
                    phase = Engine.phase
                    serviceRunning = MicService.running
                    outcome = MicService.outcome
                    identityProblem = MicService.identityProblem
                    cableWarning = MicService.cableDataWarning
                    stats = withContext(Dispatchers.Default) { Engine.stats() }
                    computer = withContext(Dispatchers.IO) { ComputerStore.mostRecent(context) }
                    delay(250)
                }
            }
        }

        val state = stats?.state ?: EngineState.STOPPED
        // Stop stays available for as long as the service (and its notification) is alive.
        val active = serviceRunning || phase == Engine.Phase.Starting
        val needsPc = computer == null && Engine.devTransport == DevTransport.QUIC
        val forgotten = computer?.forgotten == true
        // The connect button opens the scanner: first connection, or after the computer forgot us.
        val connectLabel = if (forgotten) R.string.reconnect else R.string.connect_to_pc
        val busyPairing = pairing == PairState.Preparing || pairing == PairState.Connecting

        var hint: Int? = null
        var diagnostic: Diagnostic? = null
        var pairDiagnostic: Diagnostic? = null
        val status: Int
        val label: Int
        val onClick: () -> Unit
        when {
            notice != null -> {
                status = when (notice) {
                    Notice.MicReason -> R.string.mic_reason
                    Notice.MicDenied -> R.string.mic_denied
                    Notice.NotifReason -> R.string.notif_reason
                    Notice.LocalNetworkReason -> R.string.local_network_reason
                    Notice.LocalNetworkDenied -> R.string.local_network_denied
                }
                if (notice.permission != null) {
                    label = R.string.continue_
                    onClick = onContinue
                } else {
                    label = R.string.retry
                    onClick = onRetry
                }
            }
            pairing != null -> {
                status = when (pairing) {
                    PairState.Preparing -> R.string.scanner_preparing
                    PairState.ConfirmLink -> R.string.confirm_link_title
                    PairState.Connecting -> R.string.connecting
                    is PairState.Ended -> pairing.text
                }
                // Already the status line: only used to offer the cable.
                pairDiagnostic = (pairing as? PairState.Ended)?.diagnostic
                when {
                    pairing == PairState.ConfirmLink -> {
                        label = R.string.confirm_link_button
                        onClick = onConfirmLink
                    }
                    // Paired, or a failed rescan with a computer already saved: Start is next,
                    // always the user's tap (the voice never starts by itself).
                    (pairing as? PairState.Ended)?.paired == true || !(needsPc || forgotten || busyPairing) -> {
                        label = R.string.start
                        onClick = onStart
                    }
                    else -> {
                        label = connectLabel
                        onClick = onConnect
                    }
                }
            }
            active -> {
                status = when (phase) {
                    Engine.Phase.Starting -> R.string.searching
                    Engine.Phase.Failed -> R.string.failed
                    else -> statusRes(state)
                }
                hint = hintRes(state)
                diagnostic = shownDiagnostic(state, stats?.diagnostic)
                label = R.string.stop
                onClick = onStop
            }
            needsPc -> {
                status = R.string.connect_hint
                label = R.string.connect_to_pc
                onClick = onConnect
            }
            forgotten || outcome == EngineState.FORGOTTEN -> {
                status = R.string.forgotten
                label = R.string.reconnect
                onClick = onConnect
            }
            identityProblem -> {
                status = R.string.identity_damaged
                label = R.string.reconnect
                onClick = onConnect
            }
            else -> {
                status = when {
                    startFailed -> R.string.failed
                    outcome != null -> statusRes(outcome!!)
                    phase == Engine.Phase.Failed -> R.string.failed
                    else -> R.string.stopped
                }
                label = R.string.start
                onClick = onStart
            }
        }
        // The cable is offered when the wifi is the problem, or while searching for the computer
        // (not while it is simply away: a turned-off computer is not helped by a cable, and no
        // diagnostic is shown then, see `shownDiagnostic`).
        val offerCable = (diagnostic ?: pairDiagnostic)?.let(::suggestsCable) == true ||
            (active && computer != null && state == EngineState.SEARCHING)

        Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .safeDrawingPadding()
                    .verticalScroll(rememberScrollState())
                    .padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
            ) {
                Button(
                    onClick = onClick,
                    enabled = notice != null || !busyPairing,
                    modifier = Modifier.size(200.dp),
                    shape = CircleShape,
                ) {
                    Text(stringResource(label), fontSize = 24.sp, textAlign = TextAlign.Center)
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
                val extra = listOfNotNull(
                    hint,
                    diagnostic?.let(::diagnosticRes),
                    if (active && cableWarning) R.string.cable_mobile_data else null,
                )
                for (line in extra) {
                    Spacer(Modifier.height(12.dp))
                    Text(
                        text = stringResource(line),
                        style = MaterialTheme.typography.bodyLarge,
                        textAlign = TextAlign.Center,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                if (pairing == PairState.ConfirmLink) {
                    Spacer(Modifier.height(12.dp))
                    TextButton(onClick = onCancelLink) { Text(stringResource(R.string.cancel)) }
                }
                if (offerCable) {
                    Spacer(Modifier.height(24.dp))
                    if (!cableHelp) {
                        OutlinedButton(onClick = { cableHelp = true }) { Text(stringResource(R.string.cable_connect)) }
                    } else {
                        Text(
                            text = stringResource(R.string.cable_hint),
                            style = MaterialTheme.typography.bodyLarge,
                            textAlign = TextAlign.Center,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Spacer(Modifier.height(12.dp))
                        OutlinedButton(onClick = { openTetherSettings(context) }) {
                            Text(stringResource(R.string.cable_open_settings))
                        }
                    }
                }
                if (BuildConfig.DEBUG) {
                    // Debug builds only (spec §12.14): the listening test's source switch.
                    Spacer(Modifier.height(24.dp))
                    MicSourceSelector(refresh = devMenu)
                }
            }
        }

        if (devMenu) {
            DeveloperMenu(
                stats = stats,
                computer = computer,
                onForget = { pc ->
                    if (MicService.running) MicService.stop(context)
                    lifecycleScope.launch(Dispatchers.IO) {
                        hexToBytes(pc.fp)?.let { ComputerStore.remove(context, it) }
                    }
                    devMenu = false
                },
                onClose = { devMenu = false },
            )
        }
    }

    /**
     * Debug builds only: which microphone source the next Start uses, for the listening test (the
     * phone's own voice cleaning, or as little of it as the phone allows). [refresh] re-reads the
     * choice when the developer menu, which can change it too, opens or closes.
     */
    @Composable
    private fun MicSourceSelector(refresh: Boolean) {
        val context = LocalContext.current
        val unprocessed = remember {
            context.getSystemService(AudioManager::class.java)
                ?.getProperty(AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED)
        }
        val raw = rawSourceFor(unprocessed)
        var preset by remember(refresh) { mutableStateOf(presetFor(Engine.inputPreset, unprocessed)) }
        Column(Modifier.fillMaxWidth()) {
            Text(stringResource(R.string.mic_source_testing), style = MaterialTheme.typography.labelLarge)
            RadioGroup(
                listOf(
                    raw to if (raw == InputPreset.UNPROCESSED) R.string.dev_preset_raw else R.string.dev_preset_recognition,
                    InputPreset.VOICE_COMMUNICATION to R.string.dev_preset_voice,
                ),
                preset,
            ) {
                preset = it
                Engine.inputPreset = it
            }
        }
    }

    /** The "Advanced" view: technical text and numbers are allowed only here. */
    @Composable
    private fun DeveloperMenu(
        stats: EngineStats?,
        computer: SavedComputer?,
        onForget: (SavedComputer) -> Unit,
        onClose: () -> Unit,
    ) {
        val context = LocalContext.current
        val unprocessed = remember {
            context.getSystemService(AudioManager::class.java)
                ?.getProperty(AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED)
        }
        var preset by remember { mutableStateOf(presetFor(Engine.inputPreset, unprocessed)) }
        var transport by remember { mutableStateOf(Engine.devTransport) }
        var congestion by remember { mutableStateOf(Engine.devCongestion) }
        AlertDialog(
            onDismissRequest = onClose,
            confirmButton = { TextButton(onClick = onClose) { Text(stringResource(R.string.dev_close)) } },
            title = { Text(stringResource(R.string.dev_title)) },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    Text(stringResource(R.string.dev_input_preset), style = MaterialTheme.typography.labelLarge)
                    RadioGroup(
                        listOf(
                            InputPreset.VOICE_COMMUNICATION to R.string.dev_preset_voice,
                            InputPreset.UNPROCESSED to R.string.dev_preset_raw,
                            InputPreset.VOICE_RECOGNITION to R.string.dev_preset_recognition,
                        ),
                        preset,
                    ) {
                        preset = it
                        Engine.inputPreset = it
                    }
                    Spacer(Modifier.height(8.dp))
                    Text(stringResource(R.string.dev_transport), style = MaterialTheme.typography.labelLarge)
                    RadioGroup(
                        listOf(
                            DevTransport.QUIC to R.string.dev_transport_quic,
                            DevTransport.UDP_LEGACY to R.string.dev_transport_legacy,
                        ),
                        transport,
                    ) {
                        transport = it
                        Engine.devTransport = it
                    }
                    Spacer(Modifier.height(8.dp))
                    Text(stringResource(R.string.dev_congestion), style = MaterialTheme.typography.labelLarge)
                    RadioGroup(
                        listOf(
                            DevCongestion.FLOOR to R.string.dev_congestion_floor,
                            DevCongestion.DEFAULT to R.string.dev_congestion_default,
                        ),
                        congestion,
                    ) {
                        congestion = it
                        Engine.devCongestion = it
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
                        Text(
                            stringResource(
                                R.string.dev_net_stats,
                                s.rttUs.toString(),
                                s.cable.toString(),
                                s.diagnostic?.name ?: "-",
                                s.pcPort.toString(),
                                s.pcAddresses.joinToString(", "),
                            ),
                        )
                        Text(stringResource(R.string.dev_event_stats, *devEventStatsArgs(s)))
                    }
                    if (computer != null) {
                        Spacer(Modifier.height(8.dp))
                        OutlinedButton(onClick = { onForget(computer) }) { Text(stringResource(R.string.forget_pc)) }
                    }
                }
            },
        )
    }

    @Composable
    private fun <T> RadioGroup(options: List<Pair<T, Int>>, selected: T, onSelect: (T) -> Unit) {
        options.forEach { (value, label) ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .selectable(selected = selected == value, role = Role.RadioButton, onClick = { onSelect(value) }),
            ) {
                RadioButton(selected = selected == value, onClick = null)
                Text(stringResource(label))
            }
        }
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
