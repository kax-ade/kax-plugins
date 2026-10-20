import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { makeFixture, request, runMeta } from "../unreal-shared/test-support.mjs";
import { defaultCell, handlers } from "./handlers.mjs";
import { matchStruct, parseHeader } from "./schema.mjs";
import { checkCell, parseCsv, readCsvTable, readJsonTable, validateTable, writeCsvTable, writeJsonTable } from "./table.mjs";

// The row struct and enum of a real UE 5.7 project (CadreProbe's ProbeItemRow.h), and its CSV as the
// editor's importer read it.
const HEADER = `#pragma once
#include "Engine/DataTable.h"
#include "ProbeItemRow.generated.h"
UENUM(BlueprintType)
enum class EProbeRarity : uint8
{
	Common,
	Rare UMETA(DisplayName = "Rare!"),
	Legendary = 5
};
/** One item. */
USTRUCT(BlueprintType)
struct CADREPROBE_API FProbeItemRow : public FTableRowBase
{
	GENERATED_BODY()
	UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Item")
	FText DisplayName;
	UPROPERTY(EditAnywhere, BlueprintReadWrite, Category = "Item", meta = (ClampMin = "0", UIMax = "1000"))
	int32 Price = 0;
	UPROPERTY(EditAnywhere)
	float Weight = 1.0f;
	UPROPERTY(EditAnywhere)
	bool bStackable = true;
	UPROPERTY(EditAnywhere)
	EProbeRarity Rarity = EProbeRarity::Common;
	// UPROPERTY() int32 CommentedOut;
	UPROPERTY(EditAnywhere)
	TSoftObjectPtr<UTexture2D> Icon;
	UPROPERTY(EditAnywhere)
	TArray<FName> Tags;
};
USTRUCT() struct FNotARow { GENERATED_BODY() UPROPERTY() int32 X; };
`;
const CSV = 'Name,DisplayName,Price,Weight,bStackable,Rarity\r\nSword,"Iron Sword",100,3.5,False,Common\r\nPotion,"Health Potion",25,0.2,True,Common\r\nCrown,"Old Crown",900,1.0,False,Legendary\r\n';

test("the header: fields with types, defaults and clamps; enum members without UMETA; comments ignored", () => {
  const { structs, enums } = parseHeader(HEADER);
  const row = structs.find((s) => s.name === "FProbeItemRow");
  assert.equal(row.parent, "FTableRowBase");
  assert.deepEqual(row.fields.map((f) => [f.name, f.type]), [["DisplayName", "FText"], ["Price", "int32"], ["Weight", "float"], ["bStackable", "bool"], ["Rarity", "EProbeRarity"], ["Icon", "TSoftObjectPtr<UTexture2D>"], ["Tags", "TArray<FName>"]]);
  assert.equal(row.fields[1].meta.ClampMin, "0");
  assert.equal(row.fields[1].default, "0");
  assert.deepEqual(enums[0].members, ["Common", "Rare", "Legendary"]);
  assert.equal(structs.find((s) => s.name === "FNotARow").parent, undefined);
});

test("CSV: Unreal's quoting, round-tripped byte for byte", () => {
  const table = readCsvTable(CSV);
  assert.deepEqual(table.columns, ["DisplayName", "Price", "Weight", "bStackable", "Rarity"]);
  assert.equal(table.rows[2].cells.Rarity, "Legendary");
  assert.equal(writeCsvTable(table), CSV, "an unedited table writes back identically");
  assert.deepEqual(parseCsv('a,"b ""c"", d",\n').map((r) => r.map((f) => f.value)), [["a", 'b "c", d', ""]]);
  const lf = readCsvTable("---,A\nr1,x\n");
  assert.equal(lf.nameColumn, "---");
  assert.equal(writeCsvTable(lf), "---,A\nr1,x\n");
});

test("JSON tables round-trip too", () => {
  const text = '[\n\t{\n\t\t"Name": "Sword",\n\t\t"Price": 100\n\t}\n]\n';
  const table = readJsonTable(text);
  assert.equal(table.rows[0].cells.Price, 100);
  assert.equal(writeJsonTable(table), text);
});

test("cells are checked the way the importer reads them", () => {
  const { structs, enums } = parseHeader(HEADER);
  const fields = Object.fromEntries(structs[0].fields.map((f) => [f.name, f]));
  const em = new Map(enums.map((e) => [e.name, e]));
  const bad = (field, value) => checkCell(fields[field], value, em);
  assert.equal(bad("Price", "12"), undefined);
  assert.match(bad("Price", "1.5"), /whole number/);
  assert.match(bad("Price", "-1"), /below ClampMin 0/);
  assert.match(bad("Price", "3000000000"), /outside int32/);
  assert.equal(bad("Weight", "1e3"), undefined);
  assert.match(bad("Weight", "heavy"), /not a number/);
  assert.equal(bad("bStackable", "TRUE"), undefined);
  assert.match(bad("bStackable", "yes"), /True or False/);
  assert.equal(bad("Rarity", "EProbeRarity::Rare"), undefined);
  assert.match(bad("Rarity", "Mythic"), /Common, Rare, Legendary/);
  assert.equal(bad("Icon", "/Game/UI/T_Icon.T_Icon"), undefined);
  assert.equal(bad("Icon", ""), undefined);
  assert.match(bad("Icon", "C:\\icons\\a.png"), /object path/);
  assert.equal(bad("Tags", '("A","B")'), undefined);
  assert.match(bad("Tags", "(A,B"), /parentheses/);
  assert.equal(bad("DisplayName", "anything at all"), undefined);
});

