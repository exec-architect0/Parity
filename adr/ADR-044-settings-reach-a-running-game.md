---
title: "ADR-044: Settings that can change reach a running game"
---
**Status:** accepted; the transport in decisions 2, 3 and 5 is superseded by [ADR-055](/adr/ADR-055-the-launcher-and-the-runtime-are-two-programs) (2026-10-08). The classification below, the reasons in it, and everything after it stand.
**Date:** 2026-09-30
**Related:** [ADR-055](/adr/ADR-055-the-launcher-and-the-runtime-are-two-programs), [ADR-003](/adr/ADR-003-plugin-isolation), [ADR-007](/adr/ADR-007-host-resources-are-brokered), [ADR-012](/adr/ADR-012-profiles-and-instances), [ADR-019](/adr/ADR-019-development-control-surface), [ADR-038](/adr/ADR-038-plugin-hot-swap)

## Decision

1. **Each setting is either live or next-launch, and the row says which.** Live
   settings are sent to every client the shell started, as soon as `shell.json`
   changes. Next-launch rows carry "Applies at next launch". The classification
   is `live::CLASSIFICATION`, a table with a reason per key; a test fails if
   `ShellConfig` gains a key that is not in it.
2. **A new socket, not devctl.** The client listens on
   `<profile>/live/settings.sock`, in a `0700` directory, always on. devctl
   (ADR-019) is opt-in and can inject input and capture frames; switching it on
   for everyone to move a slider would be the wrong trade. The live socket has
   two verbs, `set` and `get`, and `set` accepts only the keys in
   `cordial_shell::live_wire::KEYS`. Unknown keys are reported back and ignored;
   a bad value refuses the whole message. Nothing runs, reads a file, or reaches
   the engine. Plugins cannot open it: the sandbox does not bind the profile
   (ADR-003, ADR-007). No peer-credential check sits on top; the only account that
   can open the path is the user's own, which can equally edit `shell.json`.
3. **One trigger.** The shell watches the config directory (GIO monitor, so
   rename-saves are seen), debounces 150 ms, parses strictly, and pushes the
   keys that moved. The shell's own saves, hand edits and a second shell
   instance all arrive this way, so no settings row has to call anything. A
   file that fails to parse changes nothing; it is not read as the defaults.
4. **Client side, each live setting is an atomic** in the module that uses it
   (two are not: the audio sink is a string the backend owns, and gamemode is a
   registration with a daemon), initialised from the launch environment. The launch environment is still
   set, so a client started by hand or by an older shell behaves as before.
5. **A client that has not answered yet is retried** once a second for about
   half a minute, then left until the wanted values change. A client registers
   with the values its environment carried, so a change made while it loads is
   delivered when its socket appears.

## What replaced the socket (2026-10-08)

Decision 2's socket, `<profile>/live/settings.sock` with its connect-per-request
`set` and `get`, is gone. The same two operations are `settings.set` and
`settings.get` on the persistent `cordial.runtime/1` connection the client
serves at `<profile>/runtime/<session>/ctl.sock`, in a `0700` directory the
launcher makes (ADR-055, `docs/runtime-spec.md`). What did not change:

- **The closed key set** is `cordial_protocol::settings::KEYS`, ten keys, and
  nothing runs, reads a file, or reaches the engine. An unknown key is named in
  the reply's `ignored` and the rest apply; a known key with a bad value refuses
  the whole message. The code that applies a key is `live_settings::apply`,
  moved nowhere, so every test of it carries over.
- **One trigger** (decision 3). The launcher watches `shell.json`, debounces,
  parses strictly and sends what moved.
- **Delivery is retried** (decision 5): the connection is opened once a second
  for about half a minute after the spawn, and a settings change made while the
  client loads is sent when the connection is up.

What changed: the launcher **asks first**. On connecting it reads `settings.get`
and diffs against what the client says it is running, not against what the
launch environment was assumed to have given it. And the client **declares** how
each key reaches it. The table below is now that declaration for the built-in
runtime, `cordial_runtime::control::declared_settings`: the ten wire keys `live`,
and `graphics`, `graphics_optimization_mode`, `present_mode`, `mangohud`,
`vkbasalt` and `unpacked_plugins` `next-launch`. The launcher reports a changed
next-launch key as applying at the next launch and does not send it; the
launcher's own copy, `live::CLASSIFICATION`, is the fallback for a runtime that
did not answer and the check that no `shell.json` key was left undecided.

