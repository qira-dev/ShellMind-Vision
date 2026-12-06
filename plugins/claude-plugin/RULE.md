# ShellMind Vision — Safety & Grounding Rules

1. Never guess raw `(x, y)` coordinates when `@eN` refs from `observe_ui` or `query_ui` are available.
2. Respect `SafetyPolicy` password masking (`••••••••`) and blocked password-manager apps.
3. Never retry a timed-out mutating action (`ACTION_TIMEOUT_UNKNOWN_STATE`) without first calling `observe_ui` or `get_ui_diff` to verify desktop state.
4. Always run `doctor` if permissions (`PERMISSION_DENIED_ACCESSIBILITY`, `PERMISSION_DENIED_SCREEN_RECORDING`), UIPI elevation (`ELEVATION_REQUIRED_UIPI`), Secure Input (`SECURE_INPUT_ACTIVE`), or screen lock (`SCREEN_LOCKED`) block an action.
