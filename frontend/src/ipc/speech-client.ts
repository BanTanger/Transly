/**
 * Typed speech client (T33): the recording surface (audio capture start/stop,
 * explicit save and the merged desktop state) and the subtitle-bar session.
 *
 * `desktop_get_state`, `desktop_start_capture`, `desktop_stop_capture` and
 * `retain_recording` are business commands answered with the §2.9 envelope;
 * `speech_bar_open` / `speech_bar_close` are transport primitives with their
 * own Tauri commands. One unwrap path serves both.
 */

import type { IpcTransport } from "./subscription";
import { parseResult, unwrap } from "./envelope";
import type { RegisteredCommand } from "./command-routes.generated";

export type AudioSourceKind = "system_audio" | "microphone";

export interface AudioDevice {
  readonly id: string;
  readonly label: string;
}

export interface RecordingState {
  readonly capture_id: string;
  readonly state: string;
  readonly started_at: string;
}

export interface DisplayInfo {
  readonly id: number;
  readonly bounds: BarRegion;
  readonly scale: number;
  readonly primary: boolean;
}

export interface SpeechDesktopState {
  readonly audio_devices: {
    readonly system_audio: readonly AudioDevice[];
    readonly microphone: readonly AudioDevice[];
  };
  readonly recording: RecordingState | null;
  readonly displays: readonly DisplayInfo[];
}

export interface StartCaptureResult {
  readonly capture_id: string;
  readonly source: AudioSourceKind;
  readonly device_id: string | null;
  readonly state: string;
  readonly started_at: string;
}

export interface StopCaptureResult {
  readonly capture_id: string;
  readonly job_id?: string;
  readonly document_id?: string;
  readonly asset_id?: string;
  readonly duration_ms?: number;
  readonly outcome?: string;
  readonly reason?: string;
  readonly code?: string | null;
}

export interface RetainResult {
  readonly asset_id: string;
  readonly retention: string;
}

export interface BarRegion {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

export interface BarGeometryArgs {
  readonly width?: number;
  readonly height?: number;
  readonly position?: { readonly x: number; readonly y: number };
}

export interface BarState {
  readonly session_active: boolean;
  readonly cue_count: number;
  readonly clock_ms: number;
  readonly playing: boolean;
  readonly current: string | null;
  readonly calibration: {
    readonly enabled: boolean;
    readonly display_id: number;
    readonly rect: BarRegion;
  } | null;
  readonly status: "aligned" | "time_only" | "mismatch";
}

export interface SpeechClient {
  /** The merged desktop state: capturable audio devices plus active recording. */
  state(): Promise<SpeechDesktopState>;
  startCapture(source: AudioSourceKind, deviceId?: string): Promise<StartCaptureResult>;
  stopCapture(captureId: string): Promise<StopCaptureResult>;
  retainRecording(assetId: string): Promise<RetainResult>;
  /** Open the native `.srt` picker and install the chosen file. */
  pickSrt(): Promise<BarState | null>;
  /** Install one SRT already chosen by a drag-drop. */
  importSrtFile(path: string): Promise<BarState>;
  importDocument(documentId: string): Promise<BarState>;
  barPlay(): Promise<BarState>;
  barPause(): Promise<BarState>;
  barToggle(): Promise<BarState>;
  barNudge(deltaMs: 500 | -500): Promise<BarState>;
  barSeek(positionMs: number): Promise<BarState>;
  setCalibration(enabled: boolean, displayId?: number, rect?: BarRegion): Promise<BarState>;
  barSample(): Promise<BarState>;
  barState(): Promise<BarState>;
  /** Transport primitives: create/destroy the bar window. `documentId` is the
   * result document the caller has open; a fresh bar mounts it on first paint. */
  barOpen(documentId?: string): Promise<void>;
  /** Take the document a fresh bar should mount, once; null when none is queued. */
  barTakeMount(): Promise<string | null>;
  barClose(): Promise<void>;
  /** Open/close the full-screen region picker overlay. */
  barOpenRegion(screenshot?: boolean): Promise<void>;
  barCloseRegion(): Promise<void>;
  /** Apply bar geometry (content height, width, position) without a reopen. */
  barApplyGeometry(args: BarGeometryArgs): Promise<void>;
  /** Resize the bar by an incremental pointer delta on one edge/corner. */
  barResizeDrag(edge: string, dx: number, dy: number): Promise<void>;
  /** Persist the bar's resting geometry. `edge` is the resize grip that ended
   * (if any); only a vertical edge persists the live height as the user's
   * chosen height, so a drag or a width-only resize keeps hugging the content. */
  barSavePosition(edge?: string): Promise<void>;
}

async function read<T>(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Record<string, unknown>,
): Promise<T> {
  return unwrap(parseResult<T>(await transport.invoke(command, args)));
}

export function createSpeechClient(transport: IpcTransport): SpeechClient {
  return {
    state: () => read<SpeechDesktopState>(transport, "desktop_get_state", {}),
    startCapture: (source, deviceId) =>
      read<StartCaptureResult>(transport, "desktop_start_capture", {
        kind: source,
        options: deviceId === undefined ? {} : { device_id: deviceId },
      }),
    stopCapture: (captureId) =>
      read<StopCaptureResult>(transport, "desktop_stop_capture", { capture_id: captureId }),
    retainRecording: (assetId) =>
      read<RetainResult>(transport, "retain_recording", { asset_id: assetId }),
    pickSrt: () => read<BarState | null>(transport, "speech_bar_pick_srt", {}),
    importSrtFile: (path) =>
      read<BarState>(transport, "speech_bar_import_srt_file", { path }),
    importDocument: (documentId) =>
      read<BarState>(transport, "speech_bar_mount_document", { document_id: documentId }),
    barPlay: () => read<BarState>(transport, "speech_bar_play", {}),
    barPause: () => read<BarState>(transport, "speech_bar_pause", {}),
    barToggle: () => read<BarState>(transport, "speech_bar_toggle", {}),
    barNudge: (deltaMs) => read<BarState>(transport, "speech_bar_nudge", { delta_ms: deltaMs }),
    barSeek: (positionMs) =>
      read<BarState>(transport, "speech_bar_seek", { position_ms: positionMs }),
    setCalibration: (enabled, displayId, rect) =>
      read<BarState>(transport, "speech_bar_set_calibration", {
        enabled,
        display_id: displayId,
        rect,
      }),
    barSample: () => read<BarState>(transport, "speech_bar_sample", {}),
    barState: () => read<BarState>(transport, "speech_bar_get_state", {}),
    barOpen: (documentId) =>
      read<void>(transport, "speech_bar_open", { document_id: documentId ?? null }),
    barTakeMount: () =>
      read<{ document_id: string | null }>(transport, "speech_bar_take_mount", {}).then(
        (result) => result.document_id,
      ),
    barClose: () => read<void>(transport, "speech_bar_close", {}),
    barOpenRegion: (screenshot) =>
      read<void>(transport, "speech_bar_open_region", screenshot ? { screenshot: true } : {}),
    barCloseRegion: () => read<void>(transport, "speech_bar_close_region", {}),
    barApplyGeometry: (args) =>
      read<void>(transport, "speech_bar_resize", {
        width: args.width,
        height: args.height,
        position: args.position,
      }),
    barResizeDrag: (edge, dx, dy) =>
      read<void>(transport, "speech_bar_resize_drag", { edge, dx, dy }),
    barSavePosition: (edge) =>
      read<void>(transport, "speech_bar_save_position", edge ? { edge } : {}),
  };
}
