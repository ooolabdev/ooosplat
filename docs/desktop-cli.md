# 桌面控制和 ooosplat 命令

本文对应 OOOSplat 0.9.3。请从同一安装目录运行 CLI，以该版本的 `ooosplat capabilities` 和各子命令 `--schema` 为准。

使用可选引擎时，先通过 `ooosplat --json component list` 核对组件、依赖和显卡状态。完整 `sfm` 可选 `--engine flashsfm` 或 `--engine vggt-mu`，`train` 可选 `--engine instantgs`。组件参数不套用其他引擎的档位，详见[可选引擎的安装、参数与调用示例](optional-engines.md)。

0.9.3 的扩展引擎通过夸克网盘下载、本地文件夹导入。`online: false` 表示没有程序内直连下载，并不表示没有网盘分享。`component install`、`update`、`remove` 仅请求定位到桌面设置，返回 `awaitingUser` 时请等待用户完成操作，再通过 `inspect` 或 `verify` 核实。CLI 不接收分享地址、提取码或外部组件索引。

请先启动同一账号下的 OOOSplat 桌面客户端。安装目录中的 `ooosplat` 和兼容名 `splatstudio` 连接同一个客户端，不在终端里启动引擎，也不需要开启 MCP。下文使用 PowerShell；如果安装目录未加入 PATH，请改用该目录下的 `.\ooosplat.exe`。开发版可使用 `cargo run --manifest-path src-tauri/Cargo.toml --bin ooosplat -- <命令>`。

## Agent 接入

在「设置 → Agent 接入」选择 Codex、Claude Code、WorkBuddy 或 DeepSeek Harness。**已接入表示本机配置完成，不表示 Agent 在线。** 右上角显示当前接管模式和会话连接状态。

- 一键接入：OOOSplat 检查安装目录中的配套命令并写入本地操作指引。修复只恢复受管内容，不覆盖外部同名文件或用户改动。
- 手动接入：复制提示词，发到目标客户端的新会话。提示词引用本机专用说明文件，不要转发到其他设备。收到回复后，在原弹窗选择「验证接入」。本机检查通过后可以在另一个新会话核对版本和接管模式。移除手动接入只忘记记录，不删除用户文件。「其他 Agent」通过新会话自行核对。
- 每行开关只控制该接入的新连接，关闭后保留设置、已有会话和任务。要收回当前控制权，请切回顶栏「人工接管」。更多菜单可验证接入、查看提示词或修复、移除接入。

配套指引发起 `control connect` 时须携带本机绑定中的 `--client codex|claude|workbuddy|dsh`，包括 `--via mcp`。该字段选择接入设置，不是身份凭据。未绑定的通用命令兼容旧协议，不受单个客户端的开关控制。

接入不会自动交出控制权、开启 MCP、下载模型、授权新目录或允许上传图片。用户主动切换顶栏后，外部 Agent 才能建立受托会话。切换项目不会改变全局控制权。接管、断线重连或重启后，先重读状态，不能沿用旧的决定。

仅在需要 MCP 时，由用户在「设置 → Agent 接入 → MCP 设置」中开启服务并核对授权目录。使用本机 CLI 无需开启 MCP。

要确认某款客户端能否在新会话里自行发现并调用命令，请按[四款客户端接入与审核验收清单](agent-acceptance.md)分别验证。

## 查询能力

`ooosplat project create --schema`、`ooosplat generate --schema`、`ooosplat review decide --schema` 和 `ooosplat sfm match --schema` 不需要素材或运行中的桌面。它们描述显式传入的选项，键名不含 `--`，省略未传选项，开关使用 `true`。命令别名返回规范名称。其他业务命令仍需运行中的同版本桌面。

`capabilities` 只读本机能力、引擎和模型的安装迹象及设备缓存。缓存缺失不等于没有显卡；`unverified` 表示尚未核查文件内容。`--dry-run` 返回本次的 `reuse`、`compute`、`affects`、`missing` 和 `details`，会检查输入及所需的运行条件，但不提交任务。不能将预检或安装状态视为实际推理成功。

