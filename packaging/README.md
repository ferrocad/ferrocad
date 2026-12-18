# Packaging FerroCAD

Platform scripts that wrap the payload staged by `cargo xtask bundle`
(`target/dist/ferrocad/`, or `target/dist/ferrocad-<edition>/`) into a
distributable artifact:

| Platform | Script | Artifact | Needs |
| --- | --- | --- | --- |
| Linux | `linux/appimage.sh` | `target/dist/ferrocad-<arch>.AppImage` | `appimagetool` |
| Linux (edition) | `linux/appimage.sh --edition parametric --occt` | `target/dist/ferrocad-parametric-<arch>.AppImage` | `appimagetool` + the pinned OCCT 8.0.2 prefix (`tools/occt-prepare.sh`) |
| Linux (Sculpt) | `linux/appimage.sh --edition sculpt --occt` | `target/dist/ferrocad-sculpt-<arch>.AppImage` | the same, plus the curated payload |
| macOS | `macos/app.sh` | `target/dist/FerroCAD.app` (+ `FerroCAD.dmg`) | macOS; `hdiutil` for the dmg |
| Windows | `windows/portable.ps1` | `target/dist/ferrocad-windows-x86_64/` + `.zip` | PowerShell |
| Windows (edition) | `windows/portable.ps1 -Edition parametric -Occt` | `target/dist/ferrocad-parametric-windows-x86_64.zip` | PowerShell + the pinned OCCT 8.0.2 prefix (`tools/occt-prepare.sh`) |
| Windows (Sculpt) | `windows/portable.ps1 -Edition sculpt -Occt` | `target/dist/ferrocad-sculpt-windows-x86_64.zip` | the same, plus the curated payload |

The macOS packager remains in the tree but is not run by `release.yml` while the
pinned GPUI fork does not build on macOS (see
`docs/developer/architecture/edition-publishing.md`).

Workbench scripts are fetched first with `cargo xtask mods` (a pinned upstream
FreeCAD revision, default `Draft`) into `mods/`; the packagers ship them loose.
The release workflow runs it before packaging.

Each script runs `cargo xtask bundle` first, so one command produces the artifact.
Pass `--debug` (or `-DebugBuild` on Windows) for a fast, unstripped build; pass
`--edition parametric --occt` (or `-Edition parametric -Occt`) for the Part
edition, which also stages the OCCT closure.

## The payload

`cargo xtask bundle` stages a platform-neutral directory, with native names for
the current host:

```
target/dist/ferrocad[-<edition>]/
├── bin/ferrocad[.exe]        the app binary (links the PyO3 bindings built in)
├── lib/                      OCCT toolkit closure (editions with --occt)
├── MANIFEST                  the bundled libraries and their sources
├── PAYLOAD.json              the edition, its curated mod set and its add-on review
├── python/                   FreeCAD, FreeCADGui, ferrocad_shell, ferrocad_sculpt, Sculpt…
├── mods/                     workbenches (a curated set for an edition that declares one)
├── runtime/                  bundled CPython (when fetched; self-contained)
└── LICENSES/                 LGPL-2.1-or-later + OCCT (LGPL-2.1 with exception)
```

### Curated payloads

An edition that bundles a chosen set declares it in `packaging/editions/<edition>.json`.
`bundle` then stages only the `mods` it names (a missing one is an error, not a silent
omission), copies the `licenses` entries into `LICENSES/`, and writes `PAYLOAD.json`
recording the edition, title, app script, staged mods, and both the `bundled_addons`
and the `excluded_addons` with their licences and status. An edition with no descriptor
does what every edition did before: it stages every mod in the checkout.

`packaging/editions/sculpt.json` is the first one. It ships the viewport providers and
none of the demo mods, records SubD Modeler (MIT, still planned) as the add-on the
bundle is for, and records Silk (GPL-3.0) and Curves (redistribution licence not
established) as excluded — an edition under LGPL-2.1 cannot ship the former, and the
latter has no verified terms.

On Windows the closure's `.dll`s are staged in `bin/` beside `ferrocad.exe`
rather than in `lib/`, so the loader's default search order finds them.
`MANIFEST` sits at the payload root.