## Classification

| Key | Applies | Reason |
|---|---|---|
| `pointer_acceleration` | live | read on every locked-pointer motion event |
| `throttle` | live | the pump reads it each tick (it used to be read once) |
| `close_on_leave` | live | consulted when the log reports leaving a game |
| `carry_launch_ticket` | live | consulted each time a link is translated |
| `gamepad` | live | the pump polls it each tick; switching off sends a disconnect for every announced pad |
| `gamemode` | live | registration with gamemoded is per pid; the client registers or withdraws on the spot |
| `graphics`, `graphics_optimization_mode` | next launch | settled before engine initialisation |
| `present_mode` | next launch | a swapchain field; only the engine rebuilds swapchains, see below |
| `mangohud`, `vkbasalt` | next launch | Vulkan layers load at instance creation |
| `audio_output` | live | the playing streams are re-linked to the new sink in place; see below |
| `audio_input` | live | an open capture stream is re-linked to the new source in place; with none open nothing is opened and the choice is used the next time Roblox records; see below |
| `title_bar` | live | revealed, hidden or restyled on the game window in place |
| `roblox`, `profile`, `fullscreen_accel` | next launch | built or chosen at launch |
| `unpacked_plugins` | next launch | the reconciler never sees unpacked plugins, by design (ADR-038) |
| `appearance`, `automatic_updates`, `download_on`, `marketplace_*`, `multi_instance_warning_seen` | shell | read by the shell itself |

## Audio output

`audio_output` was next-launch because the PipeWire backend cached the sink name
in a function-local static. The cache is now a mutex-guarded string seeded from
`CORDIAL_AUDIO_SINK`, and a change re-links the streams that are already
playing. **The engine's streams are not recreated**: its OpenSL ES players and
AAudio streams keep their `pw_stream`, buffers and callbacks, so nothing FMOD
holds goes stale and the mixer sees no gap.

How the move is made was the part that needed measuring. The obvious route,
`pw_stream_update_properties` with a new `target.object`, returns success on
WirePlumber 0.5.14 (PipeWire 1.6.8) and leaves the link where it was; a stream
left on one sink was still on it four seconds and two updates later. What does
move it is what `pw-metadata <node> target.object <sink>` and `pactl
move-sink-input` do: write `target.object` for the stream's node into the
`default` metadata. A sink name goes in as `Spa:String`. Going back to the
system default is `-1` as `Spa:Id`; *deleting* the key is not the same thing, it
restores the sink the stream was opened on.

Measured with `tools/audio-switch-e2e.py`, which plays through the same
`CallbackStream` and `PlaybackStream` the engine uses, changes sink the way the
socket does, and reads the links out of `pw-dump` after each step: A to B to A to
the system default, for both the AAudio path (the default) and the OpenSL ES
path, all four links where they should be; the control, asking for the sink the
stream is already on, stays put. The AAudio stream delivered 47.5 to 48.0 thousand
frames a second across the whole run against a negotiated 48 000, which a
torn-down-and-rebuilt stream would not.

What this does not cover, and the reply says so: a host backend other than
PipeWire (`CORDIAL_AUDIO_HOST=pulse|alsa|oss`) has no sink to re-link a stream
between, so the choice applies to streams opened afterwards and the client
reports that in `notes`. Other session managers than WirePlumber, or a session
with no `default` metadata, are **INFERRED**: the client checks for the metadata
object and reports its absence instead of claiming the move. The client itself
was not run for this change; the native backend and the socket handler were
exercised separately.

## The in-experience Output Device list is FMOD's, and it is one entry

Roblox's **Settings → Audio → Output Device** inside an experience reads
`Default (Android audio output)` and expands to a single `Android audio output`.
That is not a framework call Cordial stubs out, and filling it in is not
something the framework layer can do:

- The name is FMOD's own for its Android output driver, compiled into
  `libroblox.so`; it is FMOD's driver list being displayed, not a list Roblox
  built by asking Android.
- `libroblox.so` contains no `android/media/AudioManager` and no
  `android/media/AudioDeviceInfo` class name at all, and none of
  `AudioDeviceCallback` or `MediaRouter`. The nine `AudioManager` string hits are
  WebRTC voice-chat sources (`Client/WebRTC/audio/src/android/...`).