`compute` 预计到首个必停点为止，`affects` 包含受影响的后续步骤。比如启用 AI 消除和审核时先计算 `masks`；即使重建正常，成品仍须审核才能执行 `publication`。实际重建异常可能提前暂停。`missing` 含 `agent_session` 时需要先取得受托会话，不能直接提交。

CLI 可用 `--lang zh-CN` 或 `--lang en` 指定常见错误的语言。程序应按 `code` 与 `details` 处理，不解析提示文字。先查目标子命令的 `--help` 或 `--schema`。仅支持计算的命令可使用 `--dry-run`、`--no-wait` 和 `--request-id`；`project create` 不支持重复请求去重，响应丢失时先查 `project list`，不要盲目重发。

## 按素材选择项目

默认按原始照片和视频分项目。人工与 Agent 交接时，先核对已有任务和产物，再决定从哪里继续。

- **同一组素材，优先沿用原项目。** 从原视频补抽帧、修正遮罩、换参数重训或导出不同格式，都可以留在原项目。换人操作或切换接管模式不改变归属。
- **加入新素材，优先新建项目。** 例如补拍时，`generate --source-project <原项目 ID>` 指定的是参考项目。传入新拍的素材及已确认的补拍选项，后续操作使用新项目的 ID，保留原项目和成品。

这是整理原则，不是素材去重或准入规则。用户可以为同一组原始素材另建项目做对比。系统不会自动合并历史项目，已有的授权和产物归属限制仍然有效。

## 先选执行方式

- **一次生成完整项目**。用 GUI、MCP 或 `generate` 发起新的完整生成会自动创建项目。三端可以查看同一任务。接着原任务做时，优先使用继续、审核或分步操作；继续生成必须指定当前运行批次。
- **只运行指定步骤**。为 `extract`（别名 `process`）、`mask`、`sfm`（含 `features`、`match`、`map`）、`geometry` 和 `train` 指明所属项目。每次运行将产物登记到该项目，分步训练完成后仍需明确采用才能更新当前模型。
- **先比较再决定**。让完整任务在 `reconstruction` 停下，生成另一个重建候选，明确采用后再继续训练。采用本身不启动训练。

在桌面右侧任务列表选择对应项目，展开左侧流程节点查看参数、进度和日志。CLI 用 `project list` 查找项目，再把 `projects[].id` 交给 `project inspect <id>`，核对项目、任务、操作和产物。请按 UUID 选择，不能根据名称、最近一次操作或桌面当前选中项推定归属。

桌面「生成质量」有四个档位。快速、平衡、精细是三个预设，对应 `generate --quality` 的 `fast`、`balanced`、`high`。自定义可分别配置相机重建和模型训练，不能把 `custom` 传给 `--quality`。桌面自定义面板中的 COLMAP 和 Brush 精调值不作为 `--engine-args` 传入。

桌面全局只有一个执行位。其他入口可以同时读状态，但不能同时开始计算。遇到 `TASK_BUSY` 请等当前操作完全收尾再发起新请求；它不会替你排队。关闭终端或断开 MCP 不会取消桌面已接收的工作。

从 0.9.2 迁移脚本时，可保留原命令名，但要换用新版本随附的可执行文件，并为分步命令补上项目归属。先打开客户端，运行 `ooosplat --json health` 确认已就绪。`CLIENT_NOT_RUNNING` 表示没有可连接的客户端，`CLIENT_NOT_READY` 表示尚未就绪。这两种情况都不会自动启动应用。旧的 `.cli-task-records` 保留原样，新请求不会写入该目录。无项目归属的旧回执只读，不能接续计算、采用或按同名项目合并。

```powershell
ooosplat --json capabilities
ooosplat --json control status
ooosplat generate "D:\Photos\object" --inspect
ooosplat --dry-run generate "D:\Photos\object" --quality fast
```