test("validateTable: unknown columns, missing fields, duplicate and empty names", () => {
  const { structs, enums } = parseHeader(HEADER);
  const table = readCsvTable('Name,DisplayName,Price,Colour\r\nA,"x",1,red\r\nA,"y",2,blue\r\n,"z",3,green\r\n');
  const problems = validateTable(table, structs[0], new Map(enums.map((e) => [e.name, e])));
  const messages = problems.map((p) => p.message);
  assert.ok(messages.some((m) => /Colour is not a field/.test(m)));
  assert.ok(problems.some((p) => p.severity === "warning" && /Rarity has no column/.test(p.message)));
  assert.ok(messages.some((m) => /used twice/.test(m)));
  assert.ok(messages.some((m) => /no name/.test(m)));
  assert.equal(matchStruct(["DisplayName", "Price"], new Map([["FProbeItemRow", structs[0]]])).name, "FProbeItemRow");
  assert.equal(matchStruct(["DisplayName", "Colour"], new Map([["FProbeItemRow", structs[0]]])), undefined);
});

let fx;
before(async () => {
  fx = await makeFixture();
  await mkdir(join(fx.workspace, "Game", "Source", "Game", "Public"), { recursive: true });
  await writeFile(join(fx.workspace, "Game", "Source", "Game", "Public", "ProbeItemRow.h"), HEADER);
  await mkdir(join(fx.workspace, "Game", "Content", "Data"), { recursive: true });
  await writeFile(join(fx.workspace, "Game", "Content", "Data", "DT_Items.csv"), CSV);
  await writeFile(join(fx.workspace, "Game", "Content", "Data", "settings.json"), '{"not":"a table"}');
});
after(async () => { await fx.cleanup(); });
const call = (op, params, options) => handlers[op](request(fx, op, params, options));
const FILE = "Game/Content/Data/DT_Items.csv";

test("list_tables finds the CSV, matches its struct, and skips JSON that is not a table", async () => {
  const listed = await call("tables.list", {});
  assert.deepEqual(listed.tables.map((t) => [t.file, t.struct]), [[FILE, "FProbeItemRow"]]);
  assert.deepEqual(listed.rowStructs, ["FProbeItemRow"]);
});

test("add_row refuses what would not import and writes what would, as a one-line change", async () => {
  await assert.rejects(call("rows.add", { file: FILE, name: "Shield", cells: { Price: -5, Rarity: "Mythic" } }),
    (e) => e.code === "INVALID_ROW" && /ClampMin/.test(e.message) && /Mythic/.test(e.message));
  assert.equal(await readFile(join(fx.workspace, FILE), "utf8"), CSV, "a refused change writes nothing");
  const added = await call("rows.add", { file: FILE, name: "Shield", cells: { DisplayName: "Big, Round Shield", Price: 250, Weight: 7.5, bStackable: false, Rarity: "Rare" } });
  assert.equal(added.rows, 4);
  assert.equal(await readFile(join(fx.workspace, FILE), "utf8"), `${CSV}Shield,"Big, Round Shield",250,7.5,False,Rare\r\n`);
  await assert.rejects(call("rows.add", { file: FILE, name: "Shield", cells: {} }), (e) => e.code === "ROW_EXISTS");
  await assert.rejects(call("rows.add", { file: FILE, name: "Bad,Name", cells: {} }), (e) => e.code === "INVALID_PARAMS");
  await assert.rejects(call("rows.add", { file: FILE, name: "X", cells: { Colour: "red" } }), (e) => e.code === "UNKNOWN_COLUMN");
});

test("update_row and delete_row; a write needs write access; paths stay in the project", async () => {
  await call("rows.update", { file: FILE, name: "Shield", cells: { Price: 300 }, rename: "Buckler" });
  const read = await call("table.read", { file: FILE, filter: "buckler" });
  assert.deepEqual(read.rows.map((r) => [r.name, r.cells.Price]), [["Buckler", "300"]]);
  await call("rows.delete", { file: FILE, name: "Buckler" });
  assert.equal(await readFile(join(fx.workspace, FILE), "utf8"), CSV, "add, update, delete: back to the original bytes");
  await assert.rejects(call("rows.delete", { file: FILE, name: "Sword" }, { canWrite: false }), (e) => e.code === "FORBIDDEN");
  await assert.rejects(call("table.read", { file: "../outside.csv" }), (e) => e.code === "PATH_OUTSIDE_WORKSPACE");
  await assert.rejects(call("table.read", { file: "Game/Content/Data/settings.json" }), (e) => e.code === "NOT_A_TABLE");
});

