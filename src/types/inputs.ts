import type { FramePlan, ImageSequenceInfo, ImageMatchingStrategy, ProjectionDetection, ReshootCameraRelation, VideoInfo, VideoProjection } from './pipeline';
export type InputSource = {
    kind: 'video' | 'imageFolder';
    path: string;
} | {
    kind: 'images';
    paths: string[];
};
/** Fixed-point source coordinates in ten-thousandths; never viewport pixels. */
export type MaskPoint = [number, number];
export interface MaskStroke {
    frame: number;
    keep: boolean;
    radius: number;
    points: MaskPoint[];
}
export interface MaskTarget {
    target: string | null;
    inverted?: boolean;
    automatic?: boolean;
    panorama?: boolean;
    shadows?: boolean;
    positive: MaskPoint[];
    negative: MaskPoint[];
    bounds: [number, number, number, number] | null;
}
export interface MaskRecipe extends MaskTarget {
    version: 1;
    overrides?: Array<MaskTarget & { frame: number }>;
    strokes: MaskStroke[];
}
export type CustomMaskSource =
    | { kind: 'sourceAlpha' }
    | { kind: 'external'; source: InputSource; identity?: string | null };
export type MaskSource =
    | CustomMaskSource
    | { kind: 'ai'; recipe: MaskRecipe }
    | { kind: 'combined'; recipe: MaskRecipe; custom: CustomMaskSource };
/** An absent record retains the previous source-alpha interpretation. */
export interface MaterialMasks {
    background: MaskSource | null;
    foreground: MaskSource | null;
}
export type MaskRole = keyof MaterialMasks;
export interface MaterialInput {
    id: string;
    source: InputSource;
    masks?: MaterialMasks | null;
    identity?: string | null;
    projection: VideoProjection;
    imageMatchingStrategy: ImageMatchingStrategy;
    cameraRelation?: ReshootCameraRelation;
    confirmedSmallImages?: boolean;
    confirmedImageOrder?: boolean;
    /** Version 5+ video sampling: frames removed per second. Null uses the quality default. */
    frameRemovalFps?: number | null;
}
export interface ColmapInput {
    model: string;
    images: string;
    masks?: MaterialMasks | null;
    database?: string | null;
    identity?: string | null;
}
export interface ColmapModelCandidate {
    model: string;
    imageCandidates: string[];
}
export interface ColmapDiscovery {
    models: ColmapModelCandidate[];
    database?: string | null;
    selectedModel?: string | null;
}
export type GenerationPathSelection = {
    kind: 'materials';
    items: MaterialInput[];
} | {
    kind: 'colmap';
    input: ColmapInput;
} | {
    kind: 'colmapDiscovery';
    discovery: ColmapDiscovery;
};
export type GenerationInputs = {
    mode: 'materials';
    items: MaterialInput[];
} | {
    mode: 'colmap';
    input: ColmapInput;
};
export interface FrameSamplingRange {
    minimumTargetFps: number;
    maximumTargetFps: number;
    minimum: FramePlan;
    maximum: FramePlan;
}
export interface MaterialAnalysis {
    maskFrames?: number[];
    id: string;
    identity: string;
    masks?: MaterialMasks | null;
    legacyIdentity?:string|null;
    video: VideoInfo | null;
    imageSequence: ImageSequenceInfo | null;
    dimensions?: [
        number,
        number
    ][];
    projectionDetection: ProjectionDetection;
    plan: FramePlan | null;
    frameSamplingRange?: FrameSamplingRange | null;
    gpsDetected?: boolean;
    gpsFallback?: boolean;
}
/** Local summary only. Coordinates and geographic origins never enter the UI. */
export interface GpsAssistanceSummary {
    detectedSourceIds: string[];
    status: 'detected' | 'enabled' | 'fallback' | 'unavailable';
}
export interface ColmapInspection {
    identity: string;
    imageCount: number;
    points: number;
    cameraCount: number;
    hasErp: boolean;
    reshootEligible: boolean;
    sourceHasAlpha?: boolean | null;
    masks?: MaterialMasks | null;
}
export interface InputsInspection {
    maskFrames?: Record<string,number[]>;
    materials: MaterialAnalysis[];
    colmap: ColmapInspection | null;
    errors: Record<string, string>;
}
export interface SavedInputs {
    maskAwareGeometry?: boolean;
    gpsAssistance?: GpsAssistanceSummary | null;
    request: GenerationInputs;
    sources: Array<{
        id: string;
        identity: string;
        projection: VideoProjection;
        names: string[];
        video: VideoInfo | null;
        imageSequence?: ImageSequenceInfo | null;
        dimensions?: [
            number,
            number
        ][];
        frames?: {
            retentionRatio: number;
            samplingFps: number;
            estimatedFrames: number;
            initialExtractedFrames?: number;
            extractedFrames?: number | null;
            minimumFrameOverrideApplied?: boolean;
        } | null;
        adopted: number;
    }>;
    importedReconstruction: boolean;
    unused: string[];
    sourceAdoption?: Array<{
        sourceId: string;
        plannedFrames: number;
        preparedFrames: number;
        registeredFrames: number;
        adopted: boolean;
        omittedReason?: string | null;
    }>;
}
export const sourcePath = (source: InputSource) => source.kind === 'images' ? source.paths[0] ?? '' : source.path;
