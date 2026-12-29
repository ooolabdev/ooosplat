// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { detectSystemLocale, LanguageProvider, localizePipelineMessage, readInitialLocale, translate, useI18n } from ".";

it('localizes the Windows path budget explanation and preserves technical context', () => {
  const zh = '项目路径过长，请选择层级较少的保存位置，或缩短项目名称。';
  const en = 'The project path is too long. Choose a shallower save location or shorten the project name.';
  const suffix = '\nengine_path_budget_role=undistort_output_image; path_utf16_units=260; limit=259';
  expect(localizePipelineMessage('zh-CN', `文件读写失败：${zh}${suffix}`)).toBe(zh + suffix);
  expect(localizePipelineMessage('en', `文件读写失败：${zh}${suffix}`)).toBe(en + suffix);
  expect(localizePipelineMessage('en', zh)).toBe(en);
});

it('localizes the agreed initial memory-limit suggestion with both actual counts', () => {
  const message = '初始点数（4000001）超过本次生成的显存保护上限（4000000）。建议降低档位或减少素材量后重新生成。';
  const english = 'The initial splat count (4000001) exceeds the memory protection limit (4000000) for this run. Try a lower quality preset or use less input material and generate again.';
  expect(localizePipelineMessage('zh-CN', message)).toBe(message);
  expect(localizePipelineMessage('en', message)).toBe(english);
  expect(localizePipelineMessage('en', `外部进程执行失败：${message}`)).toBe(english);
});

it('localizes the confirmed disconnected-reshoot stop without inventing a successful result', () => {
  const message = '补拍素材未能与原场景建立联系，已停止生成。';
  const english = 'The reshoot inputs could not be connected to the original scene. Generation has stopped.';
  expect(localizePipelineMessage('zh-CN', message)).toBe(message);
  expect(localizePipelineMessage('en', message)).toBe(english);
  expect(localizePipelineMessage('en', `外部进程执行失败：${message}`)).toBe(english);
});

it("describes sight-line movement and horizontal strafing without changing the compact label", () => {
  expect(translate("zh-CN", "viewer.roamHint")).toBe("点击画布或自动定位视角后，按住 W/S 沿视线前后移动，A/D 水平侧移，鼠标转向；松开按键恢复光标，Esc 退出。");
  expect(translate("en", "viewer.roamHint")).toBe("Click the canvas or Auto locate view, then hold W/S to move along your view and A/D to strafe horizontally. Use the mouse to look around. Release WASD to restore the cursor; Esc exits.");
  expect(translate("zh-CN", "viewer.roam")).toBe("漫游");
  expect(translate("en", "viewer.roam")).toBe("Fly");
});

it.each(['zh-CN', 'en'] as const)('uses the approved unified generation continuation caption in %s', locale => {
  const caption = locale === 'zh-CN' ? '继续生成' : 'Continue generation';
  for (const key of ['project.continue', 'project.resume', 'failure.retry'] as const) {
    expect(translate(locale, key)).toBe(caption);
  }
});

it("panorama initialization limit uses approved English copy", () => {
  const message = "初始化点数超出当前全景训练预算，已停止训练以避免丢弃初始点。";
  expect(localizePipelineMessage("en", message)).toBe("Initial point count exceeds the current panorama training budget. Training stopped to avoid dropping initial points.");
  expect(localizePipelineMessage("en", `外部进程执行失败：${message}`)).toBe(localizePipelineMessage("en", message));
  expect(localizePipelineMessage("zh-CN", message)).toBe(message);
});

it('localizes the approved legacy, COLMAP-reshoot and registration diagnostics', () => {
  for (const message of [
    '旧任务的历史参数或初始化数据不完整，无法安全继续。原项目和已有结果保持不变。',
    '补拍暂不支持导入 COLMAP 重建结果，请添加视频或图片。',
    '补拍画面没有成功加入原项目。请确保新旧素材有足够重叠。',
    'capture.mov：补拍画面已加入 2/40 张，部分新增画面未能找到与原场景的联系，效果可能受影响。',
  ]) {
    expect(localizePipelineMessage('zh-CN', message)).toBe(message);
    expect(localizePipelineMessage('en', message)).not.toMatch(/[\u3400-\u9fff]/);
  }
});