test("validate_table and the schema view", async () => {
  const valid = await call("table.validate", { file: FILE });
  assert.equal(valid.ok, true);
  assert.equal(valid.problems.filter((p) => p.severity === "error").length, 0);
  const schema = await call("table.schema", { struct: "ProbeItemRow" });
  assert.deepEqual(schema.struct.fields.find((f) => f.name === "Rarity").values, ["Common", "Rare", "Legendary"]);
  await assert.rejects(call("table.schema", { struct: "Nope" }), (e) => e.code === "UNKNOWN_STRUCT");
});

test("reimport_table: refuses a file with problems, else starts the editor's reimport script", async () => {
  await writeFile(join(fx.workspace, "Game", "Content", "Data", "DT_Bad.csv"), "Name,Price\r\nA,abc\r\n");
  await assert.rejects(call("table.reimport", { file: "Game/Content/Data/DT_Bad.csv" }), (e) => e.code === "INVALID_TABLE");
  const { run } = await call("table.reimport", { file: FILE });
  const meta = await runMeta(fx, run.id);
  assert.ok(meta.args.some((a) => /reimport\.py/.test(a)));
  const input = JSON.parse(await readFile(meta.env.CADRE_UE_IN, "utf8"));
  assert.match(input.file, /DT_Items\.csv$/);
  // The project's own plugins are its content too: the fixture's Tools plugin, mounted at /Tools.
  assert.deepEqual(Object.keys(input.mounts), ["Tools"]);
  assert.match(input.mounts.Tools, /[\\/]Game[\\/]Plugins[\\/]Tools[\\/]Content$/);
});

test("review fixes: concurrent edits all land, int64 bounds, string defaults, no struct, lossy JSON", async () => {
  // Ten edits at once, as a grid sends them: none may be lost to another's stale read.
  const file = "Game/Content/Data/DT_Concurrent.csv";
  await writeFile(join(fx.workspace, file), CSV);
  await Promise.all(["Sword", "Potion", "Crown"].flatMap((name, i) => [
    call("rows.update", { file, name, cells: { Price: 10 + i } }),
    call("rows.update", { file, name, cells: { Weight: 2 + i } }),
  ]));
  const rows = (await call("table.read", { file })).rows;
  assert.deepEqual(rows.map((r) => [r.name, r.cells.Price, r.cells.Weight]), [["Sword", "10", "2"], ["Potion", "11", "3"], ["Crown", "12", "4"]]);

  assert.equal(checkCell({ type: "int64", meta: {} }, "9223372036854775807"), undefined);
  assert.match(checkCell({ type: "int64", meta: {} }, "9223372036854775808"), /outside int64/);
  assert.match(checkCell({ type: "uint64", meta: {} }, "18446744073709551616"), /outside uint64/);

  assert.equal(defaultCell({ type: "FString", default: "TEXT(\"General\")" }, new Map(), "json"), "General");
  assert.equal(defaultCell({ type: "FText", default: "NSLOCTEXT(\"Ns\", \"Key\", \"Hello\")" }, new Map(), "csv"), "Hello");
  assert.equal(defaultCell({ type: "FName" }, new Map(), "json"), "", "a string field is empty, not null");

  await writeFile(join(fx.workspace, "Game/Content/Data/DT_Loose.csv"), "Name,Mystery\r\nA,1\r\n");
  await assert.rejects(call("rows.update", { file: "Game/Content/Data/DT_Loose.csv", name: "A", cells: { Mystery: "x" } }), (e) => e.code === "NO_STRUCT");
  await assert.rejects(call("table.reimport", { file: "Game/Content/Data/DT_Loose.csv" }), (e) => e.code === "NO_STRUCT");

  const json = "[\n\t{\n\t\t\"Name\": \"Big\",\n\t\t\"Price\": 9223372036854775807\n\t}\n]\n";
  await writeFile(join(fx.workspace, "Game/Content/Data/DT_Big.json"), json);
  await assert.rejects(call("rows.update", { file: "Game/Content/Data/DT_Big.json", name: "Big", cells: { Price: 1 }, struct: "ProbeItemRow", allowProblems: true }), (e) => e.code === "LOSSY_JSON");
  assert.equal(await readFile(join(fx.workspace, "Game/Content/Data/DT_Big.json"), "utf8"), json, "untouched");
});

test("an int64 clamp is compared exactly", () => {
  const field = { type: "int64", meta: { ClampMax: "9007199254740992" } };
  assert.equal(checkCell(field, "9007199254740992"), undefined);
  assert.match(checkCell(field, "9007199254740993"), /above ClampMax/);
});
