<p align="center">
  <img src="assets/readme-logo.svg" alt="OOOSplat Logo" width="180">
</p>

<h1 align="center">OOOSplat</h1>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-blue?style=flat" alt="License: Apache-2.0"></a>
  <a href="https://github.com/ooolabdev/ooosplat/tree/main"><img src="https://img.shields.io/badge/version-v0.9.3-blue?style=flat" alt="Version: v0.9.3"></a>
  <a href="#system-requirements"><img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-blue?style=flat" alt="Platforms: Windows, Linux, macOS"></a>
</p>

<p align="center">
  <a href="https://github.com/ooolabdev/ooosplat/releases/latest"><strong>Download</strong></a> | <a href="README.md">中文</a> | <a href="README_EN.md">English</a> | <a href="README_JA.md">日本語</a>
</p>

<p align="center">
  <a href="https://trendshift.io/repositories/177239?utm_source=repository-badge&amp;utm_medium=badge&amp;utm_campaign=badge-repository-177239" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/repositories/177239" alt="ooolabdev%2Fooosplat | Trendshift" width="250" height="55"/></a>
</p>

OOOSplat is a local desktop application that turns ordinary or panorama videos and image sequences into 3D Gaussian Splatting projects. Choose source media, a project directory, and a quality preset, then generate, preview, edit, and export the result.

Windows and the Apple Silicon macOS Alpha provide FFmpeg, FFprobe, COLMAP, and Brush with the application. Linux support remains limited to an Ubuntu 24.04 LTS x86_64 Alpha. Every generation stage runs on the user's own CPU and GPU; input media, project data, models, and logs do not need to be uploaded to a cloud reconstruction or training service.

See the [OOOSplat Roadmap](ROADMAP_EN.md) for planned work.

