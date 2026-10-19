# Unreal DataTable

An Unreal Engine project's DataTable sources -- CSV, and JSON arrays of rows -- edited as a grid
typed by the C++ row struct they fill, with every cell checked the way the importer reads it
(gear-cadre-plugins#15, Tier 2). One of the few Unreal authoring surfaces where editing text
genuinely works.

## The grid

An `editor` contribution: pick a table, edit cells in place. Enum fields are a select of the enum's
members (a value that is not one shows as itself, marked, never as the first member); booleans a
checkbox; the rest text. Cells with a problem are tinted and say why on hover. **Every edit is a
service call that validates before it writes** -- the grid cannot save a value the agent's tools
would refuse, and a refused edit puts the cell back and shows the reason. Add row, delete row (with a
confirm), and *Reimport into the asset*.

## Tools

| Tool | Access | What |
| --- | --- | --- |
| `list_tables` | read | CSV/JSON sources, their columns, the matched row struct |
| `read_table` | read | Rows (paged, filtered), the struct's fields, every problem |
| `table_schema` | read | A row struct's fields: type, default, clamps, enum values |
| `validate_table` | read | Every cell checked; unknown columns, missing fields, duplicate names |
| `add_row` / `update_row` / `delete_row` | write | Edit the file; refused, writing nothing, when a value would not import |
| `reimport_table` | write | Refill the DataTable assets imported from the file, with the editor's own reader |
| `reimport_status` | read | The assets refilled, with their row struct and row count |

## How

- **The schema** comes from the project's headers (`schema.mjs`): every `USTRUCT` deriving from
  `FTableRowBase` (directly or through another row struct, whose fields come first), its
  `UPROPERTY` fields with C++ type, default and `meta` clamps, and every `UENUM`'s members. This is
  not a UHT reimplementation -- it reads that one regular shape; a field it cannot read is absent,
  and a column for it is reported as unknown rather than guessed. A table is matched to the struct
  whose fields cover all its columns, or to the struct a call names.
- **Cells** (`table.mjs`): integers by width and `ClampMin`/`ClampMax`, `float`/`double`,
  `True`/`False`, enum members (`EItemRarity::Rare` or `Rare`), soft object paths, and structs and
  arrays in Unreal's parenthesized form. Text fields take anything.
- **Writes** keep the file's style: each column's quoting, CRLF or LF, a BOM. An edit to one row is a
  one-line diff, and add-then-delete returns the original bytes. Writes are atomic (temp file,
  rename). A new row starts from the struct's defaults, as in the editor.
- **Reimport** is `editor/reimport.py` in the editor's Python commandlet: DataTable assets are found
  by the registry's `AssetImportData` tag (the source file, relative to the asset's folder), refilled
  with `DataTableFunctionLibrary.fill_data_table_from_csv_file` / `_json_file`, and saved. No
  `.uasset` is written by this plugin.

## Verified

On UE 5.7.4, with a scratch project's `FProbeItemRow` (an `FText`, an `int32` with `ClampMin=0`, a
`float`, a `bool`, a `UENUM`) and a DataTable asset imported from its CSV: a row with a negative
price, a word for a weight, `nope` for a bool and `Mythic` for the enum was refused with all four
reasons and the file left untouched; a valid row was written as a one-line diff; `reimport_table`
refilled the asset (4 rows, saved) in 9 s.

## Tests

`pnpm test`: the header parser, CSV and JSON round-trips, cell checks, validation, the handlers on
a generated project, and the grid in jsdom driven against the real handlers -- what a click writes
is read back from the file.
