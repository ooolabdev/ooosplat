<p align="center">
  <img src="assets/readme-logo.svg" alt="OOOSplat Logo" width="180">
</p>

<h1 align="center">OOOSplat</h1>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-blue?style=flat" alt="License: Apache-2.0"></a>
  <a href="https://github.com/ooolabdev/ooosplat/tree/main"><img src="https://img.shields.io/badge/version-v0.9.3-blue?style=flat" alt="Version: v0.9.3"></a>
  <a href="#系统要求"><img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-blue?style=flat" alt="Platforms: Windows, Linux, macOS"></a>
</p>

<p align="center">
  <a href="https://github.com/ooolabdev/ooosplat/releases/latest"><strong>下载</strong></a> | <a href="README.md">中文</a> | <a href="README_EN.md">English</a> | <a href="README_JA.md">日本語</a>
</p>

<p align="center">
  <a href="https://trendshift.io/repositories/177239?utm_source=repository-badge&amp;utm_medium=badge&amp;utm_campaign=badge-repository-177239" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/repositories/177239" alt="ooolabdev%2Fooosplat | Trendshift" width="250" height="55"/></a>
</p>

OOOSplat 是一款将普通或全景视频、图片序列一键转换为 3D Gaussian Splatting 的本地桌面应用。选择素材、项目目录和质量档位，即可自动完成生成，并直接预览、编辑和导出结果。

Windows 和 Apple Silicon macOS Alpha 均随应用提供 FFmpeg、FFprobe、COLMAP 和 Brush；Linux 支持目前仅作为 Ubuntu 24.04 LTS x86_64 Alpha 提供。整个生成流程使用本机 CPU 和 GPU，输入素材、工程文件、模型与日志无需上传到云端重建或训练服务。

查看 [OOOSplat Roadmap](ROADMAP.md) 了解后续规划。

