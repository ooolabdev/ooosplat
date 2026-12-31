# 默认生成策略与自动重试 / Generation defaults and automatic retry

本说明对应当前源码的新策略，不代表旧安装包或已存在的中断快照已经改变。

## 统一点数预算（v9） / Unified point budget (v9)

- 普通、全景及混合素材共用实际训练像素与真实平均轨迹长度公式。快速／均衡／精细普通系数为 0.2／0.3／0.4，全景为 0.6／0.8／1.0；六面只计中心 90° 区域，轨迹按原始真实 ERP 父图去重。混合素材使用加权分项，不把整个场景按全景系数计算。
- 兼容的 Brush 默认用低显存模式，首训上限取公式请求与实际初始化点数的较大值，不再按显存容量截断。旧引擎走 FP32 兼容路径，仅在自动重试开启时按每 GiB 50 万点限制（容量未知为 100 万点），初始化超过该硬上限时停止。具体公式见[全素材有效像素预算](FINE_SPLAT_BUDGET.md)。
- 新建任务使用 v9，首次确定预算时记录存储模式。继续生成保留已确定的配方、历史点数限制、初始化来源、有效重建及已消耗的补救次数。已有可信候选和已提交发布仍优先恢复，不重新训练。

New jobs use v9. Compatible Brush engines default to low-memory training without a VRAM-based point ceiling. Legacy FP32 engines retain the automatic-retry ceiling of 500,000 splats per GiB (1,000,000 when unknown). Ordinary coefficients remain 0.2/0.3/0.4 and ERP coefficients 0.6/0.8/1.0. Saved storage mode, limits, initialization and spent retries remain binding. Trusted candidates and committed publication recover without training again. See the [full budget specification](FINE_SPLAT_BUDGET.md).

## 训练分辨率传递修复（v8） / Training-resolution correction (v8)

- 新建普通任务和补拍的默认训练长边上限为 1600／1920／原始训练尺寸；低分辨率不放大。全景六面保持 512／768／ERP 宽度的四分之一（均不超过素材允许尺寸）。混合素材按实际采用的普通视图与六面计算一个可同时满足两类限制的 Brush 上限。自定义配置无法兼容时明确失败，不覆盖上限。
- 只以最终已注册的训练图片和相机为依据。MoGe 需要去畸变时，先确定实际转换后的训练数据集，再保存完整训练配方。普通素材在该分辨率下重新计算有效像素预算，自由空间网格、几何监督和 Brush 共用实际加载分辨率。SfM、步数、增密、学习率、系数及补救规则不变。
- v8 起的新任务使用这套分辨率解析规则；v1–7 历史任务仍保留保存的实际分辨率与既有解析规则。继续生成不自动修正旧任务的分辨率或刷新补救次数，已确定的点数预算按保存记录校验。

Work orders from v8 use the actual registered training views to resolve one Brush load limit. Ordinary Fast/Balanced cap the long edge at 1600/1920 by default; Detailed stays at native training resolution. ERP faces retain the existing 512/768/floor(width/4) limits without upscaling. A mixed dataset must satisfy both projections. Geometry preparation and effective-pixel budgeting use the selected training dataset and its saved limit. Existing v1–7 tasks retain their saved resolution behavior; point limits update according to the v9 rule above.

## 深度与法线辅助（Beta） / Depth and normal assistance (Beta)

自 0.9.1 起，新建和补拍任务默认关闭，独立于质量档位及自动重试。需要辅助时可手动开启。关闭时使用普通训练数据，不启动 MoGe-2 推理，不计算自由空间或训练后剔除；验证支持几何参数的新版 Brush 明确接收 `--geometry-supervision off`，旧运行库不接收新参数。启动时只核对辅助资源清单及文件大小。切换显卡时复用已有设备信息更新预估，切换辅助开关不会启动推理、几何计算或 CPU 回退测试。界面显示的“预计支持 GPU 加速”和“CPU 可用”均为预估；信息不足或轻量检查超时时显示“运行时确认”。只有正式提交已开启辅助的任务时，才核验资源完整性并验证实际运行能力；资源不可用时保持普通生成可用。已保存选择及历史任务的实际配方不因新默认值而改变。