`--inspect` 查看输入与设备。`--dry-run` 预检计算请求，不提交任务、不生成目标产物。多显卡时按预检结果使用 `--gpu <设备 ID>`；引擎和模型以正在运行的桌面为准。诊断时先设置 `OOOSPLAT_ENGINE_DIR` 再开启客户端。

## 从提交到继续

```powershell
$id = [guid]::NewGuid().ToString()
$job = ooosplat --json --no-wait --request-id $id generate "D:\Photos\object" --quality fast --stop-after reconstruction | ConvertFrom-Json
ooosplat --json task status $job.operationId
$paused = ooosplat --json task wait $job.taskId | ConvertFrom-Json
ooosplat --json task list
```

- `projectId` 标识项目，`operationId` 标识一次 CLI 操作。完整任务另有稳定的 `taskId`，每次继续都有新的 `runId`。请勿用过期的批次号来取消或继续。
- 若响应丢失，用同一控制范围、相同的 `--request-id`、输入和参数重发，可找回原操作。换参数重用同一请求号会返回 `REQUEST_ID_CONFLICT`。新操作请用新号。相对路径按调用命令时的目录解析。
- 缺省会等待本次操作结束或停点；`--no-wait` 先返回接收回执。`--json` 保留回执及其 `result` 字段，进度和错误写入标准错误流。使用脚本时先检查进程退出码。
- 按任务编号调用 `task status` 时，`progress` 是当前阶段的实测百分比，切换阶段时可能为空；`estimatedProgress` 是本次运行的总体估计。用 `current`、`total` 和 `unit` 查看实际完成量，例如处理第 8/48 对画面。`maskedFramePairs` 是 INSV 双镜头消除完成的帧对；转为 `files` 表示开始准备训练图片。批次、步骤或单位变化时分别计数。`task watch` 在标准错误显示总体估计和可用的完成量。
- `task wait` 和 `task watch` 按任务编号等待时绑定首次看到的运行批次。如果两次查询间发生了续跑，会返回 `STALE_RUN_ID`。请用 `task status` 确认当前批次，或按原 `operationId` 找回原操作回执。
- 可选停点为 `masks`、`reconstruction`、`training`。状态 `waiting` 表示已封存阶段成果并交还执行位。训练停点尚未发布成品。重启后仍须显式继续。
- 正在执行的独立步骤用 `ooosplat task cancel <operationId>`；完整任务用 `ooosplat task cancel <taskId> --run-id <runId>`。正在取消或发布时不能抢占下一次执行。

`executionState` 是面向调用方的执行状态，不替代原 `status`。异步回执为 `preparing` 且 `projectId` 为空时，按 `nextAction` 用 `task status <taskId>` 查询，**不要重复提交**。`waiting` / `waitingReason: checkpoint` 表示等待继续；`waitingForReview` 表示需要审核；`interrupted` 表示中断。`task list` 保留旧版下划线 ID 字段并提供对应的驼峰字段。

`generate --inspect` 在需要少图确认时返回 `smallPhotoSetConfirmation`，无需确认时为 `null`。这是只读查询，不与 `--request-id`、`--no-wait`、`--dry-run` 或 `--stop-after` 混用。预检或执行返回 `CONFIRMATION_REQUIRED` 时，查看 `details.imageCount`、`recommendedCount`、`canContinueAfterConfirmation`、`confirmationFlag` 与 `vggtMu`。先说明补充照片、重建失败的风险及可选方案，**得到用户明确确认后**才能加 `--accept-small-image-warning`。VGGT-μ 仅是建议，仍须核对素材、组件与硬件，不能代用户切换或安装。

## 让 Agent 审核指定任务

接管和审核是两件事。默认生成不会自动增加审核。只有新建素材任务时显式传 `--review-goal` 才启用；不用于补拍。`--review-retries` 为每个环节允许的修正与重试总数（默认 2，范围 0–5），`--review-timeout-minutes` 为每次等待的期限（默认 30，范围 1–1440）。`--review-output` 记录交付目标（默认 `ply`），不会擅自执行转换或覆盖导出。

