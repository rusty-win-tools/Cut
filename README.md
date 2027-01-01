<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Cut: Edit video through a reversible transcript"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Cut</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Cut/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Cut/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Cut/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Cut/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#make-an-edit">Make an edit</a> &middot; <a href="#shortcuts">Shortcuts</a> &middot; <a href="#offline-example-and-development">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Cut/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Edit a local video from a timed transcript. Cut reads SRT and WebVTT; it does not transcribe audio. Windows Media Editing handles playback and rendering directly. No FFmpeg installation, shell commands, cloud service or account is required.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Cut/releases/latest/download/Cut-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Cut/releases/latest/download/Cut-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Cut/releases/latest/download/Cut-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Cut/releases/latest/download/Cut-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Cut** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Cut.exe`. Keep `rusty-cut-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Cut.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Cut-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Cut/releases/latest/download/SHA256SUMS.txt) from the same release.

## Make an edit

1. Drop a video **and** its matching `.srt` or `.vtt` onto Cut. Alternatively, use **Open** for captions or an existing `.cut.json`, and **Video** to attach the original movie. You can start with either file. Without a video, the timeline ends at the last caption.
2. Search **Transcript** for original or edited words. **Cut** removes the timed parts marked with the same sentence number. **Restore** brings them back. Select the words to correct a caption, restore its original wording, or cut just that part. Changing words never synthesizes or changes speech. **Cut only** finds removed parts.
3. Optional: **Pause edits** shortens *inter-caption gaps*, not detected silence. Set a threshold and the total time to keep, split between both edges. Intro, outro and other gaps stay intact. Gaps can contain speech, ambient sound or music. To protect one, select the words after the gap and check **Keep preceding … gap**.
4. **Preview** plays the edited composition, including its audio when present. Scrub or step between joins to check the picture, caption and corresponding source time. **Source map** shows the kept, cut and shortened ranges. Select a row to inspect it.
5. **Save edits** writes a new JSON project with both versions of the text, source timings, removal flags, pause settings and the derived source map. Reopen it and select the original video again. Cut checks its file name, byte length and duration, not a content fingerprint. The JSON never causes a path to be opened automatically.
6. In **Export**, save retimed SRT or VTT separately, or choose a parent folder and confirm **Render**. Each render creates a new numbered folder with `video.mp4`, `video.srt`, `video.vtt` and `edits.cut.json`. Captions are sidecars, not burned into the picture. Files are never overwritten. **Cancel render** requests cancellation and cleanup of that attempt's files.

**Privacy:** Work is local. The project includes removed wording and the source file name; do not share the JSON with a redacted video. Cut does not modify the originals. Appearance preferences are in `%LOCALAPPDATA%\Rusty\Cut.WinUI`. Unsaved changes are in memory; the most recent 100 operations can be undone. The undo stack is not saved; individual cuts and wording remain reversible after reopening.

## Shortcuts

`Ctrl+O` open captions/project · `Ctrl+M` attach video · `Ctrl+F` search · `Ctrl+Z` / `Ctrl+Y` undo/redo outside text fields · `Ctrl+S` save a new project · `Space` play/pause on Preview · `Ctrl+B` toggle sidebar.

## Formats and limits

- Windows 10/11 with Windows media features, compatible codecs and Direct3D 11 for playback. H.264/AAC MP4 is recommended. MOV, M4V, WMV, MKV, AVI and WebM depend on installed decoders. If decoding fails, try a local H.264/AAC copy. On N editions check the Media Feature Pack. No codec is downloaded. When playback is unavailable, try frame scrubbing.
- Output is a re-encoded H.264 MP4 using the Windows HD profile, sized to even dimensions with the longer edge capped at 1920. Source codecs, frame rate, HDR, additional audio tracks, embedded subtitles and metadata need not survive. Frame/sample boundaries can shift slightly from requested millisecond times. Up to 512 kept clips per preview/render.
- UTF-8 captions, chronological non-overlapping cues, 8 MiB input, 4,096 characters per cue, 50,000 parts and seven days maximum. Projects are limited to 64 MiB. Cue styling, positioning, identifiers and line breaks are not preserved. Multiple sentences in one cue use estimated character-proportional boundaries (`~`). A nearby lower-case continuation may share a sentence number. Inspect these edits; no word-level alignment is inferred from the audio.
- Use local drive paths. Network shares, playlists and URLs are not inputs. If you selected the wrong video, save any edits, then use **New** and open the correct pair.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

From Hub or a shortcut, `Cut.exe --handoff "C:\Example\input"` routes local
paths through the same import flow at startup. Use supported input types only.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Cut.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyCut.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Cut.exe` in the build output. Keep `rusty-cut-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Offline example and development

From the source tree, drop `src\fixtures\scene.mp4` with either `scene.srt` or `scene.vtt` from the same directory. This generated five-second silent video shows red, green and blue. Cut the green sentence; turn on 1,500 ms gaps with 300 ms retained. The edited timeline is about 2.8 seconds; the blue caption starts at 1.3 seconds. Restore the sentence or reopen the saved project.

Use stable MSVC Rust, Visual Studio C++ build tools and the Windows SDK:

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
.\release.ps1
```

Tests include parsing, search, undo, project validation, retiming and no-overwrite behavior. Native tests require a Windows desktop media stack: they create synthetic color clips, render a real MP4, inspect decoded pixels and duration, and exercise muted playback. With dependencies cached, use `cargo test --locked --offline`.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
