import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { JSDOM } from "jsdom";
// @ts-expect-error plain ESM test helpers
import { makeFixture, request } from "../unreal-shared/test-support.mjs";
// @ts-expect-error plain ESM handlers
import { handlers } from "./handlers.mjs";
import { DataTableView } from "./view.js";

// The grid driven against the real handlers on a generated project: what a click writes is what the
// service validated and wrote, so this tests the editor and the file it produces together.
const HEADER = `USTRUCT(BlueprintType) struct FItemRow : public FTableRowBase { GENERATED_BODY()
  UPROPERTY() int32 Price = 0;
  UPROPERTY() bool bStackable = true;
  UPROPERTY() EItemRarity Rarity;
};
UENUM() enum class EItemRarity : uint8 { Common, Rare };`;
const CSV = "Name,Price,bStackable,Rarity\r\nSword,100,False,Common\r\nPotion,abc,True,Common\r\n";

// eslint-disable-next-line @typescript-eslint/no-explicit-any
let fx: any;
before(async () => {
  fx = await makeFixture();
  await mkdir(join(fx.workspace, "Game", "Source", "Game", "Public"), { recursive: true });
  await writeFile(join(fx.workspace, "Game", "Source", "Game", "Public", "ItemRow.h"), HEADER);
  await mkdir(join(fx.workspace, "Game", "Content", "Data"), { recursive: true });
  await writeFile(join(fx.workspace, "Game", "Content", "Data", "DT_Items.csv"), CSV);
});
after(async () => { await fx.cleanup(); });

function setup() {
  const dom = new JSDOM("<!doctype html><html><body></body></html>");
  const bridge = {
    async call(method: string, params: Record<string, unknown> = {}) {
      try {
        return { ok: true, value: await handlers[method](request(fx, method, params)) };
      } catch (error) {
        const e = error as { code?: string; message: string };
        return { ok: false, error: { code: e.code ?? "ERROR", message: e.message } };
      }
    },
  };
  const view = new DataTableView(dom.window.document.body, bridge, "en");
  const $ = (s: string) => dom.window.document.querySelector(s) as HTMLElement | null;
  const $$ = (s: string) => [...dom.window.document.querySelectorAll(s)] as HTMLElement[];
  const settle = () => new Promise((r) => setTimeout(r, 50));
  return { view, dom, $, $$, settle };
}

const FILE = () => join(fx.workspace, "Game", "Content", "Data", "DT_Items.csv");

test("the grid: typed cells, an enum select, a bad cell marked with its reason", async () => {
  const { view, $, $$ } = setup();
  await view.start();
  assert.match($("main")?.textContent ?? "", /FItemRow \(matched by columns\)/);
  assert.match($("main")?.textContent ?? "", /1 problems/);
  const rarity = $("select[aria-label='Sword Rarity']") as HTMLSelectElement;
  assert.deepEqual([...rarity.options].map((o) => o.value), ["Common", "Rare"]);
  assert.equal(($("input[aria-label='Sword bStackable']") as HTMLInputElement).type, "checkbox");
  // A value that is not a member shows as itself, not as the select's first option.
  await writeFile(FILE(), CSV.replace("Potion,abc,True,Common", "Potion,abc,True,Mythic"));
  await view.open("Game/Content/Data/DT_Items.csv");
  assert.equal(($("select[aria-label='Potion Rarity']") as HTMLSelectElement).value, "Mythic");
  await writeFile(FILE(), CSV);
  await view.open("Game/Content/Data/DT_Items.csv");
  const bad = $$("td.ue-cell-bad");
  assert.equal(bad.length, 1);
  assert.match(bad[0].title, /"abc" is not a whole number/);
  view.dispose();
});

test("an edit the service accepts is written; one it refuses is put back and explained", async () => {
  const { view, dom, $, settle } = setup();
  await view.start();
  const rarity = $("select[aria-label='Sword Rarity']") as HTMLSelectElement;
  rarity.value = "Rare";
  rarity.dispatchEvent(new dom.window.Event("change"));
  await settle();
  assert.match(await readFile(FILE(), "utf8"), /Sword,100,False,Rare/);
  const price = $("input[aria-label='Sword Price']") as HTMLInputElement;
  price.value = "lots";
  price.dispatchEvent(new dom.window.Event("change"));
  await settle();
  assert.match($("main")?.textContent ?? "", /Not saved: .*"lots" is not a whole number/);
  assert.equal(($("input[aria-label='Sword Price']") as HTMLInputElement).value, "100", "the cell shows the file again");
  assert.doesNotMatch(await readFile(FILE(), "utf8"), /lots/);
  view.dispose();
});

test("add a row, and delete it after the confirm", async () => {
  const { view, dom, $, settle } = setup();
  await view.start();
  const name = $("input[aria-label='New row name']") as HTMLInputElement;
  name.value = "Shield";
  $("[data-action=add]")?.click();
  await settle();
  // A new row starts from the struct's defaults -- Price 0, bStackable's True, the enum's first member.
  assert.match(await readFile(FILE(), "utf8"), /\r\nShield,0,True,Common\r\n$/);
  $("button[aria-label='Delete Shield']")?.click();
  await settle();
  assert.doesNotMatch(await readFile(FILE(), "utf8"), /Shield/);
  void dom;
  view.dispose();
});