正式安装包内置完整 MoGe-2 ViT-B Normal ONNX、原生 ONNX Runtime 和独立推理进程，无需额外下载。Windows 使用系统 D3D12 的 WebGPU（不含预览 Agility SDK），Ubuntu 24.04 x86_64 使用 Vulkan，macOS 15 及以上的 Apple Silicon 使用 Metal。后两者在正式包中核对所选物理设备、MatMul 试算和首张未缓存图像的模型执行证据。仅枚举到 GPU 不代表推理可用。已经保存的 CPU 任务不会自动切换到 GPU，也不会因检测到新能力而清除缓存。

- 新任务按遮罩用途判断，不按模型名称判断。仅忽略前景（例如全景里的拍摄者和影子），保留区域仍可启用完整辅助。被忽略的区域不给出深度依据，不能据此剔除其后方的场景。
- 使用背景抠除（包括作为背景的原素材 Alpha）时，整个任务仅开启法线辅助，关闭自由空间、深度畸变及训练后剔除。前景和背景同时使用时以背景为准。镜头视野外的区域、派生全景面及去畸变图片的 RGBA 格式本身不视为背景抠除。
- 全景深度以重建坐标为准，并非恢复米制尺度。计算覆盖率时只计有效画面；相邻视角补充参照时，同一拍摄时刻的多个方向不能作为多个独立来源。不降低置信度门槛，也不把缺少可靠参照的视图用于空域判断。续跑保留原任务的校准策略。
- 本机草稿保存 `geometryAssistanceEnabled`，任务和项目保存该选择及实际几何配方；继续、自动降点和补拍回退不重新解释选择。旧快照缺少字段时保留原行为。
- 仅有可信几何剔除结果的预览可调剔除强度；显示值为最大原始阈值减原始阈值，0 不自动剔除，越大删除越多。手动删除、保存、撤销和导出继续使用原始阈值和现有位图。
- 多视角自由空间图和训练后空域投票在独立的 WGPU 进程中执行，不加载 ONNX Runtime。自由空间进程退出后才启动 Brush，Brush 退出后才启动投票进程。Windows 和 Ubuntu 24.04 x86_64 使用 Vulkan，Apple Silicon 使用 Metal。两项运算均通过检测才启用 GPU 几何计算。深度尺度校准和最终 PLY 筛选仍在 CPU 完成。
- 新任务分别检测模型推理与几何计算。GPU 不可用或检测停滞时，只对受影响的部分验证 CPU 路线；因此可以一项用 GPU、另一项用 CPU。若任一必需项连 CPU 也无法通过，保留用户的辅助选择并暂停启动。取消不触发回退，历史任务也不会因重检而更换已保存的设备或配方。相同资源包可以迁移安装目录；尚需推理且无法核实原资源或受支持的正式升级时安全停止。
- Apple Silicon 上，单次预检连续 60 秒没有有效进度会停止该项检测。正式执行 Metal 推理或几何计算时，这一时限为 5 分钟。仅当前任务已完成的图像或有效的几何阶段进度可以续期；不限制整个项目的总耗时。停止后先回收工作进程并复核输入，再决定能否继续。
- GPU 只接受整个数值区间能确定的分类，像素边界、角度、深度及退化椭圆等不确定结果交由原 f64 算法精确复核。网格、相机与单次观测的判断阈值不变。
- 任务已确定执行路线后，不将不同后端的部分结果拼接起来。若训练前辅助出现可恢复故障，核实原数据与训练条件后，隔离辅助数据并按普通方式继续；若训练后投票出现可恢复故障，保留原训练结果。两者都会提示用户，不消耗训练显存重试次数。I/O 和资源完整性错误不能按 GPU 兼容问题处理。
- 新任务在可靠视角不超过 64 个时仍检查全部；超过 64 个时，每张图、每组最多 4,096 个邻近 Gaussian 各选至多 64 个主视角。训练前的自由空间图是近似结果，不保证等价于逐相机穷举。首次发布和原有预览档位（至少 2 票）仍要求独立视角支持、排除遗漏视角的表面证据；每次投票最多复核 `min(64 × 原始点数, 256,000,000)` 对，查不完的点保留。
- 仅当用户把预览强度拉到最右端时，已有记录中至少 1 票判为空域、且没有已知表面证据的点就会被剔除，不再复核遗漏视角，可能剔除真实细节。向左调可以恢复，0 档关闭自动剔除；导出采用已保存的档位和手动删除，不改写原始模型。缺少上述视角策略字段的历史任务仍使用全部可靠视角，已有投票文件无需迁移。