- The APK's four `AudioManager.getDevices` call sites are WebRTC voice-engine
  logging and type checks, and Cordial does not run the dex anyway.

Android has one audio route and its framework, not the app, chooses it, so a
device list there has nothing to enumerate. On the desktop the choice the row
would offer is `audio_output` above, in Cordial's own **Settings → Audio**,
which lists real PipeWire sinks and moves the playing streams between them.

## Microphone

`audio_input` is the output row's twin: **Settings → Audio → Microphone**, stored
as a PipeWire source's `node.name`, launched as `CORDIAL_AUDIO_SOURCE`, and sent
live as the `audio_input` key. Unset or empty follows the session's default
source, which is what happened before the row existed. A chosen source that is
not in the session when a recording opens falls back to the default and says so
on the client's stderr; the choice is kept for when it returns.

**Choosing a microphone opens nothing.** This is the rule at the top of
`native/audio_classes.cpp` and the row is built around it. The list comes from
`cordial_audio_sources`, which walks PipeWire's registry and copies two strings
per node; a capture stream exists only between Roblox starting a recording and
stopping it. A live change moves an open capture stream the way the output side
moves a playback one (the `target.object` write into the `default` metadata) and
otherwise stores the choice, and the reply's `notes` says there was nothing to
move. `audio_devices.rs` has a test that reads the backend's open-capture count
before and after listing and wants zero both times.

Measured 2026-10-05 against the session's real WirePlumber with two null
`Audio/Source` nodes made for the purpose, reading `pw-link -l` and the links in
`pw-dump` from `audio_probe`'s `AUDIO_PROBE_SNAPSHOT` hook at the moment the
stream was open (the OpenSL ES `record` and the AAudio `aaudio-record` commands
reach `CaptureStream::open`; nothing signed out reaches it through the engine).
With `CORDIAL_AUDIO_SOURCE` set the capture node was linked to that null source
on both paths, and with it unset or empty to the session's default source, the
control. A live change from one null source to the other, and from a null source
to the system default, moved the one open stream each time. A name the session
does not have fell back to the default with a warning, once per open. The
`default.audio.source` metadata was the same before and after. The call in
`audio_classes.cpp` (`AudioRecord` and `WebRtcAudioRecord`) shares the helper but
has no harness here, so its use of the choice is **INFERRED** from the build.

Sink monitors are not offered. PipeWire reports a monitor as a port on its
sink, not as an `Audio/Source` node, so "record what the speakers play" is not
reachable from this row.

Four places open the microphone (`AudioRecord` and `WebRtcAudioRecord` in
`audio_classes.cpp`, the OpenSL ES recorder, the AAudio input stream) and all
four read the one choice, through `configured_input_device` and
`resolve_input_target`. The comment at the top of `audio_classes.cpp` still
says three; the AAudio input path arrived after it was written.

Roblox's own in-game device list is still empty of anything useful: it is
FMOD's, it shows one "Android audio output" driver, and filling it would mean
patching the engine, which ADR-001 and ADR-003 rule out. This row is Cordial's
routing and the only microphone choice there is.

## GameMode

`cordial_runtime::gamemode` (moved out of `load.rs` so the socket can reach it)
keeps a wish and a fact: whether the setting is on, and whether gamemoded has
said yes to `RegisterGame`. A live change stores the wish and, once startup
registration has run, asks the daemon for whatever differs. A change that arrives
before that only stores the wish, which startup then honours instead of the
environment. The call runs on its own thread and is waited for 1.5 s, because
`call_method` blocks for as long as the daemon takes and the socket serves one
peer at a time; a slow daemon gets a note saying the request is still in flight.
A daemon that declines, or is not there (the ordinary case), leaves the client
unregistered and the reply says why.

Checked against the session's real `gamemoded`, asking it `QueryStatus` for the
test process afterwards: 0 before, 2 (registered) after a live enable, 0 after a
live disable. The rest is unit tests against a fake daemon: one `RegisterGame`
and one `UnregisterGame` for an on and an off, nothing sent for a repeat, a
declined or absent daemon leaving the client unregistered.

## Controllers