用当前会话和控制版本提交。查询 `task status`，以 `review.pending` 区分普通停点和待审核任务。下列片段展示业务参数，需由受托调用方在进程内附上 `--agent-session` 和 `--control-revision`，不要把会话值写进终端历史或日志。

```text
ooosplat review inspect TASK --run-id RUN
ooosplat review inspect TASK --run-id RUN --view VIEW --crop 320,160,240,240
ooosplat review decide TASK --run-id RUN --evidence EVIDENCE --decision approve --visual --reason "已核对三组原图与成品"
```

- `masks`：仅使用 AI 消除时审核。按 `offset` 和 `limit` 分页，优先查看异常帧，检查相邻帧和双眼。红色是排除区域。补抽后只改可编辑的新增帧。`correct` 的 `--patch` 接收单个 JSON 参数，例如 `{"view":"VIEW","strokes":[{"mode":"restore","radius":12,"points":[[375,210],[381,216]]}]}`，可用 `exclude` 继续消除。坐标使用该视图完整尺寸，不是裁剪或缩略图坐标。不能突破用户自定义遮罩。
- `reconstruction`：只在重建指标异常时触发。先读 `reasons`、缺失段和相机轨迹。在支持的普通照片项目中可 `retry` 调整 `--matching` 或 `--max-features`，查看对照并手动采用候选，不会自动覆盖原重建。
- `delivery`：后处理完成、正式发布前，对照三组训练原图与候选成品的 CPU 近似渲染。`retry` 可调整训练步数、分辨率或点数上限。只能批准当前实际检查的版本。

每次 `inspect` 都会替换该任务的临时图片和 `evidence`。修正、切换候选、变更运行批次或控制会话后重新检查。`--visual` 仅声明调用方确实看过对照图；桌面无法替外部模型验证其判断。无视觉能力或无图像使用权限时不得声称已检查。`reject`、超时或超额重试会保留项目，但不会发布成品。批准或启动重训返回新 `runId` 后，继续查询任务状态；接单不等于成功。

修正过的视图必须重新检查。`review inspect` 的 `remainingViews` 列出当前版本还需复核的视图 ID，可用 `--view` 逐个查看。允许在同一会话分多页检查，决定使用最后一次返回的凭据。再次修正、换会话或重开桌面后重新取证；补抽时最后一页不能全是旧帧。审核被取消时若尚有未消费的检查点，恢复原审核期限，不会重放上次批准。

## 比较候选再训练

以下示例接上文，要求 `$paused.status` 为 `waiting`、停在重建完成之后。普通透视照片才支持重建候选；多镜头全景、已经调整 GPS 的项目和补拍任务不适用。

```powershell
$t = $paused.taskId
$r = $paused.runId
$a = ooosplat --json artifact list --task-id $t | ConvertFrom-Json
$b = ooosplat --json artifact create --task-id $t --run-id $r --max-features 8192 | ConvertFrom-Json
ooosplat --json artifact inspect $a.active --task-id $t
ooosplat --json artifact inspect $b.result.id --task-id $t
```

先核对两版已登记视图、未登记清单及相机中心。若选择 B，使用**当前候选集**的修订号。也可以在 GUI 的共享任务详情查看并确认，或将下例的 `adopt` 改为 `reject` 拒绝未采用的候选。

```powershell
$set = ooosplat --json artifact list --task-id $t | ConvertFrom-Json
ooosplat --json artifact adopt $b.result.id --task-id $t --run-id $r --revision $set.revision
ooosplat --json task resume $t --run-id $r --steps 12000
```

要只修正一张照片，先执行 `ooosplat --json mask <照片> <新目录> --project-id $paused.projectId --foreground --target person`。将其 `result.artifactId` 和 `artifact inspect` 中的已登记名称作为 `artifact create` 的 `--mask-artifact`、`--view`，替代上例的 `--max-features`。限单组无既有显式遮罩的普通照片。原图需与准备图的定向像素完全一致，不接受二次压缩或错图。不采纳不会影响原版。修正后的版本不作为补拍母本。