Starting with 0.9.1, new generation and reshoot drafts default to assistance off, independently of quality and Automatic retry. Users can explicitly enable it when available. Turning it off skips MoGe-2 inference, geometry-derived training data, free-space processing and post-culling. A verified compatible Brush receives an explicit off flag; older binaries retain their original CLI. Startup checks only the assistance manifest and file sizes. Changing GPUs updates the estimate from the existing device inventory. Toggling assistance does not run inference, geometry or CPU fallback tests. GPU and CPU indicators are estimates; inconclusive or timed-out checks defer to runtime. Resource integrity and actual capabilities are verified when submitting a task with assistance enabled. In a new project, a background cutout (including original alpha used for the background) restricts the whole task to normal assistance. An ignored foreground alone preserves full assistance where visible. Derived RGBA views are not transparent targets. Panorama depth calibration uses valid image support and distinct capture times for corroboration; unseen regions do not supply empty-space evidence. Continued work and restored drafts with an explicit choice retain that choice and their effective recipe. Historical task snapshots without the choice retain their previous behavior. Preview strength increases the number of automatically removed splats; zero restores all automatically culled splats without restoring manual deletions. The underlying threshold, saved edits and export format are unchanged.

Formal installers include the unchanged MoGe-2 ViT-B Normal model and native inference runtime. Windows uses WebGPU with system D3D12 (without the preview Agility SDK). Ubuntu 24.04 x86_64 uses Vulkan, and Apple Silicon running macOS 15 or later uses Metal. On the latter two platforms the app verifies the selected physical device during a MatMul probe and actual inference on the first uncached image. Device enumeration alone is insufficient. Saved CPU tasks stay on CPU and retain their verified caches. Relocating an identical installation preserves the resource identity. Incomplete inference requires the original resources or a verified, supported release upgrade.

Free-space maps and post-training votes run in an independent WGPU worker, before and after Brush respectively. Depth calibration and final PLY filtering stay on the CPU. Compute does not load ONNX Runtime. GPU geometry requires both operations to pass on the selected adapter, using Vulkan on Windows and Ubuntu 24.04 x86_64 or Metal on Apple Silicon. Ambiguous classifications are checked with the original f64 reference.

New tasks check inference and geometry separately. When a GPU check fails or stalls, only that part needs to qualify on the CPU. The other part can still use the GPU. If a required part has no usable backend, the app keeps the user's choice and blocks startup. Cancellation never starts a fallback. Rechecking hardware does not change a saved task's device or recipe.

On Apple Silicon, a preflight operation stops after 60 seconds without progress. During Metal inference or geometry work, the inactivity limit is five minutes. Only a completed image or valid geometry progress for the current job resets that timer. There is no time limit for the whole project. The app stops the worker and rechecks the inputs before deciding whether it can continue.

Once a task has selected its backends, it never combines partial results from different backends. On a recoverable assistance failure before training, the app rechecks the original data and training conditions, isolates assistance data and continues with ordinary generation. A recoverable voting failure after training keeps the original model. Both paths report a warning and preserve the training memory retry allowance. I/O errors and integrity failures are not GPU compatibility issues.

New tasks still use every reliable view up to 64. Above that, each source image or spatial group of up to 4,096 Gaussians uses at most 64 primary cameras. Large-scene training maps are approximate, not exhaustive. Initial publication and the previous preview levels (two votes or more) still require independent views and rule out surface evidence in omitted views. The guard checks at most `min(64 × original splat count, 256,000,000)` pairs; unresolved splats are kept at those levels.

Only the rightmost preview setting removes a splat on a single recorded empty-space vote with no known surface evidence. It does not recheck omitted views and may remove real detail. Move the slider back to restore points; zero turns automatic culling off. Export uses the saved setting together with manual deletions, leaving the original model untouched. Existing work orders without a view policy remain exhaustive; their vote files need no migration.

## SfM 与 0.7.1 对齐及初始化保护（2026-11-11）

