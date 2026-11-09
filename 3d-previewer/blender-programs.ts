type Bridge = { connect?(): Promise<void>; call(method: string, params?: unknown, options?: { timeoutMs?: number }): Promise<unknown> };
type Program = { executable: string; source: string; version?: string; available?: boolean; changed?: boolean };
type Discovery = { selected: Program | null; revision: string | null; candidates: Program[]; privateInstallWarning?: string | null };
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
  private pickerAvailable = false;
  private readonly picker = document.createElement("button");
  private readonly pickerNotice = document.createElement("small");
  private readonly find = document.createElement("button");
  private readonly remember = document.createElement("button");
  private readonly reset = document.createElement("button");
  private readonly install = document.createElement("button");
  private readonly cancelInstall = document.createElement("button");
  private readonly installStatus = document.createElement("p");
  private installRevision: string | null | undefined;
  private installSupported = false;
  private installAllowed = false;
  private installing = false;
  private installAdmitted = false;
  private cancellingInstall = false;
  private readingInstallation = false;
  private installationEpoch = 0;
  private installationRefreshQueued = false;
  private installPoll: ReturnType<typeof setInterval> | undefined;
  constructor(private readonly bridge: Bridge, private readonly changed: () => void) {
    const title = document.createElement("summary"); title.textContent = "Blender program";
    const notice = document.createElement("small"); notice.textContent = "Finding a path does not run it. Check and remember needs confirmation and runs with your OS access.";
    this.input.value = this.path; this.input.setAttribute("aria-label", "Remembered Blender executable path");
    this.input.addEventListener("input", () => this.setPath(this.input.value));
    this.status.setAttribute("role", "status");
    this.picker.type = "button"; this.picker.textContent = "Choose Blender application";
    this.pickerNotice.textContent = "Enter an executable path manually, or use the local Mac desktop to choose an application.";
    this.picker.addEventListener("click", () => { if (this.pickerAvailable && !this.blocked && !this.busy && this.ready) void this.choose(); });
    this.host.addEventListener("toggle", () => { if (this.host.open && !this.disposed) { void this.findPicker(); void this.findInstallation(); } });
    this.install.type = "button"; this.install.textContent = "Install official Blender 5.2.1 privately";
    this.install.addEventListener("click", () => { if (!this.busy && !this.blocked && this.installAllowed) void this.installOfficial(); });
    this.cancelInstall.type = "button"; this.cancelInstall.textContent = "Cancel Blender installation";
    this.cancelInstall.addEventListener("click", () => { if (this.installing && this.installAdmitted && !this.cancellingInstall) void this.stopInstallation(); });
    this.installStatus.setAttribute("aria-live", "polite");
    this.installStatus.setAttribute("aria-label", "Blender installation");
    const download = document.createElement("a"); download.href = "https://www.blender.org/download/"; download.target = "_blank"; download.rel = "noopener noreferrer"; download.textContent = "Official Blender downloads";
    for (const [button, label, run] of [
      [this.find, "Find installed Blender", () => this.discover()],
      [this.remember, "Check and remember Blender", () => this.mutate("blender.program.select")],
      [this.reset, "Forget remembered Blender", () => this.mutate("blender.program.reset")],
    ] as const) {
      button.type = "button"; button.textContent = label;
      button.addEventListener("click", () => { if (!this.blocked && !this.busy && this.ready) void run(); });
    }
    this.host.append(title, notice, this.input, this.picker, this.pickerNotice, this.find, this.choices, this.remember, this.reset, this.status, this.install, this.cancelInstall, this.installStatus, download);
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
  dispose() { this.disposed = true; ++this.generation; if (this.installPoll) clearInterval(this.installPoll); if (this.installing) void this.bridge.call("host.cancelBlenderInstall", {}).catch(() => undefined); this.host.remove(); }
  private refreshDisabled() {
    this.input.disabled = this.busy || this.blocked;
    this.picker.disabled = !this.ready || this.busy || this.blocked || !this.pickerAvailable;
    this.find.disabled = !this.ready || this.busy || this.blocked;
    this.remember.disabled = !this.ready || this.busy || this.blocked || this.revision === undefined;
    this.reset.disabled = this.remember.disabled || !this.hasSelection;
    this.install.disabled = !this.ready || this.busy || this.blocked || !this.installAllowed || this.installRevision === undefined;
    this.install.hidden = !this.installSupported;
    this.cancelInstall.hidden = !this.installing || !this.installAdmitted;
    this.cancelInstall.disabled = this.cancellingInstall;
    for (const button of this.choices.querySelectorAll("button")) button.disabled = this.busy || this.blocked;
  }
  private async findInstallation() {
    if (!this.ready) await this.initialized;
    if (this.disposed || !this.host.open) return;
    if (this.readingInstallation) { this.installationRefreshQueued = true; return; }
    this.readingInstallation = true;
    const epoch = this.installationEpoch;
    try {
      const reply = await this.bridge.call("blender.program.installation", {}) as { ok?: boolean; value?: { supported?: boolean; revision?: unknown; busy?: boolean; interrupted?: boolean; retainedCount?: number; installed?: { executable?: string }; progress?: { phase?: string; bytes?: number; total?: number } }; error?: { message?: string } };
      if (!reply?.ok || !reply.value) throw new Error(reply?.error?.message ?? "Private installation information is unavailable.");
      const info = reply.value;
      if (!(info.revision === null || (typeof info.revision === "string" && /^[a-f0-9]{64}$/.test(info.revision)))) throw new Error("Refresh installation information with a compatible daemon.");
      if (this.disposed || epoch !== this.installationEpoch) return;
      this.installRevision = info.revision; this.installSupported = info.supported === true;
      this.installAllowed = this.installSupported && !info.interrupted && !info.busy && (info.retainedCount ?? 0) < 2;
      if (this.installing) {
        if (info.progress?.phase) this.installAdmitted = true;
        if (!this.cancellingInstall && info.progress?.phase) this.installStatus.textContent = info.progress.phase === "downloading" && Number.isFinite(info.progress.bytes) && info.progress.total === 346264899
          ? `Downloading official Blender: ${Math.floor((info.progress.bytes ?? 0) / 1048576)} / 331 MiB` : `Blender installation: ${info.progress.phase}`;
      } else if (info.interrupted) this.installStatus.textContent = "An earlier installation was interrupted. Inspect its private staging and mount before retrying.";
      else if ((info.retainedCount ?? 0) >= 2) this.installStatus.textContent = "Two private installations are retained. Inspect storage before adding another; existing executable paths were kept.";
      else if (info.installed?.executable) this.installStatus.textContent = `Private Blender available: ${info.installed.executable}. Choose its discovered path, then check and remember separately.`;
      else this.installStatus.textContent = this.installSupported
        ? "Installs the verified official release in Cadre's private storage. No editor launch or remembered-path change."
        : "Private installation needs a local owner connection on an Apple Silicon Mac. Manual installation is available.";
    } catch (error) {
      if (!this.disposed && epoch === this.installationEpoch && !this.installing) { this.installAllowed = false; this.installStatus.textContent = error instanceof Error ? error.message : "Private installation is unavailable. Manual entry is available."; }
    } finally {
      this.readingInstallation = false;
      if (!this.disposed) {
        this.refreshDisabled();
        if (this.installationRefreshQueued || epoch !== this.installationEpoch) { this.installationRefreshQueued = false; void this.findInstallation(); }
      }
    }
  }
  private async stopInstallation() {
    this.cancellingInstall = true; this.installStatus.textContent = "Cancellation requested; waiting for owned-mount cleanup."; this.refreshDisabled();
    try {
      const reply = await this.bridge.call("host.cancelBlenderInstall", {}) as { ok?: boolean; value?: { cancelled?: boolean } };
      if (reply?.ok !== true || reply.value?.cancelled !== true) throw new Error("Cancellation was not acknowledged.");
    } catch {
      if (!this.disposed) { this.cancellingInstall = false; this.installStatus.textContent = "Cancellation could not be acknowledged. Inspect installation information before retrying."; this.refreshDisabled(); }
    }
  }
  private async installOfficial() {
    if (this.installRevision === undefined || !this.installAllowed || this.disposed) return;
    ++this.generation; ++this.installationEpoch; this.busy = true; this.installing = true; this.installAdmitted = false; this.cancellingInstall = false; this.refreshDisabled(); this.changed();
    this.installStatus.textContent = "Review the fixed official release in Cadre's confirmation.";
    this.installPoll = setInterval(() => { void this.findInstallation(); }, 750);
    try {
      const reply = await this.bridge.call("blender.program.install", { expectedInstall: this.installRevision }, { timeoutMs: 2_420_000 }) as { ok?: boolean; value?: { executable?: unknown; version?: unknown; sha256?: unknown; remembered?: unknown; durabilityWarning?: unknown }; error?: { message?: string } };
      if (!reply?.ok) throw new Error(reply?.error?.message ?? "Installation did not complete. Inspect current installation information before retrying.");
      if (this.disposed) return;
      const result = reply.value;
      if (typeof result?.executable !== "string" || !result.executable.startsWith("/") || !result.executable.endsWith("/Blender") || result.executable.length >= 4096 || result.executable.includes("\0")
        || result.version !== "5.2.1" || result.sha256 !== "6409e21de80994db5f4c4a34486b6fd43cea21085b912f7491c53e923acb65a3" || result.remembered !== false) throw new Error("Inspect the private installation with a compatible daemon before using its path.");
      this.edited = true; this.path = result.executable; this.input.value = this.path;
      this.status.textContent = "Official Blender installed privately. Check and remember separately to select it.";
      if (typeof result.durabilityWarning === "string") this.status.textContent += ` ${result.durabilityWarning}`;
    } catch (error) {
      if (!this.disposed) this.status.textContent = error instanceof Error ? error.message : "Inspect current Blender installation information before retrying.";
    } finally {
      if (this.installPoll) clearInterval(this.installPoll); this.installPoll = undefined;
      if (!this.disposed) { ++this.installationEpoch; this.installAllowed = false; this.installRevision = undefined; this.installing = false; this.installAdmitted = false; this.busy = false; this.cancellingInstall = false; this.refreshDisabled(); this.changed(); await this.findInstallation(); }
    }
  }
  private apply(value: Discovery, acceptPath: boolean) {
    this.hasSelection = value.selected !== null;
    this.revision = value.revision; this.candidates = value.candidates;
    if (acceptPath) { this.path = value.selected?.executable ?? DEFAULT; this.input.value = this.path; }
    this.status.textContent = value.selected
      ? `Remembered: ${value.selected.executable} · ${value.selected.version ?? "version unknown"}${value.selected.available === false ? " · missing; choose another path explicitly" : value.selected.changed ? " · executable changed since check; check again explicitly" : " · rechecked before every job"}`
      : "No remembered Blender. Choose a discovered path or enter one, then check it explicitly.";
    if (typeof value.privateInstallWarning === "string") this.status.textContent += ` ${value.privateInstallWarning.slice(0, 500)}`;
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
  private async findPicker() {
    await this.initialized;
    if (this.disposed || !this.host.open) return;
    try {
      const raw = await this.bridge.call("host.blenderProgramPicker", {}) as { ok?: boolean; value?: { available?: boolean } };
      if (!this.disposed) {
        this.pickerAvailable = raw?.ok === true && raw.value?.available === true;
        this.pickerNotice.textContent = this.pickerAvailable
          ? "Choosing fills the path only. Check and remember separately to run and save it."
          : "Native chooser needs the local Mac desktop and write access. Enter an executable path manually.";
        this.refreshDisabled();
      }
    } catch {
      if (!this.disposed) { this.pickerAvailable = false; this.refreshDisabled(); }
    }
  }
  private async choose() {
    const generation = ++this.generation;
    this.busy = true; this.refreshDisabled(); this.changed();
    try {
      const reply = await this.bridge.call("host.chooseBlenderProgram", {}) as { ok?: boolean; value?: { executable?: unknown }; error?: { message?: string } };
      if (!reply?.ok) throw new Error(reply?.error?.message ?? "Could not choose Blender. Manual path entry is available.");
      if (this.disposed || generation !== this.generation) return;
      const path = reply.value?.executable;
      if (path === null) return;
      if (typeof path !== "string" || !path.startsWith("/") || path.includes("\0") || !path.endsWith("/Blender") || path.length >= 4096) throw new Error("Choose a Blender application or its Blender executable.");
      this.edited = true; this.path = path; this.input.value = path;
      this.status.textContent = "Chosen path only. Check and remember Blender to run and save this choice.";
    } catch (error) {
      if (!this.disposed) this.status.textContent = error instanceof Error ? error.message : "Could not choose Blender.";
    } finally {
      if (!this.disposed) { this.busy = false; this.refreshDisabled(); this.changed(); }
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