There is no separate `lib/ferrocad.abi3.so`: the binary registers the PyO3 module
as a built-in `ferrocad` module, so the interpreter finds it without a file on
disk. (The standalone extension still exists for the `pip`/maturin wheel, built
by `build.sh`; the app does not need it.)

Each packager adds its own launcher (AppRun, the `.app` launcher, `ferrocad.bat`)
that sets `FERROCAD_PYTHON_PATH`, `FERROCAD_MODS_PATH` and `PYTHONPATH`, so the
embedded interpreter finds `python/` and `mods/`. When an OCCT closure is staged,
`AppRun` also prepends `lib/` to `LD_LIBRARY_PATH` and `ferrocad.bat` prepends
`bin/`/`lib/` to `PATH`; OCCT ships no `RUNPATH` of its own.

## Notes

- **CPython is bundled when available.** Run `cargo xtask python` once to fetch a
  pinned `python-build-standalone` runtime (cached under `target/python-runtime/`);
  `bundle` then includes it as `runtime/` and builds the app against it. The
  launchers set `PYTHONHOME` and the library path, so `libpython` and the stdlib
  come from the bundle. Pin a different version with `FERROCAD_PYTHON_VERSION` and
  `FERROCAD_PBS_DATE`. Without a runtime, the payload uses the system interpreter.
  The release workflow runs `cargo xtask python` before packaging. Since
  python-build-standalone reports `LIBDIR=/install/lib`, `bundle` writes a PyO3
  config (`PYO3_CONFIG_FILE`) pointing at the relocated `lib/`; `macos/app.sh`
  then repoints the binary at the bundled `libpython` with `install_name_tool`.
- **Icons are optional.** Each script uses one if you provide it
  (`linux/ferrocad.png`, `macos/FerroCAD.icns`, `windows/ferrocad.ico`) and warns
  otherwise. The source is `icon/ferrocad.svg` (the app-icon tile from
  `branding/svg/ferrocad-app-icon.svg`); convert it with `rsvg-convert` or
  `magick` (png/ico) and `iconutil` (icns).
- **Linux `appimagetool`** is found on `PATH`, via `APPIMAGETOOL`, or as
  `tools/appimagetool-<arch>.AppImage`. An `.AppImage` tool is run with
  `--appimage-extract-and-run`, so FUSE is not required.
- **Release notes** are generated: `release-notes.sh` inspects the built
  artifacts (the AppImage, the `.app` inside the `.dmg`, the Windows zip) and
  fills the `<!--ARTIFACTS-->` marker in `release-notes.md`. The release workflow
  runs it before creating the GitHub Release, so the table reflects what shipped.
- **macOS and Windows scripts are untested here** (this project builds on Linux);
  they are written to be read and adjusted on their platforms.
- **Windows needs the v6 `comctl32` manifest in every binary, tests included.**
  `bite-gpui` embeds it via `embed-resource` (feature `windows-manifest`, from
  `resources/windows/gpui.rc`); without it a process requests the legacy
  `comctl32.dll` v5 and aborts at startup with `0xc0000139`
  (`STATUS_ENTRYPOINT_NOT_FOUND`). The app `.exe` gets the manifest, but a `cargo
  test` harness is a separate binary, so the embedding crate should use
  `embed_resource::compile_for_everything` to reach tests as well. See
  `docs/developer/architecture/distribution.md` §6.
- **`--check-init` verifies a packaged layout without a display.** The app boots
  its embedded interpreter, native dependencies, built-in modules, facade and
  workbenches, then exits (no window, no GPU). `xtask bundle --check-init` runs it
  on the staged payload with only the bundled `lib/` and `runtime/lib` on the
  loader path, before the AppImage/zip is wrapped; `release.yml` also runs the
  unpacked artifact. It works for the base app and for the Parametric edition.
- **OCCT is only bundled when asked.** `bundle --edition parametric` refuses to
  proceed without `--occt` (or `--occt-prefix`), because the binary links OCCT and
  an artifact without the closure would only work on a machine with a matching
  system OCCT. The walk uses `readelf -d`/`ldd` on Linux and the PE import table
  on Windows, and records what it copied in `MANIFEST`.