已执行过的步骤不能靠 `resume` 暗中重做。在符合条件的照片任务中，停在 `masks` 后可以调整 `--max-features` 和 `--matching`，已提特征后只能改匹配方式。匹配完成后需要新建重建候选。训练参数还受设备、分辨率、点数预算和重试策略约束。

续跑拒绝修改已完成的相机步骤时，`INVALID_STAGE` 的 `details` 包含 `stage`（所在阶段）、`conflicts`（冲突选项）、`allowed`（可尝试的选项）和 `nextAction`。想保留现有重建就移除冲突选项再预检。只有建议 `artifact create` 时才在该任务上创建重建候选，核验后仍需明确采用。如果所选版本的前景遮罩丢失（`ARTIFACT_INVALID` 且 `details.reason=foregroundMaskMissing`），先用 `artifact list --task-id <任务ID>` 查看同任务的其他版本；不要直接重跑或默认切换。

查询项目失败时先看错误码。编号格式不正确（`INVALID_ARGUMENT`，`details.reason=projectIdFormat`）或未登记（`PROJECT_NOT_FOUND`）先核对 `project list`。目录离线（`PROJECT_UNAVAILABLE`）先恢复存储连接，权限不足（`PROJECT_ACCESS_DENIED` 或 `PATH_NOT_AUTHORIZED`）请用户核对访问范围。项目元数据缺失或不一致（`PROJECT_INVALID`）先检查原项目目录，不要用重复创建项目来修复。

## 在项目内分步执行

桌面在项目详情中按流程节点展示执行历史。展开节点可查看完整生成、续跑或分步操作的详情。导出和模型采用单独记录。查询和预检不会新增记录。可用 `ooosplat --json project inspect <项目 ID>` 对照该项目的任务、操作和产物。

Agent 在项目 A 上操作时，正在查看的项目 B 不会被切走。要查看 A 的进度，在右侧任务列表选择 A，再展开左侧对应节点。若 A 已完成，它仍在“已完成”组内，原模型可继续预览；取消、失败或只生成候选都不会替换它。

已有项目可用 `--project-id UUID`。新项目可以先用 `project create --name NAME` 建立并保存返回的 `projectId`，也可以在 `extract`、`mask`、`sfm` 或 `sfm features` 从原始素材起步时直接指定 `--new-project NAME`。两种项目参数互斥。项目名去掉首尾空白后应有 1–128 个字符，不得包含控制字符。

多张散图或多份素材用 `extract <首个输入> <新输出目录> --add-input <下一份素材> --new-project <项目名>`，每增加一份重复一次 `--add-input`。多目录、多段视频或混合输入须确认尺寸、相机和焦距兼容；不接受透明内容、遮罩或全景。先用 `--dry-run` 检查合并后的画面数。成功后 `source-map.json` 保存每张图对应的输入序号及原文件名或视频帧号；用 `sfm --from-artifact` 继续。

`sfm match`、`sfm map`、`geometry` 和 `train` 需要已登记的上游产物。`sfm` 各阶段、`geometry` 和 `train` 都可选择以下一种方式传入上游。

- 传输入路径时必须显式指定项目。已登记的输出（包括其中的单张图）只能配合所属项目的 `--project-id` 使用。为保持旧结果可校验，新输出目录不能放进已有交付目录。
- 传 `--from-artifact UUID` 时可省略项目参数，沿用该产物的项目。若同时给 `--project-id`，必须与上游一致。不能用 `--new-project` 把产物转入新项目。

`--dry-run` 同样校验归属，即使指定 `--new-project` 也不会创建项目。下面先预检，再实际抽帧。请确认 `D:\Runs` 已存在，各输出子目录尚不存在。

