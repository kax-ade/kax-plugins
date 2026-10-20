/**
 * The DataTable editor: a grid over one table file, typed by its row struct.
 *
 * Every edit is one service call -- `rows.update`, `rows.add`, `rows.delete` -- and the service is
 * what validates and writes, so the grid can never write a file the agent's tools would refuse. A
 * refused edit puts the cell back and says why. Enum fields are a select of their members; booleans a
 * checkbox; everything else a text cell. Problems from validation are drawn on their cells.
 */
import { callService, el, fill, localeOf, ServiceError, type FrameBridge, type Locale } from "../unreal-shared/frame.js";

interface Field { name: string; type: string; values?: string[]; meta?: Record<string, string | boolean> }
interface Problem { severity: string; row?: number; name?: string; column?: string; message: string }
export interface TableView {
  file: string;
  format: "csv" | "json";
  columns: string[];
  struct: { name: string; fields: Field[] } | null;
  match: string;
  total: number;
  rows: { index: number; name: string; cells: Record<string, unknown> }[];
  more?: number;
  problems: Problem[];
}
interface TableEntry { file: string; rows: number; struct: string | null }

const STRINGS: Record<Locale, Record<string, string>> = {
  en: {
    loading: "Reading tables…", none: "No DataTable CSV or JSON files in this project.", table: "Table",
    struct: "Row struct", noStruct: "No row struct in the project's headers matches these columns; cells are not checked.",
    name: "Row", add: "Add row", delete: "Delete", reimport: "Reimport into the asset", newRow: "New row name",
    problems: "{{count}} problems", ok: "No problems", more: "{{count}} more rows not shown",
    refused: "Not saved: {{message}}", saved: "Saved", reimporting: "Reimport started ({{id}}); the asset updates in a few seconds.",
    confirmDelete: "Delete row {{name}}?",
  },
  "zh-CN": {
    loading: "正在读取表…", none: "此项目中没有 DataTable 的 CSV 或 JSON 文件。", table: "表",
    struct: "行结构", noStruct: "项目头文件中没有与这些列匹配的行结构；不检查单元格。",
    name: "行", add: "添加行", delete: "删除", reimport: "重新导入到资产", newRow: "新行名",
    problems: "{{count}} 个问题", ok: "没有问题", more: "另有 {{count}} 行未显示",
    refused: "未保存：{{message}}", saved: "已保存", reimporting: "已开始重新导入（{{id}}），资产将在几秒后更新。",
    confirmDelete: "删除行 {{name}}？",
  },
};

export class DataTableView {
  readonly root: HTMLElement;
  private readonly doc: Document;
  private strings: Record<string, string>;
  private tables: TableEntry[] = [];
  private file?: string;
  private view?: TableView;
  private notice?: { text: string; error: boolean };
  private disposed = false;

  constructor(host: HTMLElement, private readonly bridge: FrameBridge, locale?: string, private readonly confirm: (q: string) => Promise<boolean> = async () => true) {
    this.doc = host.ownerDocument;
    this.strings = STRINGS[localeOf(locale)];
    this.root = el(this.doc, "main", "ue-table");
    this.root.dataset.testid = "unreal-datatable";
    host.append(this.root);
  }

  private t(key: string, values?: Record<string, string | number>): string { return fill(this.strings[key] ?? key, values); }

  setLocale(locale: string): void { this.strings = STRINGS[localeOf(locale)]; this.render(); }

  async start(): Promise<void> {
    this.root.replaceChildren(el(this.doc, "p", "ue-muted", this.t("loading")));
    try {
      const listed = await callService<{ tables: TableEntry[] }>(this.bridge, "tables.list");
      this.tables = listed.tables;
      if (this.tables.length === 0) { this.root.replaceChildren(el(this.doc, "p", "ue-muted", this.t("none"))); return; }
      await this.open(this.tables[0].file);
    } catch (error) {
      this.root.replaceChildren(el(this.doc, "p", "ue-error", error instanceof Error ? error.message : String(error)));
    }
  }

