/**
 * The frame half of the Desktop Pet plugin: a sprite-sheet character that mirrors what the person
 * is doing in CADRE, with the active session's mood available for messages and fallback scenes.
 *
 * The document runs in a `sandbox="allow-scripts"` iframe with an opaque origin and can fetch
 * nothing, so the sheet is inlined by the build (`assetsInlineLimit`) and the stylesheet is a
 * string here. Everything the pet knows arrives as a {@link PetState}; everything it does goes out
 * as one of the three `pet.*` methods in `contract.ts`.
 */
// eslint-disable-next-line @typescript-eslint/triple-slash-reference -- asset module declarations for this frame's own build; a `.d.ts` has no runtime module to import
/// <reference path="./assets.d.ts" />
import {
  CELL_H, CELL_W, PET_EXTENT, PET_HIDE, PET_MOVE, PET_STATE, POSE, SHEET_COLUMNS, SHEET_ROWS,
  type PetActivity, type PetExtent, type PetMood, type PetMove, type PetState, type Pose,
} from "./contract.js";
import sheetUrl from "./sprites.webp";
import { CadreBridge } from "@cadre/plugin-frame-runtime";

/** 264x256 source cells shown at 165x160 CSS px -- integers on both axes, so the art stays crisp. */
const SCALE = 0.625;
const W = CELL_W * SCALE;
const H = CELL_H * SCALE;
const POLL_MS = 1500;
const CALL_TIMEOUT_MS = 10_000;
const DRAG_THRESHOLD_PX = 4;
const DONE_MS = 5000;
const POKE_MS = 1800;
const POKE_WINDOW_MS = 4000;
const CROSS_POKES = 4;

type Motion = "bob" | "type" | "hop" | "breathe" | "still";
interface Scene { poses: readonly Pose[]; dwell: readonly [number, number]; motion: Motion }

/** The fallback scenes for older hosts that do not send user activity yet. */
const MOOD_SCENES: Record<PetMood, Scene> = {
  idle: { poses: [POSE.stand, POSE.stand, POSE.stand, POSE.read, POSE.ponder, POSE.window, POSE.snack, POSE.sweep, POSE.wave, POSE.smug, POSE.wink], dwell: [6000, 14000], motion: "bob" },
  working: { poses: [POSE.laptop, POSE.laptop, POSE.laptop, POSE.run, POSE.wobble], dwell: [4000, 9000], motion: "type" },
  thinking: { poses: [POSE.ponder, POSE.puzzled, POSE.read], dwell: [5000, 10000], motion: "bob" },
  waiting: { poses: [POSE.hopeful, POSE.puzzled], dwell: [3000, 6000], motion: "hop" },
  error: { poses: [POSE.cry, POSE.sulk, POSE.angry], dwell: [6000, 12000], motion: "still" },
  sleeping: { poses: [POSE.bedSleep, POSE.armchairNap], dwell: [30000, 60000], motion: "breathe" },
};
/** The primary scenes: the pet follows the person using CADRE, even when the agent is busy in the background. */
const ACTIVITY_SCENES: Record<PetActivity, Scene> = {
  idle: { poses: [POSE.bedSleep, POSE.armchairNap], dwell: [30000, 60000], motion: "breathe" },
  typing: { poses: [POSE.laptop, POSE.laptop, POSE.laptop, POSE.run, POSE.wobble], dwell: [4000, 9000], motion: "type" },
  viewing: { poses: [POSE.read, POSE.window, POSE.ponder, POSE.stand], dwell: [6000, 14000], motion: "bob" },
};
const isPetActivity = (value: unknown): value is PetActivity =>
  value === "idle" || value === "typing" || value === "viewing";
const DONE_POSES: readonly Pose[] = [POSE.confetti, POSE.thumbsUp, POSE.cheer, POSE.sunglasses];
const POKE_POSES: readonly Pose[] = [POSE.giggle, POSE.wink, POSE.wave];