```powershell
ooosplat --dry-run extract "D:\Videos\orbit.mp4" "D:\Runs\frames" --new-project "环拍"
$frames = ooosplat --json extract "D:\Videos\orbit.mp4" "D:\Runs\frames" --new-project "环拍" | ConvertFrom-Json
ooosplat --json project list
ooosplat --json project inspect $frames.projectId
ooosplat --json artifact list --project-id $frames.projectId
```

下面另建一个照片项目。假设输入为至少 30 张普通透视照片。在 `--json` 回执中，`projectId` 标识所属项目，`result.artifactId` 是传给下一步的产物 ID。只要相机模型时，执行到 `sfm map` 即可。

```powershell
$project = ooosplat --json project create --name "商品照片" | ConvertFrom-Json
$projectId = $project.projectId
$f = ooosplat --json sfm features --project-id $projectId --input "D:\Photos\object" --output "D:\Runs\features" | ConvertFrom-Json
$m = ooosplat --json sfm match --from-artifact $f.result.artifactId --matching exhaustive --output "D:\Runs\match" | ConvertFrom-Json
$s = ooosplat --json sfm map --from-artifact $m.result.artifactId --output "D:\Runs\map" | ConvertFrom-Json
$g = ooosplat --json geometry --from-artifact $s.result.artifactId --output "D:\Runs\geometry" | ConvertFrom-Json
$trained = ooosplat --json train --from-artifact $g.result.artifactId --output "D:\Runs\training" --steps 12000 | ConvertFrom-Json
```

不指定子步骤的 `sfm` 连续提取、匹配并建图。无需几何辅助时可直接将 `map` 或 `sfm` 的产物交给 `train`。不要用随意拼装的目录冒充上游；桌面校验来源、版本和内容。新目录是交付副本，另有保存到应用数据目录的校验快照，需为两份预留空间。不要手工改写应用快照。

### 在普通项目上再次训练

CLI 的 `project retrain` 直接复用本项目封存的训练图片、相机与稀疏点，不自动重新抽帧、提特征或建图。它不接受素材路径、输出目录、`--from-artifact` 或新项目名。以下示例假设已取得当前操作权限。Agent 应按接入指引随调用传递当前授权，不把会话值写进文件。

```powershell
$p = ooosplat --json project inspect $projectId | ConvertFrom-Json
$p.project.retraining
ooosplat --json project retrain $projectId --dry-run --quality balanced --steps 30000
$run = ooosplat --json project retrain $projectId --quality balanced --steps 30000 | ConvertFrom-Json
ooosplat --json artifact inspect $run.result.artifactId
```

`canRetrain` 和 `trainers` 描述数据集是否适用于重训，不代表显卡与组件已就绪。`--dry-run` 会复查封存数据、成品与所选引擎。首次支持已完成且保留训练数据的普通原生视频、照片项目；不支持补拍、全景、Alpha、遮罩、已生效的 GPS、几何辅助或外部导入。分步项目仍用 `train --from-artifact` 指定同项目的重建结果。`project inspect` 返回的 `project.retraining.reason` 会区分项目未完成、导入、补拍和分步项目；`restriction` 可进一步说明是透明通道或遮罩、全景或双镜头、几何辅助还是 GPS 辅助。预检失败时按错误码检查原数据，不把新项目当作重训替代。

- COLMAP 的 `sfm` 和 `sfm features` 可指定 `--max-image-size`（最长边 1–16384 像素）和 `--max-features`（每图 1–65536）；在实际匹配阶段用 `--matching`。特征越多，时间和内存开销通常越高。
- Brush 的 `train` 和 `project retrain` 可覆盖 `--steps`（1–1000000 次）、`--max-resolution`（最长边 1–16384 像素）、`--max-splats`（1–100000000，不能低于稀疏点数，也不能突破显存预算）。预设使用 `fast`、`balanced` 或 `high`。已准备的几何图不能隐式改分辨率。
- 可选组件使用 `--engine` 和一整段 `--engine-args`。例如 `--engine instantgs --engine-args '--iterations 1500'`。不混用 Brush 专属参数，缺件时交给用户处理。