it("localizes retry preparation I/O context without changing operation identifiers", () => {
  const message = "文件读写失败：拒绝访问。 (os error 5)\n重试准备上下文：retry_preparation_operation=archive_retry_cache; path_role=cache_entry; cache=brush";
  expect(localizePipelineMessage("zh-CN", message)).toBe(message);
  expect(localizePipelineMessage("en", message)).toBe(
    "File I/O failed: 拒绝访问。 (os error 5)\nRetry preparation context: retry_preparation_operation=archive_retry_cache; path_role=cache_entry; cache=brush",
  );
});

it('localizes approved ordinary training preparation logs without panorama wording', () => {
  for (const [message, expected] of [
    ['正在准备训练图片 12/251', 'Preparing training images 12/251'],
    ['正在准备训练图片', 'Preparing training images'],
    ['正在校验训练图片和相机数据', 'Validating training images and cameras'],
    ['正在保存生成检查点', 'Saving generation checkpoint'],
    ['正在生成深度图与法线图（CPU）', 'Generating depth and normal maps (CPU)'],
    ['正在生成深度图（CUDA）', 'Generating depth maps (CUDA)'],
    ['正在生成深度图（DirectML）', 'Generating depth maps (DirectML)'],
    ['正在校准深度尺度', 'Calibrating depth scale'],
    ['正在计算多视角自由空间', 'Computing multi-view free space'],
    ['正在校验几何训练数据', 'Validating geometry training data'],
    ['正在计算多视角空域投票', 'Computing multi-view free-space votes'],
    ['多视角自由空间使用 WebGPU 计算', 'Multi-view free space computed with WebGPU'],
    ['多视角空域投票使用 WebGPU 计算', 'Multi-view free-space votes computed with WebGPU'],
    ['几何计算使用 CPU 兼容路径', 'Using the CPU compatibility path for geometry computation'],
    ['GPU 几何计算显存不足，缩小批次重试', 'Geometry GPU memory allocation failed; retrying with smaller batches'],
    ['训练图片准备完成，即将启动训练', 'Training images are ready. Starting training.'],
    ['已校验并复用训练缓存', 'Verified and reused training caches'],
    ['视频帧数量与抽帧计划不一致', 'The video frame count does not match the frame sampling plan'],
    ['视频帧时间戳不可用、非单调或超出 100 万帧限制', 'Video frame timestamps are unavailable, non-monotonic, or exceed the one-million-frame limit'],
  ]) {
    expect(localizePipelineMessage('zh-CN', message)).toBe(message);
    expect(localizePipelineMessage('en', message)).toBe(expected);
    expect(expected).not.toMatch(/panorama/i);
  }
});

it('localizes geometry success, reuse and health without hiding actual counts', () => {
  for (const [message, english] of [
    ['深度图与法线图生成完成：17/17', 'Depth and normal maps generated: 17/17'],
    ['复用已生成的深度图：17/17', 'Reusing depth maps: 17/17'],
    ['几何训练数据准备完成', 'Geometry training data is ready'],
    ['空域剔除完成：已剔除 32 个 Splat，保留 32 个 Splat', 'Free-space culling complete: removed 32 splats, retained 32 splats'],
    ['MoGe-2 模型资源校验失败：hash mismatch', 'MoGe-2 model resource verification failed: hash mismatch'],
  ]) {
    expect(localizePipelineMessage('zh-CN', message)).toBe(message);
    expect(localizePipelineMessage('en', message)).toBe(english);
  }
});

it('localizes the approved reshoot lifecycle logs without exposing Chinese cache labels', () => {
  for (const [message, expected] of [
    ['正在准备原项目文件：3/20', 'Preparing original project files: 3/20'],
    ['正在准备补拍画面：3/20', 'Preparing reshoot frames: 3/20'],
    ['正在整理补拍画面：3/20', 'Organizing reshoot frames: 3/20'],
    ['正在检查画面与蒙版：3/20', 'Checking images and masks: 3/20'],
    ['补拍画面准备完成：原画面 20 张，新增 3 张', 'Reshoot frames prepared: 20 original images, 3 new images'],
    ['补拍画面已加入：3/20', 'Reshoot images registered: 3/20'],
    ['补拍相机设置：沿用原设置', 'Reshoot camera settings: reusing the original settings'],
    ['补拍相机设置：独立处理', 'Reshoot camera settings: processing independently'],
    ['补拍相机设置：条件不兼容，独立处理', 'Reshoot camera settings: incompatible conditions, processing independently'],
    ['正在准备原模型训练副本', 'Preparing the original model training snapshot'],
    ['复用已完成的补拍缓存：原项目文件', 'Reusing completed reshoot cache: original project files'],
    ['补拍处理仍在进行，当前步骤可能耗时较长，请耐心等待', 'Reshoot processing is still running. This step may take a while. Please wait.'],
  ]) {
    expect(localizePipelineMessage('en', message)).toBe(expected);
    expect(localizePipelineMessage('zh-CN', message)).toBe(message);
  }
});

