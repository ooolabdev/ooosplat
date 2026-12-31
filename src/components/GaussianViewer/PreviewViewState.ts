import { PROJECTION_ORTHOGRAPHIC, PROJECTION_PERSPECTIVE, type BoundingBox } from "playcanvas";
import type { GaussianPreviewDescriptor } from "../../types/pipeline";
import type { ReferenceView, ViewerCameraState, ViewerControls } from "./ViewerControls";

/** History retains its camera across renderer retries, without sharing the current product's saved view. */
export class PreviewViewSession {
  presented = false;
  lastView: ViewerCameraState | null = null;
  private readonly projectId: string | null;

  constructor(descriptor: Pick<GaussianPreviewDescriptor, "projectId" | "historyArtifactId">) {
    this.projectId = descriptor.historyArtifactId == null ? descriptor.projectId : null;
  }

  readSaved() {
    return this.projectId === null ? null : readPreviewView(this.projectId);
  }

  remember(view: ViewerCameraState) {
    this.lastView = view;
    return this.projectId !== null && savePreviewView(this.projectId, view);
  }
}

export function applyOpeningPreviewView(
  controls: Pick<ViewerControls, "initializeReferenceView" | "restore">,
  session: Pick<PreviewViewSession, "presented" | "lastView">,
  reference: ReferenceView | null,
  bounds: BoundingBox | null,
  saved: ViewerCameraState | null,
) {
  if (!session.presented && reference && bounds) {
    controls.initializeReferenceView(reference, bounds);
  } else {
    // Imported/no-reference projects keep the existing saved/fit fallback.
    // Recreating a renderer within an open preview must not reset manual views.
    const previous = session.lastView ?? saved;
    if (previous) controls.restore(previous);
  }
}

const keyFor = (projectId: string) => `ooo-splat-preview-view-v1:${projectId}`;

function validState(value: unknown): value is ViewerCameraState {
  if (!value || typeof value !== "object") return false;
  const state = value as ViewerCameraState;
  return Array.isArray(state.target) && state.target.length === 3 && state.target.every(Number.isFinite)
    && [state.yaw, state.pitch, state.distance, state.horizontalFrameOffset, state.orthoHeight].every(Number.isFinite)
    && state.distance > 0 && state.orthoHeight > 0
    && Math.abs(state.pitch) <= 90
    && (state.roll === undefined || Number.isFinite(state.roll))
    && (state.fov === undefined || (Number.isFinite(state.fov) && state.fov > 0 && state.fov < 180))
    && (state.projectionScaleX === undefined || (Number.isFinite(state.projectionScaleX) && state.projectionScaleX > 0))
    && (state.projectionOffset === undefined || (Array.isArray(state.projectionOffset) && state.projectionOffset.length === 2 && state.projectionOffset.every(Number.isFinite)))
    && (state.projection === PROJECTION_PERSPECTIVE || state.projection === PROJECTION_ORTHOGRAPHIC)
    && (state.orthographicView === null || ["side", "front", "top"].includes(state.orthographicView))
    && (state.orthographicView === null || state.projection === PROJECTION_ORTHOGRAPHIC);
}

export function readPreviewView(projectId: string): ViewerCameraState | null {
  try {
    const record = JSON.parse(localStorage.getItem(keyFor(projectId)) ?? "null") as { version?: number; state?: unknown } | null;
    return record?.version === 1 && validState(record.state) ? record.state : null;
  } catch { return null; }
}

export function savePreviewView(projectId: string, state: ViewerCameraState) {
  if (!validState(state)) return false;
  try { localStorage.setItem(keyFor(projectId), JSON.stringify({ version: 1, state })); return true; }
  catch { return false; /* Camera interaction remains available if storage is full or disabled. */ }
}