- 基线为 `0.7.1`（`663de39a76b9672f33449922ccaaa823002ea1ea`）。普通单来源恢复原生 `exhaustive_matcher`／`sequential_matcher`；顺序匹配沿用窗口10、原生指数邻距及每10张查询的闭环规则。多来源批内采用相同候选规则，跨来源仍使用已有有界检索，不把不同视频当作连续序列；不承诺显式图片对与原生命令的RANSAC执行顺序逐字节相同。
- 普通三档 SfM 长边／特征上限为 `1200/4096`、`1600/8192`、`3200/16384`；ERP 的特征长边恢复为不超过 `2048/3072/4096`，Bridge 共用同一规则，不放大小图。训练分辨率、增密和Splat预算不变。
- 保留独立的 Alpha 预乘 RGB 与8位灰度 Alpha Mask，原始RGBA供训练。它有意不同于0.7.1直接使用RGBA及二值Mask，因此不承诺特征或最终模型逐字节相同。已完成且验证有效的旧资产不强制重算；新旧任务仍保留自己的相机分组、配方、增量约束、GPS先验及已消耗补救次数。
- 未改变像素坐标的普通 PNG 派生图保留 `eXIf` 与标准 XMP `iTXt`；旋转规范化后不套用原坐标标定。按文件 span 使用 64 KiB 缓冲校验 CRC，在 RGB 编码时注入元数据，不解压 XMP、不复制 ICC 或任意文本、不重读 IDAT。原图和灰度 Mask 不变。自 COLMAP `4.2.1-runtime.2` 起，PNG 的 XMP 像素焦距由引擎原生读取，OOOSplat 不再对 PNG 分数焦距生成覆盖参数。显式标定和已有相机复用规则不变。
- 普通冷启动 Mapper 只有同时出现低于80%注册率和异常内参时，才进行应用侧有界初始化恢复。最多三个首图候选由已验证匹配图确定：先验／总对应数优先，然后贪心覆盖不同闭邻域，以稳定ID处理并列；不硬编码素材、相机、焦距或图片编号。每次只固定首图和随机种子，不固定第二张，不限制全程BA线程，不放宽内参或几何安全阈值。
- 只接纳内参有效且注册更多的模型，原始和替代结果均保留；仍无有效改进则停止，不把异常小模型送入Brush。这是对已确认失败模式的应用侧兼容处理，并非重编修复COLMAP底层并发实现，也不保证所有低注册任务都会提高注册率。
- 已有输入模型、固定相机／位姿、显式起点、ERP和GPS位置先验执行不改成冷启动；普通全量补拍的`fix_existing_frames=0`不误判为固定约束。取消、进程崩溃、OOM、启动和I/O错误保持原分类，不伪装成几何失败。Caspar一旦回退Ceres，后续起点继续保持Ceres。

The shared SfM implementation restores the 0.7.1 native single-input matchers and candidate rules, while retaining multi-input/reshoot/GPS constraints and saved valid caches. Ordinary cold Mapper results with both low registration and invalid intrinsics can check at most three graph-diverse deterministic first images. This application-side compatibility path preserves geometric thresholds, camera sharing, BA parallelism and all previous outputs; it is not a rebuilt COLMAP fix or a guarantee of full registration. Premultiplied RGB and grayscale Alpha masks remain intentional differences from the old pixel preparation. Standard EXIF/XMP camera chunks are preserved byte-for-byte when the pixel coordinate map is unchanged, using fixed-memory streaming rather than extending focal inference or rewriting source metadata.

验证：隔离复用原90张快速档失败数据库及真实3图坏模型，由匹配图自然选出候选，在2次Mapper执行、约72.6秒后恢复为90/90；零特征重提取、零重新匹配、零Brush，原数据库及模型摘要不变。另使用相同素材的快速档预乘RGB／灰度Mask特征，在新数据库重做原生穷举匹配和共享Mapper，约117.7秒得到90/90，抽查源图片／Mask及原数据库摘要不变。首版仅取前三个邻近seed的实测失败已保留，因此改用图覆盖候选而非把测试素材编号写入生产代码。这里只验证SfM，不冒充新Brush训练、PSNR或其他平台原生验收。

最终自动验证：Rust 982通过、43项资源／人工测试默认忽略；3项Windows符号链接安全测试在获准权限下复测并进入完整通过结果。前端972通过、诊断协议7通过；前端构建、`cargo fmt --check`、全目标Clippy `-D warnings`通过。默认带完整调试信息的首次编译因磁盘不足失败，仅清理本次生成的失败对象／working目录，再以关闭增量编译和仅本包关闭调试信息的命令行配置验证；未修改Cargo配置、应用版本或引擎二进制，未清理已有缓存／素材。