it('localizes Brush training start and step progress messages', () => {
  for (const [message, expected] of [
    ['Brush 训练开始（使用可用图形后端）· 15000 iterations · 最大分辨率 1920 · 预计约 00:12:34', 'Brush training started (using an available graphics backend) · 15000 iterations · max resolution 1920 · estimated about 00:12:34'],
    ['Brush 训练开始（使用可用图形后端）· 30000 iterations · 最大分辨率 3840 · 预计约 100:05:09', 'Brush training started (using an available graphics backend) · 30000 iterations · max resolution 3840 · estimated about 100:05:09'],
    ['Brush 训练开始（使用可用图形后端）· 15,000 iterations · 最大分辨率 1,920 · 预计约 00:00:00', 'Brush training started (using an available graphics backend) · 15,000 iterations · max resolution 1,920 · estimated about 00:00:00'],
    ['Brush 训练 · 1200/15000 步', 'Brush training · 1200/15000 steps'],
    ['Brush 训练 · 1,200/15,000 步', 'Brush training · 1,200/15,000 steps'],
    ['Brush 训练 · 0/15000 步', 'Brush training · 0/15000 steps'],
    ['Brush 训练 · 15000/15000 步', 'Brush training · 15000/15000 steps'],
  ]) {
    expect(localizePipelineMessage('en', message)).toBe(expected);
    expect(localizePipelineMessage('zh-CN', message)).toBe(message);
  }
});

it('does not translate surrounding raw output or invent missing Brush training fields', () => {
  for (const message of [
    'RAW: Brush 训练 · 1200/15000 步',
    'Brush 训练 · 1200/15000 步 (raw output)',
    'Brush 训练 · 1200/? 步',
    'Brush 训练开始（使用可用图形后端）· 15000 iterations · 最大分辨率 1920',
    'Brush training · 1200/15000 steps',
  ]) {
    expect(localizePipelineMessage('en', message)).toBe(message);
    expect(localizePipelineMessage('zh-CN', message)).toBe(message);
  }
});

function Harness() {
  const { locale, t, toggleLocale, formatDuration } = useI18n();
  return <div>
    <span data-locale={locale}>{t("task.create")}</span>
    <span>{formatDuration(62_000)}</span>
    <button type="button" onClick={toggleLocale}>{t("language.target")}</button>
  </div>;
}