const STYLE = `
:root { color-scheme: normal; }
html, body { margin: 0; background: transparent; overflow: hidden; width: 100%; height: 100%; }
.pet { position: absolute; left: 0; right: 0; bottom: 0; display: flex; flex-direction: column; align-items: center;
  font: 12px/1.35 system-ui, -apple-system, "Segoe UI", sans-serif; user-select: none; -webkit-user-select: none; }
.bubble { max-width: 180px; margin-bottom: 6px; padding: 5px 9px; border-radius: 10px; background: #fff; color: #1d1d1f;
  border: 1px solid rgba(0,0,0,.15); box-shadow: 0 2px 6px rgba(0,0,0,.12); text-align: center; overflow-wrap: anywhere; position: relative; }
.bubble::after { content: ""; position: absolute; left: 50%; bottom: -6px; width: 10px; height: 10px; background: inherit;
  border-right: 1px solid rgba(0,0,0,.15); border-bottom: 1px solid rgba(0,0,0,.15); transform: translateX(-50%) rotate(45deg); }
.pet.dark .bubble { background: #2a2a30; color: #f2f2f5; border-color: rgba(255,255,255,.18); }
.pet.dark .bubble::after { border-color: rgba(255,255,255,.18); }
.stage { position: relative; width: ${W}px; height: ${H}px; cursor: grab; touch-action: none; }
.stage.dragging { cursor: grabbing; }
.shadow { position: absolute; left: 50%; bottom: 2px; width: 90px; height: 14px; border-radius: 50%; background: rgba(0,0,0,.22);
  filter: blur(3px); transform: translateX(-50%); }
.sprite { position: absolute; inset: 0; background-image: url("${sheetUrl}"); background-repeat: no-repeat;
  background-size: ${SHEET_COLUMNS * W}px ${SHEET_ROWS * H}px; image-rendering: auto; transform-origin: 50% 100%; }
.sprite.bob { animation: bob 2.6s ease-in-out infinite; }
.sprite.type { animation: bob .7s ease-in-out infinite; }
.sprite.hop { animation: hop 1.1s ease-in-out infinite; }
.sprite.breathe { animation: breathe 3.4s ease-in-out infinite; }
@keyframes bob { 0%, 100% { transform: translateY(0); } 50% { transform: translateY(-2px); } }
@keyframes hop { 0%, 100% { transform: translateY(0); } 40% { transform: translateY(-5px); } }
@keyframes breathe { 0%, 100% { transform: scale(1); } 50% { transform: scale(1.02, 1.025); } }
.hide { position: absolute; top: 0; right: 0; width: 20px; height: 20px; border: 0; border-radius: 50%; background: rgba(0,0,0,.55);
  color: #fff; font: 14px/20px system-ui, sans-serif; cursor: pointer; opacity: 0; transition: opacity .15s; padding: 0; }
.pet:hover .hide, .hide:focus-visible { opacity: 1; }
`;

function pick<T>(items: readonly T[], not?: T): T {
  const pool = items.length > 1 ? items.filter((item) => item !== not) : items;
  return pool[Math.floor(Math.random() * pool.length)]!;
}

/** The pet: one DOM tree, one poll loop, one pose scheduler, and the drag/poke/hide gestures. */
class Pet {
  // The shared frame runtime: it accepts the app-level identity this widget is mounted with (no
  // machine, no session -- the pet follows the active chat through `pet.state`).
  private readonly bridge = new CadreBridge({ label: "Desktop Pet", callTimeoutMs: CALL_TIMEOUT_MS });
  private readonly widget: HTMLDivElement;
  private readonly bubble: HTMLDivElement;
  private readonly stage: HTMLDivElement;
  private readonly sprite: HTMLDivElement;
  private hideButton!: HTMLButtonElement;
  private mood: PetMood | undefined;
  private activity: PetActivity | undefined;
  private text = "";
  /** The last height told to the host, so a render that changed nothing sends nothing. */
  private reportedHeight = 0;
  private doneText = "";
  private pose: Pose = POSE.stand;
  private override: { pose: Pose; text: string; until: number } | undefined;
  private sceneTimer: ReturnType<typeof setTimeout> | undefined;
  private pollTimer: ReturnType<typeof setInterval> | undefined;
  private polling = false;
  private overrideTimer: ReturnType<typeof setTimeout> | undefined;
  private pokes: number[] = [];
  private disposed = false;

  constructor(root: HTMLElement) {
    const style = document.createElement("style");
    style.textContent = STYLE;
    document.head.appendChild(style);
    this.widget = document.createElement("div");
    this.widget.className = "pet";
    this.widget.dataset.testid = "desktop-pet";
    this.bubble = document.createElement("div");
    this.bubble.className = "bubble";
    this.bubble.hidden = true;
    this.stage = document.createElement("div");
    this.stage.className = "stage";
    const shadow = document.createElement("div");
    shadow.className = "shadow";
    this.sprite = document.createElement("div");
    this.sprite.className = "sprite";
    const hide = document.createElement("button");
    hide.type = "button";
    hide.className = "hide";
    // Relabelled from the host's own catalogue on the first `pet.state`; English until then.
    hide.setAttribute("aria-label", "Hide");
    hide.textContent = "×";
    hide.addEventListener("click", () => { void this.bridge.call(PET_HIDE).catch(() => undefined); });
    this.hideButton = hide;
    this.stage.append(shadow, this.sprite, hide);
    this.widget.append(this.bubble, this.stage);
    root.appendChild(this.widget);
    this.installGestures();
    this.show(POSE.stand);

    const probe = new Image();
    probe.onload = () => { this.widget.dataset.petReady = probe.naturalWidth > 0 ? "1" : "0"; };
    probe.onerror = () => { this.widget.dataset.petReady = "0"; };
    probe.src = sheetUrl;
  }

