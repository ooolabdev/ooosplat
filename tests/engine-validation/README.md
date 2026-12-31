# 01 · Windows 可选引擎技术验证

2026-12-29，OOOSplat 基线 25860e4。只验证单机可行性，未修改应用、默认 COLMAP / Brush 配方、下载器或设置项。没有引入 goSSAMER。

结论：**可做预编译、私有运行时的可选组件；目前不能作为默认引擎或直接分发。** 首先验证 FlashSfM 的连通性门槛和 InstantGS 的模型转换，再考虑开放 VGGT-μ 作为位姿初始化选项。三者均需要本机合适的 NVIDIA 驱动。运行时可不向用户暴露 Python、pip、编译器或 CUDA SDK 安装步骤，但依赖并没有消失。

## 实测结果

Windows x64、RTX 3060 Ti 8 GiB、驱动 616.92，按 sm_86 本地构建。两组普通照片各取文件名排序前 32 张 JPEG，长边缩至 768，质量 95，不带原 EXIF。只在新目录中操作。每行一次试跑，非稳定基准。

|样例|方法|视图数|共视连通分量|稀疏点|每图最少关联点|平均重投影误差 px|阶段时间 s|
|---|---|---:|---:|---:|---:|---:|---:|
|bicycle|COLMAP|14|1|465|51|0.383|0.982 + 1.412 + 1.622|
|bicycle|FlashSfM|25|3|413|15|0.565|0.842|
|bicycle|VGGT-μ + COLMAP|32|1|855|17|0.399|0.982 + 1.412 + 4.289|
|room|COLMAP（模型 0）|20|1|3817|884|0.421|0.844 + 1.532 + 3.435|
|room|COLMAP（模型 1）|12|1|1629|430|0.386|同一次运行|
|room|FlashSfM|20|1|2148|535|0.529|0.837|
|room|VGGT-μ + COLMAP|32|2|5352|422|0.402|0.844 + 1.532 + 4.636|

- COLMAP 使用随包 GPU SIFT、穷举匹配、共享 PINHOLE、增量 Mapper，时间按各命令进程计。这里验证接口，非应用全流程。VGGT-μ 复用同一份特征与匹配库，256 输入，先注册预测相机，再做三角化和 BA；没有以预测数充当实测登记成功率。FlashSfM 使用 8192 / 4096 的小场景特征上限。
- 两个 Python 分支的最后一段含输出写入，排除输入复制、解释器与 torch 启动；冷启动窗口不同，不能直接推导端到端加速比。PyTorch 分配峰值分别为 FlashSfM 114.0 MiB、VGGT-μ 808.4 MiB，不含驱动、原生扩展私有分配等，不能据此宣称最低显存。
- 共视按三维点轨迹连通，和相机文件能否读取是两回事。FlashSfM 的 bicycle 另有 5 个单观测点。room 的两个分量没有共同轨迹约束，不能仅凭 32 个预测位姿自动合并。正式采用前必须检查连通性、观测与现有导入约束，不满足要求时保留旧模型。
- room 模型 0、FlashSfM 使用相同 20 图，按名称每 8 张留一张（0、8、16），InstantGS 1000 配置、跳过 LPIPS。分别得到 PSNR 31.49 / 31.50 dB、SSIM 0.917 / 0.920。VGGT-μ 多留第 24 张，29.78 dB / 0.867，不可横比。均为训练器自评，留出只针对训练，不是从 SfM 留出。
- room 的 FlashSfM 和 VGGT-μ 结果也各跑通一次随包 Brush，1000 步、768、每 8 张留一张、quant16-m8、关闭几何，得到 5170 和 10224 点 SH3。未作同预算画质排名。

## 私有运行时

