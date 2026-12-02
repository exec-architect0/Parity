# Detection vectors that actually say "unofficial client"

This list is deliberately narrow. It excludes signals that only say "unusual device" (custom ROM, emulator, root, missing Play Integrity) because those also fire on legitimate devices. Only two categories qualify:

- **A** — a singular signal that directly says the client is third-party.
- **B** — a co-sent combination whose specific shape implies a third-party client.

No proven **B** combination was found.

## A1 — `Cordial` channel token in the HTTP User-Agent

**Evidence**
- Default profile UA contains `Cordial RobloxApp/<version> (GlobalDist; Cordial)` (`native/init_params.cpp:452-455`).
- `roblox-app` / Quest UA contains `RobloxApp/<version>(GlobalDist; Cordial)` (`init_params.cpp:483`).
- `build_user_agent()` feeds `InitParams.userAgent`, which goes on the wire, not into local logs (`init_params.cpp:1846-1862`).
- Native-bridge challenge windows also keep the `Cordial` channel (`crates/cordial-runtime/src/webview.rs:676`, `:693-695`; `crates/cordial-shell/src/webview.rs:574-575`).
- Real Android client sends `GooglePlayStore RobloxApp/... (GlobalDist; GooglePlayStore)` (`crates/cordial-runtime/tests/user_agent.rs:24-33`, `docs/traces/README.md:95`).
- The token is not in Roblox's own `libroblox.so` or dex strings; it originates solely from Cordial.

**Scope:** Server — HTTP header on engine and WebKit requests.

**Confidence:** High that it is sent and is a direct third-party-client marker. Caveat: the `android-tablet` arm keeps `GooglePlayStore` tokens and only names the device `Cordial`, so it is weaker there.

## A2 — `FFlagUserLaunchedWithBloxstrap = True`

**Evidence**
- Games read it with `UserSettings():IsUserFeatureEnabled("UserLaunchedWithBloxstrap")` (`crates/cordial-runtime/src/flags.rs:447-452`).
- It is injected by the launcher, not a Roblox engine flag; default `True` (`flags.rs:454-459,472-479,488`).
- Bloxstrap's RPC test place displayed `YES` only after Cordial set it (`docs/fastflags.md:92,115`; `docs/releases/v0.13.1.md:179-185`).
- Not present in 2.748.0.1527 binary/dex strings, confirming injection.

**Scope:** Client → game Lua. **No observed transmission to a Roblox server.**

**Confidence:** High that it says "third-party launcher" and is read by a game; medium against "passed to Roblox servers". Included because it is the clearest direct marker in the code.

## B — combinations: none proven

No source, doc, or binary/dex evidence shows a co-sent combination that uniquely implies a third-party client. Examined and rejected:
- `x-client-channel-name` / `Roblox-Channel-Name`: Cordial passes `production`, matching the real client (`crates/cordial-runtime/src/bin/load.rs:3380-3390`; `docs/analysis/flag-init.md:1298`).
- Windows platform name + Android binary + `Cordial` device fields + no attestation: no verified behavioural difference (`docs/analysis/platform-identity.md:16-22,275-294`).

## Demoted: not third-party-client signals

- Google Play Integrity, remote attestation verdicts, Android emulator kick, player-integrity trust — device/emulator state, also broken on custom ROMs.
- Sign-in bot challenge — automation/bot verdict, not client category.
- `RBXEventTrackerV2` / BrowserTrackerId — device cookie; mocktail fails it and still plays (`docs/analysis/flag-init.md:1630-1633`).
- WebAuthn / Persona device integrity — identity verification.
- `DeviceParams`/`DeviceProfile` `Cordial` fields, `CordialFrameRateLimit`, update-service `Cordial/<version>` UA — unusual-device labels or non-Roblox endpoints.

## Limits

No server code was read. A1 is the only marker with direct evidence of reaching a Roblox endpoint. A2 is game-local. Neither is proven to have caused a ban; that needs a throwaway-account control run.