## 默认配置

原自动优化的重建、闭环和自动补帧成为默认行为；“自动重试”控制显存不足时的降点重试和补拍方案回退，默认开启。关闭不影响低显存模式、补帧或后端兼容回退。

| 档位 | 默认保留帧率 | 普通素材训练 | 全景 ERP／六面 |
|---|---:|---|---|
| 快速 | 6 FPS | 现有优化配方，最大长边1600 | 2048／512上限，不放大 |
| 均衡 | 8 FPS | 现有优化配方，最大长边1920 | 3072／768上限，不放大 |
| 精细 | 12 FPS | 原始分辨率 | 原始 ERP，六面边长 `floor(宽度/4)` |

策略版本6的视频滑轨显示并选择抽帧后的帧率。最低值为 `min(源帧率, max(1 FPS, 30 / 视频时长))`，最高值为源帧率并保留全部帧；界面中的帧率、首次保留比例和范围均来自正式帧规划结果。内部仍按每秒去除帧数保存，保留全部帧对应 `frameRemovalFps = 0`。快速／均衡／精细默认分别保留6／8／12 FPS，并受上述动态范围约束；因此正常情况下精细档保留的画面最多。设置按素材ID分别保存；切换质量重置全部视频，恢复默认只重置当前视频。每段仍使用独立时间轴，源帧不足30帧时全部采用。即使容器时长与帧数存在小误差，30 FPS素材的最高端仍严格表示全部源帧、30 FPS和100%。已创建或续跑的版本5任务继续使用0.1 FPS去除量下限和原范围；尚未提交的版本5 GUI草稿迁移至版本6。旧版本4的全局 `frameSamplingFps` 继续解释为目标保留帧率。历史快照不改写，图片和COLMAP直接训练不显示该设置。

策略版本3中，仅手动抽帧改为总量最多1.2倍：首次实际抽取`N`帧、源视频可用`T`帧时，最多新增`min(N / 5 向下取整, T − N)`帧。100%不新增。当时的默认档位仍使用9／12／15 FPS候选预算。初始注册率低于80%、存在有效初始模型时，按未注册区间优先级从源帧范围按需选取，不再受旧候选池密度限制；不提前枚举或抽取全部源帧。只尝试一轮，保存预算及选择，续跑不重复扩大。

候选范围与允许新增量分开记录，不代表全部抽取。策略版本5起，用户手动修改某段视频的设置后，该段沿用20%规则，按首次实际帧数冻结，不跨段挪用；未修改的默认配置仍走正常Bridge路径。界面显示的保留比例仅描述首次计划，不包含可能发生的Bridge补帧。整个多素材任务至多一轮联合Bridge，恢复不增加预算；统一补拍仅为新增视频来源执行同一Bridge，不修改旧画面或转移预算。视频保存真实PTS索引并复用，不按平均FPS伪造时间。GUI、CLI和MCP的新任务默认使用版本9，抽帧规则与版本6相同；显式旧全局FPS继续按兼容目标帧率解释。旧任务中断续跑保持保存的抽帧策略。1.2倍仅表示帧数预算，不保证耗时或成功率。[旧单素材验证](MANUAL_BRIDGE_V3.md)及新输入说明。

精细档训练步数和增密日程不按显存分档：普通30000步，阈值0.0015、选择比例0.15、截止24000；全景45000步，阈值0.001、比例0.30、截止38000；Refine均为200步。v9 点数预算涵盖全部档位、实际注册普通及 ERP 素材，Alpha 大于零才计入。公式和兼容细节见[有效像素预算](FINE_SPLAT_BUDGET.md)。

原分辨率仅针对训练，不取消 SfM 特征尺寸限制。保留512 MiB单图解码等安全保护；无法处理时失败，不暗中缩小。

所有档位仅在实际图片具有非不透明像素时启用两视图三角化，透明视频抽帧也适用；全不透明的 RGBA 不启用。

## BA 后端与素材提示

新任务保存独立的 `baPolicyVersion=5`，不改变抽帧策略或训练配方。普通生成、兼容的普通补拍及 Bridge 共用后端选择器；仅支持经验证的 `PINHOLE`／`SIMPLE_RADIAL` 相机及约束，且关键点和几何验证匹配总数均达到保存阈值（默认各200万）、实际GPU探测通过时，使用局部Ceres／全局Caspar。ERP／含ERP混合、GPS位置先验、未知或不兼容相机及传感器约束均使用Ceres，不丢弃观测或先验。GPS仅辅助匹配而实际使用普通Mapper时可以进入同一后端选择。

