# OOOSplat 0.9.3

目标平台 / Target platforms · Windows 11 x64 · macOS 15+ Apple Silicon (Alpha) · Ubuntu 24.04 x86_64 (Alpha)

## 中文

**默认流程不变。** 快速、平衡、精细仍用内置 COLMAP + Brush，无需另装组件。桌面新增第四档「自定义」，可为相机参数兼容的普通照片和视频分别配置重建与训练。全景、INSV、透明素材、遮罩、几何辅助和补拍请用预设。

- 从可复用的抽帧或重建节点继续。在符合条件的项目中，选择「**再次训练**」即可沿用相机重建结果，重新开始训练。手动生成或重训成功后直接发布，失败或取消保留原模型。旧版可只读预览。
- 桌面、CLI 和可选 MCP 共享任务，同一时间只运行一项计算。默认人工接管，用户可在顶栏选择「**Agent 接管**」，无需开启 MCP。新素材任务可另行启用遮罩、异常重建和成品审核。CLI 的 `train` 和 `project retrain` 只生成候选，需明确采用。
- **AI 消除支持双层遮罩**，背景层保留主体，前景层排除人物及影子、天空或指定物体。可逐帧修正、叠加自定义遮罩，原片不变。
- **GPU 快速检测**在启动时分阶段显示进度，失败项可重试。深度与法线辅助能力先显示预估，提交启用辅助的任务时才验证。

**安装包不含可选离线组件。** 仅通过应用内「设置 → 组件管理 → 前往夸克网盘下载」获取所需 `.ooc`。首次使用扩展引擎时一并下载 `gpu-runtime.ooc`，放在同一文件夹，无需解压，可单独或批量导入。AI 模型 `sam.ooc` 和 `dino.ooc` 无需该运行库，也可在应用内直接下载。

**从 0.9.2 升级**时，请按本页实际附件手动安装。先打开桌面客户端，再用同版 `ooosplat`（兼容旧名 `splatstudio`）。分步命令需指定或继承项目，无项目归属的旧回执只读。请用「定位模型」或 `project.finalPly` 查找当前模型，根目录的 `final.ply` 可能缺失或已过时。

## English

**The default workflow is unchanged.** Fast, Balanced, and Detailed still use built-in COLMAP + Brush without extra downloads. The fourth desktop option, Custom, lets you configure reconstruction and training separately for ordinary photos and videos with compatible camera settings. Use a preset for panoramas, INSV, transparency, masks, geometry assistance, or reshoots.

- Continue from reusable frames or a reconstruction. In eligible projects, **Train again** starts a fresh run with existing camera data. Manual generation and retraining publish on success. Failure or cancellation preserves the current model. Earlier versions have read-only previews.
- The desktop, CLI, and optional MCP share tasks and run one computation at a time. Manual control is the default. Select **Agent control** in the top bar to hand over control. MCP can stay off. New jobs can opt into review of masks, abnormal reconstructions, and the final model. CLI `train` and `project retrain` produce candidates requiring explicit adoption.
- **AI removal supports two layers.** Keep the subject on the background layer and exclude people and shadows, sky, or a named object on the foreground layer. Refine frames and combine custom masks without changing the source.
- **Quick GPU checks** show progress by stage at startup and let you retry failures. Depth and normal assistance estimates are verified when you submit an assisted job.

**The installer excludes optional offline packages.** Get `.ooc` files only through **Settings → Components → Download from Quark Drive**. Include `gpu-runtime.ooc` with your first extra engine. Import individually or in a batch from one folder without unpacking. AI models `sam.ooc` and `dino.ooc` also support in-app downloads and need no shared runtime.

**Upgrading from 0.9.2** requires manual installation from the available assets. Open the desktop before using its matching `ooosplat` CLI (also named `splatstudio`). Step commands must specify or inherit a project. Old receipts without a project are read-only. Use **Locate model** or `project.finalPly` because the root `final.ply` may be missing or outdated.

## 扩展引擎要求 / Optional engine requirements

**Windows x64 · NVIDIA CUDA · VRAM ≥ 8 GiB · 驱动 / Driver ≥ 616.92**

| 用途 / Stage | 引擎 / Engine | 算力 / Compute capability |
| --- | --- | --- |
| 重建 / Reconstruction | FlashSfM | 7.5, 8.0, 8.6, 8.9, 9.0, 10.0, 12.0 |
| 重建 / Reconstruction | VGGT-μ + COLMAP | 7.5, 8.0, 8.6, 8.9, 9.0, 10.0, 12.0 · 同卡需支持 COLMAP GPU / COLMAP GPU required on the same card |
| 训练 / Training | InstantGS | 8.0, 8.6, 8.9, 9.0, 10.0, 12.0 |

安装时有一张合格卡即可，运行时核验所选卡。以上为准入条件，部分显卡仍待实测。

One eligible GPU suffices for installation. The app verifies the selected card again at run time. Some eligible cards have yet to be tested.

[可选引擎 / Optional engines](https://github.com/ooolabdev/ooosplat/blob/main/docs/optional-engines.md) · [桌面 CLI / Desktop CLI](https://github.com/ooolabdev/ooosplat/blob/main/docs/desktop-cli.md) · [AI 遮罩 / AI masks](https://github.com/ooolabdev/ooosplat/blob/main/docs/AI_MASKS.md)
