# 全素材有效像素预算 / Effective-pixel budget for all inputs

## 范围与公式

生成策略版本9与点数预算版本3统一所有实际训练入口。普通图片、视频、全景、混合素材、COLMAP 导入及补拍均按实际训练数据和所选 Brush 显卡计算。

```text
k_ordinary = Fast: 0.2, Balanced: 0.3, Detailed: 0.4
k_erp = Fast: 0.6, Balanced: 0.8, Detailed: 1.0
t_mean = valid observations / points with valid tracks
C = 2462476 × 0.063362106
requested = round(sqrt(C × (k_ordinary² × X_ordinary + k_erp² × X_erp) / t_mean))
normal maximum = max(initial count, requested)                   # quant16-m8
effective maximum = min(normal maximum, authorized retry cap if any)
```

纯普通或纯 ERP 时退化为原来的单一系数公式。这是 TangoGS 静态预算的应用侧改编，不实现其动态增密／剔除控制。继续沿用 v8 的实际加载分辨率：普通快速／均衡默认 1600／1920、精细原始训练尺寸，全景沿用各档六面尺寸。学习率、增密日程、训练步数及自动重试规则不变。最大点数不等同最终点数、画质或显存峰值保证。

`X_eff` 为本次最终模型中已注册的实际训练图片有效像素总数。逐张统计，不抽样；完全透明的像素排除，Alpha 大于零的像素全部计入，包括半透明边缘。快速／均衡新增预算按真正传入 Brush 的加载分辨率及其缩图规则统计；旧精细档版本1预算的统计和序列化保持兼容。普通不透明图片的黑色背景不当作遮蔽，不使用 COLMAP 的 Alpha ≥ 0.5 特征蒙版代替训练有效区域。当前普通训练没有额外独立的 Brush 排除蒙版。

对于已拼接的全景，`X_erp` 只统计实际 Brush 加载的六面图中央 90° 区域，按内参排除 92° 面的重叠边缘，并排除零 Alpha。不透明素材经过已验证的不透明证据直接计算面积。原权威 ERP 模型提供真实父图轨迹；六面派生模型刻意不保存原球面观测，不能将六面视为六个独立相机。普通观测来自实际普通训练模型，混合场景按同一稀疏点合并两种有效观测，每个物理父图最多计一次。无有效轨迹的点不参与平均值。合法外部 ERP 缺少原始轨迹时使用明确记录的旧兼容请求值，并遵循同一训练模式的上限规则；其他损坏和来源错误不猜测预算。