> **0.9.3** adds Agent control, AI masking, and a Custom quality preset. You can retrain in the same project and preview earlier models.
>
> This page describes the 0.9.3 development build. See the [Releases](https://github.com/ooolabdev/ooosplat/releases) for available installers and platform support.

## Why OOOSplat

- **One-click Gaussian generation**: Select an input video or image-sequence folder, project directory, and quality preset. OOOSplat then runs image preparation, COLMAP camera reconstruction, Brush training, and `final.ply` publishing without manual engine setup or command-line orchestration.
- **Optional engines (development build)**: Check your hardware in Settings → Components. Click **Download from Quark Drive** and save the engine files and, on first use, `gpu-runtime.ooc` into one folder. Select that folder for offline or batch import. No unpacking or system Python setup is needed. Choose FlashSfM, VGGT-μ, or InstantGS under Custom quality. For segmentation and object detection, import `sam.ooc` and `dino.ooc` or use the built-in download option. Neither model needs the GPU runtime. Default generation needs no extra packages. [Requirements and usage (Chinese)](docs/optional-engines.md)
- **Custom quality and reuse**: Add individual photos directly. Combining folders or videos requires matching dimensions and verifiable camera and focal length information. Use a preset for transparency, masks, or panoramas. Hover over a reusable extraction, reconstruction, or training step to configure the next run. Opening the dialog creates no record. Previous models remain available for read-only preview.
- **Easy to get started**: No knowledge of specialist Gaussian Splatting settings is required. OOOSplat automatically configures suitable frame sampling, reconstruction, and training parameters based on the device capabilities, input type, and resolution; follow the interface to select the inputs, project directory, and quality preset to start generation.
- **Designed for AI agents**: AI agents can interact with OOOSplat directly to inspect inputs, collect user confirmations, start or continue generation, check progress, and export saved models. They share the same generation workflow as the desktop UI without needing to simulate UI actions.
- **Cross-platform support**: Supports Windows, with Apple Silicon macOS Alpha and Ubuntu 24.04 x86_64 Alpha builds. See the compatibility section below for specific OS and processor requirements.
- **Fully local compute**: Reconstruction and training run on the user's own machine without remote compute services. COLMAP automatically uses a compatible local NVIDIA GPU when available and falls back to CPU otherwise, keeping both processing and data under the user's control.

## Demo Video

https://github.com/user-attachments/assets/5b9e8cef-4c71-4bfa-ba23-641fcdd37659

## Interface Preview

### Create and Manage Tasks

![OOOSplat new task and project list](assets/screenshots/task-workspace.png)

### Preview and Adjust Gaussian Splats

![OOOSplat Gaussian Splat preview and transform workspace](assets/screenshots/gaussian-preview.png)

## Key Features

- **Unified inputs**: Select or drop multiple MP4/MOV videos, image folders, or loose JPG/JPEG/PNG image sets. Inspect, confirm types, and remove sources in one input box, then reconstruct one connected scene. One ordinary image set may mix landscape and portrait images with matching pixel dimensions; each orientation uses its own camera group.
- **Panorama media**: Supports stitched, monoscopic, full 360°×180°, 2:1 ERP MP4 and image folders. Media types are detected automatically; ambiguous inputs require an inline choice.
- **Image-order confirmation**: Choose capture order inside the input box for each image set above 100 images. Ordered sets use sequential matching; unordered sets and sets of up to 100 images use exhaustive matching.
- **Image-count confirmation**: Individual photos can be added before starting. A new image-only task requires at least two images and displays one warning when the combined count is below 30. These count checks do not apply to tasks containing video or to reshoots.
- **Image GPS**: Detect embedded location metadata and assist matching and reconstruction on the validated Windows x64 path. Reliable observations provide estimated north orientation and metric scale; otherwise the original workflow is used. [Scope and validation](docs/IMAGE_GPS.md)
- **External model import**: Import standard/compressed PLY, SOG, SPZ, SPLAT, and KSPLAT from the Completed group for preview, editing, and export. New imports no longer attach accompanying COLMAP data. External files remain read-only.
- **Four quality options** are available, including three presets and Custom. Fast, Balanced, and Detailed retain 6, 8, and 12 FPS respectively, with reconstruction optimization and frame backfill enabled by default. Custom lets you configure camera reconstruction and training separately. Use “More settings” to adjust each clip’s frame rate. Clips with a manually adjusted frame rate allow up to 20% extra bridge frames. Ordinary, panorama, and mixed inputs use point budgets based on effective pixels and reconstruction tracks. Detailed preserves source training resolution.
- **Automatic retry**: Enabled by default. Allows one eligible retry with fewer splats after GPU OOM and eligible reshoot fallbacks. Turning it off does not disable low-memory training on compatible Brush builds. Completed tasks show retries that actually ran.
- **Depth and normal assistance (Beta)**: Off by default; enable it when needed. The bundled MoGe-2 model and inference runtime help recover shape and reduce floaters without additional downloads, but may increase generation time. Startup and GPU selection show an estimate. Turning assistance on does not run the model. When you submit an assisted task, Windows and Ubuntu 24.04 x86_64 verify inference and geometry processing separately. Each uses WebGPU if verified, or the CPU when available. On macOS, assistance still runs on the CPU. Recoverable assistance failures fall back to ordinary generation and are reported in the result. Foreground masks can hide people or other obstructions while retaining full assistance on visible areas. Background removal or native background alpha restricts assistance to surface normals, without floater removal. [Requirements](docs/GENERATION_POLICY.md)
- **Floater removal in the preview**: Projects with geometry culling data have a strength slider. Higher values hide more splats and may hide real detail. Set it to 0 to turn automatic removal off without undoing manual deletions.
- **Transparent media**: Transparent MOV and PNG files retain their original color and Alpha. Ordinary transparent photos use separate Alpha-premultiplied RGB images and grayscale masks for SfM; training keeps the original RGBA images.
- **Foreground and background masks**: In each input's details, choose a file, folder, or the source alpha channel independently for either mask. Both can be used together. A background mask treats masked areas as transparent; a foreground mask ignores those areas during training without requiring transparency. For external grayscale masks, black marks masked areas and white marks retained areas. A source alpha channel is used as the background mask by default and can be changed.
- **GPU selection**: Choose the GPU for the run directly in the Hardware section before generating, with reconstruction acceleration and assistance availability shown below it. When no default device is saved, the recommended device is selected. A default GPU can be saved in Settings.
- **Multi-task workspace**: Keep and reorder drafts, then automatically run subsequent tasks, one generation at a time. Failed, cancelled and interrupted work uses Continue generation, reusing valid results and preserving its saved policy, actual route and consumed allowances, and recalculating the point budget under current rules when training must run again. Explicit continuation turns off the automatic queue and runs only that task.
- **Reshoots**: Answer the model-condition question and each ordinary source's camera-setting question. Supports multiple sources, mixed sizes and ordinary/full-ERP combinations. A frozen source snapshot feeds the shared generation workflow, with normal full training recipes in an independent derived project.
- **Preview and editing**: Supports WebGPU/WebGL2, translation axes, rotation rings, cropping, deletion, inversion, undo, and redo. Static views stop redrawing; interactions run at up to 60 FPS. Use WASD mouse-look at 0.1×–5.0× speed (W/S along the view direction, A/D horizontally) or return to the first training view. Projects with a trusted training camera open at that first training view by default.
- **Multiple export formats**: Export standard PLY, compressed PLY, SPZ v4, single-file SOG, portrait or landscape MP4, and standalone offline HTML. Out-of-range SPZ coordinates can be adjusted on the export copy after confirmation.
- **Local processing**: COLMAP reconstruction and Brush training run on the user's computer, using GPU acceleration when available.
- **Appearance**: Choose Light, Dark, or Follow system in Settings.

### Gaussian Editing Shortcuts

- In Rectangle Select, drag with the left mouse button to replace the selection, use `Shift + drag` to add, and `Ctrl + drag` to remove. Use the middle mouse button to orbit, the right mouse button to pan, and the wheel to zoom.
- Yellow highlights show the temporary selection. Press `Delete` or `Backspace` to remove selected Gaussians non-destructively, or `Esc` to clear the temporary selection.
- In rectangle, sphere, or box selection, choose Invert selection or press `Ctrl + I` (`⌘ + I` on macOS) to switch which points are selected or retained.
- Sphere and box selection enter an orthographic view automatically. Switch between side, front, and top views, then adjust the volume in the viewport or through numeric fields.
- Use “Scene gizmo” in the Transform panel to switch between Move and Rotate; click the selected button again to turn the gizmo off. Left-drag an axis or ring to edit the model; drag empty space to orbit the camera. Both rings and numeric rotation pivot around the model center. Releasing commits one edit; `Esc` cancels the current gizmo drag. The gizmo mode is saved locally.
- Hold `WASD` to navigate with mouse-look: `W/S` move along the view direction, so W ascends when looking up and descends when looking down; `A/D` stay horizontal. Release the keys to restore the cursor, press `Esc` to exit, or hold `Shift` for 3× speed. Drag navigation remains available if pointer locking is unsupported. The bottom-right slider remembers 0.1×–5.0× speed; movement follows zoom and works in perspective views only.
- Use `Ctrl + Z` to undo and `Ctrl + Shift + Z` or `Ctrl + Y` to redo. Transform, crop, and deletion changes share one history; camera movement and temporary highlights are not recorded.

## Architecture Overview

![OOOSplat architecture overview: shared task service and generation pipeline](assets/screenshots/architecture-en.svg)

## Processing Pipeline

```text
Videos or image sets
  │
  ├─ Video: inspect with FFprobe; sample each clip with its own retained target rate and working resolution, with RGBA frames and masks when needed
  ├─ Images: inspect headers and naturally sort each set; normalize orientation as needed and align working RGB, Alpha and masks
  ├─ COLMAP: auto-select CPU/CUDA for features; sequential video matching, exhaustive images by default, ordered matching above 100 images, and preset loop detection
  ├─ COLMAP: incremental reconstruction and registration validation, with bridge-frame recovery; two-view triangulation only for actual transparent images
  ├─ Panoramas: jointly reconstruct ordinary and ERP cameras; derive six faces only from registered ERP views
  ├─ MoGe-2 (optional): verified assistance when enabled; recoverable assistance errors fall back to ordinary training
  ├─ Brush: train Gaussian Splats on the selected GPU; Detailed plans training at source resolution
  └─ Validate the PLY and atomically publish final.ply
```

## System Requirements

- Windows 11, x64.
- WebView2 Runtime support.
- Video export requires WebCodecs AVC support in WebView2. Animation mode remains available when encoding is unavailable, and the UI reports why export is disabled.
- An available GPU graphics backend for Brush training; a discrete GPU is recommended.
- COLMAP CUDA acceleration requires an NVIDIA GPU, Windows driver 580.00 or newer, and Compute Capability 7.5 or higher. OOOSplat automatically uses CPU when these requirements are not met; no manual configuration is required.
- Enough disk space for source-media copies, input images, COLMAP data, Brush intermediate files, and the final PLY. Long videos, large image sequences, and higher quality presets can require substantial space.
- The installer uses a per-machine installation and may require administrator privileges.

### macOS 15+ Alpha (Apple Silicon only)

> The current deliverable is an unsigned, unnotarized `.app`/`.dmg` Alpha for M1 or newer Apple Silicon Macs. Intel Macs and Universal Binaries are not supported.

- Bundles native arm64 FFmpeg 8.1.2, a real standalone FFprobe, COLMAP 4.2.1 Ceres CPU CLI-only, and OOOBrush ooo-v1.3.0 CLI.
- Users do not install Homebrew, and OOOSplat never falls back to a Homebrew or system `PATH` engine.
- COLMAP always uses CPU in this Alpha. Brush independently selects an available Metal graphics backend, and the UI explains this distinction.
- Gatekeeper may block the unsigned Alpha on first launch. After confirming the app's source and integrity, follow [Apple's opening instructions](https://support.apple.com/en-us/102445) to use Open Anyway under System Settings → Privacy & Security. [macOS 15 and later no longer support the Control-click override](https://developer.apple.com/news/?id=saqachfa).

### Ubuntu 24.04 Alpha (x86_64 only)

> This Alpha delivers an x86_64 `.deb` package built on Ubuntu 24.04. It does not claim support for Ubuntu 22.04, other Linux distributions, or production deployment.

- Ubuntu 24.04 LTS, x86_64.
- A graphics backend and driver supported by Brush. Brush officially supports AMD, Intel, and NVIDIA GPUs. Current end-to-end validation used NVIDIA; CPU-only software graphics backends remain unverified but are not artificially blocked by startup checks.
- Source builds require Node.js 22.12+, Rust stable, and Tauri 2's WebKitGTK development dependencies; `.deb` users do not need these development tools.
- Ubuntu system `ffmpeg`/`ffprobe`; self-built, hash-locked COLMAP 4.2.1 is bundled, never selected from apt or PATH.
- OOOBrush ooo-v1.3.0 Linux x86_64 CLI, installed and verified by `npm run setup:engines`.

Install Ubuntu dependencies with:

```bash
sudo apt update
sudo apt install -y \
  build-essential curl file ffmpeg \
  libwebkit2gtk-4.1-dev libxdo-dev libssl-dev \
  libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev
```

Install a working Vulkan driver for the graphics adapter, such as the proprietary NVIDIA driver or Mesa for AMD/Intel. Bundled COLMAP uses CUDA/Caspar on compatible NVIDIA devices and CPU/Ceres otherwise; Brush selects its graphics backend independently. Fully CPU-only software Vulkan has not yet been validated end to end.

After downloading the `OOOSplat-0.9.3-x64-linux` Artifact from the main-branch GitHub Actions run, install it with:

```bash
sudo apt install ./OOOSplat-0.9.3-x64-linux.deb
```

The `.deb` installs only FFmpeg/FFprobe through Ubuntu's package manager; pinned COLMAP and Brush runtimes are included.

## Installation and Use

Sample media: [Download from Quark Drive](https://pan.quark.cn/s/1dde892a1324) to test or try the generation workflow.

1. Once the 0.9.3 installers are released: On Windows, run `OOOSplat-0.9.3-x64-windows.exe`. On an Apple Silicon Mac, open `OOOSplat-0.9.3-arm64-macos.dmg` and drag OOOSplat into Applications. On Ubuntu 24.04, run `sudo apt install ./OOOSplat-0.9.3-x64-linux.deb`.
2. Start OOOSplat and confirm that the bundled engine status in the top bar is healthy. Use the `EN / 中文` action in the upper-right corner to switch the interface language instantly.
3. In the “Task List” on the right, select a draft under “New Tasks” or click “Add”. Use Add files, Add folders, or drag and drop. Wait for detection to finish and, if needed, choose ordinary or panorama processing for each input. In “AI removal”, use “Keep subject” for the background and remove people and shadows, sky, or a named object in the foreground. Both masks can be active. “Combined preview” only affects the display.
4. Choose the projects root; OOOSplat remembers the last location.
5. Under “Generation quality”, Fast, Balanced, and Detailed retain 6, 8, and 12 FPS by default. Select “Custom” to configure camera reconstruction and model training separately. Each engine has the same three levels. Use “Fine-tune” to change the current level’s settings. For masked inputs, use one of the three built-in presets. Expand “More settings” to adjust each clip’s frame rate.
6. In Hardware, confirm or change the GPU and review COLMAP acceleration and assistance availability. Enable the optional depth and normal assistance if needed, then select “Start Generation.” Each image set above 100 images requires an inline capture-order answer before starting. Choose Unordered for focus-stacked macro images.
7. Select a project in the Task List on the right. Expand a step on the left to see its settings, progress, and logs. Manual generation publishes the model on success with any preset or Custom. In eligible manual projects, click “Train again” beside the current training step to reuse the camera reconstruction. The new model becomes current on success. Failure or cancellation keeps the previous model. Open older versions from their original steps for read-only preview. To adopt an Agent’s standalone training candidate, click “Use this version” and confirm.
8. Edit the model in “Preview → Adjust.” Transforms, crops, and deletions are saved automatically in the project; each project's view is stored locally on this device. “Save edits” confirms that the current edits and view have been saved. Choose standard PLY, compressed PLY, SPZ, or SOG directly from “Export,” with no second format confirmation. Both Adjust and Animation support model export.
9. Switch to Animation, choose Portrait or Landscape, and use Export → Export video for a 30 FPS, 23-second MP4 at 1080×1920 or 1920×1080 respectively. Both Adjust and Animation can export offline HTML. Exports use the current edits, can be cancelled, and provide access to the output folder on completion.
10. To add detail, choose Reshoot on a completed project. Select the new media and type, optionally adjust quality/Automatic retry, then answer the model-condition question. Ordinary inputs also ask whether capture settings are the same; there is no separate plan confirmation. Enabling Automatic retry allows a slower fallback if needed. New and old views must overlap and show the same scene.

## Quality Presets

Sequential video and confirmed ordered-image matching use preset loop detection by default; valid loops are not guaranteed. Reshoots match old/new views separately, with window 10 and the preset loop policy among new ordered views. Backfill is independent of Automatic retry.

New tasks refine all cameras together less often. A project can reuse the search index for the same set of images. If a wider search leaves the verified matches unchanged and the existing reconstruction is still valid, OOOSplat skips a second reconstruction. Existing tasks keep their saved policy. [SfM comparison tests](tests/sfm-speed/README.md)

For new manually sampled runs, initial registration below 80% with a valid initial model can trigger one targeted bridge attempt in unregistered intervals. It adds at most 20% of the actual initial frame count, capped by available source frames: 360 initial frames permit at most 72 extra; 100% sampling adds none. The 30-frame minimum still applies, or every available frame for shorter sources. Default sampling retains the candidate budgets below. Interrupted older runs retain their saved rules. The 1.2× ceiling controls frame counts, not time or success probability. See [bridge rules and validation](docs/MANUAL_BRIDGE_V3.md).

Previous optimization behavior is now standard. Fast/Balanced retain working-resolution limits; Detailed uses source training resolution without upscaling. Images keep every valid input. Fast/Balanced/Detailed video sampling retains 6/8/12 FPS by default. Video controls select the post-sampling frame rate, from a dynamic minimum that preserves at least 1 FPS and 30 frames up to the full source rate. See [generation defaults](docs/GENERATION_POLICY.md) and the [legacy configuration guide](docs/pipeline-optimization-config.en.md).

The table shows the three presets for ordinary inputs. Custom uses the reconstruction and training settings you choose. Splat budgets use registered training views' effective pixels and mean reconstruction track length, with coefficients 0.2/0.3/0.4 for Fast/Balanced/Detailed. Pixel counts use actual training dimensions and exclude fully transparent and ignored foreground regions. Initialization points are never silently removed. See the [Splat budget formula and scope](docs/FINE_SPLAT_BUDGET.md).

Panoramas keep dedicated training recipes but use the effective-pixel budget rule, with coefficients 0.6/0.8/1.0 for Fast/Balanced/Detailed. Detailed retains native ERP and derives faces at `floor(ERP width / 4)` without upscaling. The budget uses non-overlapping valid cube-face areas and the original spherical reconstruction tracks. Mixed inputs share one combined budget. Caps guarantee neither achieved counts, quality, nor sufficient memory.

| Preset | Default initial / bridge-candidate target | Video working long edge | COLMAP long edge / maximum features | Brush training |
| --- | ---: | ---: | ---: | --- |
| Fast | 6 / 9 FPS | Up to 1,600 | 1,200 / 4,096 | 8,000 iterations, training long edge up to 1,600, effective-pixel/track budget (coefficient 0.2) |
| Balanced | 8 / 12 FPS | Up to 1,920 | 1,600 / 8,192 | 15,000 iterations, training long edge up to 1,920, effective-pixel/track budget (coefficient 0.3) |
| Detailed | 12 / 15 FPS | Source resolution | 3,200 / 16,384 | 30,000 iterations, source training resolution, effective-pixel/track budget (coefficient 0.4) |

Short videos target a minimum of 30 selected frames when the source provides enough frames. Initial and candidate sampling rates can therefore exceed the table's targets, but never exceed the source FPS or frame count.

New tasks automatically use low-memory training on compatible Brush builds. The point budget follows the formulas above, with the initialization count as its floor and no additional VRAM-based ceiling. Detailed resolution is unchanged. Saved tasks retain their recipes. Older Brush builds (including `ooo-v1.2.0`) still use FP32 and, with Automatic retry enabled, limit the budget to 500,000 splats per GiB of verified VRAM (one million if unknown).

Low-memory training can still run out of VRAM. With Automatic retry enabled, an explicit GPU OOM and a confirmed splat count at failure allow at most one retry at 80% of that count, without reducing resolution. There is no retry if the new ceiling would exclude initialization points or would not lower the limit. Backend compatibility fallbacks and frame backfill are independent.

Failed, cancelled and interrupted tasks use the same Continue generation action. It validates and reuses completed work while preserving the saved policy, training resolution and steps, reshoot route, and consumed automatic-remedy allowances. When training must run again, the saved budget and storage mode are checked without lifting an already-consumed OOM reduction or renewing allowances. Valid training candidates only need publication recovery; unfinished training does not resume optimizer state. Source files, published models and edits remain protected.

## Project and File Locations

To **find the current model**, select the completed project in the Task List on the right. Expand the current training step on the left and click “Locate model” next to “Preview model”. The “Show in file manager” action on the right opens the project folder.

- For the original PLY, run `ooosplat --json project inspect <project-id>` and use the path in `project.finalPly`. A `final.ply` at the root of the project folder can be outdated or absent.
- For a copy with edits, open the current project’s “Preview” and choose “Export → Standard PLY”. A preview opened during retraining stays on the previous version. Once the new model is published, reopen the preview before exporting.

Each new project gets its own folder under the projects root. Its contents depend on the workflow and model history.

```text
<projects-root>\<yyyyMMdd-HHmmss_source-name>\
  final.ply             Initial model from a standard run (may be absent or outdated)
  model-<version>\
    final.ply           Model for this version, e.g. after Custom generation or retraining
  project.json          Project metadata and result metrics
  edit.ply              Exported edits; safely replaced on later PLY exports (optional)
  edit.compressed.ply   Compressed PLY export (optional)
  edit.spz              SPZ v4 export (optional)
  edit.sog              Single-file SOG export (optional)
  preview.mp4           First optional animation-preview video export
  preview-2.mp4         Later video exports are automatically numbered
  preview-landscape.mp4 Landscape video (later exports are automatically numbered)
  preview.html          Offline viewer (later exports use preview-2.html, etc.)
  state.json            Pipeline state
  source\
    input.<ext>         Source-video copy (video projects)
    images\             Normalized source copies (image-sequence projects)
  work\
    frames\             Extracted or prepared input images
    colmap_frames\      Dedicated COLMAP images, byte-identical to prepared input
    masks\              COLMAP masks for transparent input (when needed)
    reshoot-masks\      COLMAP masks for reshoot input (when needed)
    colmap\             COLMAP database and sparse reconstruction
    brush\              Brush dataset and training intermediates
  logs\                 Complete FFmpeg, COLMAP, and Brush engine logs
```

Windows-invalid characters are removed from project names. Name collisions receive suffixes such as `-2` and `-3`.

Application settings and the project index are stored in:

```text
%LOCALAPPDATA%\SplatStudio\settings.json
%LOCALAPPDATA%\SplatStudio\project-index.json
%LOCALAPPDATA%\SplatStudio\tasks.json
%LOCALAPPDATA%\SplatStudio\telemetry.json
```

These are Windows paths; macOS and Linux use their local application-data directories. Unstarted drafts, UI preferences, and preview views live in local WebView storage and do not travel with project files.

## Anonymous Usage Statistics

OOOSplat collects anonymous usage statistics by default to track stability and per-stage timings. Turn it off at any time under **Settings -> Privacy** in the top right; no anonymous analytics requests are sent once it is off.

What is sent:

| Field | Description |
| --- | --- |
| Install ID | A random UUID generated on first launch. No hardware serial, MAC address, or device fingerprint is read |
| App version, OS, CPU architecture | For example `0.9.3` / `windows` / `x86_64` |
| Event name | `daily_active`, `generation_started`, `generation_completed`, `generation_failed`, `pipeline_stage_completed`, `planner_evaluation`. `daily_active` is sent at most once a day, and once more on the day the app version changes |
| Quality preset and input type | Enumerated values such as `balanced` / `video`; image inputs report `images`, and combined image and video inputs report `mixed` |
| Stage and total durations | Milliseconds. Standard generation uses the same rules in the desktop app, CLI and MCP. Continuing after a checkpoint or review does not count as a new start. Waiting time is excluded, retries after failure are timed separately, and cancellation is not a failure |
| Frame count and video duration in basic generation events | Bucketed values; Planner evaluation also includes actual media and reconstruction counts |
| Auto Optimize effectiveness metrics | Anonymous media dimensions and counts, plan, registered images and 3D points, bridge recovery, Brush configuration, Splat count, PLY size, and stage timings. Generation, resume, and reshoot all record them, preserving existing field semantics rather than substituting retry consent for planner status. Dimensions and frame plans that cannot be represented accurately are left empty |
| Depth and normal assistance | Saved setting, actual training assistance mode, confirmed CPU/WebGPU backend, elapsed time, cache reuse, and enumerated fallback reason for MoGe-2 inference and pre-training free-space computation. Unconfirmed values are left empty |
| Planner GPU information | Vendor enumeration and detected total VRAM, without full adapter names or device serials. Unavailable values remain empty or unknown |
| Failing stage and error code | Enumerated values such as `colmap_mapper_failed`; no raw error text |

Anonymous analytics never sends: source media, including videos, images, and PLY files; file names, paths, and project names; logs and command output; user names or any personal information.

### Voluntary error reports

Other local run records, such as whether the image search index was reused and the splat count Brush confirmed when GPU memory ran out, are not part of anonymous analytics. A summary of the affected run is attached only if you preview and send an error report. Preview culling settings and results are not collected.

After generation fails, choose **Send error report**, review the complete redacted report, then choose **Agree and send**. Reports include the failure reason, error details, the latest failure-time log excerpt (up to 200 lines / 64 KiB), app version, system version, and all detectable graphics cards. They exclude media, models, device serials, and anonymous installation identifiers. Paths, filenames, and usernames are removed. Unavailable hardware fields are left empty; the actual GPU is never guessed.

Consent is separate and one-time: you can send a report even with anonymous analytics disabled, without enabling it. Cancelling the preview uploads nothing; failures can only be retried manually, and successful delivery shows a report ID. Local reports and previews remain valid for the current app session without a review time limit, and are cleared when the app closes. Reports received by the server are retained for 30 days. If the receiving service has not been deployed or the network is unavailable, the app reports delivery failure rather than claiming success. See the [receiving service integration guide](server/diagnostics/README.md).

## Bundled Engines

| Engine | Version/build pinned on `main` | Purpose |
| --- | --- | --- |
| FFmpeg / FFprobe | Windows x64 pinned 8.1-series LGPL shared month-end build (n8.1.3-9-g29e619e767); macOS arm64 8.1.2 LGPL shared; Ubuntu system packages | Video analysis and frame extraction |
| COLMAP | `4.2.1-runtime.3`; Windows/Linux CUDA + Caspar/Ceres; macOS Ceres CPU | Feature extraction, matching, and camera reconstruction; reads pixel focal lengths from PNG XMP without an app-side workaround |
| Brush | OOOBrush ooo-v1.3.0; Windows/Linux x64, macOS arm64 | Headless Gaussian Splatting training and PLY export |

Windows, Ubuntu, and macOS source and integrity policies are recorded in [`engines/manifest.json`](engines/manifest.json), [`engines/manifest.linux.json`](engines/manifest.linux.json), and [`engines/manifest.macos.json`](engines/manifest.macos.json). Large engine files are not committed to Git; developers restore them with `npm run setup:engines`. Release builds verify sources, hashes, architecture, the dynamic-library closure, and Brush CLI compatibility.

Third-party licenses and notices are in [`licenses/`](licenses/):

- FFmpeg: LGPL-3.0-or-later on Windows, LGPL-2.1-or-later on macOS; both builds disable GPL/nonfree components.
- COLMAP: BSD-3-Clause.
- Brush: Apache-2.0.

## Local Development

### Download COLMAP Development Packages

On Windows and Ubuntu, `npm run setup:engines` downloads and verifies COLMAP and Brush. Windows also restores pinned FFmpeg/FFprobe; Ubuntu uses system FFmpeg/FFprobe. macOS prepares its runtime through the Apple Silicon development workflow below.

- COLMAP is downloaded from [**ooosplat-colmap**](https://github.com/ooolabdev/ooosplat-colmap/releases/tag/colmap-4.2.1-runtime.3).
- Brush is downloaded from [**OOOBrush**](https://github.com/ooolabdev/OOOBrush).

For manual installation, download the package for your platform from each repository's Releases page. Copy the extracted COLMAP contents into:

- Windows: `engines/colmap/` (`bin/colmap.exe`).
- Linux: `engines/linux/colmap/` (`bin/colmap`).
- macOS: `engines/macos/arm64/colmap/` (`bin/colmap`).

Keep the runtime libraries, licenses, and metadata together without adding another wrapper directory. `npm run dev:local` and `npm run build:local` also prepare and verify the pinned OOOBrush release.

See the [engine development package guide](engines/README.md) for directory layout and verification details.

On Ubuntu and macOS, prepare the engines and Python 3.11, then run `npm run prepare:inference` to test inference from source. The default Windows x64 development command prepares these resources automatically.

To customize local development cache locations, optionally create the Git-ignored `.ooosplat-dev.local.json` (for example, `{"env":{"CARGO_HOME":"../cargo-cache"}}`). It is read only by local `npm run tauri -- dev` invocations; ordinary forks, CI, and packaging do not require it.

### Windows Development Environment

- Node.js 22.12 or newer.
- Rust stable, targeting `x86_64-pc-windows-msvc`.
- Visual Studio 2022 Build Tools with Desktop development with C++.
- The WebView2 development/runtime environment required by Tauri 2.
- Python 3.11 or later available as `python`.

Run this from the repository or worktree root. The first launch installs missing npm dependencies, restores the engines and builds the inference worker. Later launches reuse these files. Optional masking models are downloaded on demand in the app.

```powershell
npm run tauri -- dev
```

### Ubuntu 24.04 Alpha Development

After installing the Ubuntu system dependencies, Node.js, and Rust:

```bash
npm ci
npm run setup:engines
npm run verify:engines
npm run verify:licenses
npm run tauri -- dev
```

From the repository root, `./scripts/start-app-linux.sh` (or `npm run start:app:linux`) verifies the local engines and license mappings, rebuilds the release executable only when the sources changed, and starts OOOSplat.

Ubuntu setup restores verified COLMAP under `engines/linux/colmap/` and Brush under `engines/linux/brush/`. FFmpeg/FFprobe remain system packages. The `.deb` embeds COLMAP/Brush and does not depend on system COLMAP.

The Ubuntu 24.04 Alpha CI workflow is in `.github/workflows/ubuntu.yml`. Standard GitHub runners cover frontend tests/build, license mappings, Rust tests, Clippy, FFmpeg integration, `.deb` creation, package validation, and upload of the installer plus SHA-256. Brush end-to-end coverage requires a host or self-hosted runner with a working graphics backend. The complete pipeline is currently validated on NVIDIA; AMD, Intel, and software Vulkan test results are welcome.

### macOS 15+ Apple Silicon Alpha Development

On an Apple Silicon Mac with Node.js, Rust, and Xcode Command Line Tools:

```bash
npm ci
npm run setup:engines
npm run verify:engines
npm run verify:licenses
npm run tauri -- dev
```

The download-and-start workflow above requires the mixed macOS runtime to be hash-locked. Its distribution hashes in `engines/manifest.macos.json` are currently empty, so regular `setup:engines` rejects installation. Initial local development must follow the [macOS CI workflow](.github/workflows/macos.yml) to build and verify the FFmpeg/Brush archive. COLMAP is installed from the separately pinned `ooosplat-colmap` Release. This restriction concerns source-development setup, not use of an installer that already contains the engines.

Homebrew supplies source-build prerequisites through `npm run setup:build-deps:macos`, followed by `npm run build:engines:macos`. macOS CI verifies that run's local archive before creating an unsigned app and DMG. Review and pin the archive and integrity-file hashes before enabling normal downloads of the manifest's archive.

### Tests and Checks

Use `npm test` for quick checks. Run `npm run test:e2e` explicitly for the Windows recipe tests, or select cases with `--grep`. Playwright drives the real window with simulated engines to check mixed inputs, repeated reshoots, and continuation after interruption at each stage. The suite does not run real training or measure image quality. [Test guide](tests/e2e/README.md)

```powershell
# Frontend tests
npm test

# Frontend production build and TypeScript type-check
npm run build

# Rust tests
cargo test --manifest-path src-tauri\Cargo.toml

# Rust static checks
cargo clippy --manifest-path src-tauri\Cargo.toml --all-targets -- -D warnings

# Bundled engine version, hash, and CUDA runtime checks
npm run verify:engines

# First-party and third-party license checks
npm run verify:licenses
```

### Build the Windows Installer

```powershell
npm run package:windows
```

The NSIS installer is written to:

```text
dist-artifacts\OOOSplat-0.9.3-x64-windows.exe
```

Run `npm run setup:engines` before the first build and make Python 3.11 available for packaging only. The formal build downloads and verifies the locked MoGe-2 and native inference resources, then reuses the local cache. Installed users need neither Python nor a model download. The full model alone is about 419 MB.

## CLI

Open OOOSplat first, then run `ooosplat` (`splatstudio` remains an alias). The GUI, CLI and MCP share one execution slot. With the app closed, commands return `CLIENT_NOT_RUNNING`. Local CLI access does not require MCP.

`generate` automatically creates a project for a new end-to-end run. Use `--project-id UUID` to run `extract` (alias `process`), `mask`, `sfm`, `geometry` or `train` in an existing project. You can create one first with `project create --name NAME` or start from source media with `--new-project NAME`. The two project flags are mutually exclusive.

`sfm`, `geometry` and `train` can inherit the upstream project with `--from-artifact UUID`. Any explicit project ID must match. `--dry-run` checks ownership without creating a project. A standalone training result becomes the project's current model only when you select it with `artifact adopt`.

Pass `--no-wait --json` to get the operation ID on submission. Closing the terminal does not cancel accepted work. Expand the project's history or run `ooosplat task list` to find it. See the [step, resume and control guide (Chinese)](docs/desktop-cli.md).

On multi-GPU systems, use `generate ... --inspect` to list local device IDs, then select a concrete adapter with `--gpu <device-id>`. If no saved default applies, the CLI lists the available adapters and stops instead of choosing automatically.

```powershell
# Check all bundled engines
ooosplat health

# Read video metadata
ooosplat probe "D:\Videos\orbit.mp4"

# Show the frame extraction plan without writing frames
ooosplat plan "D:\Videos\orbit.mp4" --quality balanced

# Extract frames in a new project, then inspect the project and its artifacts
$frames = ooosplat --json extract "D:\Videos\orbit.mp4" "D:\Frames" --new-project "Orbit" --quality fast | ConvertFrom-Json
ooosplat --json project list
ooosplat --json project inspect $frames.projectId
ooosplat --json artifact list --project-id $frames.projectId

# Run the complete pipeline
ooosplat generate "D:\Videos\orbit.mp4" --projects-root "D:\Splat Projects" --quality balanced

# Use the same command with a folder for an image sequence
ooosplat generate "D:\Photos\object" --projects-root "D:\Splat Projects" --quality balanced

ooosplat --json control status
ooosplat --json task list
```

For development, set `OOOSPLAT_ENGINE_DIR` before starting the app. The CLI's `--engine-dir` only checks that it points to the desktop's Brush executable; it does not switch engines.

Linux FFmpeg/FFprobe retain their individual environment/PATH discovery. Brush defaults to managed `linux/brush/brush_app`, with no PATH fallback; explicit `OOOSPLAT_BRUSH` diagnostic overrides must support the new CLI. COLMAP is resolved only as `linux/colmap/bin/colmap` below the managed root, with no individual `OOOSPLAT_COLMAP` or PATH fallback.

## Agent integration

Keep OOOSplat open. In **Settings → Agent integration**, set up Codex, Claude Code, WorkBuddy or dsh, then start a new session in that client. Setup does not grant control. Select **Agent** in the top bar when you want it to act. The default workflow uses the bundled CLI and does not require MCP. See the [desktop command and review guide](docs/desktop-cli.md).

## MCP (optional)

Enable it under Settings → Agent integration → MCP settings to let local AI agents such as Codex inspect ordinary/panorama inputs, collect generation and reshoot answers, start/resume tasks, and read status and logs. Agents can also export saved edits as standard PLY, compressed PLY, SPZ, or SOG without opening preview; files stay in the project's `exports/` directory, and SPZ range adjustments require user approval. The service is off by default, listens only on `127.0.0.1`, and needs no token.

MCP also reports bundled geometry resource readiness, actual acceleration and retry records, and supports reading and exporting saved culling settings. For new tasks, `generation_policy.geometryAssistanceEnabled` defaults to `false`. Resource readiness does not prove GPU execution; turning assistance off after it was explicitly requested but found unavailable requires user consent.

See the [MCP documentation](docs/mcp-v1.md) for connection and configuration examples.

## FAQ

### Why is COLMAP using the CPU instead of the GPU?

The Hardware section lets you choose a GPU before generating. On Windows and Ubuntu, OOOSplat enables COLMAP GPU acceleration for the selected device when the pinned CUDA runtime is healthy and NVIDIA driver 580.00 or newer and Compute Capability 7.5 or higher are confirmed. Caspar additionally requires a successful tiny BA probe; failure selects Ceres CPU without disabling otherwise available SIFT GPU acceleration. Configuration pages show detected capabilities; the running task's details and logs show its actual backend. A temporary background detection timeout does not switch an active task to CPU. macOS COLMAP uses the CPU, while Brush selects its graphics backend independently.

New compatible ordinary-generation, reshoot and Bridge runs share BA selection: local Ceres and global Caspar require both keypoint and verified-match totals to meet the default two-million thresholds, plus a compatible GPU, cameras and constraints. ERP, mixed ERP and GPS position-prior reconstruction retain Ceres. Existing tasks retain their saved scope. Caspar-to-Ceres compatibility fallback is independent of Automatic retry; GPU execution is not a speed guarantee.

### How does OOOSplat handle different GPU combinations?

COLMAP and Brush are separate stages. The default recommendation prefers a compatible NVIDIA GPU, otherwise an available graphics adapter in priority order. You can select a different device directly; each task records its selected device and execution plan.

| Selected device | COLMAP | Brush training |
|---|---|---|
| Windows/Ubuntu: CUDA-compatible NVIDIA | CUDA on that device, with Caspar when eligible | Selected Vulkan graphics adapter |
| Windows/Ubuntu: AMD, Intel, or CUDA-incompatible NVIDIA | CPU/Ceres | Selected Vulkan graphics adapter |
| macOS: Apple Silicon | CPU | Selected Metal GPU |
| No usable hardware graphics backend | CPU | Startup is not guaranteed; CPU-only software graphics is not verified end to end |

Multiple identical GPUs can be selected by system adapter order; physical identity is limited to what can be verified locally. Actual execution is reported in the task record and engine logs.

Under the new policy, Detailed uses source training resolution rather than VRAM-based Low, Standard, or Large tiers. Ordinary and panorama budgets follow their respective rules in Quality Presets above. Being able to start training does not guarantee sufficient resources for every resolution or point count.

Forced adapter selection and the AMD implicit-layer workaround are passed only to the individual `brush_app.exe` child process. OOOSplat does not modify the system environment, driver configuration, or other applications, and it does not switch Brush to D3D12. AMD-only systems do not receive the AMD implicit-layer workaround.

If the Brush log reports `Device Lost`, OOOSplat distinguishes it from GPU OOM and does not apply an OOM retry. Connect the computer to power, close other GPU-heavy applications, and set `brush_app.exe` to High performance under Windows Settings → System → Display → Graphics. A single lower-point-cap retry requires explicit GPU OOM, Automatic retry enabled, and trustworthy counts, as described above.

M-series CPUs and GPUs share unified memory; the new policy does not downgrade Detailed to Low for that reason. Native-resolution training may still exceed available resources. Consult the validation records for macOS and Linux end-to-end hardware coverage of the new policy.

### Why does OOOSplat warn about a low registration rate?

A low registration rate usually means COLMAP could not find enough continuous, overlapping viewpoints. The task still continues to Brush, but result quality may be affected. Use an orbit video with stable exposure, clear frames, continuous movement, and sufficient viewpoint overlap. Avoid fast rotation, strong reflections, large plain-color areas, and moving subjects.

### Why does a project use so much disk space?

Each project keeps source copies, input images, COLMAP data, and Brush intermediates for diagnostics and resuming. Image sequences prefer internal hard links to reduce duplicate physical copies. After confirming the result, use Delete in Projects to move the complete project to the Recycle Bin.

### Can I view final.ply directly in OOOSplat?

Yes. Select “Preview” on a completed project in the Task List on the right to open its `.ply` in the dedicated preview workspace. “Adjust” supports whole-model Transform plus rectangle, sphere, and box Gaussian selection, with non-destructive deletion, cropping, inversion, undo, and redo. Edits are saved automatically in the project; “Save edits” confirms that the current edits and view have been saved without creating a model file. Choosing a model format directly from “Export” creates or safely replaces the edited model, while the original `final.ply` remains unchanged. Reopening restores edits; projects with a trusted training camera open at the first training view by default, and other projects retain the existing compatible view. Yellow selections and undo history do not persist between sessions. “Animation” adds a 5-second reveal, an 8-second shockwave, a continuous orbit, watermarked portrait/landscape MP4 export, and offline HTML export. External standard/compressed PLY, SOG, SPZ, SPLAT, and KSPLAT files can be imported from “Completed → Import”; LCC/LCC2, Streamed SOG, 2DGS, and ordinary point-cloud PLY files are not supported.

`W/S` move forward/backward along the current view direction, with S reversing W; `A/D` strafe horizontally with camera yaw, independently of pitch and roll. The default speed is 15% of the current visible height per second. The bottom-right slider applies a 0.1×–5.0× multiplier; `Shift` gives a further 3× speed. Auto locate view returns from any view to the first training camera, using the earliest registered panorama's front face for panorama projects. It is disabled without a reliable training camera. A project with a trusted training camera opens at that view by default. Other projects retain the existing compatible view behavior. See the [navigation notes](docs/PREVIEW_NAVIGATION.md).

### Can I preview very large PLY files?

PLY files larger than 256 MiB load through Range requests of about 1 MB each to reduce full-file buffering during transfer. This does not compress, downsample, or discard SH data. Parsing, sorting, and GPU textures still need RAM and VRAM; whether a model opens depends on its size and the device, so not every large model is guaranteed to load.

### Which model formats can I export?

The preview Export menu supports models, portrait/landscape video, and single-file offline HTML. Model options:

| Format | Purpose and size |
| --- | --- |
| Standard PLY | Full precision, usually largest; archiving and continued editing |
| Compressed PLY | Smaller, lossy; requires a compatible viewer |
| SPZ v4 | Very small, lossy; sharing |
| Single-file SOG | Typically higher compression, lossy; web presentation |

SOG and SPZ are typically smaller; actual size varies and compression can affect detail. Processing starts only after selecting a format, without an intermediate PLY. The original `final.ply` stays unchanged, and failure or cancellation preserves existing exports. Compression is no longer blocked by an estimated-memory threshold, but large models can still fail if memory runs out. If SPZ coordinates exceed its range, explicit confirmation is required to center and, if needed, uniformly shrink only the export copy. Position, dimensions, and units may change; export still stops if safe encoding is impossible. See the [export notes and verification record](docs/model-export-verification.md).

Offline HTML preserves edits and supports viewing and animation playback, but not editing. Large models remain limited by device RAM and VRAM.

## Technology

- Desktop framework: Tauri 2
- Backend: Rust and Tokio
- Frontend: React 19, TypeScript, Vite, and Zustand
- Gaussian preview and animation: PlayCanvas Engine and PlayCanvas React
- Video encoding and muxing: WebCodecs and Mediabunny
- Native pipeline: FFmpeg / FFprobe, COLMAP, and Brush
- Process-tree management: Windows Job Object; Linux/macOS Unix process group

## 🤝 Contributing

Contributions are welcome!

Whether it's bug fixes, Linux/macOS support, UI improvements,
documentation, or new Gaussian Splatting features, we'd love your help.

See [CONTRIBUTING.md](CONTRIBUTING.md) to get started.

## License

### Code

OOOSplat first-party code and accompanying documentation are released under the [Apache License 2.0](LICENSE). See [NOTICE](NOTICE) for copyright information.

### Third-party Components

FFmpeg / FFprobe, COLMAP, Brush, PlayCanvas, and Mediabunny remain subject to their own licenses and do not become Apache-2.0 software merely because they are distributed with OOOSplat. See [Third-party Notices](licenses/THIRD_PARTY_NOTICES.txt) and the [Engine Manifest](engines/manifest.json) for direct components, versions, sources, and license files. This list is not represented as a complete audit of transitive dependencies such as Qt, Boost, or Ceres.

### Brand

Apache-2.0 does not grant permission to use the “OOOSplat” name, logo, icons, or other visual identifiers as trademarks. See the [OOOSplat Trademark Policy](TRADEMARK_POLICY.md) for truthful references, tutorials, screenshots, unmodified distribution, and modified-version naming rules.

### Generated Models

`final.ply` and other generated outputs do not automatically become subject to Apache, GPL, LGPL, or another bundled software license merely because OOOSplat was used. This statement does not determine copyright ownership or grant rights in input or third-party material; see [Generated Outputs](GENERATED_OUTPUTS.md) for the complete boundary.