  async open(file: string): Promise<void> {
    this.file = file;
    this.view = await callService<TableView>(this.bridge, "table.read", { file, limit: 500 });
    if (!this.disposed) this.render();
  }

  private fieldOf(column: string): Field | undefined {
    return this.view?.struct?.fields.find((f) => f.name.toLowerCase() === column.toLowerCase());
  }

  private problemFor(rowName: string, column?: string): Problem | undefined {
    return this.view?.problems.find((p) => p.severity === "error" && p.name === rowName && p.column === column);
  }

  /** One service call that changes the file; then the table is read again, or the refusal shown. */
  private async change(method: string, params: Record<string, unknown>): Promise<boolean> {
    try {
      await callService(this.bridge, method, { file: this.file, ...params });
      this.notice = { text: this.t("saved"), error: false };
      await this.open(this.file!);
      return true;
    } catch (error) {
      this.notice = { text: this.t("refused", { message: error instanceof ServiceError || error instanceof Error ? error.message : String(error) }), error: true };
      this.render();
      return false;
    }
  }

  private cell(row: TableView["rows"][number], column: string): HTMLElement {
    const td = el(this.doc, "td");
    const field = this.fieldOf(column);
    const value = row.cells[column];
    const problem = this.problemFor(row.name, column);
    if (problem) { td.classList.add("ue-cell-bad"); td.title = problem.message; }
    const save = (next: unknown) => { void this.change("rows.update", { name: row.name, cells: { [column]: next } }); };
    if (field?.values) {
      const select = el(this.doc, "select", "ue-cell-input");
      const current = String(value ?? "").replace(/^.*::/, "");
      // A value that is not a member is shown as what it is -- a select left to itself would
      // display its first option, which is a value the file does not hold.
      if (!field.values.includes(current)) {
        const stray = el(this.doc, "option", undefined, current === "" ? "(empty)" : `${current} ✗`);
        stray.value = current;
        stray.selected = true;
        stray.disabled = true;
        select.append(stray);
      }
      for (const member of field.values) {
        const option = el(this.doc, "option", undefined, member);
        option.value = member;
        option.selected = current === member;
        select.append(option);
      }
      select.setAttribute("aria-label", `${row.name} ${column}`);
      select.addEventListener("change", () => save(select.value));
      td.append(select);
    } else if (field?.type === "bool") {
      const box = el(this.doc, "input", "ue-cell-input");
      box.type = "checkbox";
      box.checked = /^true$/i.test(String(value));
      box.setAttribute("aria-label", `${row.name} ${column}`);
      box.addEventListener("change", () => save(box.checked));
      td.append(box);
    } else {
      const input = el(this.doc, "input", "ue-cell-input");
      input.value = value === undefined || value === null ? "" : String(value);
      input.setAttribute("aria-label", `${row.name} ${column}`);
      if (field) input.placeholder = field.type;
      const original = input.value;
      input.addEventListener("change", () => {
        if (input.value === original) return;
        // A JSON table keeps numbers as numbers.
        const next = this.view?.format === "json" && field && /int|float|double/.test(field.type) && input.value.trim() !== "" && Number.isFinite(Number(input.value)) ? Number(input.value) : input.value;
        void this.change("rows.update", { name: row.name, cells: { [column]: next } }).then((ok) => { if (!ok) input.value = original; });
      });
      td.append(input);
    }
    return td;
  }