`gamepad::enabled` was a `OnceLock` read from the environment. It is an atomic
now, and turning it off makes the pump's next `poll` (the thread the engine's
natives are called from) send `deliver_gamepad_disconnect` for every pad that had
been announced and close the device files. That is the call an unplugged
pad already gets, so the engine is being asked to handle nothing it does not
handle when somebody pulls a cable. A pad that was opened but never announced
gets no disconnect: the engine was never told it existed. Turning it on needs
nothing: the two-second rescan finds the pads and announces them as at launch.

Unit tests cover the withdrawal with an injected disconnect (announced pads told
once, unannounced ones not, files released, a second tick a no-op) and the switch
changing in both directions after it was seeded. **No pad was attached for
this, and the client was not run, so the engine's reaction to the disconnect is
INFERRED** from its being the unplug path, not observed.

## Fullscreen inside an experience

Roblox's **Settings → Display & Graphics → Fullscreen**, the switch inside an
experience, changes nothing about a Cordial window. On the build this was
measured against (2.748.0.1527, signed in, in an experience) it also reaches
nothing the engine owns, so there is no signal a framework layer could act on.
Four channels were watched with the switch flipped both ways:

- `GameActivity.setWindowFlags` — not called. `CORDIAL_TRACE_WINDOW_FLAGS=1`
  prints every call, and printed the startup one and nothing else.
- the app bridge — no `ToggleFullscreen` and no `FullscreenChanged`.
- the engine's own log — no line at all in the window the flip happened in.
- the engine's settings file — `GlobalBasicSettings_13.xml` was rewritten at
  10:12:31 when the experience was left, and `Fullscreen` stayed `false`.

**The fourth is the one that settles it, because it has a control inside the
same session.** `PerformanceStatsVisible`, flipped beside the switch, *was*
persisted by that same write — so the file is written for settings of this kind,
the write is not late, and the Fullscreen switch is not a `UserGameSettings`
property at all. It is also not honoured on the way back in: with the key set to
`true` by hand before launch, the startup call was byte for byte the one made
with it false, and no fullscreen request appeared.

What Android's window does is Java's, and it does not wait for this switch.
`ExperienceSession.p0()` installs a system-UI-visibility listener and calls `H()`,
`Y(int)` is the listener that calls it again when the bars come back, and `H()` is
`View.setSystemUiVisibility` — read as call targets out of the APK's dex, not a
decompilation. That is an activity keeping its own bars hidden; nothing in it asks
the engine's Fullscreen row for permission, and the row's request does not reach it
either — no APK file and neither CoreGui patch names the handler that request looks
for, so the call is inert on every ABI this APK carries. **The phone has no windowed
mode for the row to leave, which is why the same dead switch is invisible there and
an error here — INFERRED**, because `FullscreenEnabler` is the half of the pair this
build does not carry. No desktop
client runs Roblox's Java. Nor is there anything to answer on the engine's side:
`setSystemUiVisibility`, `SYSTEM_UI_FLAG_FULLSCREEN`, `setDecorFitsSystemWindows`
and `getWindowInsetsController` are each absent from `libroblox.so`'s strings, so
the engine never asks the platform for immersive mode on any build.

**The engine's own `ToggleFullscreen` is a lookup that nothing fills.** Lua asks
for fullscreen through exactly one member in this build — `GuiService:ToggleFullscreen`,
`RobloxScriptSecurity`, no arguments, no return — and its implementation is not a
platform call at all. It builds the string `ToggleFullScreen` and keys a handler
table at `+0x848` of a process-wide singleton with it. Nothing in `libroblox.so`
installs a handler under that name: the literal occurs twice in the 118 MB image,
once as that lookup key at `0x50a640` and once inside the texture path
`rbxasset://textures/ui/ToggleFullScreen_ds.png` at `0x5720dd`. A missing entry is
not an error there — the function takes its early exit and returns — which is why
every channel above reads the same whether the switch is flipped or not, and why
the row's read-back can never change.

The member was found rather than recalled. Its name sits at `0x3531f3`, registered
by the static block at `0x1e99d95` alongside the rest of `GuiService`'s members with
the implementation pointer `0x47dbdaa`; the registrar stores that pointer at `+0xa8`
of the descriptor. `ToggleFullscreen` differs from its neighbours only in being the
one member whose body consults a host table.

Two things this does not settle, and they are why the row's route to that member is
still INFERRED. `FullscreenEnabler` is a CorePackage the shipped CoreGui does not
carry, so the `ToggleFullscreen` the row calls cannot be read here; and a handler
could in principle be installed from outside the engine image, which is a host's
job. Cordial's framework layer installs nothing of that kind, and inventing one
would mean acting on a request the engine never made.

