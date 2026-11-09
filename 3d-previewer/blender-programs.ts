type Bridge = { connect?(): Promise<void>; call(method: string, params?: unknown): Promise<unknown> };
type Program = { executable: string; source: string; version?: string; available?: boolean; changed?: boolean };
type Discovery = { selected: Program | null; revision: string | null; candidates: Program[] };
const DEFAULT = "/Applications/Blender.app/Contents/MacOS/Blender";
function unwrap(raw: unknown): Discovery {
  const reply = raw as { ok?: boolean; value?: Discovery; error?: { message?: string } };
  if (!reply?.ok) throw new Error(reply?.error?.message ?? "Blender discovery is unavailable.");
  const value = reply.value;
  if (!value || !Array.isArray(value.candidates) || value.candidates.length > 8
    || !(value.revision === null || (typeof value.revision === "string" && /^[a-f0-9]{64}$/.test(value.revision)))
    || !(value.selected === null || (typeof value.selected?.executable === "string" && value.selected.executable.length < 4096))
    || value.candidates.some(row => typeof row?.executable !== "string" || row.executable.length >= 4096)) {
    throw new Error("Remembered Blender choices need a newer compatible daemon. Manual path entry is available.");
  }
  return value;
}
/** Stable controls: discovery never executes a candidate; each mutation has its own host prompt. */
export class BlenderPrograms {
  readonly host = document.createElement("details");
  readonly initialized: Promise<void>;
  ready = false;
  busy = false;
  path = DEFAULT;
  private hasSelection = false;
  private revision: string | null | undefined;
  private generation = 0;
  private edited = false;
  private disposed = false;
  private blocked = false;
  private candidates: Program[] = [];
  private readonly input = document.createElement("input");
  private readonly status = document.createElement("p");
  private readonly choices = document.createElement("div");
  private readonly find = document.createElement("button");
  private readonly remember = document.createElement("button");
  private readonly reset = document.createElement("button");
  constructor(private readonly bridge: Bridge, private readonly changed: () => void) {
    const title = document.createElement("summary"); title.textContent = "Blender program";
    const notice = document.createElement("small"); notice.textContent = "Finding a path does not run it. Check and remember needs confirmation and runs with your OS access.";
    this.input.value = this.path; this.input.setAttribute("aria-label", "Remembered Blender executable path");
    this.input.addEventListener("input", () => this.setPath(this.input.value));
    this.status.setAttribute("role", "status");
    for (const [button, label, run] of [
      [this.find, "Find installed Blender", () => this.discover()],
      [this.remember, "Check and remember Blender", () => this.mutate("blender.program.select")],
      [this.reset, "Forget remembered Blender", () => this.mutate("blender.program.reset")],
    ] as const) {
      button.type = "button"; button.textContent = label;
      button.addEventListener("click", () => { if (!this.blocked && !this.busy && this.ready) void run(); });
    }
    this.host.append(title, notice, this.input, this.find, this.choices, this.remember, this.reset, this.status);
    this.refreshDisabled();
    this.initialized = this.initialize();
  }
  private async initialize() {
    try {
      if (this.bridge.connect) await this.bridge.connect();
    } catch (error) {
      if (!this.disposed) {
        this.status.textContent = error instanceof Error ? error.message : "Blender choice connection is unavailable.";
        this.ready = true; this.refreshDisabled(); this.changed();
      }
      return;
    }
    if (!this.disposed) await this.discover();
  }
  setPath(path: string) {
    if (this.disposed || this.busy) return;
    ++this.generation; this.edited = true; this.path = path; this.input.value = path; this.changed();
  }
  setBlocked(blocked: boolean) { this.blocked = blocked; this.refreshDisabled(); }
  dispose() { this.disposed = true; ++this.generation; this.host.remove(); }
  private refreshDisabled() {
    this.input.disabled = this.busy || this.blocked;
    this.find.disabled = !this.ready || this.busy || this.blocked;
    this.remember.disabled = !this.ready || this.busy || this.blocked || this.revision === undefined;
    this.reset.disabled = this.remember.disabled || !this.hasSelection;
    for (const button of this.choices.querySelectorAll("button")) button.disabled = this.busy || this.blocked;
  }
  private apply(value: Discovery, acceptPath: boolean) {
    this.hasSelection = value.selected !== null;
    this.revision = value.revision; this.candidates = value.candidates;
    if (acceptPath) { this.path = value.selected?.executable ?? DEFAULT; this.input.value = this.path; }
    this.status.textContent = value.selected
      ? `Remembered: ${value.selected.executable} · ${value.selected.version ?? "version unknown"}${value.selected.available === false ? " · missing; choose another path explicitly" : value.selected.changed ? " · executable changed since check; check again explicitly" : " · rechecked before every job"}`
      : "No remembered Blender. Choose a discovered path or enter one, then check it explicitly.";
    this.choices.replaceChildren();
    for (const candidate of this.candidates) {
      const row = document.createElement("p"), path = document.createElement("code"), use = document.createElement("button");
      path.textContent = `${candidate.source}: ${candidate.executable}`;
      use.type = "button"; use.textContent = "Use this Blender path";
      use.addEventListener("click", () => { if (!this.blocked && !this.busy) this.setPath(candidate.executable); });
      row.append(path, use); this.choices.append(row);
    }
  }
  private async discover() {
    const generation = this.generation;
    // Initial metadata reading leaves manual typing usable. Later explicit refreshes serialize.
    if (this.ready) { this.busy = true; this.changed(); }
    this.refreshDisabled();
    try {
      const value = unwrap(await this.bridge.call("blender.program.discover", {}));
      if (!this.disposed) this.apply(value, !this.edited && generation === this.generation);
    } catch (error) {
      if (!this.disposed) this.status.textContent = error instanceof Error ? error.message : "Blender choice metadata is unavailable.";
    } finally {
      if (!this.disposed) { this.ready = true; this.busy = false; this.refreshDisabled(); this.changed(); }
    }
  }
  private async mutate(method: "blender.program.select" | "blender.program.reset") {
    if (this.revision === undefined) return;
    const generation = ++this.generation;
    const params = { expectedChoice: this.revision, ...(method === "blender.program.select" ? { executable: this.path } : {}) };
    this.busy = true; this.refreshDisabled(); this.changed();
    try {
      const value = unwrap(await this.bridge.call(method, params));
      if (!this.disposed && generation === this.generation) { this.apply(value, true); this.edited = false; }
    } catch (error) {
      if (!this.disposed) this.status.textContent = error instanceof Error ? error.message : "Blender choice was not changed. Find Blender again.";
    } finally {
      if (!this.disposed) { this.busy = false; this.refreshDisabled(); this.changed(); }
    }
  }
}