  async start(): Promise<void> {
    await this.bridge.connect();
    if (this.disposed) return;
    // The first `pet.state` may show a bubble, which `render` reports; this covers a first answer
    // that shows none, so the host learns the stage height either way.
    this.reportExtent();
    await this.poll();
    if (this.disposed) return;
    this.pollTimer = setInterval(() => { void this.poll(); }, POLL_MS);
  }

  dispose(): void {
    this.disposed = true;
    if (this.pollTimer !== undefined) clearInterval(this.pollTimer);
    if (this.sceneTimer !== undefined) clearTimeout(this.sceneTimer);
    if (this.overrideTimer !== undefined) clearTimeout(this.overrideTimer);
    this.bridge.dispose();
  }

  /** One `pet.state` in flight at a time: a slow answer is skipped over, never applied out of order. */
  private async poll(): Promise<void> {
    if (this.polling || this.disposed) return;
    this.polling = true;
    let state: PetState;
    try {
      state = (await this.bridge.call(PET_STATE)) as PetState;
    } catch (error) {
      // Host-observable, so a test (or a person with devtools) can see why the pet went quiet.
      if (!this.disposed) this.widget.dataset.petError = error instanceof Error ? error.message : String(error);
      return;
    } finally {
      this.polling = false;
    }
    if (this.disposed || !state || typeof state.mood !== "string" || !(state.mood in MOOD_SCENES)
      || (state.activity !== undefined && !isPetActivity(state.activity))) return;
    delete this.widget.dataset.petError;
    this.apply(state);
  }

  private apply(state: PetState): void {
    const previousMood = this.mood;
    const previousActivity = this.activity;
    const nextActivity = state.activity;
    this.text = typeof state.text === "string" ? state.text : "";
    this.doneText = typeof state.doneText === "string" ? state.doneText : "";
    this.widget.classList.toggle("dark", state.dark === true);
    if (typeof state.hideText === "string" && state.hideText.length > 0) this.hideButton.setAttribute("aria-label", state.hideText);
    if (state.mood !== previousMood || nextActivity !== previousActivity) {
      this.mood = state.mood;
      this.activity = nextActivity;
      this.widget.dataset.petMood = state.mood;
      if (nextActivity === undefined) delete this.widget.dataset.petActivity;
      else this.widget.dataset.petActivity = nextActivity;
      // A turn that just finished: celebrate before settling into idle.
      if ((previousMood === "working" || previousMood === "thinking") && state.mood === "idle" && nextActivity !== "idle") {
        this.override = { pose: pick(DONE_POSES), text: this.doneText, until: Date.now() + DONE_MS };
      }
      this.pose = this.scene().poses[0]!;
      this.schedule(0);
    }
    this.render();
  }

  /** Hold the current pose for `delay`, then pick another from the mood's scene. */
  private schedule(delay?: number): void {
    if (this.sceneTimer !== undefined) clearTimeout(this.sceneTimer);
    const scene = this.scene();
    const [min, max] = scene.dwell;
    const wait = delay ?? min + Math.random() * (max - min);
    this.sceneTimer = setTimeout(() => {
      if (this.disposed) return;
      if (delay !== undefined) {
        // The first tick after a mood change keeps the scene's opening pose; variety starts after it.
      } else {
        this.pose = pick(scene.poses, this.pose);
      }
      this.render();
      this.schedule();
    }, wait);
  }

  private scene(): Scene {
    return this.activity === undefined
      ? MOOD_SCENES[this.mood ?? "idle"]
      : ACTIVITY_SCENES[this.activity];
  }

