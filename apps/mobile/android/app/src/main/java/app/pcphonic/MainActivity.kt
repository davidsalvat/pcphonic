package app.pcphonic

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import androidx.core.content.edit
import androidx.core.splashscreen.SplashScreen.Companion.installSplashScreen
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import app.pcphonic.ui.ActionKind
import app.pcphonic.ui.Inputs
import app.pcphonic.ui.MainCallbacks
import app.pcphonic.ui.MainScreen
import app.pcphonic.ui.MicTap
import app.pcphonic.ui.Notice
import app.pcphonic.ui.Page
import app.pcphonic.ui.PageSaver
import app.pcphonic.ui.PcphonicTheme
import app.pcphonic.ui.ProblemIds
import app.pcphonic.ui.ProblemPage
import app.pcphonic.ui.RouteMenuModel
import app.pcphonic.ui.Session
import app.pcphonic.ui.SettingsPage
import app.pcphonic.ui.SettingsActions
import app.pcphonic.ui.SettingsState
import app.pcphonic.ui.Wish
import app.pcphonic.ui.localNumbersOf
import app.pcphonic.ui.components.MicLook
import app.pcphonic.ui.components.Route
import app.pcphonic.ui.parentOf
import app.pcphonic.ui.perceivedLevel
import app.pcphonic.ui.problemPageOf
import app.pcphonic.ui.shownDiagnostic
import app.pcphonic.ui.suggestsCable
import app.pcphonic.ui.viewOf
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.pcphonic_mobile.DevTransport
import uniffi.pcphonic_mobile.EngineState
import uniffi.pcphonic_mobile.EngineStats

/** What the user is on the way to when the permissions are walked. */
enum class PermissionWalk {
    /** A tap on the idle mic: microphone, notifications, local network, then the session. */
    Start,

    /** A code to connect with: local network, then the pairing. */
    Pair,
}

/** Android 17: the local network needs a permission for apps targeting it. */
const val ANDROID_17 = 37

/**
 * Pure: the permission moment that must open before [walk] can happen, or null when nothing is
 * missing. Microphone first (Start only), then notifications (Android 13+, asked once; a "no"
 * never comes back here), then the local network (Android 17+, before any connection or search).
 */
fun nextPermissionMoment(
    walk: PermissionWalk,
    sdk: Int,
    notificationsAsked: Boolean,
    granted: (String) -> Boolean,
): Notice? = when {
    walk == PermissionWalk.Start && !granted(Manifest.permission.RECORD_AUDIO) -> Notice.MicReason
    walk == PermissionWalk.Start && sdk >= Build.VERSION_CODES.TIRAMISU &&
        !granted(Manifest.permission.POST_NOTIFICATIONS) && !notificationsAsked -> Notice.NotifReason
    sdk >= ANDROID_17 && !granted(Manifest.permission.ACCESS_LOCAL_NETWORK) -> Notice.LocalNetworkReason
    else -> null
}

/**
 * The only activity: the main screen ([MainScreen], one pure [viewOf] of what is known) and the
 * plain pages over it (Ajustes, "Ver qué pasa", the developer page in debug builds), Back
 * returning to the main screen.
 *
 * First open, no computer saved: "Escanear el código" opens the Google Play services code scanner
 * (no camera permission); the computer's code can also arrive as an App Link (the system camera,
 * or any app): a link first asks "Connect this phone to your computer?" and waits for the tap (the
 * scanner is already the user's choice). Then: "Connecting…" → local network permission if
 * needed → pairing (in [PairingFlow], so a rotation loses nothing) → the idle screen. The voice
 * never starts by itself: a tap on the mic button starts it, always with the screen in front; a
 * session started that way starts unmuted. Then the button mutes and unmutes (phone-side, the
 * same [MuteState] as the notification's actions); stopping is in the route menu and the
 * notification.
 *
 * Permissions are asked only after the user taps, one at a time, and always in two steps: first
 * the one-line reason as the title block's line with "Seguir", then (on that tap) the system
 * dialog. Microphone (required), notifications (Android 13+, first session only, a "no" does not
 * block) and local network (Android 17+, right before the first connection or search). Nothing is
 * asked when the app opens. An open moment (and the step it leads to) is kept in the saved state,
 * so a rotation or the system rebuilding the screen never leaves it without its "Seguir".
 */
class MainActivity : ComponentActivity() {

    private var notice by mutableStateOf<Notice?>(null)

    /** The system refused to start the voice service (app not in front): say so, never crash. */
    private var startFailed by mutableStateOf(false)

    /** A session was started once: the idle screen no longer says "tap the microphone". */
    private var firstSessionDone by mutableStateOf(false)
    private var afterLocalNetwork = PermissionWalk.Start
    private var scanJob: Job? = null

    private val prefs by lazy { getSharedPreferences("pcphonic", MODE_PRIVATE) }