训练成功后得到的是候选。`valid` 表示文件校验，`isCurrent` 表示已选版本，`canAdopt` 表示可申请采用，`canUseAsInput` 表示可作为后续步骤输入，旧 `usable` 仍保留。训练候选不是相机数据。仅在用户同意后按下节采用，原模型可从之前的训练节点预览。

### 选择项目当前模型

桌面手动生成时，普通预设和自定义档都会在成功后直接发布模型。在可复用相机重建结果的手动项目中，点击当前训练节点旁的「再次训练」也会在成功后直接发布新版本。失败或取消时保留原模型，旧版可从原训练节点只读预览。

`artifact list --project-id UUID` 查看该项目的分步产物。`artifact list --task-id UUID` 查看完整任务停在重建后的候选。两个筛选参数互斥。先核对项目、产物、状态及修订号。

```powershell
ooosplat --json artifact list --project-id $projectId
$model = ooosplat --json artifact inspect $trained.result.artifactId | ConvertFrom-Json
$model
```

分步 `train` 只产出候选，不会自动切换当前模型。Agent 须先获得用户对这一版的明确采用授权，再执行以下命令。若修订号已过期，请重新查看并确认。

用户也可以切回人工接管，在右侧任务列表选择项目，展开左侧候选的训练节点，核对训练步数和输出位置后点击「采用这个版本」并确认。采用会保留旧模型文件。若要切回另一份仍可用的分步训练结果，在对应历史记录中再次明确采用。外部导入项目和未完成的普通生成项目不支持切换模型。

```powershell
ooosplat --json artifact adopt $model.id --revision $model.revision
ooosplat --json project inspect $projectId
```

## 导出与全局控制权

- **查找当前原件**时，在右侧任务列表选择已完成项目，展开左侧当前训练节点，点击「预览模型」旁的「定位模型」。右侧的「在文件管理器中显示」打开项目目录。
- **用脚本读取原件**时，运行 `ooosplat --json project inspect <项目 ID>`，使用 `project.finalPly` 返回的路径。自定义生成或再次训练后，模型可能位于版本子目录。项目根部的 `final.ply` 可能不存在或仍是旧版。若没有已发布的路径，先核对项目状态，勿自行拼接文件名。
- **导出含编辑的副本**时，打开当前项目的「预览」，选择「导出 → 标准 PLY」。重训期间打开的预览会固定在旧版，待新版本发布后请重新打开预览再导出。

`export` 和 `render` 仍用已完成项目的 `--project-id UUID`。请先确认当前模型。文件放在项目的 `exports` 下，不覆盖已有文件。SPZ 需调整坐标时，先核对提示，再按需显式传 `--accept-spz-adjustment`。

```powershell
ooosplat --json export --project-id $projectId --format sog
ooosplat --json render --project-id $projectId --eye "0,0,3" --target "0,0,0" --fov 60
```

顶栏的“人工接管 / Agent 接管”作用于整个客户端。只有用户可从顶栏交给 Agent；切换项目不改变控制权。选中 Agent 后，自动化端从 `control status` 读取当前 `revision`，再调用 `control connect --control-revision <版本>`。后续执行与 `control heartbeat`、`control disconnect` 都带 `--control-revision <版本> --agent-session <本次会话>`。定期发送心跳（超时为 90 秒），不要把会话值写入脚本、日志或仓库。MCP 仍须遵守桌面设置中的授权目录。

若实际写操作走 MCP，连接时加 `--via mcp`，将返回的 `session` 作为 `agent_session`，与 `control_revision` 一起传给 MCP 写请求。使用带这两项的 `get_app_status` 续期，用 `disconnect_agent` 断开。CLI 与 MCP 不共用同一个接管会话。

收回控制权时可立即停止或等当前步骤结束。旧指令不得用新版本自动重放。整项任务若处于等待状态，请先检查结果再决定是否继续。客户端重启后默认恢复人工控制；必须重新授权才能接管。
