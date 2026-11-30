# OOOSplat Roadmap

[中文](ROADMAP.md) | [English](ROADMAP_EN.md)

本路线图用于说明 OOOSplat 的产品方向和实施优先级。P0–P3 表示相对优先顺序，不代表版本号，也不承诺具体发布日期。

当前 `main` 版本标识：**0.9.0**。本页按源码实现更新；标注“main”的功能不代表已包含在同版本安装包中，发布范围以对应 Release 说明为准。

## 产品原则

- **一键工作流**：持续减少引擎配置和手动操作，让用户从输入素材直接获得可用的 Gaussian Splatting 结果。
- **本地优先**：重建、训练、预览和导出优先使用用户本机算力，不依赖云端处理服务。
- **安全与非破坏**：素材和工程数据默认保留在本地；编辑和导出尽量保留原始结果，并让文件位置和处理状态清晰可追踪。

## 优先级说明

- **P0 · 近期重点**：稳定性、速度、生成质量与错误体验。
- **P1 · 高优先级**：评测体系、数据沉淀、拍摄指导与产品体验。
- **P2 · 能力扩展**：新增输出格式、项目导入和 AI 调用能力。
- **P3 · 中长期探索**：推广与更多拍摄、使用场景。

## 待开发与验证

| 优先级 | 事项 | 目标 | GitHub Issue |
| --- | --- | --- | --- |
| P0 | 超大 PLY 预览稳定性与性能 | 解决 WebView2 加载超过 1 GB PLY 时的内存峰值和 OOM 闪退，改善大规模 Gaussian 的加载、编辑与退出稳定性。 | [#21](https://github.com/ooolabdev/ooosplat/issues/21) |
| P0 | 速度优化 | 缩短素材准备、特征提取、匹配、重建和训练的总体耗时，同时保持现有结果兼容性。 | 待创建 |
| P0 | 生成质量与 MoGe-2 验证 | 继续改善相机注册和细节；用同一批实拍素材对比开启／关闭几何辅助时的耗时、清晰度、形状还原、浮点和细节误删。已接入离线资源打包与安装后实推校验；继续完成三平台安装包验收和 Linux／macOS GPU 验证。 | [当前辅助范围](docs/GENERATION_POLICY.md) |
| P0 | 报错提示与故障验证 | 在已有 OOM、资源限制、文件读取及进程崩溃分类基础上，继续验证原生故障与平台差异，完善恢复建议；分类修复不代表底层故障已解决。 | 待创建 |
| P0 | UI 简化 | 减少不必要的信息与操作层级，统一生成、历史任务和预览编辑的交互。 | 待创建 |
| P0 | 真实引擎与跨平台测试 | Windows 配方端到端框架已落地。下一步补齐真实引擎、不同 GPU 和 macOS／Linux 桌面的验收，并建立可重复的画质、耗时基线。 | [已有测试范围](tests/e2e/README.md) |
| P0 | Brush 深度输出接入 | 接入并验证从训练好的模型输出深度图。这与训练时使用 MoGe-2 估计的深度不同。 | 深度接入待完成 |
| P1 | 高斯泼溅生成 Benchmark | 建立可复现的素材集、硬件环境、质量指标和耗时指标，持续比较不同版本的速度、资源占用与结果质量。 | 待创建 |
| P1 | 数据搜集与沉淀 | 已具备活跃用户、Pipeline performance 和 Failure distribution 数据，后续完善数据质量、长期样本、分析看板与版本对比。 | 待创建 |
| P1 | 拍摄指导完善 | 在现有拍摄建议和图片顺序确认基础上，补充环绕路径、速度、重叠率与光照示例。 | 待创建 |
| P1 | 全景跨平台与大场景验收 | 验证不同来源、长视频、接缝、方向覆盖及原始分辨率训练。精细档已取消固定1,000万上限，按球面稀疏点数×40预算；实际点数、画质及资源需求仍需实测。 | [验证记录](docs/PANORAMA_IMAGES_V1.md) |
| P1 | 图片 GPS 平台与素材验收 | 扩展 Windows x64 之外的原生验证，补齐真实全景与补拍 GPS 素材对照；未验证路径不启用地理定向，不承诺测绘精度。 | [范围与验证](docs/IMAGE_GPS.md) |
| P1 | 补拍 v2 跨设备与桌面验收 | 原生 Ballintoy 核心流程已通过；继续验证真实跨设备／镜头素材、连续多批次补拍及各平台桌面交互，不以合成缩放替代实拍验收。 | [PR #69](https://github.com/ooolabdev/ooosplat/pull/69) · [验证记录](docs/RESHOOT_V2.md) |
| P1 | 导入 COLMAP 并跳过 SfM | 导入经过严格校验的相机、图片和稀疏模型，直接准备 Brush 训练数据，跳过特征提取、匹配和 Mapper；保持源文件只读，并明确畸变、ERP、数据库及补拍兼容边界。 | 待创建 |
| P1 | 从训练结束位置继续训练 | 保存并恢复 Gaussian、优化器和训练调度状态，从最近可信训练位置继续，而不是重新使用初始化模型开始。需要 Brush 提供完整断点能力。 | 待创建 |
| P1 | 通用一键清理漂浮点 | 让没有几何剔除数据的模型（例如外部 PLY）也能清理浮点，支持预览和撤销。现有开发版滑轨只适用于生成了剔除数据的项目。 | 待创建 |
| P2 | COLMAP AMD GPU 加速 | 调研并验证 AMD GPU 上可维护的特征提取、匹配或 BA 加速后端；保留 CPU 回退，不以未经验证的兼容层冒充原生支持。 | 待创建 |
| P2 | 自动抠图与精细遮罩 Beta | 验证主体 Alpha 自动推理、人物排除、人工纠正、模型分发及 COLMAP／Brush 语义；完成真实推理与平台验收后再开放，当前 main 未提供此功能。 | 待创建 |
| P3 | 深度预测辅助 Mesh（实验性） | 从 Gaussian Splatting 渲染图生成多视角深度预测，融合为实验性 Mesh，并评估尺度、遮挡、薄结构、纹理、坐标系和可重复性；不将单目预测深度描述为测量真值。 | 待创建 |
| P3 | 全景输入扩展 | 探索更多投影；当前不支持双鱼眼、双目、VR180、裁切全景或私有原片。 | 待创建 |

## 已完成

“已实现 · main”表示代码已接入主线；真实素材、硬件和平台验证限制见对应记录，不等同于已发布或全平台验收通过。

| 状态 | 事项 | 交付 | GitHub Issue / PR |
| --- | --- | --- | --- |
| 已实现 · main | 减少重复相机重建 | 新 Mapper 任务的两项全局 BA 增长比例均为 1.30；不改变求解器或几何约束。项目内复用兼容的图片检索索引，扩大匹配后仅在有证据可安全沿用结果时跳过重复重建。继续生成沿用旧任务的策略。 | [对照与实测](tests/sfm-speed/README.md) |
| 已接入 · main | MoGe-2 几何辅助与预览剔除（Beta） | 正式打包包含完整模型和原生推理运行库。Windows 已验证系统 D3D12 WebGPU；Linux／macOS 暂用 CPU，GPU 待验收。有 Alpha 的任务仅辅助法线；其余任务生成有效剔除数据后，可在预览中调节强度，0 关闭自动剔除。 | [生成与预览规则](docs/GENERATION_POLICY.md) |
| 已实现 · main | MCP 0.9.0 状态与配方适配 | 修复引擎 CPU 状态的空值与 Schema 冲突，补齐几何辅助预检、实际 SfM／推理／OOM 摘要及已保存剔除信息；仍只读模型编辑。 | [#95](https://github.com/ooolabdev/ooosplat/issues/95) / [MCP 说明](docs/mcp-v1.md) |
| 已实现 · main | 浅色、深色及跟随系统 | 用户可在设置中选择外观，重启后保留选择。 | [外观回归测试](tests/e2e/specs/appearance.spec.ts) |
| 已实现 · main | Windows 配方端到端测试 | Playwright 操作真实应用窗口，使用模拟引擎验证多素材、多轮补拍、各阶段中断与继续及发布。支持本地运行和手动 CI，不代替实机训练或画质评测。 | [运行说明](tests/e2e/README.md) |
| 已实现 · 0.8.1 | 生成恢复、硬件选择与图片集兼容 | 完善 SQLite 工作缓存恢复、Mapper 初始化候选保护、训练输出及发布恢复边界；多显卡设备可选择具体 GPU；同一普通图片集可混合像素规格一致的横拍与竖拍图片，并按方向拆分相机组。 | [#82](https://github.com/ooolabdev/ooosplat/issues/82) / [#83](https://github.com/ooolabdev/ooosplat/issues/83) / [#88](https://github.com/ooolabdev/ooosplat/pull/88) / [#91](https://github.com/ooolabdev/ooosplat/issues/91) |
| 已完成 | Ubuntu 24.04 Alpha | 为 x86_64 提供 `.deb` 桌面安装包和 CLI，使用系统 FFmpeg/FFprobe，以及随包交付的固定版本 COLMAP 和 Brush；COLMAP 按条件使用 CUDA 或 CPU。 | [#5](https://github.com/ooolabdev/ooosplat/issues/5) / [PR #10](https://github.com/ooolabdev/ooosplat/pull/10) |
| 已完成 | Apple Silicon macOS Alpha | 为 macOS 15+ arm64 提供随应用交付的 FFmpeg、FFprobe、CPU COLMAP 和 Brush 工作流。 | [#4](https://github.com/ooolabdev/ooosplat/issues/4) / [PR #8](https://github.com/ooolabdev/ooosplat/pull/8) |
| 已完成 | 内嵌高斯泼溅预览与动画导出 | 支持 `.ply` 加载、相机浏览、整体 Transform、动画预览，以及 Gaussian 和竖屏视频导出。 | [#3](https://github.com/ooolabdev/ooosplat/issues/3) |
| 已完成 | COLMAP CUDA 自动加速 | 自动检测 NVIDIA 驱动和 Compute Capability，满足要求时启用 GPU 特征提取与匹配，否则回退 CPU。 | [#6](https://github.com/ooolabdev/ooosplat/issues/6) |
| 已完成 · 0.4.0 | 阶段级断点续跑与时间预估 | 校验并复用画面、Mask、特征、匹配和稀疏重建检查点；损坏或缺失阶段自动回退重跑，并提供预计时长。 | [PR #27](https://github.com/ooolabdev/ooosplat/pull/27) |
| 已完成 · 0.4.0 | Brush 训练进度展示优化 | 依据 Brush 实际训练 step 持续更新训练阶段百分比，使长时间训练过程可见、可追踪。 | 0.4.0 实现 |
| 已完成 · 0.4.0 | 去除 50% 注册率终止限制 | 只要存在有效注册图像和三维点即可继续进入 Brush；低注册率保留质量警告，不再因低于 50% 自动终止。 | 0.4.0 实现 |
| 已完成 · 0.4.0 | 透明视频与透明图片自动 Mask | 自动识别透明 MOV 和 PNG，保持未预乘的原始颜色与 Alpha 供 Brush 使用，并以 0.5 Alpha 阈值生成严格的 0/255 COLMAP Mask。 | [PR #19](https://github.com/ooolabdev/ooosplat/pull/19) 及后续实现 |
| 已完成 · 0.4.0 | 图片序列输入 | 统一视频与图片输入入口；图片序列使用共享相机、穷举匹配和增量 Mapper，透明 PNG 自动生成 Mask。 | [PR #19](https://github.com/ooolabdev/ooosplat/pull/19) |
| 已完成 · 0.4.0 | Gaussian 编辑 | 支持矩形、球形和盒形选择、非破坏式删除、裁切冻结、撤销 / 重做，以及保存为 `edit.ply`；为后续 AI Agent 模式保留兼容基础。 | 0.4.0 实现（待建 Issue） |
| 已完成 · 0.4.0 | 应用英文版与中英文切换 | 支持简体中文与英文即时切换，按系统语言选择首次默认值，并持久保存用户的手动选择；覆盖任务、设置、预览、状态和操作提示。 | 0.4.0 实现（待建 Issue） |
| 已完成 · 0.5.0 | Quality v2 自动参数与视频桥接补帧 | 默认启用可关闭的实验性自动优化，按档位规划视频采样和 COLMAP 参数；初始重建覆盖不足时按预算补充桥接画面，失败则安全回退原模型。 | 0.5.0 实现 |
| 已完成 · 0.5.0 | 显存感知 Brush 训练与 OOM 降级 | 精细档依据显存选择训练分辨率、密化参数和 Splat 上限；明确显存不足时最多降低一次配置并重试。 | 0.5.0 实现 |
| 已完成 · 0.5.0 | 同相机增量高清补拍 | 已完成项目可使用同一设备、镜头和分辨率补充视频或图片；复用原数据库、共享相机和稀疏模型，仅处理新增画面后完整重训 Brush，并支持透明 MOV/PNG。 | [PR #49](https://github.com/ooolabdev/ooosplat/pull/49) |
| 已完成 · 0.5.0 | Windows Brush GPU 稳定性与设备中断诊断 | 在单 NVIDIA 独显环境中稳定选择 Brush 训练设备，区分显存不足与设备中断，并提供更明确的恢复提示。 | 0.5.0 实现 |
| 已完成 · 0.5.0 | Planner 匿名效果统计与预览修复 | 在不收集素材、路径和日志的前提下记录规划、重建、训练与结果指标；同时优化预览地面网格资源管理和 Transform 大范围缩放。 | 0.5.0 实现 |
| 已完成 · 0.6.0 | 本地 MCP v1 与共享任务服务 | 提供免 token、仅监听 loopback 的七个 MCP 工具，用于查询应用、创建和启动生成任务、列出和查询任务、增量读取日志及按执行身份取消任务；GUI 与 Agent 共用任务状态、运行锁、进度和结果。 | 0.6.0 main 开发版实现 |
| 已完成 · 0.6.1 | 版本更新提醒 | 自动检查平台适用版本，展示日期与说明，支持复制下载地址及从设置重新查看；由用户手动安装。 | [功能说明](docs/update-notifications.md) |
| 已完成 · 0.6.1 | 场景操作轴与编辑保存改进 | 增加移动轴、中心旋转环、反选快捷键与视角恢复；区分保存编辑和模型导出，并改善预览排序。 | 0.6.1 实现 |
| 已实现 · main | 外部 Gaussian 模型导入 | 从“已完成”导入标准／压缩 PLY、SOG、SPZ、SPLAT 和 KSPLAT，用于预览、编辑和导出。新导入不会关联附带的 COLMAP 或因此开放补拍，源文件保持只读。 | [使用说明](README.md) |
| 已实现 · main | 多格式模型与横屏／HTML 导出 | 从导出菜单直接选择 PLY、压缩 PLY、SPZ v4 或单文件 SOG，不生成中转 PLY；支持横竖屏视频、离线 HTML、取消及安全发布。 | [导出验证](docs/model-export-verification.md) |
| 已实现 · main | 全景视频与图片输入 | 标准完整 ERP 先球面重建，再为已注册画面生成六面训练缓存；使用全景专用配方与预算，保留原素材、时间／来源映射及断点复用。 | [视频说明](docs/PANORAMA_VIDEO_V1.md) / [图片说明](docs/PANORAMA_IMAGES_V1.md) |
| 已实现 · main | 素材快速检测与图片顺序确认 | 轻量检测普通／全景素材，切换质量不重复检测；超过100张图片询问顺序，并保存顺序／穷举策略供续跑复用，队列等待确认。 | main 开发版实现 |
| 已实现 · main | 预览导航与相机修复 | W/S 沿视线前后移动，A/D 水平侧移，支持 0.1×–5.0× 调速；编辑后恢复焦点，保留首帧训练视角定位。修复缩放平移、正交裁剪及旋转侧倾。 | [导航与验证](docs/PREVIEW_NAVIGATION.md) / [控件验证](docs/PREVIEW_CONTROLS_VALIDATION.md) |
| 已实现 · main | 按需预览渲染 | 静止画面停止重绘，交互与动画最高60 FPS；保留分辨率、细节、排序更新和30 FPS视频输出，不承诺固定 GPU 降幅。 | [预览验证](docs/PREVIEW_NAVIGATION.md) |
| 已实现 · main | 多轮生成进度与运行监控 | 隔离操作和迟到事件，保持监控状态；区分注册计数、六面准备和真实训练步数，补充匹配活动与静默提示。 | main 开发版实现 |
| 已实现 · main | PNG/XMP 焦距原生支持 | 三平台固定使用 COLMAP `4.2.1-runtime.2`，直接读取 PNG 的 XMP 像素焦距。应用侧的临时焦距覆盖已移除，无需改写原图。 | [#73](https://github.com/ooolabdev/ooosplat/issues/73) / [补丁退役记录](docs/temporary-png-focal-workaround.md) |
| 已实现 · main | 默认生成、抽帧与显存重试 | 两视图三角化取决于实际透明区域；视频按档位或逐段自定帧率抽帧。开启自动重试后，明确 GPU 显存不足时最多重试一次：上限取 OOOBrush 1.1.0 在本次失败时确认点数的 80%，缺少该计数则不猜测。补拍方案回退使用同一开关。 | [生成策略](docs/GENERATION_POLICY.md) |
| 已实现 · main | 精细档原始分辨率与 Splat 预算 | 取消显存分档；普通精细档按有效像素和重建轨迹计算预算，系数0.5，全景独立保留球面稀疏点数×40；初始化点数不静默削减，不保证填满或提升 PSNR。 | [预算与验证](docs/FINE_SPLAT_BUDGET.md) |
| 已实现 · main | 补拍 v2 工作流 | 支持多相机、跨尺寸普通素材及多批次 ERP；问答决定重建及初始化方式，旧 PLY 初始化使用正常完整配方。结果写入只读源项目之外的派生项目，补齐准备日志、发布数量和终态监控清理。 | [PR #69](https://github.com/ooolabdev/ooosplat/pull/69) / [使用与验证](docs/RESHOOT_V2.md) |
| 已实现 · main | 图片 GPS 辅助与地理定向 | 轻量识别 EXIF／XMP 定位信息，在已验证 Windows x64 路径补充近邻匹配及软位置先验；可靠时输出估计北向与米制尺度，不足时回退原流程，坐标仅保存在本地。 | [范围与验证](docs/IMAGE_GPS.md) |
| 已实现 · main | 引擎健康与失败诊断 | 完善 FFprobe 预检和悬停健康详情；区分 Brush OOM、资源限制、读取错误及 COLMAP 异常终止，保留各次执行与真实退出信息，不从崩溃猜测素材原因。 | [#71](https://github.com/ooolabdev/ooosplat/issues/71) / [#72](https://github.com/ooolabdev/ooosplat/issues/72) |
| 已实现 · main | 本地运行记录与自愿错误报告 | 保留补拍、失败阶段、初始／最终配方及每次 Brush 的实际设备；新增记录区分 MoGe-2 实际执行与缓存复用、是否重跑重建，以及显存不足时的确认点数。仅经预览同意才随错误报告附上摘要，不增加匿名统计字段。 | [验证记录](docs/TELEMETRY_COMPLETENESS_VALIDATION.md) |
| 已实现 · main | 导出与缓存限制调整 | 取消压缩导出估算内存门槛与全景固定20 GiB缓存门槛；SPZ越界经用户确认后仅居中／等比缩放导出副本，保留格式检查及原文件保护，仍受实际内存与磁盘限制。 | [导出与验证](docs/model-export-verification.md) |

## 跟踪与贡献

实际功能范围、技术讨论和实施进度以关联的 GitHub Issue 为准。欢迎在对应 Issue 中补充使用场景、参与讨论或贡献代码。

标记为“待创建”的事项尚无独立 Issue；创建后应将本页对应条目替换为固定的 Issue 编号和链接。路线图会根据项目反馈和实现条件调整，优先级变化不代表功能被取消。