新任务运行 Mapper 时，图像数和稀疏点数的两个全局 BA 增长比例均为 `1.30`。普通、全景、混合、补拍（含固定旧相机或全量回退）、GPS、Bridge、全局 Caspar 及其 Ceres 回退使用同一频率；不更换后端，不放松旧相机或 GPS 先验约束。局部 BA、绝对触发间隔及最终优化不变；跳过 SfM 的路径不增加 BA。

继续已有任务仍读取保存版本：缺失／v1 沿用引擎默认，v2／v3 分别为 `1.20`／`1.30`；v4 只有新建普通视觉重建的全局 Ceres（含其普通 Bridge）用 `1.30`，其他路线保持原频率。

同一项目内，已验证的词汇树索引可供不同查询或候选数复用。扩大匹配范围后，仅在可以证明候选已尝试、且已验证像对没有实质变化时跳过重复工作；无法证明时沿用原匹配／重建流程。

旧记录缺字段保持旧适用范围，创建前失败的旧任务也不注入新范围；有效重建、训练候选及Commit不因新增字段失效。Caspar兼容回退保留所有原约束，只重置本次Mapper输出；GPS数据库／先验、视觉模型和补拍原模型不清除。实际后端及原因写日志，SIFT使用GPU不等于BA使用GPU。

所有任务的素材统计不再独立展示，素材信息保留在输入框。Alpha仅按每项保存的通道信息显示“检测到 Alpha 通道”，不等于有透明像素或已生成Mask；历史缺失信息不重新扫描。

New tasks freeze BA policy v5: both global growth ratios are 1.30 across Mapper routes. Backend selection, local/final refinement, frozen cameras and GPS position priors are unchanged; ERP and position-prior mapping still use Ceres. Continuation retains the saved schedule, including v4's ordinary-visual-Ceres-only scope. Alpha hints describe channel presence, not transparent pixels or mask creation.

本轮自动／原生验证及未完成项目见验证记录。

## 自动重试与兼容

- 明确 GPU OOM 后，保存的执行链最多自动重试一次，上限为本次 Brush 标准错误终态记录中已确认点数（`confirmed_splats`）的 `floor(N×4/5)`。不使用配置上限或历史进程点数猜测；再次点击继续生成不重新获得额度。
- 仅使用失败进程自身的 `Training failed:` 记录；不使用训练进度行或计划增密数 `target_splats`。未报告、计数冲突、无法降低、或新上限低于初始化点数时不消耗重试机会。分辨率、训练步数、学习率及增密参数不变，从原初始化重新训练，不恢复旧优化器。
- 补拍的全量重建／重新训练回退也受此开关约束，保留明确原因和各类一次的原限制。OOM不触发算法回退；取消、崩溃、DeviceLost、资源限制和文件错误不冒充 OOM。
- 完成详情仅在实际执行了受控重试时显示“已自动重试”；只有勾选或发生 Caspar→Ceres 兼容回退不显示。
- 草稿保存独立重试开关和比例；任务保存策略、抽帧、真实参数和重试消耗。失败、取消和中断统一为“继续生成”：新增 `continue` 运行记录，保留其他保存策略及实际路线、OOM降低后的上限和各项已消耗次数；实际训练前复核点数预算和存储模式，不恢复初始方案。旧 `resume`／`retry` 历史不改写。
- 继续生成先恢复发布事务，再校验成果；有效候选只需校验发布。未完成训练从本次初始化重新启动，不恢复优化器。剩余补救次数为零仍可主动继续未完成步骤，但失败后不再自动降点或换方案。缺失／损坏只失效相关成果及下游，权限、磁盘和数据库占用保持真实错误；已发布模型和编辑成果不归档或覆盖。
- 工作单继续保存在现有 `state.json`，不新增 Ticket 文件。首次、补拍、导入重建和继续生成共用公共处理流程，根据有效成果决定下一步；补拍只增加源快照、增量约束和新增素材成功条件。
- 点击继续生成关闭本机自动队列，只执行当前任务。卡片和详情采用相同准入规则；纯发布恢复不要求全套引擎或原素材存在，真正需要外部素材时仍执行权限及身份检查。
- 旧任务不因缺少策略版本单独被拒绝；只有实际配方、初始化和坐标可证明时恢复，否则安全停止。新任务Alpha解释不再按补拍身份硬编码，旧任务保留原训练选项；自动定位按捆绑Brush参考视场作针孔近似，不改训练相机。
- GUI、MCP `generation_policy` 和 CLI `--auto-retry false` / `--frame-sampling-ratio 0.5` 使用同一策略。未提供新选项的新任务使用默认值；旧接口显式禁止补拍回退时仍尊重该拒绝，旧 `plannerEnabled` 仅解释历史行为。MCP `resume_task` 接受失败、取消和中断；`start_task.retry_failed_run_id`保留为相同继续行为的兼容入口。旧运行标识不能重复启动新一轮，重启软件不会自动继续。