> **0.9.3** 新增 Agent 接管、AI 抠图和自定义生成档位。可在同一项目中再次训练，预览不同版本的模型。
>
> 本页说明 0.9.3 开发版；已发布安装包及平台支持范围以 [Release](https://github.com/ooolabdev/ooosplat/releases) 为准。

## 核心优势

- **一键生成高斯泼溅**：只需选择输入视频或图片序列、项目目录和质量档位，即可自动完成画面准备、COLMAP 相机重建、Brush 训练和 `final.ply` 发布，无需手动拼接命令或配置引擎。
- **可选引擎（开发版）**：在「设置 → 组件管理」核对硬件。点击「前往夸克网盘下载」，将所需引擎包和首次使用的 `gpu-runtime.ooc` 下载到同一文件夹，选择「导入离线包」或「批量导入」，无需解压或配置 Python。「自定义」档位可选择 FlashSfM、VGGT-μ 或 InstantGS。智能抠图和目标识别可单独导入 `sam.ooc` 和 `dino.ooc`，也可在线下载，均不需要 GPU 运行库。默认生成流程无需另装组件。[安装和使用说明](docs/optional-engines.md)
- **自定义档与步骤复用**：多张照片可直接添加；合并多个文件夹或视频时，需要画面尺寸一致并能核对相机和焦距。透明背景、遮罩及全景请用预设档。将鼠标移到可复用的抽帧、重建或训练节点，选择「继续重建」「继续训练」或「再次训练」。确认前不会新增记录，成功后仍可预览旧模型。
- **简单易上手**：无需了解高斯泼溅专业参数；OOOSplat 会依据设备能力、素材类型和分辨率自动设置适用的抽帧、重建与训练参数，按照界面提示选择素材、项目目录和质量档位即可开始生成。
- **面向 AI Agent 设计**：支持AI Agent调用，Agent 可直接分析素材、收集用户确认、启动或继续生成、查询进度并导出已保存的模型，与桌面界面共享同一套生成流程，无需模拟界面操作。
- **跨平台支持**：支持 Windows，并提供 Apple Silicon macOS Alpha 和 Ubuntu 24.04 x86_64 Alpha；具体系统与处理器要求请参阅下方兼容性说明。
- **完全本地化算力**：重建与训练均在用户自己的电脑上运行，不调用远程计算服务。满足要求时 COLMAP 自动使用本机 NVIDIA GPU 加速，否则回退 CPU，过程和数据始终由用户掌控。

## 展示视频

https://github.com/user-attachments/assets/5b9e8cef-4c71-4bfa-ba23-641fcdd37659

## 界面预览

### 创建与管理任务

![OOOSplat 创建新任务与项目列表界面](assets/screenshots/task-workspace.png)

### 高斯泼溅预览与调整

![OOOSplat 高斯泼溅预览与 Transform 调整界面](assets/screenshots/gaussian-preview.png)

## 主要功能

- **统一素材输入**：选择或拖入多段 MP4、MOV、多个图片文件夹或 JPG、JPEG、PNG 散图集，在同一输入框内逐项检测、确认类型和删除，联合重建同一场景；同一普通图片集可混合像素规格一致的横拍与竖拍图片，并按方向使用独立相机组。
- **全景素材**：支持已拼接、单目、完整 360°×180° 的 2:1 ERP MP4 和图片文件夹；自动检测类型，无法确定时在素材框中选择。
- **图片顺序确认**：每个图片集超过100张时，在素材框内分别选择拍摄顺序；已排序使用顺序匹配，未排序或100张及以下使用穷举匹配。
- **图片数量确认**：可以先添加单张图片。首次生成纯图片任务至少需要两张图片；合计少于30张时仅提醒一次。含视频任务和补拍不受这两项数量限制。
- **图片 GPS**：识别内嵌定位信息，在通过校验的 Windows x64 路径中辅助匹配与重建，可靠时提供北向与米制尺度；信息不足自动沿用原流程。[范围及验证](docs/IMAGE_GPS.md)
- **导入外部模型**：可从“已完成”分组导入标准/压缩 PLY、SOG、SPZ、SPLAT 和 KSPLAT，用于预览、编辑和导出；新导入不再关联附带的 COLMAP，外部文件保持只读。
- **四种质量档位**包括快速、平衡、精细三个预设和自定义档。三个预设默认分别保留 6、8、12 FPS。自定义档可分别设置相机重建和模型训练。预设默认启用重建优化与自动补帧，在“更多设置”中手动调整帧率后，每段视频最多额外补帧 20%。普通、全景与混合素材统一按有效像素和重建轨迹计算点数上限，精细档保留原始训练分辨率。
- **自动重试**：默认开启。显存不足且满足条件时可减少点数重试一次，补拍也可按既有规则切换方案。关闭自动重试不影响新版 Brush 的低显存模式。完成详情只标记实际发生的重试。
- **深度与法线辅助（Beta）**：默认关闭，需要时可手动开启。内置 MoGe-2 模型和推理运行库，无需额外下载，有助于还原形状、减少浮点，但可能增加耗时。启动和切换显卡时仅预估辅助能力，打开开关不会试运行模型。提交启用辅助的任务时，Windows 和 Ubuntu 24.04 x86_64 会分别验证推理与几何计算。通过检测的部分使用 WebGPU，其余部分在可用时使用 CPU。macOS 的辅助计算仍使用 CPU。辅助阶段出现可恢复错误时，优先完成普通生成并在结果中提示；使用前景遮罩去除人物等遮挡时，保留区域仍可使用完整辅助。抠除背景或使用原生透明背景时，只辅助表面方向，不做浮点剔除。[使用条件](docs/GENERATION_POLICY.md)
- **预览剔除强度**：有几何剔除数据的项目可以在预览中调整自动隐藏的浮点。数值越大，剔除越多；过强可能隐藏真实细节，调回 0 可关闭自动剔除，不影响手动删除。
- **透明素材**：支持透明 MOV 和 PNG，保留原始颜色与 Alpha；普通透明图片为 SfM 单独生成 Alpha 预乘 RGB 和灰度 Mask，训练仍使用原 RGBA。
- **前景与背景遮罩**：每组素材可在详情中独立选择文件、文件夹或本素材的透明通道作为遮罩，两种遮罩可以同时使用。背景遮罩将遮住的区域作为透明背景处理；前景遮罩在训练时忽略这些区域，不要求它们变透明。外部灰度遮罩黑色表示遮住，白色表示保留；自带透明通道默认作为背景，可手动更改。
- **显卡选择**：可在生成前的“硬件”区域选择本次使用的显卡，查看重建加速及辅助计算的可用状态。没有已保存默认设备时勾选推荐显卡，设置中可保存默认显卡。
- **多任务管理**：保存、排序草稿并自动执行后续任务，同一时间只运行一个生成任务。失败、取消和中断统一使用“继续生成”，复用有效成果并保留原策略、实际路线及已消耗次数，实际重新训练时按现行规则核算点数预算；主动继续会关闭自动队列，只执行当前任务。
- **补拍**：根据原模型情况及每个普通来源的拍摄设置选择处理方式，支持多来源、跨尺寸及普通／完整 ERP 混合补拍；冻结原项目快照并复用普通生成流程，在独立派生项目中使用正常完整训练配方。
- **预览与编辑**：支持 WebGPU／WebGL2、移动轴与旋转环、裁切、删点、反选和撤销重做；静止画面停止重绘，交互最高60 FPS。支持0.1×–5.0× WASD 鼠标转向漫游（W/S 沿视线前后移动，A/D 水平侧移）；具有可信训练相机的项目打开预览时默认进入首帧训练视角。
- **多种导出**：支持标准 PLY、压缩 PLY、SPZ v4、单文件 SOG，以及竖屏或横屏 MP4、单文件离线 HTML。SPZ 坐标越界时，经确认可仅调整导出副本。
- **本地运行**：COLMAP 重建与 Brush 训练都在本机完成；满足条件时自动使用 GPU，否则使用可用的兼容路径。
- **界面外观**：在设置中可选择浅色、深色或跟随系统。

### Gaussian 编辑快捷键

- 矩形选择时，左键拖动替换选区，`Shift + 左键拖动`添加，`Ctrl + 左键拖动`移除；中键旋转视角，右键平移，滚轮缩放。
- 黄色高亮表示当前选区；按 `Delete` 或 `Backspace` 删除选中 Gaussian，按 `Esc` 清空临时选区。
- 在矩形、球形或盒形选择中，点击“反选”或按 `Ctrl + I`（macOS 为 `⌘ + I`）切换保留或选中的部分。
- 球形或盒形选择会自动进入正交视图，可切换侧视图、正视图和顶视图，并通过视口控制器或数值面板调整位置与大小。
- 变换面板中的“场景操作轴”可切换“移动／旋转”，再次点击当前选中的按钮即可关闭；左键拖轴操作模型，拖动空白处转动视角。旋转环和面板旋转都围绕模型中心；松开提交一次编辑，`Esc` 取消本次拖轴，操作轴模式保存在本机。
- 按住 `WASD` 漫游并锁定鼠标转向：`W/S` 沿视线前后移动，抬头按 W 上升、低头按 W 下降，`A/D` 保持水平侧移；松开按键恢复光标，`Esc` 退出，`Shift` 三倍加速。不支持鼠标锁定时保留原有拖动操作。右下角支持0.1×–5.0×调速并记住本机设置，速度随缩放调整，仅透视视图可用。
- `Ctrl + Z` 撤销，`Ctrl + Shift + Z` 或 `Ctrl + Y` 重做。模型变换、裁切和删除共享同一历史记录；相机移动和临时黄色选区不计入历史。

## 架构概览

![OOOSplat 架构概览：统一任务服务与公共生成流水线](assets/screenshots/architecture-zh.svg)

## 处理流程

```text
输入视频或图片集
  │
  ├─ 视频：FFprobe 分析，各段按独立目标保留帧率和工作分辨率抽帧；透明视频同步生成 RGBA 画面与 Mask
  ├─ 图片：文件头检测及自然排序，按需规范化方向；工作 RGB、Alpha、Mask 对齐
  ├─ COLMAP：自动选择 CPU 或 CUDA GPU 提取特征；视频顺序匹配，图片默认穷举匹配，超过100张可确认按序匹配；顺序匹配沿用档位闭环检测规则
  ├─ COLMAP：增量重建并验证注册率和三维点，按需桥接补帧；仅实际透明素材启用两视图三角化
  ├─ 全景：保留普通与 ERP 相机联合重建，仅将已注册 ERP 画面转为六面
  ├─ MoGe-2（可选）：开启且通过检测时辅助训练，可恢复的辅助故障回退普通流程
  ├─ Brush：使用所选 GPU 训练 Gaussian Splats；精细档按原始训练分辨率规划
  └─ 校验 PLY 后原子发布为 final.ply
```

## 系统要求

- Windows 11，x64。
- 支持 WebView2 Runtime。
- 视频导出需要 WebView2 提供 WebCodecs AVC 编码能力；不支持时仍可在“动画”模式播放效果，但“导出视频”会显示不可用原因。
- Brush 训练需要可用的 GPU 图形后端，建议使用独立显卡。
- COLMAP 的 CUDA 加速需要 NVIDIA 显卡、Windows 驱动 580.00 或更高版本，以及 Compute Capability 7.5 或更高版本；不满足要求时程序会自动使用 CPU，无需用户配置。
- 项目磁盘需要容纳源素材副本、输入图像、COLMAP 数据、Brush 中间文件和最终 PLY。长视频、大型图片序列或精细档位可能占用大量空间。
- 安装模式为整机安装，安装时可能需要管理员权限。

### macOS 15+ Alpha（仅限 Apple Silicon）

> 当前交付为未签名、未公证的 `.app`/`.dmg` Alpha，仅支持 M1 或更新的 Apple Silicon Mac，不支持 Intel Mac 或 Universal Binary。

- 内置原生 arm64 FFmpeg 8.1.2、独立 FFprobe、COLMAP 4.2.1 Ceres CPU CLI-only 和 OOOBrush ooo-v1.3.0 CLI。
- 用户不需要安装 Homebrew，也不会回退到 Homebrew 或系统 `PATH` 中的同名程序。
- COLMAP 固定使用 CPU；Brush 独立选择可用的 Metal 图形后端，界面会明确显示该原因。
- 首次打开未签名版本时，macOS Gatekeeper 可能阻止启动。确认应用来自可信来源且未被修改后，可按 [Apple 官方打开说明](https://support.apple.com/zh-cn/102445)，在“系统设置 → 隐私与安全性”中选择“仍要打开”；[macOS 15 及以上不再支持右键绕过该提示](https://developer.apple.com/news/?id=saqachfa)。

### Ubuntu 24.04 Alpha（仅限 x86_64）

> 本 Alpha 交付由 Ubuntu 24.04 构建的 x86_64 `.deb` 安装包；不声明支持 Ubuntu 22.04、其他 Linux 发行版或生产环境部署。

- Ubuntu 24.04 LTS，x86_64。
- Brush 支持的图形后端和对应驱动；Brush 官方支持 AMD、Intel 和 NVIDIA GPU。当前端到端验证使用 NVIDIA GPU，CPU-only 软件图形后端尚未验证，但不会被启动检查人为阻止。
- 从源码构建需要 Node.js 22.12+、Rust stable 和 Tauri 2 的 WebKitGTK 开发依赖；安装 `.deb` 的用户不需要这些开发工具。
- Ubuntu 24.04 系统 `ffmpeg`、`ffprobe`；COLMAP 4.2.1 使用校验后随应用分发的自编译版本，不使用 apt/PATH COLMAP。
- OOOBrush ooo-v1.3.0 Linux x86_64 CLI，由 `npm run setup:engines` 下载并校验。

Ubuntu 依赖安装：

```bash
sudo apt update
sudo apt install -y \
  build-essential curl file ffmpeg \
  libwebkit2gtk-4.1-dev libxdo-dev libssl-dev \
  libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev
```

请为显卡安装可用的 Vulkan 驱动（例如 NVIDIA 专有驱动，或 AMD/Intel 的 Mesa 驱动）。内置 COLMAP 在兼容 NVIDIA 设备上使用 CUDA/Caspar，否则使用 CPU/Ceres；Brush 独立选择图形后端。完全 CPU-only 的软件 Vulkan 后端尚未完成端到端验证。

从 main 分支 GitHub Actions 下载 `OOOSplat-0.9.3-x64-linux` Artifact 后，可执行：

```bash
sudo apt install ./OOOSplat-0.9.3-x64-linux.deb
```

`.deb` 仅通过 Ubuntu 包管理器安装 FFmpeg/FFprobe；锁定的 COLMAP 和 Brush 已包含在安装包中。

## 安装与使用

测试素材：[夸克网盘下载](https://pan.quark.cn/s/1dde892a1324)，可用于测试或体验生成流程。

1. 0.9.3 安装包发布后：Windows 运行 `OOOSplat-0.9.3-x64-windows.exe`；Apple Silicon Mac 打开 `OOOSplat-0.9.3-arm64-macos.dmg` 并将 OOOSplat 拖入“应用程序”；Ubuntu 24.04 使用 `sudo apt install ./OOOSplat-0.9.3-x64-linux.deb`。
2. 启动 OOOSplat，确认顶栏中的内置引擎状态正常；可使用右上角的 `EN / 中文` 按钮即时切换界面语言。
3. 在右侧“任务列表 → 新任务”中选择草稿，或点击“新增”。通过“添加文件”“添加文件夹”或拖放加入素材。等待逐项检测完成；无法确定时，在对应素材内选择普通或全景类型。选中素材后可在“AI 消除”中同时设置两层遮罩：背景用“保留主体”，前景可去除人物及影子、天空或指定物体。“合并预览”只影响显示。
4. 选择项目根目录；程序会记住上次使用的位置。
5. 在“生成质量”中选择“快速”“平衡”或“精细”，视频默认分别保留 6、8、12 FPS。选择“自定义”可分别设置相机重建和模型训练。每个引擎都有三档，展开“精确调整”可修改当前档的参数。需要遮罩时，请使用前三个预设。展开“更多设置”可调整每段视频的保留帧率。
6. 在“硬件”中确认或更换使用显卡，查看 COLMAP 加速和辅助计算状态；需要时开启默认关闭的深度与法线辅助，再点击“开始生成”。每个超过100张的图片集需先在素材框内确认拍摄顺序，未选择不能启动。微距合成图片请选择“未按顺序排列”。
7. 在右侧任务列表选择项目，展开左侧流程节点查看参数、进度和日志。使用普通预设或“自定义”手动生成，成功后会直接发布模型。支持复用相机重建结果的手动项目可点击当前训练节点旁的“再次训练”。成功后新版本直接生效，失败或取消则保留原模型。旧版可从原训练节点只读预览。要采用 Agent 分步训练的候选，请点击“采用这个版本”并确认。
8. 在“预览”的“调整”模式中修改模型，变换、裁切和删除记录会自动保存到项目中，视角按项目保存在本机。点击“保存编辑”可确认当前编辑与视角已保存；需要模型文件时，在“导出”菜单直接选择标准 PLY、压缩 PLY、SPZ 或 SOG，无需再次确认格式。调整和动画模式均可使用。
9. 切换到“动画”，在命令栏中间选择“竖屏 / 横屏”，通过“导出 → 导出视频”生成 30 FPS、23 秒 MP4，分辨率分别为 1080×1920 和 1920×1080；调整或动画模式均可导出离线 HTML。导出使用当前编辑结果，可取消，完成后可打开所在文件夹。
10. 如需补充细节，在已完成项目中点击“补拍”，选择新素材并检查类型，按需调整质量和自动重试。点击“开始生成”后回答原模型情况，普通素材还需确认拍摄设置是否相同，无需再次确认方案；开启自动重试时允许失败后改用更耗时的方案。新旧素材须属于同一场景并有足够重叠。

## 质量档位

原自动优化的基础策略现为默认设置。快速／平衡保留工作分辨率限制，精细档使用原始训练分辨率；不放大低分辨率素材。图片保留全部有效输入；视频可调整抽帧后的帧率，最低值兼顾1 FPS和至少30帧，最高可保留源视频全部帧。

新策略、自动重试规则与兼容说明见[默认生成策略](docs/GENERATION_POLICY.md)；历史配方和开发环境配置见[参数配置](docs/pipeline-optimization-config.zh-CN.md)。

视频和已确认按序排列的图片默认使用档位对应的离线闭环检测，不保证所有素材均能闭环。补拍独立匹配新旧画面，新增画面之间沿用窗口10和档位闭环规则。自动补帧不受自动重试开关影响。

新任务减少了对全部相机反复优化的次数。同一项目可复用同一批图片的检索索引；扩大匹配后，若能确认有效匹配没有变化且原重建仍可用，就不重复重建。旧任务继续使用保存的策略。[SfM 对照测试](tests/sfm-speed/README.md)

手动抽帧的新任务在初始注册率低于80%、存在有效初始模型时，可按未注册区间尝试一轮桥接补帧，最多额外补首次实际帧数的20%，且不超过源视频可用帧数。例如首次360张，最多再补72张；100%抽帧不再新增。首次帧数仍遵守最少30帧规则，源帧不足时全部采用。默认抽帧仍用下表的桥接候选预算。旧任务中断续跑保留原规则；1.2倍只是帧数预算，不保证耗时或成功率。详见[补帧规则与验证](docs/MANUAL_BRIDGE_V3.md)。

下表列出三个预设处理普通素材时的默认参数。自定义档按所选重建和训练设置执行。点数上限根据已注册训练画面的有效像素和平均重建轨迹长度计算，快速／平衡／精细系数为0.2／0.3／0.4；按实际训练尺寸统计，完全透明和前景忽略区域不计入。初始化点数不会被静默削减。公式与适用范围见[Splat 预算](docs/FINE_SPLAT_BUDGET.md)。

全景保留专用训练配方，点数预算统一使用有效像素规则，快速／平衡／精细系数为0.6／0.8／1.0。精细档保留原始 ERP，六面边长为 `floor(ERP宽度 / 4)`，不放大素材；按六面不重复覆盖的有效区域及原始球面重建轨迹统计。普通与全景混合时联合计算一个预算。所有上限均不保证最终点数、画质或显存安全。

| 档位 | 默认初始 / 桥接候选目标 | 视频工作长边 | COLMAP 长边 / 最大特征数 | Brush 训练 |
| --- | ---: | ---: | ---: | --- |
| 快速 | 6 / 9 FPS | 最大 1,600 | 1,200 / 4,096 | 8,000 iterations，训练长边最大 1,600，有效像素／轨迹预算（系数0.2） |
| 平衡 | 8 / 12 FPS | 最大 1,920 | 1,600 / 8,192 | 15,000 iterations，训练长边最大 1,920，有效像素／轨迹预算（系数0.3） |
| 精细 | 12 / 15 FPS | 原始分辨率 | 3,200 / 16,384 | 30,000 iterations，原始训练分辨率，有效像素／轨迹预算（系数0.4） |

短视频会尽量保留至少 30 张画面；源帧不足时使用全部可用画面。因此实际初始和候选采样率可能高于表中的目标值，但不会超过源帧率或源素材帧数。

支持低显存模式的 Brush 会为新任务自动启用该模式，不再按显存容量截断点数预算。训练上限仍按上方公式计算，且不低于初始化点数；精细档分辨率不变。旧任务沿用已保存的配方。旧版 Brush（包括 `ooo-v1.2.0`）仍使用 FP32，开启自动重试时保留每 GiB 50 万点的限制（容量未知时为 100 万点）。

低显存模式不能保证不会发生显存不足。开启自动重试后，只有 Brush 明确报告 GPU 显存不足并确认失败时的点数，才会尝试把上限降至该点数的 80%，最多重试一次，不降低分辨率。如果新上限不足以容纳初始化点数，或无法有效降点，则不重试。兼容后端回退及自动补帧不受此开关控制。

失败、取消和中断统一通过“继续生成”处理，校验并复用有效成果，保留原策略、训练分辨率与步数、补拍路线及已消耗的自动补救次数。实际需要重新训练时，会校验已保存的预算和存储模式，并保留已发生的降点约束；不重置补救额度。已有有效训练候选时只恢复发布；未完成训练不属于优化器断点续训。原素材、已发布模型和编辑结果保持不变。

## 项目与文件位置

要**查找当前模型**，请在右侧任务列表选择已完成项目，展开左侧当前训练节点，点击“预览模型”旁的“定位模型”即可找到当前发布的 PLY。右侧的“在文件管理器中显示”打开的是项目目录。

- 要获取原始文件，可运行 `ooosplat --json project inspect <项目ID>`，使用 `project.finalPly` 返回的路径。项目根部的 `final.ply` 可能仍是旧版，也可能不存在，不能据此判断当前版本。
- 要导出含编辑的副本，请打开当前项目的“预览”，选择“导出 → 标准 PLY”。再次训练期间打开的预览会停留在原版本，发布成功后请重新打开预览再导出。

新项目会在所选项目根目录下创建独立文件夹。以下是常见文件，实际内容取决于生成方式和版本历史。

```text
<项目根目录>\<yyyyMMdd-HHmmss_素材名>\
  final.ply             普通生成的初始模型（可能不存在或已是旧版）
  model-<版本>\
    final.ply           该版本的模型（自定义生成或再次训练等）
  project.json          项目元数据与结果指标
  edit.ply              导出的编辑结果；再次导出 PLY 时安全替换（可选）
  edit.compressed.ply   压缩 PLY 导出（可选）
  edit.spz              SPZ v4 导出（可选）
  edit.sog              单文件 SOG 导出（可选）
  preview.mp4           首次动画预览视频导出（可选）
  preview-2.mp4         后续视频导出自动编号（可选）
  preview-landscape.mp4 横屏视频导出（后续自动编号）
  preview.html          离线查看器（后续 preview-2.html 等自动编号）
  state.json            流水线状态
  source\
    input.<ext>         源视频副本（视频项目）
    images\             规范化的源图片副本（图片序列项目）
  work\
    frames\             抽取或准备后的输入画面
    colmap_frames\      与原始画面内容一致的 COLMAP 专用图片
    masks\              透明素材对应的 COLMAP Mask（按需）
    reshoot-masks\      补拍素材对应的 COLMAP Mask（按需）
    colmap\             COLMAP 数据库与稀疏重建
    brush\              Brush 数据集与训练中间文件
  logs\                 FFmpeg、COLMAP、Brush 等完整日志
```

项目名中的 Windows 非法字符会被清理；发生重名时自动追加 `-2`、`-3` 等后缀。

应用设置和项目索引保存在：

```text
%LOCALAPPDATA%\SplatStudio\settings.json
%LOCALAPPDATA%\SplatStudio\project-index.json
%LOCALAPPDATA%\SplatStudio\tasks.json
%LOCALAPPDATA%\SplatStudio\telemetry.json
```

以上为 Windows 路径。macOS 和 Linux 使用各自的本地应用数据目录。未启动的草稿、界面偏好和预览视角保存在本机 WebView 存储中，不随项目文件迁移。

## 匿名使用统计

OOOSplat 默认开启匿名使用统计，用于了解稳定性和各阶段耗时。可在右上角 **设置 → 隐私** 中随时关闭，关闭后不再发送匿名统计请求。

会发送的内容：

| 字段 | 说明 |
| --- | --- |
| 安装 ID | 首次启动生成的随机 UUID，不读取硬件序列号、MAC 地址或设备指纹 |
| 应用版本、操作系统、CPU 架构 | 例如 `0.9.3` / `windows` / `x86_64` |
| 事件名 | `daily_active`、`generation_started`、`generation_completed`、`generation_failed`、`pipeline_stage_completed`、`planner_evaluation`。`daily_active` 每天最多一次，应用升级后当天会再报一次 |
| 质量档位与输入类型 | 枚举值，例如 `balanced` / `video`；图片输入报 `images`，图片与视频混合输入报 `mixed` |
| 阶段耗时与总耗时 | 毫秒。桌面、CLI 和 MCP 的标准生成使用相同规则：停点或审核后继续不重复计为开始，等待时间不计入生成耗时。失败后重试单独计时；取消不计为失败 |
| 基础生成事件的帧数与视频时长 | 分桶值；Planner 效果事件另含实际素材和重建数量 |
| 自动优化效果指标 | 匿名的素材尺寸与数量、规划结果、注册图像与三维点数、桥接补帧、Brush 配置、Splat 数量、PLY 大小和阶段耗时；普通生成、续跑及补拍均记录，保留原字段含义，自动重试开关不代替规划启用状态；不能准确描述的素材尺寸和帧计划留空 |
| 深度与法线辅助 | 冻结开关、实际训练辅助模式、MoGe-2 推理与训练前自由空间计算的确认后端（CPU／WebGPU）、实际耗时、缓存复用及回退原因枚举；无法确认的值留空 |
| Planner 显卡信息 | 厂商枚举和检测到的总显存，不含完整显卡名称或设备序列号；无法检测时留空或标记为未知 |
| 失败阶段与错误码 | 枚举值，例如 `colmap_mapper_failed`；不含原始错误文本 |

匿名统计不会发送的内容：视频、图片、PLY 等任何素材；文件名、路径和项目名称；日志与命令输出；用户名或任何个人信息。

### 主动发送错误报告

图片检索索引是否复用、Brush 在显存不足时确认的点数等其他运行事实不进入匿名统计。只有你预览并同意发送错误报告时，才会附上本次运行的摘要；预览中的剔除强度和效果不采集。

生成失败后，可在报错弹窗点击“发送错误报告”，先查看脱敏后的完整内容，再选择“同意并发送”。报告包含错误原因、详细错误、失败时最近最多 200 行／64 KiB 日志、应用版本、系统版本和全部可检测的显卡信息；不包含素材、模型、设备序列号或匿名安装标识，路径、文件名和用户名等会移除。读取失败的信息会留空，不会猜测实际使用的显卡。

这是独立的一次性授权：即使关闭匿名统计，也可以主动发送，不会开启统计。取消预览不上传；发送失败仅允许手动重试，成功后显示报告编号。本地报告及预览在本次应用运行期间有效，没有查看时限，关闭应用后清除；云端收到的报告保留 30 天。接收服务尚未部署或网络不可用时，会明确提示发送失败，不会假报成功。服务端部署说明见 [错误报告接入说明](server/diagnostics/README.md)。

## 内置引擎

| 引擎 | 当前 `main` 固定版本/构建 | 用途 |
| --- | --- | --- |
| FFmpeg / FFprobe | Windows x64 8.1 系列 LGPL shared 月末锁定构建（n8.1.3-9-g29e619e767）；macOS arm64 8.1.2 LGPL shared；Ubuntu 系统包 | 视频分析与抽帧 |
| COLMAP | `4.2.1-runtime.3`；Windows/Linux CUDA + Caspar/Ceres；macOS Ceres CPU | 特征、匹配和相机重建；直接读取 PNG 的 XMP 像素焦距，无需应用补丁 |
| Brush | OOOBrush ooo-v1.3.0；Windows/Linux x64、macOS arm64 | 无界面 Gaussian Splatting 训练与 PLY 导出 |

Windows、Ubuntu 和 macOS 的来源与校验策略分别记录在 [`engines/manifest.json`](engines/manifest.json)、[`engines/manifest.linux.json`](engines/manifest.linux.json) 和 [`engines/manifest.macos.json`](engines/manifest.macos.json)。大型引擎文件不会提交到 Git；开发者通过 `npm run setup:engines` 恢复本地运行时。Release 打包前会校验来源、哈希、架构、动态库闭包和 Brush CLI 参数。

第三方许可和通知位于 [`licenses/`](licenses/)：

- FFmpeg：Windows 构建为 LGPL-3.0-or-later，macOS 构建为 LGPL-2.1-or-later；均禁用 GPL/nonfree 组件。
- COLMAP：BSD-3-Clause。
- Brush：Apache-2.0。

## 本地开发

### 下载 COLMAP 开发包

Windows 和 Ubuntu 使用 `npm run setup:engines` 下载并校验 COLMAP 和 Brush。Windows 还会恢复锁定的 FFmpeg/FFprobe，Ubuntu 使用系统 FFmpeg/FFprobe；macOS 按下方 Apple Silicon 开发流程准备运行时。

- COLMAP 从 [**ooosplat-colmap**](https://github.com/ooolabdev/ooosplat-colmap/releases/tag/colmap-4.2.1-runtime.3) 下载。
- Brush 从 [**OOOBrush**](https://github.com/ooolabdev/OOOBrush) 下载。

如需手动安装，请从两个仓库的 Releases 下载对应平台的包。COLMAP 解压后的内容放到：

- Windows：`engines/colmap/`，可执行文件为 `bin/colmap.exe`。
- Linux：`engines/linux/colmap/`，可执行文件为 `bin/colmap`。
- macOS：`engines/macos/arm64/colmap/`，可执行文件为 `bin/colmap`。

完整保留运行库、许可证和元数据，不要多套一层目录。`npm run dev:local` 和 `npm run build:local` 也会准备并校验锁定版本的 OOOBrush。

详细目录结构和校验方式见 [引擎开发包说明](engines/README.md)。

在 Ubuntu 和 macOS 上从源码测试推理功能时，请先准备引擎和 Python 3.11，再运行 `npm run prepare:inference`。Windows x64 的默认开发命令会自动准备推理资源。

本机需要自定义编译缓存位置时，可选用 Git 忽略的 `.ooosplat-dev.local.json`（例如 `{"env":{"CARGO_HOME":"../cargo-cache"}}`），仅本地 `npm run tauri -- dev` 读取；常规 Fork、CI 和打包无需配置此文件。

### Windows 开发环境

- Node.js 22.12 或更高版本。
- Rust stable，目标为 `x86_64-pc-windows-msvc`。
- Visual Studio 2022 Build Tools，包含 Desktop development with C++。
- Tauri 2 所需的 WebView2 开发/运行环境。
- Python 3.11 或更高版本，可通过 `python` 调用。

在仓库或工作树根目录启动。首次运行会自动安装缺少的 npm 依赖、恢复引擎并编译推理程序，后续启动会复用已有文件。可选抠图模型仍在应用内按需下载。

```powershell
npm run tauri -- dev
```

### Ubuntu 24.04 Alpha 开发

安装上面的 Ubuntu 系统依赖、Node.js 和 Rust 后：

```bash
npm ci
npm run setup:engines
npm run verify:engines
npm run verify:licenses
npm run tauri -- dev
```

也可以在仓库根目录运行 `./scripts/start-app-linux.sh`，或使用 `npm run start:app:linux`。启动脚本会先校验本机引擎和许可映射，仅在源码更新时重新构建 Release 可执行文件。

Ubuntu 24.04 Alpha 的 `setup:engines` 安装校验后的 COLMAP 到 `engines/linux/colmap/`，并安装 Brush；FFmpeg/FFprobe 保持为系统软件包。Tauri 将 COLMAP 和 Brush 打入 `.deb`，不再声明系统 COLMAP 依赖。

Ubuntu 24.04 Alpha 自动检查位于 `.github/workflows/ubuntu.yml`。普通 GitHub runner 会执行前端、许可映射、Rust、Clippy、FFmpeg 集成、`.deb` 构建、包结构校验并上传安装包与 SHA-256；Brush 端到端验证需要具有可用图形后端的主机或自托管 runner。目前完整流水线仅在 NVIDIA 主机上验证，欢迎补充 AMD、Intel 和软件 Vulkan 的测试结果。

### macOS 15+ Apple Silicon Alpha 开发

在 Apple Silicon Mac 上安装 Node.js、Rust 和 Xcode Command Line Tools 后：

```bash
npm ci
npm run setup:engines
npm run verify:engines
npm run verify:licenses
npm run tauri -- dev
```

上述下载启动流程要求 macOS 混合运行时已完成哈希锁定。当前 `engines/manifest.macos.json` 的分发哈希仍为空，常规 `setup:engines` 会明确拒绝安装；首次本地开发需先按 [macOS CI 工作流](.github/workflows/macos.yml) 构建并验证 FFmpeg/Brush 归档，COLMAP 则从独立的 `ooosplat-colmap` 锁定 Release 安装。该限制针对源码开发的运行时下载，不是使用已经包含引擎的安装包。

Homebrew 用于源码构建前的 `npm run setup:build-deps:macos`，之后执行 `npm run build:engines:macos`。macOS CI 会验证本次构建的本地归档后生成未签名应用和 DMG；若要启用清单指定归档的常规下载，应先审核并填入归档与完整性文件的哈希。

### 测试与检查

日常快速检查用 `npm test`。Windows 原生配方测试需主动运行 `npm run test:e2e`，可用 `--grep` 选取案例。Playwright 用真实窗口和模拟引擎检查多素材、多轮补拍及各阶段中断后继续，不运行真实训练，也不评估画质。[运行说明](tests/e2e/README.md)

```powershell
# 前端测试
npm test

# 前端生产构建
npm run build

# Rust 测试
cargo test --manifest-path src-tauri\Cargo.toml

# Rust 静态检查
cargo clippy --manifest-path src-tauri\Cargo.toml --all-targets -- -D warnings

# 校验内置引擎版本、哈希和 COLMAP CUDA 运行时
npm run verify:engines

# 校验第一方许可、第三方通知及安装包资源映射
npm run verify:licenses
```

### 生成 Windows 安装包

```powershell
npm run package:windows
```

NSIS 安装包输出到：

```text
dist-artifacts\OOOSplat-0.9.3-x64-windows.exe
```

首次构建前运行 `npm run setup:engines`，并准备 Python 3.11（仅构建时使用）。正式打包自动下载并校验锁定的 MoGe-2 与原生推理库，随后复用本地缓存；用户安装后无需 Python 或模型下载。完整模型单文件约 419 MB。

## CLI

先打开 OOOSplat 桌面客户端，再运行 `ooosplat`（兼容旧名 `splatstudio`）。GUI、CLI 和 MCP 共用一个执行位，客户端未运行时返回 `CLIENT_NOT_RUNNING`。本机 CLI 不依赖 MCP 开关。

用 `generate` 完整生成时，系统会自动创建项目。分步执行 `extract`（别名 `process`）、`mask`、`sfm`、`geometry` 或 `train` 时，用 `--project-id UUID` 指定项目。也可用 `project create --name NAME` 先建项目，或在处理原始素材的第一步用 `--new-project NAME`。两个项目参数互斥。

`sfm`、`geometry` 和 `train` 可用 `--from-artifact UUID` 继承上游产物的项目，显式指定的项目必须一致。`--dry-run` 同样校验归属，不建项目。分步训练结果须通过 `artifact adopt` 明确采用才会成为当前模型。

用 `--no-wait --json` 提交后立即取得操作 ID。退出终端不会取消已接收的工作。可展开项目历史或用 `ooosplat task list` 找回。参见[分步执行、恢复与全局接管](docs/desktop-cli.md)。

多显卡设备可先使用 `generate ... --inspect` 查看本机设备 ID，再通过 `--gpu <device-id>` 选择具体显卡。多显卡且没有已保存默认值时，CLI 会列出可选设备并停止，不会自动选择。

```powershell
# 检查所有内置引擎
ooosplat health

# 读取视频信息
ooosplat probe "D:\Videos\orbit.mp4"

# 查看抽帧计划但不写出画面
ooosplat plan "D:\Videos\orbit.mp4" --quality balanced

# 在新项目中单独抽帧，查看项目和产物
$frames = ooosplat --json extract "D:\Videos\orbit.mp4" "D:\Frames" --new-project "环拍" --quality fast | ConvertFrom-Json
ooosplat --json project list
ooosplat --json project inspect $frames.projectId
ooosplat --json artifact list --project-id $frames.projectId

# 运行完整流水线（自动检测并选择 COLMAP GPU 或 CPU）
ooosplat generate "D:\Videos\orbit.mp4" --projects-root "D:\Splat Projects" --quality balanced

# 图片序列使用同一命令，传入文件夹即可
ooosplat generate "D:\Photos\object" --projects-root "D:\Splat Projects" --quality balanced

ooosplat --json control status
ooosplat --json task list
```

开发时请在启动桌面客户端前设置 `OOOSPLAT_ENGINE_DIR`。CLI 的 `--engine-dir` 只检查是否指向桌面正在使用的 Brush，不会更换引擎。

Linux 的 FFmpeg/FFprobe 保留各自的环境变量与 PATH 发现方式；Brush 默认只使用托管目录 `linux/brush/brush_app`，显式 `OOOSPLAT_BRUSH` 诊断覆盖也必须支持新 CLI，不再自动回退 PATH。COLMAP 只使用托管目录 `linux/colmap/bin/colmap`，不接受单独的 `OOOSPLAT_COLMAP` 或 PATH 回退。

## Agent 接入

保持桌面客户端开启，在「设置 → Agent 接入」中选择 Codex、Claude Code、WorkBuddy 或 dsh，点击「一键接入」。在所选 Agent 中新建会话。接入只配置本机指引，不会自动交权；需要执行时，再从顶栏切换到「Agent 接管」。默认使用随应用提供的 CLI，无需开启 MCP。详见[操作与审核说明](docs/desktop-cli.md)。

## MCP（可选）

在“设置 → Agent 接入 → MCP 设置”中开启后，Codex 等本机 AI Agent 可以预检普通／全景素材、收集生成及补拍答案、启动／恢复任务、查询状态和日志。还可将已保存的编辑导出为标准 PLY、压缩 PLY、SPZ、SOG，无需打开预览；文件保存在项目的 `exports/` 中，SPZ 越界调整需先询问用户。服务默认关闭，仅监听 `127.0.0.1`，无需 token。

MCP 支持查询内置辅助资源状态、实际加速及自动重试记录，并读取和导出已保存的剔除设置。新任务的 `generation_policy.geometryAssistanceEnabled` 默认为 `false`；资源校验通过不代表 GPU 已验证，明确开启而不可用时仍需用户确认是否关闭辅助。

连接与配置示例见 [MCP 文档](docs/mcp-v1.md)。

## 常见问题

### 如何让 COLMAP 使用显卡？

默认推荐兼容显卡，也可在“硬件 → 使用显卡”中手动选择。Windows 和 Ubuntu 会检查锁定的 COLMAP CUDA 运行时、NVIDIA 驱动版本和显卡 Compute Capability，实际所选显卡满足要求时使用 GPU 加速特征提取与匹配。CUDA 13.2.0 的最低兼容要求为 NVIDIA 驱动 580.00、Compute Capability 7.5；Caspar 另需实际 BA 探测通过，失败仅回退 Ceres，不影响可用的 SIFT GPU。检测结果显示在任务配置中，当前任务实际使用的后端以该任务的信息和日志为准；后台检测短暂超时不会把正在运行的任务切换为 CPU。macOS 的 COLMAP 使用 CPU，Brush 独立选择可用图形后端。

新任务中，兼容的普通生成、补拍和 Bridge 共用 BA 选择：关键点和验证匹配总数均达到默认200万且 GPU 与相机约束可用时，局部 Ceres、全局 Caspar；ERP、含ERP混合及 GPS 位置先验仍用 Ceres。旧任务保持保存范围，Caspar→Ceres 兼容回退不受“自动重试”开关控制，不保证使用 GPU 就更快。

### 不同显卡组合会如何处理？

COLMAP 和 Brush 是两个独立阶段。默认推荐符合条件的 NVIDIA GPU，否则按图形适配器优先级推荐；用户可直接选择其他设备。每个任务保存具体设备及实际执行方案。

| 所选设备 | COLMAP | Brush 训练 |
|---|---|---|
| Windows／Ubuntu：兼容 CUDA 的 NVIDIA | 使用该卡的 CUDA，满足条件时可用 Caspar | 所选 Vulkan 图形适配器 |
| Windows／Ubuntu：AMD、Intel 或 CUDA 不兼容的 NVIDIA | CPU／Ceres | 所选 Vulkan 图形适配器 |
| macOS：Apple Silicon | CPU | 所选 Metal GPU |
| 没有可用硬件图形后端 | CPU | 无法保证启动；CPU-only 软件图形后端尚未完成端到端验证 |

同型号多卡按系统适配器顺序分别选择，物理身份以本机可确认程度为限。实际使用设备以任务记录和引擎日志为准。

新策略的精细档均使用原始训练分辨率，不再按显存选择 Low、Standard 或 Large；普通与全景分别采用上方质量档位中的预算规则。硬件能够启动训练不代表能承载任意分辨率或点数。

上述强制选卡和 AMD 隐式层规避只通过环境变量传给单次 `brush_app.exe` 子进程，不会修改系统环境、驱动设置或其他应用，也不会将 Brush 切换到 D3D12。AMD-only 设备不会应用 AMD 隐式层规避。

如果 Brush 日志显示 `Device Lost`，OOOSplat 会将其与显存不足区分并给出提示，不按 OOM 自动重试。建议接通电源、关闭其他 GPU 高负载程序，并在 Windows“设置 → 系统 → 显示 → 图形”中将 `brush_app.exe` 设为“高性能”。只有明确 GPU OOM、开启自动重试且满足可信点数等条件时，才按上方规则降低点数上限重试一次。

M 系列芯片的 CPU 与 GPU 共享统一内存；新策略不会因此将精细档降为 Low 配置。原始高分辨率训练仍可能超出可用资源，macOS 与 Linux 的新策略端到端硬件验证范围见相关验证记录。

### 为什么会出现注册率较低的警告？

注册率较低通常表示可用于重建的连续视角不足。任务仍会继续进入 Brush，但结果质量可能受影响。建议使用曝光稳定、画面清晰、运动连续、视角重叠充分的环绕拍摄视频，避免快速转动、强反光、大面积纯色和运动物体。

### 为什么项目占用空间很大？

每个项目会保留源素材副本、输入画面、COLMAP 数据和 Brush 中间文件，便于诊断和续跑。图片序列在项目内部优先使用硬链接，减少重复物理复制；确认结果后，可通过项目列表中的“删除”将整个项目移入回收站。

### 可以直接在应用中查看 final.ply 吗？

可以。在右侧任务列表中选择已完成项目并点击“预览”，即可在独立预览工作区浏览 `.ply`。“调整”模式支持整体 Transform，以及矩形、球形和盒形 Gaussian 选择；可以非破坏式删除、裁切、反选、撤销和重做。编辑记录会自动保存在项目中；“保存编辑”确认当前编辑与视角已保存，不生成模型文件。在“导出”菜单直接选择模型格式即可生成或安全替换编辑结果，原始 `final.ply` 始终不变。重新打开时恢复编辑；具有可信训练相机时优先进入首帧训练视角，其他项目沿用原有兼容取景。黄色选区和撤销历史不跨次恢复。“动画”模式提供 5 秒显现、8 秒冲击波、持续环绕，以及带水印的横竖屏 MP4 和离线 HTML 导出。外部标准/压缩 PLY、SOG、SPZ、SPLAT 和 KSPLAT 可从“已完成 → 导入”导入；不支持 LCC/LCC2、Streamed SOG、2DGS 或普通点云 PLY。

`W/S` 沿当前视线前后移动，`S` 与 `W` 方向相反；`A/D` 按相机水平朝向左右侧移，不受俯仰和侧倾影响。默认速度为每秒当前可见画面高度的15%，右下角可调至0.1×–5.0×，`Shift` 三倍加速。“自动定位视角”从任意视图返回首帧训练相机，全景使用最早已注册画面的 front 面；无可靠训练相机时禁用。具有可信训练相机的项目每次打开预览时默认从该视角进入；缺少参考相机时沿用原有兼容取景，详见[导航说明](docs/PREVIEW_NAVIGATION.md)。

### 超大 PLY 可以预览吗？

大于 256 MiB 的 PLY 使用 Range 分块读取，每次约 1 MB，减少文件传输阶段的整文件缓冲；不会压缩、降采样或丢弃 SH 数据。解析、排序和 GPU 纹理仍需要内存与显存，能否打开取决于模型大小和设备能力，不保证所有大模型都能加载。

### 模型可以导出哪些格式？

预览的“导出”菜单支持模型、竖屏/横屏视频和单文件离线 HTML。模型导出格式如下：

| 格式 | 用途与体积 |
| --- | --- |
| 标准 PLY | 完整精度，通常最大，适合保存和继续编辑 |
| 压缩 PLY | 文件较小，有损压缩，需查看器支持 |
| SPZ v4 | 文件很小，有损压缩，适合分享 |
| 单文件 SOG | 通常压缩率更高，有损压缩，适合网页展示 |

SOG、SPZ 通常更小，实际体积取决于模型，压缩可能影响细节。点击格式后才开始处理，不生成中转 PLY；原始 `final.ply` 不变，失败或取消保留已有导出。不再按估算内存门槛禁止压缩，但大模型仍可能因实际内存不足而失败。SPZ 坐标越界时会询问是否仅对导出副本居中、必要时等比缩小；位置、尺寸和单位可能改变，无法安全编码时仍会停止。详见[导出说明与验证记录](docs/model-export-verification.md)。

离线 HTML 保留编辑结果，支持浏览和播放动画，不提供编辑功能；大模型仍受设备内存与显存限制。

## 技术栈

- 桌面框架：Tauri 2
- 后端：Rust、Tokio
- 前端：React 19、TypeScript、Vite、Zustand
- Gaussian 预览与动画：PlayCanvas Engine、PlayCanvas React
- 视频编码与封装：WebCodecs、Mediabunny
- 原生流水线：FFmpeg / FFprobe、COLMAP、Brush
- 进程树管理：Windows Job Object；Linux/macOS Unix process group

## 许可说明

### 代码许可

OOOSplat 的第一方代码及随附文档以 [Apache License 2.0](LICENSE) 发布。版权声明见 [NOTICE](NOTICE)。

### 第三方组件

FFmpeg / FFprobe、COLMAP、Brush、PlayCanvas 和 Mediabunny 分别适用其自身许可证，不因与 OOOSplat 一同分发而改用 Apache-2.0。直接组件的版本、来源、许可证和许可证正文入口见 [第三方通知](licenses/THIRD_PARTY_NOTICES.txt) 与 [引擎清单](engines/manifest.json)。该清单不表示已经完成 Qt、Boost、Ceres 等传递依赖的完整许可审计。

### 品牌

Apache-2.0 不授予 “OOOSplat” 名称、Logo、图标或其他视觉标识的商标使用权。真实引用、教程、截图、官方未修改版本分发及修改版命名规则见 [OOOSplat Trademark Policy](TRADEMARK_POLICY.md)。

### 生成模型

`final.ply` 等生成结果不会仅因使用 OOOSplat 而自动适用 Apache、GPL、LGPL 或其他随附软件许可证。该说明不判断模型著作权归属，也不授予输入素材或第三方内容的权利；完整边界见 [Generated Outputs](GENERATED_OUTPUTS.md)。
