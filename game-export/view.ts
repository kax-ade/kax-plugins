import type { Bridge, Entry, Review } from "./contract.js";
export class ExportView {
  private review?: Review;
  private disposed = false;
  private busy = false;
  private input: HTMLInputElement;
  private inspect: HTMLButtonElement;
  private save: HTMLButtonElement;
  private acknowledge: HTMLInputElement;
  private slim: HTMLInputElement;
  private results: HTMLElement;
  private status: HTMLElement;
  constructor(root: HTMLElement, private bridge: Bridge) {
    root.innerHTML = `<main><h1>Game Export</h1><p>Save an existing static Web output as a local ZIP. No build or upload runs.</p><label>Output directory relative to this workspace <input name="directory" value="dist" autocomplete="off"></label><label><input type="checkbox" name="slim"> Slim captured output</label><p>Slim export leaves out media without names in local text, reduces large model pictures and subsets eligible standalone fonts. Dynamic or opaque content keeps its files. Inspect the changes and test the extracted game. Your project stays unchanged.</p><button data-action="review">Review output</button><p>Requires index.html. Capture limits: 64 MiB per file, 128 MiB total, 4096 included files. Reviews expire after ten minutes.</p><section aria-label="Export review"></section><label><input type="checkbox" name="acknowledge"> I reviewed the included and held-back entries.</label><button data-action="save" disabled>Save reviewed ZIP</button><p role="status" aria-live="polite"></p><p>Files outside the chosen output and contents of excluded directories are not inspected. Filename rules hold back recognized source, reference and hidden entries; inspect the full included list for private data. Without slimming, runtime files stay unchanged except declarative touch adaptation from data/touch.json. Its generated runtime and changed HTML appear in the review.</p><p>External URLs, server requirements, omitted references, iOS compatibility, phone performance and save durability are not validated. Packed Godot content and WOFF fonts are unchanged. Raw and ZIP sizes are actual bytes, with no network estimate. Some games need a static HTTP server after extraction.</p></main>`;
    this.input = root.querySelector("input[name=directory]")!;
    this.inspect = root.querySelector("[data-action=review]")!;
    this.save = root.querySelector("[data-action=save]")!;
    this.acknowledge = root.querySelector("input[name=acknowledge]")!;
    this.slim = root.querySelector("input[name=slim]")!;
    this.results = root.querySelector("section")!;
    this.status = root.querySelector("[role=status]")!;
    this.inspect.onclick = () => { void this.runReview(); };
    this.save.onclick = () => { void this.runSave(); };
    this.input.oninput = () => { this.dropReview(); this.results.replaceChildren(); this.status.textContent = "Directory changed. Review again."; this.controls(); };
    this.acknowledge.onchange = () => this.controls();
    this.slim.onchange = () => { this.dropReview(); this.results.replaceChildren(); this.status.textContent = "Export choices changed. Review again."; this.controls(); };
  }
  private controls() { this.input.disabled = this.busy; this.slim.disabled = this.busy; this.inspect.disabled = this.busy; this.acknowledge.disabled = this.busy || !this.review; this.save.disabled = this.busy || !this.review || !this.acknowledge.checked; }
  private async call(method: string, params: unknown) {
    const raw = await this.bridge.call(method, params, { timeoutMs: method === "export.save" ? 610_000 : 130_000 });
    const binary = raw as { encoding?: string; bytes?: ArrayBuffer };
    const result = (binary?.encoding === "json" && binary.bytes instanceof ArrayBuffer
      ? JSON.parse(new TextDecoder().decode(binary.bytes)) : raw) as { ok?: boolean; value?: Record<string, unknown>; error?: { message?: string } };
    if (!result?.ok || !result.value) throw new Error(result?.error?.message ?? "Export could not finish. Review again.");
    return result.value;
  }
  private async release(id: string) { try { await this.bridge.call("export.release", { id }); } catch { /* Expiry/connection cleanup also retires the review. */ } }
  private dropReview() { const id = this.review?.id; this.review = undefined; this.acknowledge.checked = false; if (id) void this.release(id); }
  private list(title: string, entries: Entry[]) {
    const heading = document.createElement("h2"); heading.textContent = `${title} (${entries.length})`;
    const list = document.createElement("ul"); list.setAttribute("aria-label", title);
    for (const entry of entries) { const item = document.createElement("li"); item.textContent = `${entry.path} — ${entry.bytes === null ? "size not inspected" : `${entry.bytes.toLocaleString()} bytes`} — ${entry.reason}`; list.append(item); }
    this.results.append(heading, list);
  }
  private async runReview() {
    if (this.busy || this.disposed) return;
    this.dropReview(); this.results.replaceChildren(); this.busy = true; this.controls(); this.status.textContent = "Capturing output for review…";
    try {
      const result = await this.call("export.review", { directory: this.input.value.trim(), slim: this.slim.checked });
      const review = result.review as Review;
      if (this.disposed) { if (review?.id) void this.release(review.id); return; }
      this.review = review;
      const bytes = document.createElement("p"); bytes.textContent = `Raw: ${review.rawBytes.toLocaleString()} bytes · ZIP: ${review.zipBytes.toLocaleString()} bytes`;
      const digest = document.createElement("p"); digest.textContent = `ZIP SHA-256: ${review.sha256}`;
      this.results.append(bytes, digest);
      if (review.slim) {
        const savings = document.createElement("p");
        const captured = review.capturedBytes ?? review.rawBytes;
        const delta = captured - review.rawBytes;
        savings.textContent = `Captured: ${captured.toLocaleString()} bytes · ${Math.abs(delta).toLocaleString()} bytes ${delta < 0 ? "added" : "saved"}`;
        this.results.append(savings);
        this.list("Optimized copies", (review.optimizations ?? []).map(entry => ({ path: entry.path, bytes: entry.afterBytes, reason: `${entry.beforeBytes.toLocaleString()} → ${entry.afterBytes.toLocaleString()} bytes · ${entry.reason}` })));
      }
      this.list(review.slim || review.included.some(entry => entry.reason !== "Included unchanged") ? "Included files" : "Included unchanged", review.included); this.list("Held back", review.excluded);
      if (review.warnings?.length) {
        const limits = document.createElement("ul"); limits.setAttribute("aria-label", "Review limits");
        for (const warning of review.warnings) { const item = document.createElement("li"); item.textContent = warning; limits.append(item); }
        this.results.append(limits);
      }
      this.status.textContent = "Review ready. Saving uses these captured bytes; later project edits require a new review.";
    } catch (error) { if (!this.disposed) this.status.textContent = error instanceof Error ? error.message : "Export review failed."; }
    finally { this.busy = false; if (!this.disposed) this.controls(); }
  }
  private async runSave() {
    if (this.busy || this.disposed || !this.review || !this.acknowledge.checked) return;
    this.busy = true; this.controls(); this.status.textContent = "Preparing reviewed ZIP for the save dialog…";
    try {
      const result = await this.call("export.save", { id: this.review.id, sizeBytes: this.review.zipBytes, sha256: this.review.sha256 });
      if (!this.disposed) this.status.textContent = result.saved && result.confirmed ? "Reviewed ZIP saved."
        : result.saved ? "Download requested. Your browser cannot confirm that the ZIP was saved."
        : "Save cancelled. The reviewed ZIP is still available until it expires.";
    } catch (error) { if (!this.disposed) this.status.textContent = error instanceof Error ? error.message : "Export save failed."; }
    finally { this.busy = false; if (!this.disposed) this.controls(); }
  }
  dispose() { this.disposed = true; this.dropReview(); }
}