## English

Previous optimization behavior is standard, independently of Automatic retry. Policy v6 displays and selects the post-sampling frame rate. Its lower bound is `min(source FPS, max(1 FPS, 30 / duration))`; its upper bound is the source frame rate and keeps every frame. The displayed rate, initial retention percentage and endpoints come from the production frame planner. Values are still stored internally as frames removed per second, with `frameRemovalFps = 0` meaning keep all frames. Fast/Balanced/Detailed retain 6/8/12 FPS by default, clamped to this dynamic range, so Detailed normally keeps the most frames. Even when container duration and frame count differ slightly, the upper endpoint for a 30 FPS source means every source frame, exactly 30 FPS and 100% retention. Created or resumed v5 runs keep their 0.1-FPS removal floor and original range; unsubmitted v5 GUI drafts migrate to v6. Saved v4 `frameSamplingFps` remains a retained-target FPS and is not reinterpreted. Images and direct COLMAP training do not show this setting.

Policy v3 changes only manual sampling: for `N` initially selected frames from `T` source frames, add at most `min(floor(N/5), T-N)`. The initial indices remain unchanged. Default sampling retains the 9/12/15 FPS candidate pools. Below 80% initial registration with a valid initial model, one bridge attempt searches unregistered intervals lazily across source indices, independently of the old pool. It does not extract all candidates, and resume cannot renew the frozen budget. Panorama bridges reuse the bounded real PTS index already probed during generation, including VFR and nonzero start times. Candidate availability is not the extraction budget or the number of training views.

New admission uses v9 with the same frame rules as v6; continuing failed, cancelled or interrupted work preserves its saved frame selection. A manually changed rate freezes at most 20% extra frames for that clip, with one joint Bridge attempt and no cross-clip transfer. The retention percentage shown before generation describes the initial plan only. Unmodified defaults retain the normal Bridge path. The 1.2× ceiling controls frame counts, not time or success. Legacy global FPS/ratio fields keep their prior semantics. See the unified input boundaries and validation; the previous [v3 native record](MANUAL_BRIDGE_V3.md) remains historical.

Detailed uses source-resolution training, including native ERP and width/4 cubemap faces at 92°. SfM feature limits and the 512 MiB image decode guard remain. v9 uses the [effective-pixel budget](FINE_SPLAT_BUDGET.md) for all projections and quality levels. Only registered, positive-alpha pixels at the actual Brush load dimensions contribute. Only legacy FP32 paths apply a hardware limit. When present, it must accommodate the actual initialization without dropping points. The formula changes the ceiling, not previously saved non-point parameters or promised final quality.

Only verified GPU OOM may retry once at 80% of the confirmed splat count in that invocation’s terminal stderr report (never a progress line or the attempted growth target). Missing counts, ineffective reductions, or ceilings below initialization fail without guessing. Other training settings remain unchanged. Reshoot algorithm fallbacks also require this switch; compatibility fallbacks and backfill remain standard. Continuing preserves consumed allowances instead of renewing them. Completed details mark actual controlled retries, not permission alone.

Failed, cancelled and interrupted tasks use one Continue generation flow and a new `continue` run record, preserving the saved policy, actual route, non-point training parameters, OOM-lowered cap and consumed remedy allowances. Training validates the saved budget and storage mode before launch. Historical `resume`/`retry` records are unchanged. Valid candidates recover publication without training again, and incomplete training restarts from its recorded initialization rather than restoring optimizer state. Restarting the app does not automatically continue a task.