  render(): void {
    if (!this.view) return;
    const v = this.view;
    const children: Node[] = [];
    const head = el(this.doc, "div", "ue-table-head");
    const picker = el(this.doc, "select", "ue-select");
    picker.setAttribute("aria-label", this.t("table"));
    for (const t of this.tables) {
      const option = el(this.doc, "option", undefined, `${t.file} (${t.rows})`);
      option.value = t.file;
      option.selected = t.file === this.file;
      picker.append(option);
    }
    picker.addEventListener("change", () => { void this.open(picker.value); });
    head.append(picker);
    const errors = v.problems.filter((p) => p.severity === "error").length;
    head.append(el(this.doc, "span", errors ? "ue-error" : "ue-muted", errors ? this.t("problems", { count: errors }) : this.t("ok")));
    children.push(head);
    children.push(el(this.doc, "div", v.struct ? "ue-muted" : "ue-error", v.struct ? `${this.t("struct")}: ${v.struct.name} (${v.match})` : this.t("noStruct")));
    const general = v.problems.filter((p) => p.severity === "error" && p.column && p.name === undefined && p.row === undefined);
    for (const p of general) children.push(el(this.doc, "div", "ue-error", p.message));

    const table = el(this.doc, "table", "ue-grid");
    const thead = el(this.doc, "thead");
    const tr = el(this.doc, "tr");
    tr.append(el(this.doc, "th", undefined, this.t("name")));
    for (const c of v.columns) {
      const th = el(this.doc, "th", undefined, c);
      const field = this.fieldOf(c);
      if (field) th.title = field.type;
      tr.append(th);
    }
    tr.append(el(this.doc, "th"));
    thead.append(tr);
    table.append(thead);
    const tbody = el(this.doc, "tbody");
    for (const row of v.rows) {
      const r = el(this.doc, "tr");
      const name = el(this.doc, "th", "ue-row-name", row.name);
      const rowProblem = v.problems.find((p) => p.severity === "error" && p.name === row.name && !p.column);
      if (rowProblem) { name.classList.add("ue-cell-bad"); name.title = rowProblem.message; }
      r.append(name);
      for (const c of v.columns) r.append(this.cell(row, c));
      const del = el(this.doc, "button", "ue-row-delete", "×");
      del.type = "button";
      del.title = this.t("delete");
      del.setAttribute("aria-label", `${this.t("delete")} ${row.name}`);
      del.addEventListener("click", () => { void this.confirm(this.t("confirmDelete", { name: row.name })).then((ok) => { if (ok) void this.change("rows.delete", { name: row.name }); }); });
      const td = el(this.doc, "td");
      td.append(del);
      r.append(td);
      tbody.append(r);
    }
    table.append(tbody);
    const scroller = el(this.doc, "div", "ue-grid-scroll");
    scroller.append(table);
    children.push(scroller);
    if (v.more) children.push(el(this.doc, "div", "ue-muted", this.t("more", { count: v.more })));

    const actions = el(this.doc, "div", "ue-actions");
    const newName = el(this.doc, "input", "ue-cell-input");
    newName.placeholder = this.t("newRow");
    newName.setAttribute("aria-label", this.t("newRow"));
    const add = el(this.doc, "button", undefined, this.t("add"));
    add.type = "button";
    add.dataset.action = "add";
    add.addEventListener("click", () => { if (newName.value.trim()) void this.change("rows.add", { name: newName.value.trim(), cells: {} }); });
    const reimport = el(this.doc, "button", undefined, this.t("reimport"));
    reimport.type = "button";
    reimport.dataset.action = "reimport";
    reimport.addEventListener("click", () => {
      void callService<{ run: { id: string } }>(this.bridge, "table.reimport", { file: this.file })
        .then((r) => { this.notice = { text: this.t("reimporting", { id: r.run.id }), error: false }; this.render(); })
        .catch((error: unknown) => { this.notice = { text: this.t("refused", { message: error instanceof Error ? error.message : String(error) }), error: true }; this.render(); });
    });
    actions.append(newName, add, reimport);
    children.push(actions);
    if (this.notice) children.push(el(this.doc, "p", this.notice.error ? "ue-error" : "ue-muted", this.notice.text));
    this.root.replaceChildren(...children);
  }

  dispose(): void { this.disposed = true; }
}