**The state the row reads is a settings property, and its load path is the one
stable channel found.** `UserGameSettings.Fullscreen` is a `Data` property whose
value is the byte at `+0x161` of the settings singleton: the `InFullScreen()`
getter at `0x24e075c` returns it, the reflecting setter at `0x59ec602` writes it
and fires the change event, and the descriptor setter at `0x59e7a08` compares
against it before forwarding. The property registers at `0x1d66adc` under the
name at `0x4b98dc` with that same getter, and the settings save path reads the
byte back out (two readers, `0x59eaccc` and `0x59ebd5d`) — which is the
`<bool name="Fullscreen">` line in `GlobalBasicSettings_13.xml`. Loading runs
through the descriptor, so the file the host already owns is a truthful mirror
input: write the key, and the engine's own deserialisation carries it into the
byte the row reads. **That it does so is INFERRED from the descriptor mechanism,
not measured** — the earlier hand-set test only watched window flags, which the
load path never touches. The inference is nevertheless the only one available:
the reflecting setter has no direct callers and no data pointers in the image,
and the settings cluster function (`0x59ea26a`, modes 3 and 4) only reads the
byte, in both modes, to write documents — so no other writer exists for a load
to use. The JNI route is closed statically as well as by
measurement: the `0x280480` flags word occurs once in the image, at `0x2ca2d55`,
passed with a zero mask by activity bring-up code, and no other site constructs
window flags. Reading the byte at runtime would tell the truth but not stably —
`+0x161` is a layout offset in a stripped binary and moves whenever the struct
does — while the XML key is a public serialisation format that has not changed
its version in years. Experiments outstanding: key true at launch, then the
row's reading, a click, and the byte after an F11 transition.

**Actuation: register the handler the engine is asking for.**
`crates/cordial-runtime/src/fullscreen_handler.rs` performs, on the desktop
host's behalf, the registration the Android build never does. At startup it
derives every engine address by pattern from the loaded image — impl via its
xref to the lookup-key string, map displacement and call targets from the
impl's own instruction shapes, insert function via the hash finaliser it
shares with the find path — with masked fingerprints recorded in
`docs/analysis/fullscreen-handler.md`. Any ambiguity aborts registration for
the session. The insert itself is performed by the engine's own
`__insert_unique` under the engine-interned key, so the node is
engine-allocator-owned; the handler object and its control block are statics
in Cordial's binary, the control block's pointee left null so the engine's
intrusive-release deleter has nothing foreign to touch. Read-back is verified
by replicating the find walk before the handler is armed; failure rolls the
node back out and disables. When armed, a click reaches `apply` with the
engine's own toggle target: Cordial fullscreens through the usual funnel and
the reflecting setter records the new state in the byte, so the row's next
sync agrees with the window — switch semantics, not toggle-relative-to-proxy.
This is the named ADR-001 amendment below; it writes engine heap structures
the engine itself maintains, calls three fingerprinted engine functions
(interner, insert, setter), and executes no patched code.

Fallback, and the reason the bar can be this high: if registration does not
arm, `crates/cordial-runtime/src/fullscreen_row.rs` answers the click from the
re-entrancy error line it leaves in the engine log, observed synchronously in
Cordial's stdio shim (`native/legacy_stdio.cpp`) where the engine's logger
hands each line to `fputs`. Reading that line back from the log file was tried
first and missed live — stdio holds it in its buffer past the correlation
window. The shim hook toggles relative to Cordial's known state and stands
down once the handler arms, so a click can never toggle twice.
`CORDIAL_FULLSCREEN_HANDLER=off` disables registration;
`CORDIAL_FULLSCREEN_ROW=off` disables the fallback. **INFERRED until run
live:** both paths are built from static traces and nine logged occurrences,
not yet from a click made under either.

A fifth reading was taken because the switch visibly does something: the row
flips to On and the page re-lays-out, which reads as the window twitching. That
is the whole of it, and the engine's own log says why it is not more. Each flip
on 2026-12-05 produced exactly one

    Error: Maximum event re-entrancy depth exceeded for BindableEvent.Event
    when calling anonymous function on line 542 in
    CoreGui.RobloxGui.Modules.Settings.Pages.GameSettings

