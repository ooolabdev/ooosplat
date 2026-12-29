import {
  Application, Asset, Color, Entity, GAMMA_SRGB, RESOLUTION_FIXED, TONEMAP_LINEAR, Vec3,
  type CameraComponent, type GSplatResource,
} from "playcanvas";
import { PLY_TO_ENGINE_ROTATION } from "../components/GaussianViewer/CoordinateSystem";
import { configurePreviewRenderer } from "../components/GaussianViewer/PreviewBackend";
import { PreviewSortCoordinator } from "../components/GaussianViewer/PreviewSortCoordinator";
import { createSplatRangeSource } from "../components/GaussianViewer/SplatRangeSource";
import type { RenderInput, RenderOutput } from "./desktopRender";

let active: string | undefined;
let pending: { offset: number; receive: (data: ArrayBuffer) => void } | undefined;
const send = (message: RenderOutput, transfer: Transferable[] = []) => self.postMessage(message, { transfer });

async function sortedFrame(app: Application, camera: CameraComponent) {
  const sorting = new PreviewSortCoordinator(app);
  const stop = new AbortController();
  let timer: ReturnType<typeof setInterval> | undefined;
  try {
    const sorted = sorting.waitForFrame(camera, stop.signal, "Desktop view sorting timed out", 30_000);
    // A minimized WebView may suspend RAF. Drive just this isolated scene until
    // the preview's sorter has actually applied the requested camera order.
    const frames = new Promise<never>((_, reject) => {
      const draw = () => {
        try {
          if (app.graphicsDevice.contextLost) throw new Error("Desktop render context lost");
          app.update(0);
          app.fire("framerender");
          app.render();
          app.fire("frameend");
        } catch (error) { reject(error); }
      };
      timer = setInterval(draw, 32);
      draw();
    });
    await Promise.race([sorted, frames]);
  } finally {
    if (timer !== undefined) clearInterval(timer);
    stop.abort();
    sorting.destroy();
  }
}

async function render({ info, view }: Extract<RenderInput, { type: "start" }>) {
  const { exportId, fileSize, splatCount } = info;
  const canvas = new OffscreenCanvas(view.width, view.height);
  const app = new Application(canvas, {
    graphicsDeviceOptions: { alpha: false, antialias: false, preserveDrawingBuffer: true, powerPreference: "high-performance" },
  });
  const name = "edited-view.ply";
  const source = createSplatRangeSource(name, fileSize, async (_url, init) => {
    const range = /^bytes=(\d+)-(\d+)$/.exec(new Headers(init?.headers).get("Range") ?? "");
    if (!range || pending) throw new Error("Invalid edited PLY read");
    const offset = Number(range[1]), end = Number(range[2]);
    const bytes = await new Promise<ArrayBuffer>(receive => {
      pending = { offset, receive };
      send({ type: "read", exportId, offset, length: end - offset + 1 });
    });
    return new Response(bytes, {
      status: 206, headers: { "Content-Range": `bytes ${offset}-${end}/${fileSize}` },
    });
  });
  try {
    if (Math.max(view.width, view.height, Math.ceil(Math.sqrt(splatCount))) > app.graphicsDevice.maxTextureSize) {
      throw new Error("Model or PNG dimensions exceed the device texture limit");
    }
    app.setCanvasResolution(RESOLUTION_FIXED, view.width, view.height);
    app.scene.gsplatCentersEnabled = true;
    app.scene.gsplat.colorUpdateAngle = 0;
    configurePreviewRenderer(app);
    // PlayCanvas 2.21's PLY parser consumes a streaming Response here, despite
    // the generic Asset type declaring only ArrayBuffer for file contents.
    const asset = new Asset(name, "gsplat", {
      url: name, filename: name, size: fileSize, contents: source.response as unknown as ArrayBuffer,
    }, { reorder: false });
    app.assets.add(asset);
    await new Promise<void>((resolve, reject) => {
      asset.once("load", () => resolve());
      asset.once("error", reject);
      app.assets.load(asset);
    });
    if ((asset.resource as GSplatResource).numSplats !== splatCount) {
      throw new Error("Edited PLY count changed while rendering");
    }
    const model = new Entity("Edited Gaussian model", app);
    // Saved transform/crop/deletions are already baked into EditedPlyView.
    model.setLocalEulerAngles(...PLY_TO_ENGINE_ROTATION);
    model.addComponent("gsplat", { asset, unified: true });
    app.root.addChild(model);
    const camera = new Entity("Desktop inspection camera", app);
    camera.addComponent("camera", {
      clearColor: new Color(14 / 255, 17 / 255, 23 / 255), fov: view.fov, horizontalFov: false,
      nearClip: 0.01, farClip: 1_000_000, gammaCorrection: GAMMA_SRGB, toneMapping: TONEMAP_LINEAR,
    });
    app.root.addChild(camera);
    camera.setPosition(...view.eye);
    camera.lookAt(new Vec3(...view.target), new Vec3(...view.up));
    await sortedFrame(app, camera.camera!);
    const png = await canvas.convertToBlob({ type: "image/png" });
    return await png.arrayBuffer();
  } finally {
    source.abort();
    app.destroy();
  }
}

self.onmessage = ({ data }: MessageEvent<RenderInput>) => {
  if (data.type === "chunk") {
    if (data.exportId === active && pending?.offset === data.offset) {
      const request = pending;
      pending = undefined;
      request.receive(data.bytes);
    }
  } else if (!active) {
    const exportId = active = data.info.exportId;
    void render(data).then(png => send({ type: "done", exportId, png }, [png]))
      .catch(error => send({ type: "error", exportId, message: String(error) }));
  }
};
