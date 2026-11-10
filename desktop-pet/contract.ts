/**
 * The Desktop Pet plugin's contract with the CADRE client: what the host answers over the bridge
 * and which sprite cell each pose lives in. Shared by the frame (`browser.ts`) and the host
 * (`packages/client/src/plugins/desktopPetBridge.ts`) so neither can drift from the other.
 *
 * Nothing here reaches the daemon: the pet reads the active session's *client-side* state, so its
 * bridge methods are answered in the page and `plugin.call` is never sent for it.
 */

export const DESKTOP_PET_PLUGIN_ID = "cadre.desktop-pet";
export const DESKTOP_PET_WIDGET_CONTRIBUTION = "cadre.desktop-pet.widget";

/** The frame asks these; every one is a read of local UI state, so none requires write access. */
export const PET_STATE = "pet.state";
export const PET_MOVE = "pet.move";
export const PET_HIDE = "pet.hide";
export const PET_EXTENT = "pet.extent";

/**
 * How tall the pet is right now, in CSS pixels: the stage, plus the speech bubble while one is up.
 *
 * Sent so the host can size its box to what is actually drawn. The frame is opaque to the page's
 * hit-testing -- a click anywhere in its box lands in the frame, drawn or not -- so a box the size
 * of the *largest* possible pet would swallow clicks on the transcript above the sprite whenever no
 * bubble is showing, which is most of the time.
 */
export interface PetExtent {
  height: number;
}

/** What the agent behind the active session is doing, as far as the pet cares. */
export type PetMood = "sleeping" | "idle" | "working" | "thinking" | "waiting" | "error";

/** What the person using CADRE is doing in the host page. */
export type PetActivity = "idle" | "typing" | "viewing";

export interface PetState {
  mood: PetMood;
  /** The user's current page activity, which selects the pet's main sprite scene. */
  activity?: PetActivity;
  /** The speech bubble for `mood`; empty hides the bubble. Already localised by the host. */
  text: string;
  /** Said once when a turn finishes, then the pet goes back to `idle`. */
  doneText: string;
  /** The hide button's accessible name, localised by the host. */
  hideText: string;
  /** The host's theme, so the bubble matches the page around it. */
  dark: boolean;
}

/** How far the pet should move, in CSS pixels of the host page. Sent while a drag is in progress. */
export interface PetMove {
  dx: number;
  dy: number;
}

/** The sprite sheet: 6 columns x 4 rows, every cell {@link CELL_W} x {@link CELL_H} source pixels. */
export const SHEET_COLUMNS = 6;
export const SHEET_ROWS = 4;
export const CELL_W = 264;
export const CELL_H = 256;

/** Cell indices, row-major, named after what the artwork shows. */
export const POSE = {
  stand: 0, puzzled: 1, giggle: 2, wink: 3, wave: 4, smug: 5,
  run: 6, laptop: 7, read: 8, armchairNap: 9, sweep: 10, sunglasses: 11,
  wobble: 12, thumbsUp: 13, cry: 14, angry: 15, snack: 16, confetti: 17,
  bedSleep: 18, cheer: 19, sulk: 20, ponder: 21, hopeful: 22, window: 23,
} as const;
export type Pose = (typeof POSE)[keyof typeof POSE];