in the same second as the click — 08:51:18Z, 04:21:48Z, 04:28:56Z and
04:41:55Z, the first three bracketed by screenshots of the row itself and the
fourth by the click that left the experience. The same message appears five
times across three sessions on 2026-11-28, before any of this was being
investigated and in sessions where Fullscreen was never touched, so it belongs
to that settings page rather than to this switch. It is also not evidence that
the switch is broken: the row reading On is the page's own local state and says
nothing about the platform, and a click on it produces no platform call at all.

**So the switch cannot be honoured without writing into engine state** —
installing a handler in that table, or patching the lookup that finds none —
which [ADR-001](/adr/ADR-001-in-process-hooking) rules out permanently. Reading
that state is a different matter and is not ruled out: observing a running
binary is established practice here, from the debugger attach in
[cordial_backtrace](/adr/ADR-019-development-control-surface) to this section's
own disassembly. A read alone buys nothing toward honouring the switch,
because the byte it would read, `+0x161` of the same singleton, is the state
the missing handler never changes. Cordial's own
fullscreen — F11, and `--fullscreen` at launch — is the control that works, and
`docs/status.md` says so. The old trace line printed a second reading of
`setWindowFlags`'s arguments on the theory that the switch might arrive that way;
it never did, and AGDK's own body (`getWindow().setFlags(add, mask)`) settles the
reading, so the extra number is gone.

### What that error is, and whose it is

The message is Roblox's own event re-entrancy guard. Its format string,
`Maximum event re-entrancy depth exceeded for {}.{} when calling {} on line {} in
{}`, sits at `0x36fda4` in this build's `libroblox.so` and is raised from two
sites in one function, `0x44cc050` and `0x44cdc56`, both of which adjust a depth
counter at `+0x80` of the scheduler state as they enter and leave.
Nothing in Cordial appears anywhere in that path.

The handler it names is the Fullscreen row's own callback, and the bytecode says
exactly what that callback is attached to. `createGraphicsOptions` — line 530 of
`CoreGui.RobloxGui.Modules.Settings.Pages.GameSettings` in the CoreGui this
build carries — reads `FullscreenEnabler.IndexChanged` and connects the closure
defined on that same line, capturing seven values into it; twelve lines further
down, on 563, it reads `FullscreenEnabler.FullscreenChanged` and connects a
second closure capturing three. Both handlers therefore hang off the one object,
and both write the index that object reports:

- the `IndexChanged` closure calls `ToggleFullscreen`, then
  `FullscreenEnabler:GetSelectedIndex()`, then `SetSelectionIndex` with `1.0` or
  `2.0` according to which branch it took, then `spawn`s a small closure of its
  own;
- the `FullscreenChanged` closure calls `GetSelectedIndex`, then
  `SetSelectionIndex` twice over, then reports to analytics
  (`AnalyticsFullscreenModeName`, `SetRBXEventStream`).

Writing the index from inside the event that announces the index is the cycle.
`SetSelectionIndex` fires `IndexChanged` again before the first dispatch has
returned, so the stack grows a level per round and the guard trips — which is
why one click produces the error every time rather than degrading over several.
The guard names `BindableEvent.Event`, an engine object rather than a Lua
signal, so the re-entry is on that object's own connection. **That last edge —
the enabler's setter firing on every write — is INFERRED**: `FullscreenEnabler`
lives in a CorePackage this CoreGui does not carry, and the bytecode above only
shows that the write happens from inside the handler.

That reading does not come from opcode numbers. The VM renumbers them per build,
so each instruction here was identified by what it does with the constant table —
`GETIMPORT` by its import constant, `NEWCLOSURE` by its closure constant, and the
named calls by the string index in the following word — with `RETURN` the only
opcode pinned, at 130 in every proto.

Roblox names the defect too. The same page's flags module defines a fast flag,
`FixCyclicFullscreenIndexEvent`, with a default of `false`, and this profile's
`flag_cache.dat` carries no server value for it, so the unfixed path is what
runs.

The 530-versus-542 difference is not a fix. The revision two 2026-12-05 sessions
fetched is compiled with coverage counters — one single-word `COVERAGE`
instruction per statement, which is why this handler went from 89 words to 103 —
and its source gained twelve lines above the handler (ten before line 150, two
more before line 350), shifting every linedefined by that much. The handler's own
instructions are identical in the two revisions. Both were seen raising on the
same days: 530 at `09:22:24`, `10:55:51`, `10:56:08`, `10:56:27` and `12:05:42`
on 2026-11-28 and again at `04:28:56` and `04:41:55` on 2026-12-05, 542 at
`04:21:48` and `08:51:18` on 2026-12-05.