describe("interface language", () => {
  it.each([
    'source.unsupportedImages', 'source.panoramaImagesBudget',
    'source.panoramaReshoot', 'source.ambiguousImages',
    'reshoot.fallbackRunning', 'reshoot.multiCameraHint', 'reshoot.panoramaHint',
  ] as const)("preserves source/reshoot translations and diagnostic suffixes (%s)", key => {
    const message = translate('zh-CN', key);
    const expected = translate('en', key);
    expect(expected).not.toBe(message);
    for (const suffix of [
      '',
      '\nDiagnostic log: E:/logs/ffprobe-probe-latest.log',
      '\nCould not save diagnostic log: access denied',
    ]) {
      expect(localizePipelineMessage('en', message + suffix)).toBe(expected + suffix);
      expect(localizePipelineMessage('zh-CN', message + suffix)).toBe(message + suffix);
    }
  });
  it("preserves the log location without preventing error localization", () => {
    expect(localizePipelineMessage("en", "找不到本地处理引擎：ffprobe.exe\nDiagnostic log: E:/logs/probe.log"))
      .toBe("Local processing engine not found: ffprobe.exe\nDiagnostic log: E:/logs/probe.log");
  });
  it("explains a missing FFprobe DLL in English", () => {
    const message = "本地处理引擎无法启动：ffprobe.exe（缺少运行所需的 DLL（退出码 0xC0000135）\nno diagnostic output）\nDiagnostic log: E:/logs/probe.log";
    expect(localizePipelineMessage("en", message)).toBe("Local processing engine could not start: ffprobe.exe (required DLL missing, exit code 0xC0000135)\nno diagnostic output\nDiagnostic log: E:/logs/probe.log");
  });
  it("localizes engine health failures while keeping their diagnostic output", () => {
    expect(localizePipelineMessage("en", "帮助命令退出码：1\nmissing dll"))
      .toBe("Engine check exit code: 1\nmissing dll");
    expect(localizePipelineMessage("en", "未找到 E:/engines/ffprobe.exe"))
      .toBe("Not found: E:/engines/ffprobe.exe");
  });
  it("localizes FFprobe failures while preserving multiline diagnostics", () => {
    const message = "外部进程执行失败：FFprobe 视频分析失败，退出码 1，引擎 engines/ffprobe.exe\nheader\nmoov atom not found";
    expect(localizePipelineMessage("zh-CN", message)).toBe(message);
    expect(localizePipelineMessage("en", message)).toBe(
      "FFprobe video analysis failed, exit code 1, executable engines/ffprobe.exe\nheader\nmoov atom not found",
    );
  });
  it("uses compact navigation labels without the removed speed/limitation copy", () => {
    expect(translate('zh-CN', 'viewer.roamHint')).toContain('自动定位视角后');
    expect(translate('en', 'viewer.roamHint')).toContain('Auto locate view');
    expect(translate('zh-CN', 'viewer.roam')).toBe('漫游');
    expect(translate('en', 'viewer.roam')).toBe('Fly');
    expect(translate('zh-CN', 'viewer.rotate')).toBe('旋转');
    expect(translate('en', 'viewer.rotate')).toBe('Rotate');
    expect(translate('zh-CN', 'viewer.locateHint')).toContain('切换到该透视视角');
    expect(translate('en', 'viewer.locateHint')).toContain('back to perspective');
    for (const locale of ['zh-CN', 'en'] as const) {
      expect(translate(locale, 'viewer.roamHint')).not.toMatch(/Shift|仅透视|perspective only/i);
    }
  });
  it("localizes matching silence notices as system status, not invented engine progress", () => {
    const message = '图像匹配进程仍在运行，最近 15 秒无新输出。此步骤可能耗时较长，请耐心等待';
    expect(localizePipelineMessage('en', message)).toBe('The image-matching process is still running, with no new output for 15 seconds. This step may take a while. Please wait.');
    expect(localizePipelineMessage('zh-CN', message)).toBe(message);
    expect(translate('en', 'viewer.locate')).toBe('Auto locate view');
  });
  it("localizes optional loop detection messages without relabeling exhaustive matching", () => {
    expect(localizePipelineMessage("en", "COLMAP 正在进行 GPU 顺序匹配（已开启闭环检测）")).toBe("COLMAP is running sequential matching with GPU (loop detection enabled)");
    expect(localizePipelineMessage("en", "顺序匹配（已开启闭环检测）完成")).toBe("Sequential matching (loop detection enabled) completed");
    expect(localizePipelineMessage("en", "COLMAP 正在进行 CPU 穷举匹配")).toBe("COLMAP is running exhaustive matching with CPU");
    expect(localizePipelineMessage("en", "闭环检测所需的辅助文件缺失或损坏。请重新安装 OOOSplat，或关闭自动优化后重试。\nSHA256 mismatch")).toContain("Reinstall OOOSplat, or turn off Auto Optimize");
    expect(localizePipelineMessage("en", "外部进程执行失败：闭环检测所需的辅助文件缺失或损坏。请重新安装 OOOSplat，或关闭自动优化后重试。\nSHA256 mismatch")).toContain("Reinstall OOOSplat, or turn off Auto Optimize");
    expect(localizePipelineMessage("zh-CN", "COLMAP 正在进行 GPU 顺序匹配（已开启闭环检测）")).toContain("已开启闭环检测");
  });
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;

  beforeEach(() => {
    (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    window.localStorage.clear();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
    window.localStorage.clear();
  });

  it("maps every Chinese system locale to Simplified Chinese and all others to English", () => {
    expect(detectSystemLocale("zh-CN")).toBe("zh-CN");
    expect(detectSystemLocale("zh_TW")).toBe("zh-CN");
    expect(detectSystemLocale("en-US")).toBe("en");
    expect(detectSystemLocale("de-DE")).toBe("en");
  });

  it("uses a valid saved choice and ignores invalid storage", () => {
    window.localStorage.setItem("ooo-splat-language", "en");
    expect(readInitialLocale()).toBe("en");
    window.localStorage.setItem("ooo-splat-language", "broken");
    expect(["zh-CN", "en"]).toContain(readInitialLocale());
  });

  it("uses backend-neutral renderer status messages", () => {
    expect(translate("zh-CN", "viewer.initializing")).toBe("正在初始化图形渲染器");
    expect(translate("en", "viewer.initializing")).toBe("Initializing graphics renderer");
    expect(translate("zh-CN", "viewer.contextLost")).not.toContain("WebGL2");
    expect(translate("en", "viewer.contextLost")).not.toContain("WebGL2");
  });

  it("localizes image import and alpha preparation progress", () => {
    expect(localizePipelineMessage("en", "正在导入图片 12/30 张")).toBe("Importing images 12/30");
    expect(localizePipelineMessage("en", "正在导入补拍图片 3/8 张")).toBe("Importing reshoot images 3/8");
    expect(localizePipelineMessage("en", "正在检测 Alpha 并生成 Mask 2/5 张")).toBe("Checking alpha and generating masks 2/5");
    expect(localizePipelineMessage("en", "图片序列 30 张 · 1920×1080 · 检测到 Alpha 通道")).toBe("Image sequence 30 images · 1920×1080 · alpha channel detected");
  });

  it("localizes Brush device loss without exposing raw driver details", () => {
    const message = "Splat 训练期间显卡设备连接中断。请接通电源、关闭占用显卡的软件，并在 Windows 图形设置中将 brush_app.exe 设为高性能后重试。\nParent device is lost";
    expect(localizePipelineMessage("en", message)).toBe(
      "The GPU device disconnected during Splat training. Connect the computer to power, close other GPU-heavy apps, set brush_app.exe to High performance in Windows Graphics settings, and try again.",
    );
    expect(localizePipelineMessage("zh-CN", message)).toBe(message);
  });

  it("switches immediately, localizes formatting, and persists the explicit choice", async () => {
    window.localStorage.setItem("ooo-splat-language", "zh-CN");
    await act(async () => root.render(<LanguageProvider><Harness /></LanguageProvider>));
    expect(container.textContent).toContain("创建新任务");
    expect(container.textContent).toContain("1 分 2 秒");

    const button = container.querySelector("button")!;
    await act(async () => button.dispatchEvent(new MouseEvent("click", { bubbles: true })));

    expect(container.textContent).toContain("Create New Task");
    expect(container.textContent).toContain("1m 2s");
    expect(window.localStorage.getItem("ooo-splat-language")).toBe("en");
    expect(document.documentElement.lang).toBe("en");
  });
});
it('translates only known application activity labels, counts and quiet suffixes', () => {
  for (const [label, english] of [
    ['正在检查可复用结果', 'Checking reusable results'],
    ['正在检查图片焦距信息', 'Checking image focal-length metadata'],
    ['正在恢复结果发布', 'Resuming result publication'],
    ['正在进行 AI 消除', 'Applying AI removal'],
    ['正在准备训练图片', 'Preparing training images'],
    ['正在保存生成检查点', 'Saving generation checkpoint'],
  ]) {
    expect(localizePipelineMessage('en', `${label}：2/10`)).toBe(`${english}: 2/10`);
    expect(localizePipelineMessage('en', `${label}：2/10。此步骤可能耗时较长，请耐心等待`))
      .toBe(`${english}: 2/10. This step may take a while. Please wait.`);
  }
  const raw = '[engine] 正在准备训练图片：2/10。此步骤可能耗时较长，请耐心等待';
  expect(localizePipelineMessage('en', raw)).toBe(raw);
  expect(localizePipelineMessage('en', '日志暂时无法更新，正在重新读取')).toBe('Logs could not be updated. Reading again.');
});

it('reuses the existing stage translations for engine quiet activity labels', () => {
  for (const [label, key] of [
    ['画面准备', 'stage.frames'], ['特征提取', 'stage.features'], ['图像匹配', 'stage.matching'],
    ['相机重建', 'stage.reconstruction'], ['Splat 训练', 'stage.training'], ['结果导出', 'stage.export'],
    ['正在处理', 'progress.processing'],
  ] as const) {
    expect(localizePipelineMessage('en', `${label}。此步骤可能耗时较长，请耐心等待`))
      .toBe(`${translate('en', key)}. This step may take a while. Please wait.`);
  }
  const raw = '[native] 相机重建。此步骤可能耗时较长，请耐心等待';
  expect(localizePipelineMessage('en', raw)).toBe(raw);
});
