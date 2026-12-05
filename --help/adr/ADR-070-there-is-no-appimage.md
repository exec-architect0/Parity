---
title: "ADR-070: There is no AppImage"
---
**Status:** accepted, 2026-12-04
**Supersedes:** [ADR-032](/adr/ADR-032-appimage-build-base-moves-to-ubuntu-24-04)

## Context

The AppImage job had failed on every commit since before this decision, on both
architectures, and its failure was being ignored. The last green run was on a
tree whose `crates/cordial-shell/Cargo.toml` asked `libadwaita-sys` for
`v1_5`; it now asks for `v1_8`, so the crate's build script runs

```text
Package dependency requirement 'libadwaita-1 >= 1.8' could not be satisfied.
Package 'libadwaita-1' has version '1.5.0', required version is '>= 1.8'
```

and the job stops there. Ubuntu 24.04 carries 1.5.0. Every distribution new
enough to ship libadwaita 1.8 — Ubuntu 25.10, Fedora 44, Debian 13 — carries a
glibc past the 2.39 floor `packaging/check-glibc-floor.sh` enforces, and an
AppImage bundles no libc, so building on one of those produces a file that will
not start on the machines an AppImage is for. This is not a version to bump: it
is the format's premise (build old, run anywhere) colliding with a dependency
floor (build new, use the toolkit the shell needs).

ADR-032 established the 24.04 base for exactly this reason and closed the
library-closure problem that made v0.13.2's AppImage fail almost everywhere. Its
reasoning was not wrong; it was overtaken. When the web window became an
`AdwDialog` scoped to the client window, the crate floor moved past what any
glibc-floor-respecting base could satisfy.

There was a third option — move the workspace to the older libadwaita/gtk4 crate
generation so 24.04 could build it again — and it was rejected rather than
overlooked. Nobody has built Cordial against that pair since the shell moved to
the 0.9/0.11 generation, so its cost is unknown, its benefit is one artefact,
and the same CI minutes build the Flatpak, the `.deb`, the `.rpm` and the Arch
package. The rule this leaves behind is the same one ADR-032 wrote: a floor is
the lowest of every environment the project supports. A job nobody can make
green is not an environment.

## Decision

Parity does not build or publish an AppImage.

- The `appimage` job is removed from `.github/workflows/release.yml`, and the
  `publish` job's `needs`, file globs and expected artefact count move from 7 to
  5 with it.
- `packaging/appimage/` — `build-appimage.sh` and `AppRun` — is deleted rather
  than left inert, because a build script whose only caller is gone is a thing
  that rots silently.
- `README.md` and `docs/install.md` no longer offer it, and the four issue
  templates no longer tell a reporter to run `./Cordial-*.AppImage
  --diagnostics`.
- `crates/cordial-shell/src/diagnostics.rs` keeps recognising an AppImage
  through `$APPIMAGE`. Releases that were built still exist on old release
  pages and still start, and a report from one should say so rather than say
  "unknown" — this is the one piece of AppImage code that still has a caller.

Anyone who wants the format back has the ADR-032 route: build it in a
`glibc <= 2.39` container with libadwaita 1.8 built from source, prove the web
view on a machine without WebKitGTK, and re-add the job.

## Verification

The workflow parses and has four jobs (`deb`, `rpm`, `arch`, `publish`), and
`publish.needs` names three of them. The next tagged run should attach exactly
five artefacts — `.deb` and `.rpm` for each of x86_64 and aarch64, plus the Arch
package — which `attach-to-release.yml` checks against `expected_count` before
uploading anything. **`INFERRED`:** the count and the signing pass have not been
watched on a tag since the job was removed.