The work order remains in the existing `state.json`, not a new Ticket file. First generation, reshoots, imported reconstruction and continuation share the same artifact-driven processing flow. Invalid caches are archived behind a durable reuse barrier; operational I/O errors are not treated as cache corruption. Source files, published models and edits remain protected. All preset tiers enable two-view triangulation only for actual transparent training images, including video frames. MCP `resume_task` accepts failed/cancelled/interrupted tasks; `start_task.retry_failed_run_id` remains a compatibility alias with the same preservation rules.

Explicit continuation turns off the local automatic queue and runs only that task. Cards and details use the same admission rules. Proven publication-only recovery does not require all engines or the original media; any actual external-media access still checks permission and identity. Missing policy versions alone do not reject old work, but incomplete recipe/initialization/coordinate evidence does. New tasks share the runtime-default Alpha interpretation; saved old options remain unchanged. Auto locate uses a pinhole approximation of the bundled Brush reference FOV rather than changing training intrinsics. Unified reshoot Bridge applies only to newly added videos, with the same per-source frozen budgets.

## 验证记录 / Verification

2026-11-10 普通快速／均衡公式预算（策略版本7）：Rust731项、前端741项、诊断协议7项通过，构建、格式检查、差异空白检查与全目标Clippy（`-D warnings`）通过。Rust另有36项资源／人工测试默认忽略，3项已知Windows符号链接权限夹具未执行；既有第三方构建警告保留。覆盖系数、实际Brush尺寸、Alpha、旧快照身份、初始化保护、恢复及抽帧／增密／全景参数不变。未重新训练或评测PSNR，不将预算计算视为实际点数、画质或显存验收。Fast/Balanced v7 passed automated regression and build checks; no new training or PSNR claim is made. See [budget verification](FINE_SPLAT_BUDGET.md#验证--verification).

2026-11-09 统一继续入口前端回归：失败、取消、中断的项目行与共享详情使用同一操作；不依赖详情读取成功才显示入口；无项目记录可由后台验证原请求后继续；运行标识、历史继承配置及中英文按钮已覆盖。命令、结果及未验收项见统一继续验证记录，不以界面自动测试代替完整训练、硬件OOM或原生桌面恢复验收。

2026-10-28 手动补帧版本3验证见[独立记录](MANUAL_BRIDGE_V3.md)。下方版本1／2记录保留为历史，不代表重新执行完整训练。

2026-10-27 普通精细档预算更新为策略版本2、系数0.5；全景保持原策略。498项 Rust、600项前端及7项诊断测试、构建、Clippy与格式检查通过，真实90张图片只读核算得到2,220,679上限。[实现与验证详情](FINE_SPLAT_BUDGET.md)。以下记录保留为此前默认策略实现的历史验证，不代表重新完成了训练画质测试。

自动测试与原生硬件验收分开记录。本文不代表原生桌面、高分辨率完整训练或硬件 OOM 已验收；不通过故意耗尽显存来制造成功案例。

2026-10-27 Windows 开发环境：

- 前端：600 项 Vitest、6 项诊断服务测试及生产构建通过。覆盖比例滑轨、精度与重置、缓存元数据重规划、重试开关不重检测、队列、补拍问答、历史配置和真实重试标记。
- Rust：479 项单元／接入测试通过，26 项原生或大模型手动测试保持忽略。符号链接安全夹具在沙箱外的相应权限下验证；不跳过安全检查冒充全部通过。
- Rust 1.99.0 全目标 Clippy（`-D warnings`）、本机 Rust 1.97.0 格式检查和差异空白检查通过；1.99.0 工具链未安装 rustfmt，因此未用该版本执行格式检查。测试进程使用临时 `TAURI_CONFIG={"bundle":{"resources":[]}}` 避免开发客户端占用 DLL；正式资源及打包配置未改动。
- 新增覆盖：三档普通／全景预算、显存无关精细档、原始 ERP 尺寸／大于1024的六面配置、点数溢出和初始化保护、80%点数及单次重试、真实 Brush 报告识别、Alpha 与不透明 RGBA 区分、缓存归档失败的持久化屏障、结果保护和手动重试运行隔离。
- 前端构建仍输出第三方模块／大分块等既有警告；不属于构建失败。原生桌面布局、真实高分辨率训练、硬件显存不足后的完整重试，以及 macOS／Linux 端到端验收未在本次执行，不将单测视作这些验收的替代。