  private render(): void {
    const now = Date.now();
    if (this.override && this.override.until <= now) this.override = undefined;
    const active = this.override;
    this.show(active ? active.pose : this.pose);
    const text = active ? active.text : this.text;
    this.bubble.textContent = text;
    this.bubble.hidden = text.length === 0;
    this.reportExtent();
    const scene = this.scene();
    this.sprite.className = `sprite ${active ? "still" : scene.motion}`;
    // One expiry timer, re-armed for whichever override is current, so a burst of renders cannot
    // fan out into a pile of callbacks and none outlives `dispose`.
    if (this.overrideTimer !== undefined) clearTimeout(this.overrideTimer);
    this.overrideTimer = active
      ? setTimeout(() => { this.overrideTimer = undefined; if (!this.disposed) this.render(); }, Math.max(0, active.until - now) + 10)
      : undefined;
  }

  /**
   * Tell the host how tall the pet is drawn right now -- see `PetExtent`. Measured, not computed
   * from the text, because the bubble wraps. Best-effort: a host that does not answer (an older
   * client) leaves the box at its full height, which is where it was before this existed.
   */
  private reportExtent(): void {
    const height = Math.ceil(this.widget.getBoundingClientRect().height);
    if (height === 0 || height === this.reportedHeight) return;
    const extent: PetExtent = { height };
    // Remembered only once the host took it: a call that failed (no port yet, a host that does not
    // know the method) leaves the next render free to try again with the same height.
    void this.bridge.call(PET_EXTENT, extent).then(() => { this.reportedHeight = height; }, () => undefined);
  }

  private show(pose: Pose): void {
    const col = pose % SHEET_COLUMNS;
    const row = Math.floor(pose / SHEET_COLUMNS);
    this.sprite.style.backgroundPosition = `${-col * W}px ${-row * H}px`;
    this.widget.dataset.petPose = String(pose);
  }

  private poke(): void {
    const now = Date.now();
    this.pokes = this.pokes.filter((at) => now - at < POKE_WINDOW_MS);
    this.pokes.push(now);
    const cross = this.pokes.length >= CROSS_POKES;
    if (cross) this.pokes = [];
    this.override = { pose: cross ? POSE.angry : pick(POKE_POSES), text: this.text, until: now + POKE_MS };
    this.render();
  }

  /** Drag moves the widget through the host (`pet.move`); a press that never moved is a poke. */
  private installGestures(): void {
    let pointer: number | undefined;
    let lastX = 0;
    let lastY = 0;
    let startX = 0;
    let startY = 0;
    let dragging = false;
    let queued: PetMove = { dx: 0, dy: 0 };
    let inFlight = false;
    /** The host accepts at most this much per call; a fast drag during a slow answer is sent in steps. */
    const MAX_STEP = 400;
    const clampStep = (value: number) => Math.max(-MAX_STEP, Math.min(MAX_STEP, value));
    const flush = () => {
      if (inFlight || (queued.dx === 0 && queued.dy === 0)) return;
      const move = { dx: clampStep(queued.dx), dy: clampStep(queued.dy) };
      queued = { dx: queued.dx - move.dx, dy: queued.dy - move.dy };
      inFlight = true;
      void this.bridge.call(PET_MOVE, move).catch(() => undefined).finally(() => {
        inFlight = false;
        flush();
      });
    };
    this.stage.addEventListener("pointerdown", (event) => {
      if (event.button !== 0 || (event.target as HTMLElement).classList.contains("hide")) return;
      pointer = event.pointerId;
      lastX = startX = event.screenX;
      lastY = startY = event.screenY;
      dragging = false;
      this.stage.setPointerCapture(pointer);
    });
    this.stage.addEventListener("pointermove", (event) => {
      if (event.pointerId !== pointer) return;
      if (!dragging && Math.hypot(event.screenX - startX, event.screenY - startY) < DRAG_THRESHOLD_PX) return;
      dragging = true;
      this.stage.classList.add("dragging");
      // Screen coordinates, not client ones: the host moves this very frame under the pointer, so
      // client deltas would cancel themselves out. Screen deltas are the pointer's real motion.
      queued = { dx: queued.dx + event.screenX - lastX, dy: queued.dy + event.screenY - lastY };
      lastX = event.screenX;
      lastY = event.screenY;
      flush();
    });
    const release = (event: PointerEvent) => {
      if (event.pointerId !== pointer) return;
      pointer = undefined;
      this.stage.classList.remove("dragging");
      if (dragging) flush();
      else if (event.type === "pointerup") this.poke();
      dragging = false;
    };
    this.stage.addEventListener("pointerup", release);
    this.stage.addEventListener("pointercancel", release);
    this.stage.addEventListener("lostpointercapture", release);
  }
}

/** Mount the pet into `root` and connect it to the host. Returns a disposer. */
export function mountDesktopPet(root: HTMLElement): () => void {
  const pet = new Pet(root);
  void pet.start();
  return () => pet.dispose();
}