使用 Python Software Foundation 签名有效的 [CPython 3.12.7 嵌入包](https://www.python.org/ftp/python/3.12.7/python-3.12.7-embed-amd64.zip)，以 _pth 限制模块解析。子进程 PATH 仅含 Windows System32 和 Windows；清空 CUDA_PATH、CUDA_HOME、PYTHONPATH、INSTANTGS_WIN_DEPS，附带私有 libjpeg.dll、deflate.dll。未卸载系统 VC 运行库或驱动，未验证全新系统。

- 用 room 工作副本重跑：FlashSfM 20 图 / 2146 点 / 1 个分量，VGGT-μ 32 图 / 5342 点 / 2 个分量（复用库）。FlashSfM → InstantGS → 浮点 PLY → 随包 Brush export-depth 成功。107450 个高斯，训练器统计训练环 1.093 秒、峰值 1707554304 B；20 视角中每视角至少 43621 像素 alpha > 0.1，长边 256。另一次 bicycle 使用 COLMAP 模型 0 得 578799 点。
- 上游 PLY 把 45 个 SH 高阶通道存为有符号字节，每 32 个顶点有一组 45 个以 2 为底的指数。按 [上游读取逻辑](https://github.com/WGooold/InstantGS/blob/ead91185e9b14745abd3ee2ef44e6db0fc31f00d/viewer/model.cpp) 解成浮点；只接受此固定布局。原文件也能执行深度导出，但这不能证明 SH 颜色被正确解释。未声称 GUI 显示完全等价。
- 仅 torch 轮包 3461384651 B；私有 Python、包和依赖目录合计 7795497610 B（含未精简的构建文件，不含源码、引擎及权重）。Flash DLL 974848 B，三枚 InstantGS 扩展共 4931584 B，VGGT-μ 权重 483636107 B。不能以 DLL 大小代替组件下载量。下一步应评估复用同一版本运行时、去除构建依赖后的冷启动和压缩体积。
- [FlashSfM](https://github.com/harryzhangzhx/FlashSfM/tree/cba6ac9016b56f273c51f4eaab8b4b1fc24d1599)、[InstantGS Windows 候选](https://github.com/WGooold/InstantGS/tree/ead91185e9b14745abd3ee2ef44e6db0fc31f00d) 代码仓声明 Apache-2.0；[VGGT-μ](https://github.com/davnords/VGGT-Mu/tree/2d751cfeae4b48b42579ab63f0b91a3092c46676) 声明代码 MIT，DINOv3 编码器权重另有条款。未作分发许可判断；发布前还要单独审查权重、运行库、编解码库、传递依赖及通知。未纳入第三方二进制或权重。
- 未覆盖 Linux/macOS、AMD、超出 32 张、大规模/全景、补拍、遮罩、深度辅助、低显存自动降级、客户端安装和更新。

## 复现

在独立工作目录准备上面三个固定提交的副本，依次命名 fs、igs、mu。以下命令以 PowerShell 为例，$probe 指向本目录，$colmap、$brush 是现有随包程序绝对路径。不要在用户项目中执行。

构建机：MSVC 14.44 x64、CUDA 12.8（nvcc 12.8.93、cudart/cccl 12.8.90）、Python 3.12.7、torch 2.8.0+cu128、ninja 1.13.0，INSTANTGS_WIN_DEPS 指向含 jpeg、libdeflate 头文件、库的开发前缀。在开发环境激活 x64 工具链，指定 CUDA_HOME 与 CUDA_PATH。仅构建训练器，不构建或安装 viewer。Flash 链接有 LNK4098 警告，发布前需要统一 CRT。

```powershell
git -C fs apply --unidiff-zero "$probe/flashsfm-msvc.patch"
git -C igs apply --unidiff-zero "$probe/instantgs-headless.patch"
nvcc.exe -O3 -std=c++17 --use_fast_math -arch=sm_86 -diag-suppress 177 -Xcompiler "/O2,/utf-8,/MD,/DNOMINMAX,/D_USE_MATH_DEFINES" --shared fs/csrc/ba.cu fs/csrc/dense.cu fs/csrc/match.cu fs/csrc/sift.cu fs/csrc/twoview.cu fs/csrc/ra.cpp -o fs/flashsfm/flashsfm.dll
$env:TORCH_CUDA_ARCH_LIST='8.6'
$env:MAX_JOBS='2'
Push-Location igs
python -B setup.py build_ext --inplace
Pop-Location
```

私有 py 目录：torch 2.8.0+cu128、simplejpeg 1.10.1、pycolmap 4.2.1、numpy 2.2.6、typing-extensions 4.15.0、sympy 1.14.0、scipy 1.15.3、opencv-python-headless 4.12.0.88。extra 目录：pillow 10.4.0、mpmath 1.3.0、filelock 3.16.1、networkx 3.4.2、jinja2 3.1.6、MarkupSafe 3.0.2、fsspec 2025.3.0、tqdm 4.67.1。

在 runtime/python312._pth 保留 python312.zip 与 .，逐行追加 ../py、../extra、../fs、../mu/src、../igs、探针脚本目录。JPEG 与 deflate DLL 放在解释器旁。以下在空白样例工作目录执行（$python 是 runtime/python.exe 绝对路径，$inputPhotos 只读）。不同样本分目录，先检查进程退出码再运行下一条，跳过已有输出，禁止覆盖。

```powershell
& $python -B -m unittest -v test_unpack
& $python -B -m probe prepare $inputPhotos
& $python -B -m probe colmap $colmap
& $python -B -m probe flash
& $python -B -m probe mu_sfm $verifiedWeights
foreach ($scene in @("baseline","flash","mu_sfm")) {
    & $python -B -m probe analyze $scene
    & $python -B $trainScript -s $scene -m "eval_$scene" --iterations 1000 --eval --skip_lpips --metrics_only --quiet
}
& $python -B $trainScript -s flash -m fresh --iterations 1000 --eval --skip_lpips --quiet
& $python -B -m unpack fresh/point_cloud/iteration_1000/point_cloud.ply expanded.ply
& $brush export-depth --ply expanded.ply --dataset flash --output depth --max-resolution 256
```

$trainScript 指向 igs/train.py，$verifiedWeights 指向[固定权重](https://github.com/davnords/storage/releases/download/vggtmu-v1.0/vggtmu.pt)。SHA-256：

```text
0ad925202387f4e7314302a1b4f8860fa824357f9b1466d7992bf276370ebcff  torch-2.8.0+cu128-cp312-cp312-win_amd64.whl
aa0c5fdbb8120c07e725ad167927265d7b929b2f69810d1ee22c59763094b709  vggtmu.pt
6d78ec61a1d65e10ada6f71e9879c3c8e6a594bbbba39d4d52bc256eb8f038f1  colmap.exe
2396cd06d56de152a0841f2bb09ed7b64e13333c7adfe346a244bdc53b2053f5  brush_app.exe
0425c8c78ed8a365ce3ce72a5c51abad1a33a49ce1320f9a5ade4d7116bd6276  bicycle (imageSet)
37561e32f1ada3aae85b8058f2cbac19221d1fa9f8e0fdbe4f235521f8f78428  room (imageSet)
```
