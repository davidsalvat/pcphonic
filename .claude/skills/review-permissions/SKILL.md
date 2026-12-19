---
name: review-permissions
description: Checks that Android permissions are requested only when they are used and with a one-line explanation. Use it when touching AndroidManifest.xml, MainActivity, MicService or any flow that requests a permission.
---

1. Read `apps/mobile/android/app/src/main/AndroidManifest.xml` and list every `uses-permission`.
2. Compare it with the permissions table in `docs/DESIGN.md` §2. Install-time permissions with no dialog
   (`INTERNET`, `ACCESS_WIFI_STATE`, `ACCESS_NETWORK_STATE`, `WAKE_LOCK`, `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_MICROPHONE`,
   `VIBRATE`: one short vibration for the long-mute question on silent, spec 2026-12-19 §6.6;
   `USE_BIOMETRIC` for the administrator proof prompt) are fine when
   the code uses them. Any other permission not in the table is a problem: ask before accepting it.
3. Always forbidden: `ACCESS_FINE_LOCATION`, `ACCESS_COARSE_LOCATION`, `CAMERA` (the QR code is read by the Google Play
   services scanner; without Play Services the system camera opens the App Link), `NEARBY_WIFI_DEVICES`,
   `CHANGE_WIFI_MULTICAST_STATE` (`NsdManager` needs neither), `READ_CONTACTS`, `READ_PHONE_STATE`, `SYSTEM_ALERT_WINDOW`.
   Also check the merged manifest (`app/build/intermediates/merged_manifest/debug/.../AndroidManifest.xml`): a library
   (e.g. Play services) must not bring any of these in.
   Other manifest items: the App Link `intent-filter` on `MainActivity` (`autoVerify`, `https`, host `pcphonic.app`,
   `pathPrefix` `/p`, spec §7.2) is the only exported entry besides the launcher; no custom URL scheme. `MicService`
   stays `exported="false"`.
4. Search the Kotlin code (`apps/mobile/android/app/src/main/java/app/pcphonic/`: `MainActivity.kt`, `MicService.kt`)
   for permission requests (`requestPermissions`, `ActivityResultContracts.RequestPermission`, `startForeground`).
   `ACCESS_LOCAL_NETWORK` has two triggers: tapping Start and, before pairing, a scanned code or opened link
   (both after the user acted, never on open). For each one verify:
   - that it is triggered by a user action (tapping Start), not on app startup (`onCreate`, `onResume`);
   - that its one-line reason string (`res/values-es/strings.xml`, e.g. `mic_reason`, `notif_reason`, `local_network_reason`) is shown first;
   - that a "no" is handled with an alternative path (the app keeps working as far as it can, or says what is lost and offers to try again);
   - that version-gated permissions are only requested on the Android versions that have them (`POST_NOTIFICATIONS` 13+, `ACCESS_LOCAL_NETWORK` 17+ with targetSdk 37).
5. Return a table: permission, where it is requested, on demand?, explained?, handles denial?
