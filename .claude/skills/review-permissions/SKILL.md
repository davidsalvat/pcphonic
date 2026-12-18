---
name: review-permissions
description: Checks that Android permissions are requested only when they are used and with a one-line explanation. Use it when touching AndroidManifest.xml, the Kotlin plugin or any flow that requests a permission.
---

1. Read `apps/mobile/**/AndroidManifest.xml` and list every `uses-permission`.
2. Compare it with the permissions table in `docs/DESIGN.md` §2. Any permission not in the table is a problem: ask before accepting it.
3. Always forbidden: `ACCESS_FINE_LOCATION`, `ACCESS_COARSE_LOCATION`, `CAMERA` (except the documented fallback), `READ_CONTACTS`, `READ_PHONE_STATE`, `SYSTEM_ALERT_WINDOW`.
4. Search the code for permission requests (`requestPermissions`, `ActivityResultContracts.RequestPermission`, plugin commands). For each one verify:
   - that it is triggered by a user action, not on app startup;
   - that the explanatory i18n string (`permissions.<name>.reason`) is shown first;
   - that a "no" is handled with an alternative path.
5. Return a table: permission, where it is requested, on demand?, explained?, handles denial?
