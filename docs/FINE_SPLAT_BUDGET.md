# 全素材有效像素预算 / Effective-pixel budget for all inputs

## 范围与公式

生成策略版本9与点数预算版本3统一所有实际训练入口。普通图片、视频、全景、混合素材、COLMAP 导入及补拍均按实际训练数据和所选 Brush 显卡计算。

```text
k_ordinary = Fast: 0.2, Balanced: 0.3, Detailed: 0.4
k_erp = Fast: 0.6, Balanced: 0.8, Detailed: 1.0
t_mean = valid observations / points with valid tracks
C = 2462476 × 0.063362106
requested = round(sqrt(C × (k_ordinary² × X_ordinary + k_erp² × X_erp) / t_mean))
hardwareCap = floor(trusted GPU memory in MiB × 500000 / 1024) when automatic retry is enabled
              (1000000 if capacity is unknown; no hardware cap when disabled)
effective maximum = max(initial count, min(requested, hardwareCap, authorized retry cap if any))
```

纯普通或纯 ERP 时退化为原来的单一系数公式。这是 TangoGS 静态预算的应用侧改编，不实现其动态增密／剔除控制。继续沿用 v8 的实际加载分辨率：普通快速／均衡默认 1600／1920、精细原始训练尺寸，全景沿用各档六面尺寸。学习率、增密日程、训练步数及自动重试规则不变。最大点数不等同最终点数、画质或显存峰值保证。

`X_eff` 为本次最终模型中已注册的实际训练图片有效像素总数。逐张统计，不抽样；完全透明的像素排除，Alpha 大于零的像素全部计入，包括半透明边缘。快速／均衡新增预算按真正传入 Brush 的加载分辨率及其缩图规则统计；旧精细档版本1预算的统计和序列化保持兼容。普通不透明图片的黑色背景不当作遮蔽，不使用 COLMAP 的 Alpha ≥ 0.5 特征蒙版代替训练有效区域。当前普通训练没有额外独立的 Brush 排除蒙版。

`X_erp` 只统计实际 Brush 加载的六面图中央 90° 区域，按内参排除 92° 面的重叠边缘，并排除零 Alpha。不透明素材经过已验证的不透明证据直接计算面积。原权威 ERP 模型提供真实父图轨迹；六面派生模型刻意不保存原球面观测，不能将六面视为六个独立相机。普通观测来自实际普通训练模型，混合场景按同一稀疏点合并两种有效观测，每个物理父图最多计一次。无有效轨迹的点不参与平均值。合法外部 ERP 缺少原始轨迹时使用明确记录的旧兼容请求值，且与其他素材一样仅在自动重试开启时应用显存保护；其他损坏和来源错误不猜测预算。

统计在重建后、训练启动前执行，不加入素材快速检测。透明图片逐张只读解码，单幅保持512 MiB安全限制；不透明图片只读取头部。支持8／16位 RGBA／灰度 Alpha、混合尺寸及多相机补拍。支持取消；错误、全零有效像素、无有效轨迹、溢出或缺失文件时明确失败，不猜测预算或静默恢复40倍。

## 保存与兼容

- 沿用可选 `brushTraining.fineSplatBudget` 字段名。v3 快照额外记录普通／ERP 像素分项、真实 ERP 父图和面数、两种系数、档位、实际加载分辨率、可信设备容量（未知为空）、硬上限（关闭保护时 `hardwareCap: null`）、真实初始化点数与执行上限；历史数字上限仍按原记录校验，旧预算及可信候选身份不改写。
- 每次真正启动 Brush（包括旧版本任务的继续生成）更新点数预算；其他保存策略、分辨率、初始化来源及已消耗次数不变。已验证 SfM、可信候选和已提交发布优先复用，不因更新预算重新匹配、重建或训练。
- 显存保护仅在任务保存的自动重试开启时生效（旧无策略任务沿用其原 planner 授权）。仅使用实际绑定 Brush 的可信显存容量，不借用其他显卡／COLMAP 设备。未知容量采用保守固定100万点。4／6／8／12／16／24 GiB 分别为200／300／400／600／800／1200万点。开启保护时初始化超过硬上限则停止，不能提高上限、删点或换卡；关闭时按公式和真实初始化点数确定上限，不自动补救 OOM。两种模式均保留已消费 OOM 的降点约束；有授权且计数可信的 OOM 重试仍使用失败进程点数的80%，不返还次数。
- 不修改项目 schema、云端字段、版本号或已有模型；技术日志仅记录计算摘要，不输出逐图路径、GPS或像素数据。

## English

Policy v9 and budget v3 use the formula above for ordinary, ERP, mixed and imported inputs, including reshoots. Ordinary coefficients are 0.2/0.3/0.4; ERP coefficients are 0.6/0.8/1.0. Only registered views and positive-alpha training pixels at the actual load dimensions contribute. The central 90° region of each 92° ERP face avoids overlapping edges; the original authoritative spherical tracks count physical parent views, not six independent cameras. Mixed tracks are merged by the same sparse point. A valid external ERP model with no original track evidence retains an explicit compatibility request with the same conditional memory protection.

When the saved automatic retry setting is enabled, the selected Brush adapter's trustworthy memory determines the ceiling of 500,000 splats per GiB (rounded down); unknown capacity uses a conservative 1,000,000-splat ceiling. Initialization above that limit stops before training. When disabled, the formula and actual initialization count determine the limit without this memory cap or automatic OOM retry. Actual training launches, including continuation of older tasks, recompute the point budget; other saved recipe/settings and valid SfM remain intact. Recorded OOM reductions and spent allowances remain binding. Trusted candidates and committed publication recover without additional training. The calculation does not change resolution, SfM, learning rates, steps or densification, and it does not certify quality or peak VRAM usage.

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