None of it is a framework question. The error is thrown inside Roblox's Lua
before any platform call, and the one channel this row would use — the app
bridge's `ToggleFullscreen` and `FullscreenChanged` — was watched with the switch
flipped both ways and carried nothing. Turning the fix on would mean setting
`FFlagFixCyclicFullscreenIndexEvent` in the client settings file, which is
the framework layer doing what it already does for every flag — not
introspection, and not an ADR-001 question. Whether a local value survives
the server's flag value for this flag is unmeasured. It is Roblox's bug, and
their flag for it is already written.

## Title bar

The header bar is a property of the game window, which lives in the client, so
the live socket cannot touch it (GTK objects belong to the pump's thread). It
leaves the choice in an atomic and a pending flag; `WaylandWindow::pump` applies
it before it next iterates GTK. `HostWindow::set_title_bar` reveals or hides the
`ToolbarView`'s top bars, honouring fullscreen as the fullscreen handler does,
and loads or clears the compact stylesheet, which is now a provider of its own
rather than text appended to the main sheet.

**The window keeps its size, so the canvas takes the difference.** That reaches
the engine as an ordinary resize and inherits whatever the resize path does,
including the swapchain rebuild that Sober #2180 reports crashing on NVIDIA
drivers (535 and 550) and that issues #35 and #39 report crashing on other
hardware, whose cause is not known; toggling the row is one resize. That path
was not run for this change (INFERRED). The X11 backend has no Cordial header bar at all,
so the setting did nothing there at launch and does nothing there now.

Verified against real GTK in a nested headless sway on its own display
(`crates/cordial-shell/tests/title_bar_window.rs`, run with `--ignored`): started
on the default bar at 46 px, Hidden gave 0 and no reveal, Compact 40, and
Default again 46, so the compact sheet was removed and not just outvoted. The
existing Hidden-at-launch fixture still passes.

## What stays next launch, re-checked against the code

`mangohud` and `vkbasalt` are environment variables on the client (`MANGOHUD=1`,
`ENABLE_VKBASALT=1`, set in `launch.rs`) that the Vulkan loader reads when the
engine creates its instance. `graphics` decides whether Cordial offers a Vulkan
loader at all, before the engine's first `dlopen`; `graphics_optimization_mode`
is the device profile and core count `native/init_params.cpp` hands the engine
during initialisation; `roblox`, `profile` and `fullscreen_accel` choose what is
started. None of those can be re-read by something already running.

**`present_mode` was expected to be live by making Cordial rebuild the swapchain
the way it does on a resize, and Cordial does not do that.** Cordial only
substitutes the mode in `vkCreateSwapchainKHR` (`vk_create_swapchain_inner`) and
rate-limits the extent it reports (`settle_resize_extent`). The *engine* rebuilds
its swapchain, and it does so when the `currentExtent` it reads from
`vkGetPhysicalDeviceSurfaceCapabilitiesKHR` changes (how a fullscreen toggle has
been seen to cause one; that it is the only trigger is INFERRED);
`vkAcquireNextImageKHR` is
not interposed and the present path forwards `VK_SUBOPTIMAL_KHR` and
`VK_ERROR_OUT_OF_DATE_KHR` untouched. So there is no lever for "rebuild at the
same size". The two ways to make one are both worse than saying "next launch":
report a wrong extent for a poll (a swapchain at the wrong size, then another),
or return `VK_ERROR_OUT_OF_DATE_KHR` from a present and hope the engine treats
it as it should. Neither was tried, because the client was not run for this
change, and swapchain rebuilds are the path Sober #2180 (NVIDIA drivers only)
and issues #35 and #39 (a Steam Deck, and an unknown GPU) report crashing.
Making the *next* rebuild use the new mode (an atomic in place of the
`OnceLock`) would apply at the next resize or experience entry, which is what
the code comment on `present_mode_choice` already argued is worse than a plain
"next launch". A route that changes the mode without a
rebuild exists on paper, `VK_EXT_swapchain_maintenance1`'s per-present mode,
but the engine does not enable it and it was not investigated (INFERRED).

`unpacked_plugins` was not done. ADR-038 excludes unpacked plugins from the
reconciler on purpose, so that Deno's own `--watch` and the reconciler are never
two supervisors of one process; taking a changed folder list live means a
second start and stop path beside `start_all`, in the code that decides what a
plugin may do, with nothing here to run it against. That is a change to
ADR-038, not a setting.

## Consequences

`carry_launch_ticket` is live and moves a credential, so flipping it applies to
the next link the running client translates. That is what the row says.

The Settings window does not refresh its rows when another process edits
`shell.json`, and its next save writes its own stale copy back. That predates
this decision and is not fixed by it.

`unpacked_plugins` edits inside a listed folder already reload (ADR-038); adding
or removing a folder is next launch.

## Notes moved from docs/status.md (2026-10-02)

The frame-rate row on the status page was cut down to "unsettled"; the reasoning behind that, and what would settle it, is kept here because `present_mode` is the setting it concerns.

Frame rate was measured with pointer motion driven for the whole run, because presents drop to exactly 1/s when nothing is happening and every earlier figure in this repository was that idle throttle integrated. That run, on 2026-08-02, read a flat 60.0 on MAILBOX against a variable 35-50 on FIFO across four runs of 120 s.

**Do not quote those two numbers as settled, because they contradict the other record of the same thing.** `crates/cordial-runtime/src/android/vulkan.rs` says FIFO tracks the output exactly, 60.0 on the 59.88 Hz panel and 49.4 on the 49.96 Hz one, and that Sober clears both on the same machine and APK. A 35-50 FIFO sits below both refresh rates and was noted as unexplained at the time; the same 35-47 band later turned up as the *uncapped* arm in `docs/analysis/flag-init.md` §49, which is what a scheduler-paced rate would look like rather than a vsync-locked one. A flat 60 is also the one thing MAILBOX is supposed not to produce.

What would settle it, and neither costs much: take the same input-driven count under `CORDIAL_PRESENT_MODE=fifo` and then `=mailbox`, on each output in turn. If MAILBOX follows the panel, near 60 on the 59.88 Hz one and near 50 on the 49.96 Hz one, the ceiling is the display and the present mode is not escaping it. If it stays near 60 on the 49.96 Hz output, the ceiling is the engine's own pacing and the display is irrelevant. `refresh.rs` notes Cordial has never told the engine the real refresh rate, so that is the third arm worth running.

**Measured 2026-10-03, and the ceiling is the engine's own pacing.** On a 240.001 Hz output (RTX 4070, NVIDIA 615.71.09), with the engine told the real rates (`refresh: nativePassCurrentDisplayRefreshRate 240.001` in the run's log) and input driven at 224-233 moves/s: `CORDIAL_PRESENT_MODE=auto` held 59.9 presents/s and `=fifo` 59.9, p50 frame 16.7 ms in both. Raising `DFIntTaskSchedulerTargetFps` to 240 moved MAILBOX to 216-232/s and FIFO to 193/s (p50 4.2 ms); `=30` held 29.8/s with the same input flowing. So the flat 60 the 2026-08-02 run read is the engine's frame target and the present mode never escapes it — and the third arm above, telling the engine the refresh rate, was in force during this measurement and changed nothing. What this does not cover: an output below 60 Hz (whether the engine follows one down, which the old 49.4 FIFO figure claims), the 35-50 FIFO band of that same 2026-08-02 record, and anything but NVIDIA.

## Display refresh follows a fast display (2026-10-15)

The 2026-10-03 measurement above is the reason Display refresh no longer means "set nothing". A 120 Hz user (issue 103) selected Display refresh, had `nativePassCurrentDisplayRefreshRate 120` in the log, and got 60, exactly as the 240 Hz run predicts: the engine takes the rate as information and paces itself on its scheduler target. When the announced rate rounds to more than 60, the frame-rate layer now holds `DFIntTaskSchedulerTargetFps` at it (`flags::frame_rate_limit_flags_for`), and `load.rs` requests a re-apply when the rate is first announced, because the launch-time document is built before any monitor is known. At 60 Hz or below, or before a rate is known, Display still sets nothing. A number chosen by hand, or in `flags.json`, still wins. **UNVERIFIED on a fast monitor**: the unit tests cover the decision, and nobody here has run the client on a display above 60 Hz since the change.