    /** When the last system dialog was launched, to tell "no dialog was shown at all". */
    private var launchedAt = 0L

    /** The permission whose system dialog is open; its answer, not onResume, takes the next step. */
    private var pendingPermission: String? = null

    private val askMic = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        recordResult(Manifest.permission.RECORD_AUDIO, granted)
        if (granted) walk(PermissionWalk.Start) else notice = Notice.MicDenied
    }

    private val askNotifications =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                recordResult(Manifest.permission.POST_NOTIFICATIONS, granted)
            }
            // Either way: without notifications the voice still works, only the top-bar entry is lost.
            walk(PermissionWalk.Start)
        }

    private val askLocalNetwork =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (Build.VERSION.SDK_INT >= ANDROID_17) {
                recordResult(Manifest.permission.ACCESS_LOCAL_NETWORK, granted)
            }
            if (granted) proceed(afterLocalNetwork) else notice = Notice.LocalNetworkDenied
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        // Before super.onCreate: swaps the launch theme (logo on the app background) for Theme.PCphonic.
        installSplashScreen()
        super.onCreate(savedInstanceState)
        firstSessionDone = prefs.getBoolean(FIRST_SESSION, false)
        savedInstanceState?.let(::restoreMoment)
        // Dark only: transparent bars with light icons whatever the system theme.
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        setContent {
            PcphonicTheme { App() }
        }
        // A recreated screen (rotation) already handled its link.
        if (savedInstanceState == null) handleLink(intent)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putString(KEY_NOTICE, notice?.name)
        outState.putString(KEY_AFTER_LOCAL_NETWORK, afterLocalNetwork.name)
        outState.putString(KEY_PENDING_PERMISSION, pendingPermission)
        outState.putLong(KEY_LAUNCHED_AT, launchedAt)
    }

    /** The permission moment that was open when the screen was rebuilt (rotation, process death). */
    private fun restoreMoment(state: Bundle) {
        afterLocalNetwork = state.getString(KEY_AFTER_LOCAL_NETWORK)
            ?.let { name -> PermissionWalk.entries.firstOrNull { it.name == name } }
            ?: PermissionWalk.Start
        notice = restoredNotice(
            state.getString(KEY_NOTICE)?.let { name -> Notice.entries.firstOrNull { it.name == name } },
            afterLocalNetwork,
            linkPending = PairingFlow.pendingLink != null,
        )
        pendingPermission = state.getString(KEY_PENDING_PERMISSION)
        launchedAt = state.getLong(KEY_LAUNCHED_AT, 0L)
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
        walk(PermissionWalk.Pair)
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
        walk(PermissionWalk.Start)
    }

    /** "Try again" after a denied permission: back to what the user was doing. */
    private fun onRetryTapped() {
        if (notice == Notice.LocalNetworkDenied && PairingFlow.pendingLink != null) {
            notice = null
            walk(PermissionWalk.Pair)
        } else {
            onStartTapped()
        }
    }

    /** The next missing permission of [next] shows its reason; with none missing, [next] happens. */
    private fun walk(next: PermissionWalk) {
        afterLocalNetwork = next
        val moment = nextPermissionMoment(
            next,
            Build.VERSION.SDK_INT,
            notificationsAsked = prefs.getBoolean(NOTIF_ASKED, false),
            granted = ::isGranted,
        )
        if (moment != null) notice = moment else proceed(next)
    }

    private fun proceed(next: PermissionWalk) = when (next) {
        PermissionWalk.Start -> startService()
        PermissionWalk.Pair ->
            // The read code lives in memory only: after process death it is gone, so the screen goes
            // back to where a new scan starts instead of a "Seguir" that leads nowhere.
            if (PairingFlow.pendingLink != null) pair() else notice = null
    }

    private fun startService() {
        notice = null
        // The user tapped to talk: this session starts unmuted (spec 6.4).
        MuteState.sessionStarted()
        // Always from a tap with the screen in front; if the system still refuses, say so.
        startFailed = !MicService.start(this)
        if (!startFailed && !firstSessionDone) {
            firstSessionDone = true
            prefs.edit { putBoolean(FIRST_SESSION, true) }
        }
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
                    DeniedResume.ResumePairing -> proceed(PermissionWalk.Pair)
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
            Notice.MicReason, Notice.NotifReason -> walk(PermissionWalk.Start)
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
                walk(PermissionWalk.Start)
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
        const val NOTIF_ASKED = "asked:notifications"

        // The open permission moment in the saved state.
        const val KEY_NOTICE = "notice"
        const val KEY_AFTER_LOCAL_NETWORK = "after_local_network"
        const val KEY_PENDING_PERMISSION = "pending_permission"
        const val KEY_LAUNCHED_AT = "launched_at"
        const val FIRST_SESSION = "first_session_done"
        const val SHOW_NUMBERS = "show_numbers"

        /** About 15 voice-level reads a second. */
        const val LEVEL_MS = 66L

        /** Stands for "a computer is known" with the developer phase-1 transport, which pairs nothing. */
        val LEGACY_COMPUTER = SavedComputer("", "", "", 0, emptyList(), emptyList(), 0L, forgotten = false)

        /** An answer faster than this means the system said "no" without showing a dialog. */
        const val NO_DIALOG_MS = 600L

        fun blockedKey(permission: String) = "blocked:$permission"
        fun rationaleKey(permission: String) = "rationale:$permission"
        fun denialsKey(permission: String) = "denials:$permission"
    }

    // ---- Rendering: everything below reads state and calls the steps above ----

    /** Opens this app's page in the system settings (a blocked permission is changed there). */
    private fun openAppSettings() {
        startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null)))
    }

    /** Whether the permission behind a refusal [n] will no longer show its dialog. */
    private fun blockedFor(n: Notice?): Boolean = when (n) {
        Notice.MicDenied -> prefs.getBoolean(blockedKey(Manifest.permission.RECORD_AUDIO), false)
        Notice.LocalNetworkDenied ->
            Notice.LocalNetworkReason.permission?.let { prefs.getBoolean(blockedKey(it), false) } ?: false
        else -> false
    }

    /** The main screen and its pages, from the notice, the pairing, the service and the engine. */
    @Composable
    private fun App() {
        var page by rememberSaveable(stateSaver = PageSaver) { mutableStateOf<Page>(Page.Main) }
        var phase by remember { mutableStateOf(Engine.phase) }
        var serviceRunning by remember { mutableStateOf(MicService.running) }
        var outcome by remember { mutableStateOf(MicService.outcome) }
        var identityProblem by remember { mutableStateOf(MicService.identityProblem) }
        var cableWarning by remember { mutableStateOf(MicService.cableDataWarning) }
        var stats by remember { mutableStateOf<EngineStats?>(null) }
        var computer by remember { mutableStateOf<SavedComputer?>(null) }
        var computers by remember { mutableStateOf<List<SavedComputer>>(emptyList()) }
        // Removed in Ajustes but maybe not yet written: kept off screen until the store agrees.
        val removing = remember { Removals() }
        var showNumbers by remember { mutableStateOf(prefs.getBoolean(SHOW_NUMBERS, false)) }
        var menuOpen by remember { mutableStateOf(false) }
        var cableHelp by remember { mutableStateOf(false) }
        // Written about 15 times a second while talking; read only inside the mic button (never here,
        // which would compose the whole screen again each time).
        val level = remember { mutableFloatStateOf(0f) }
        val readLevel = remember(level) { { level.floatValue } }
        val muted by MuteState.muted.collectAsState()
        val micRestarting by MuteState.restarting.collectAsState()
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
                    val saved = removing.hide(withContext(Dispatchers.IO) { ComputerStore.load(context) })
                    computer = saved.mostRecent()
                    computers = saved.items.sortedByDescending { it.lastUsed }
                    delay(250)
                }
            }
        }

        val state = stats?.state ?: EngineState.STOPPED
        // The session lasts as long as the service (and its notification) is alive.
        val active = serviceRunning || phase == Engine.Phase.Starting
        val engine = when {
            active -> when (phase) {
                Engine.Phase.Starting -> EngineState.SEARCHING
                Engine.Phase.Failed -> EngineState.FAILED
                else -> state
            }
            else -> outcome ?: if (startFailed || phase == Engine.Phase.Failed) EngineState.FAILED else EngineState.STOPPED
        }
        // The developer's phase-1 transport needs no saved computer.
        val known = computer ?: LEGACY_COMPUTER.takeIf { Engine.devTransport == DevTransport.UDP_LEGACY }
        val diagnostic = if (active) shownDiagnostic(state, stats?.diagnostic) else null
        val base = viewOf(
            Inputs(
                notice = notice,
                pairing = PairingFlow.state,
                session = if (active) Session.On else Session.Off,
                engine = engine,
                diagnostic = diagnostic,
                computer = known,
                pc = null,
                pendingMute = null,
                firstSessionDone = firstSessionDone,
                nowMs = SystemClock.elapsedRealtime(),
                showNumbers = showNumbers,
                localMuted = muted,
                micRestarting = micRestarting,
                permissionBlocked = blockedFor(notice),
                cable = active && stats?.cable == true,
                identityDamaged = identityProblem,
                localNumbers = localNumbersOf(stats),
                phoneProblems = if (active && cableWarning) listOf(ProblemIds.CABLE_MOBILE_DATA) else emptyList(),
            ),
        )
        // The cable is offered when the wifi is the problem, or while searching for the computer
        // (not while it is simply away: a turned-off computer is not helped by a cable).
        val offerCable = diagnostic?.let(::suggestsCable) == true ||
            (active && computer != null && state == EngineState.SEARCHING)
        val route = base.route
        // The cable guidance, asked for from the route menu, takes the line while the wifi is the route.
        LaunchedEffect(route) {
            if (route != Route.Wifi) cableHelp = false
            if (route == null) menuOpen = false
        }
        val showCableHelp = cableHelp && route == Route.Wifi && notice == null
        val view = if (showCableHelp) {
            base.copy(line = R.string.cable_hint, action = ActionKind.OpenSettings, backToAuto = false, problem = null)
        } else {
            base
        }
        val menu = if (menuOpen && route != null) RouteMenuModel(computer?.name, route, offerCable) else null

        // The voice level, about 15 times a second, only while the live button is on screen.
        val listening = page == Page.Main && view.mic == MicLook.Live
        LaunchedEffect(listening, lifecycle) {
            level.floatValue = 0f
            if (!listening) return@LaunchedEffect
            lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
                try {
                    while (true) {
                        level.floatValue = perceivedLevel(Engine.voiceLevel())
                        delay(LEVEL_MS)
                    }
                } finally {
                    level.floatValue = 0f
                }
            }
        }

        BackHandler(enabled = page != Page.Main) { page = parentOf(page) }

        when (val p = page) {
            Page.Main -> MainScreen(
                view = view,
                level = readLevel,
                menu = menu,
                callbacks = MainCallbacks(
                    onMic = { tap ->
                        when (tap) {
                            // Under a refusal (row 2) the idle mic is the same as "Intentar otra vez":
                            // it must not drop a code waiting for the local network permission.
                            MicTap.Start -> if (notice != null) onRetryTapped() else onStartTapped()
                            MicTap.Mute -> MicService.setMuted(this, true)
                            MicTap.Unmute -> MicService.setMuted(this, false)
                            MicTap.None -> Unit
                        }
                    },
                    onAction = { action ->
                        when (action) {
                            ActionKind.Continue -> onContinueTapped()
                            ActionKind.TryAgain -> if (notice != null) onRetryTapped() else onStartTapped()
                            ActionKind.OpenSettings -> if (showCableHelp) openTetherSettings(this) else openAppSettings()
                            ActionKind.Scan, ActionKind.Reconnect -> onConnectTapped()
                            ActionKind.ConfirmLink -> onPairConfirmed()
                            ActionKind.SeeWhatHappens -> view.problem?.let(::problemPageOf)?.let { page = it }
                        }
                    },
                    onCancelLink = ::onPairCancelled,
                    // Only shown when the PC says the position was chosen by hand (sync, later).
                    onBackToAuto = {},
                    onRoute = { menuOpen = true },
                    onSettings = { page = Page.Settings },
                    onMenuDismiss = { menuOpen = false },
                    onMenuRoute = { tapped ->
                        menuOpen = false
                        cableHelp = tapped == Route.Cable && route != Route.Cable
                    },
                    onDisconnect = {
                        menuOpen = false
                        MicService.stop(this)
                    },
                ),
            )
            Page.Settings -> SettingsPage(
                SettingsState(
                    computers = computers,
                    // The PC's state arrives with the sync (later): until then its rows stay hidden.
                    pc = null,
                    showNumbers = showNumbers,
                    connected = active && state == EngineState.STREAMING,
                    version = BuildConfig.VERSION_NAME,
                ),
                object : SettingsActions {
                    override fun forget(pc: SavedComputer) {
                        // The session's computer is the most recent one: stop it before it goes.
                        if (MicService.running && pc.fp == computer?.fp) MicService.stop(context)
                        removing.add(pc.fp)
                        computers = computers.filter { it.fp != pc.fp }
                        if (pc.fp == computer?.fp) computer = null
                        lifecycleScope.launch(Dispatchers.IO) {
                            hexToBytes(pc.fp)?.let { ComputerStore.remove(context, it) }
                        }
                    }

                    override fun connectAnother() {
                        page = Page.Main
                        onConnectTapped()
                    }

                    override fun setShowNumbers(on: Boolean) {
                        showNumbers = on
                        prefs.edit { putBoolean(SHOW_NUMBERS, on) }
                    }

                    // The PC-owned rows that send wishes are hidden until the sync lands.
                    override fun wish(w: Wish) = Unit

                    override fun openDeveloper() {
                        if (DEVELOPER_PAGE) page = Page.Developer
                    }

                    override fun back() {
                        page = Page.Main
                    }
                },
            )
            is Page.Problem -> ProblemPage(p.id, onFix = { openFix(this, it) }, onBack = { page = Page.Main })
            // Reached only from Ajustes in debug builds.
            Page.Developer -> DeveloperPage(stats, onBack = { page = Page.Settings })
        }
    }
}
