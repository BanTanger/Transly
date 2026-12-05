/**
 * The speech feature (T33): the recording surface and the subtitle-bar view.
 *
 * One directory owns both surfaces. In the `speech-bar` window it mounts the
 * bar view; in the launcher it mounts the recording view. The feature never
 * imports another feature: the host injects the speech client into the widened
 * mount context.
 */

import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import type { SpeechClient } from "../../ipc/speech-client";
import { mountBarView } from "./bar-view";
import { mountRecordingView } from "./recording-view";
import { mountRegionPickerView } from "./region-picker-view";
import "./speech.css";

export interface SpeechMountContext extends MountContext {
  readonly speech: SpeechClient;
}

const SPEECH_BAR_LABEL = "speech-bar";
const REGION_PICKER_LABEL = "speech-bar-region";

const speech: FeatureMount = {
  id: "speech",
  version: 1,
  mount(context: MountContext): Unmount {
    const widened = context as SpeechMountContext;
    if (widened.speech === undefined) {
      throw new Error("speech mount requires the speech client");
    }
    if (widened.windowLabel === SPEECH_BAR_LABEL) {
      return mountBarView(widened);
    }
    if (widened.windowLabel === REGION_PICKER_LABEL) {
      return mountRegionPickerView(widened);
    }
    return mountRecordingView(widened);
  },
};

export default speech;