[双镜头 INSV](PANORAMA_VIDEO_V1.md#insv) 按采样时间点计已注册帧数。每帧由两个镜头各产生五个 90° 透视面，原镜头的观测按射线转入对应视图。预算按实际训练图与有效遮罩统计，排除镜头外区域、忽略区和全无效视图，使用全景系数。快照的 `rigViewsPerFrame` 记录排除前的视图数（当前为 10）；没有该字段的历史全景仍按原六面规则核对。

统计在重建后、训练启动前执行，不加入素材快速检测。透明图片逐张只读解码，单幅保持512 MiB安全限制；不透明图片只读取头部。支持8／16位 RGBA／灰度 Alpha、混合尺寸及多相机补拍。支持取消；错误、全零有效像素、无有效轨迹、溢出或缺失文件时明确失败，不猜测预算或静默恢复40倍。

## 训练模式、保存与兼容

- 新任务在首次确定预算时检查 Brush 的训练参数。支持时默认使用 `--sh-storage quant16-m8`，排序缓冲预算为 32 MiB。不再按显存容量截断公式结果，自动重试开关也不改变首训点数。仍校验初始化点数和数值范围；低显存模式不能保证训练不溢出。
- 新执行选项版本 2 在 `current.protection.storage` 保存 `quant16-m8` 或 `fp32`。不支持低显存的旧引擎使用 FP32。继续生成和回退沿用已确定的模式；已选择低显存的任务遇到不兼容的引擎会停止，旧任务缺少该字段时仍按 FP32 处理。

- 沿用可选 `brushTraining.fineSplatBudget` 字段名。v3 快照额外记录普通／ERP 像素分项、真实 ERP 父图和面数、两种系数、档位、实际加载分辨率、可信设备容量（未知为空）、硬上限（关闭保护时 `hardwareCap: null`）、真实初始化点数与执行上限；历史数字上限仍按原记录校验，旧预算及可信候选身份不改写。
- 已解析的任务复核并沿用保存的训练配方；需要重新准备输入时，按适用的预算版本校验实际数据。已验证 SfM、可信候选和已提交发布优先复用，不因引擎升级重新匹配、重建或训练。
- 仅 FP32 兼容路径保留原显存策略：开启自动重试时，按所选 Brush 设备可信显存计算 `floor(MiB × 500000 / 1024)`，容量未知时取 100 万点；关闭时不加此限制。受限时先将公式请求截到该上限，初始化本身超过上限则停止。历史已记录的上限仍按原值执行。
- 两种模式均保留已消费的降点约束。只有已授权且有终态点数确认的真实 GPU OOM 可重试一次，降至失败时点数的 80%（向下取整）。降点后无法容纳初始化或不能实际降点时不重试。
- 不修改项目 schema、云端字段、版本号或已有模型；技术日志仅记录计算摘要，不输出逐图路径、GPS或像素数据。

## English

Policy v9 and budget v3 use the formula above for ordinary, ERP, mixed and imported inputs, including reshoots. Ordinary coefficients are 0.2/0.3/0.4; ERP coefficients are 0.6/0.8/1.0. Only registered views and positive-alpha training pixels at the actual load dimensions contribute. The central 90° region of each 92° ERP face avoids overlapping edges; the original authoritative spherical tracks count physical parent views, not six independent cameras. Mixed tracks are merged by the same sparse point. A valid external ERP model with no original track evidence retains an explicit compatibility request under the same storage-specific rules.

New jobs use quant16-m8 by default when Brush supports it. This removes the VRAM-based point ceiling without changing the formula, resolution, steps or densification. Legacy FP32 jobs retain their recorded limits. For new FP32 jobs, automatic retry also limits the request to 500,000 splats per GiB of the selected GPU (1,000,000 if unknown). Initialization above that ceiling stops before training. Both modes retain any consumed OOM reduction. A confirmed GPU OOM can authorize one retry at 80% of the observed count if it fits the initialization. Resuming never silently changes storage mode. These limits do not guarantee peak VRAM usage or quality.

## 验证 / Verification

### 版本8 / v8（2026-11-28）

Windows：真实失败项目的32张已注册图在隔离目录复用相同 MoGe WebGPU 和融合渲染 Brush。快速档加载长边从错误的5712恢复为1600，有效像素由783,046,656改为61,368,417；系数0.2不变，公式上限由1,229,254改为344,128。完整8000步训练成功，原始219,342点，默认2票剔除后206,143点；原项目状态与几何快照前后校验一致。该对照复用已有 SfM，不代表重新测量注册率或画质。

原生 E2E 首轮完整定向回归32/32通过，最终高分辨率及 MCP／CLI 复验21/21通过；实际预算、几何网格、Warm初始化、OOM降点、推理前检查点和继续生成均有独立断言。Rust工作区1161项通过、52项条件忽略，前端988项及诊断协议7项通过。普通／E2E Clippy、格式、E2E TypeScript与生产前端构建通过。均衡／精细的真实GPU训练与其他平台仍未验收。

Windows hardware regression reused the failed task's verified 32-view reconstruction without changing its history. Corrected Fast used the 1600 limit and the unchanged 0.2 coefficient, completed all 8000 iterations and produced a valid filtered PLY. The 32-case native regression and the final 21-case high-resolution/entry-point rerun passed; simulated tests do not certify GPU memory safety or rendering quality.

### 历史版本7 / Historical v7

2026-11-10 Windows：Rust 731项通过，36项资源／人工测试默认忽略，3项已知需要Windows符号链接权限的安全夹具未执行；前端741项、诊断协议7项及生产构建通过。`cargo fmt --check`、全目标Clippy（`-D warnings`）和差异空白检查通过。构建仍有既有第三方模块及大分块警告。

覆盖0.2／0.4系数、实际训练尺寸与Alpha缩放、JPEG尺寸、旧精细档序列化身份、旧1–6策略、初始化下限、保存恢复、解析后快照不重算、未知估算不伪造上限，以及抽帧／增密／全景参数不变。未重新训练、重新评测PSNR、原生桌面或硬件OOM验收。

Windows verification: 731 Rust tests passed (36 manual/resource tests ignored; three known Windows symlink-privilege fixtures not run), 741 frontend tests and seven diagnostic tests passed, along with the production build, formatting and strict all-target Clippy. No new training-quality, PSNR or hardware-OOM validation is claimed.

### 历史版本2 / Historical v2

以下为2026-10-27精细档首次接入记录。当时“失败后手动重试升级版本2”的行为已由统一继续流程替代；当前实际训练按 v9 点数规则更新预算，其他保存策略继续保留。下列测试数量和实测仅代表当时版本，不代表本轮配方已重新验收。

2026-10-27 Windows 开发环境：

- Rust 全量测试498项通过，27项资源／人工测试默认忽略。最初沙箱运行有两项符号链接夹具被 Windows 1314 拒绝；获得相应权限后全量复验通过，没有跳过这些安全检查。
- 前端600项测试、7项诊断协议测试、生产构建、Rust 1.99.0 全目标 Clippy（`-D warnings`）及稳定版 rustfmt 检查通过。构建仍有现有第三方模块／大分块警告。
- 单独启用只读真实数据测试：`20261027-085019_images` 的90张2560×3840训练图片，364,993,345个有效像素，66,218个有效轨迹点、191,175条有效观测；平均轨迹长度2.8870548793，公式上限2,220,679。全部训练图片逐张统计，调试构建耗时144.81秒；这不是发布构建性能测量，也不影响素材输入检测。原项目 `state.json` 前后字节一致。
- 覆盖不透明黑色、8／16位 RGBA及灰度 Alpha、半透明像素、混合尺寸／相机、未注册图片排除、无效及重复轨迹、二进制／文本模型、取消、缺失／损坏数据、初始化下限、预算保存与续跑、旧策略、普通补拍共用入口，以及全景／快速／均衡不变。
- JSON浮点读回允许极小的舍入差异；上限始终从整数像素及观测计数复核，不能因为平均轨迹长度差一个浮点 ULP 就拒绝恢复。

没有重新训练、重新计算PSNR或改写历史项目；不将只读公式核算视为画质验收。未执行原生桌面交互验收及 macOS／Linux 端到端训练验证。No new training or PSNR claim is made.
