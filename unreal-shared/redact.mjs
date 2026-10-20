/**
 * The identifiers an Unreal crash or log can carry that say **which machine and which account** --
 * `MachineId`, `LoginId`, `EpicAccountId` and their kin -- replaced before any text leaves a
 * service. The crash reporter writes them into `CrashContext.runtime-xml`, and the engine can log
 * them; a tool's answer goes to an agent, a transcript and possibly a relay, none of which needs
 * them. Applied to everything outward a log or report contributes, not to selected fields.
 */
// Matched case-insensitively: the command line spells them `-epicuserid=`, the report `EpicAccountId`.
// Not a bare `AccountId`: a game's own data may well have one, and it is not Epic's to hide.
const KEYS = "MachineId|LoginId|EpicAccountId|EpicUserId|EpicUsername|UserActivityHint";

// XML elements (`<LoginId>…</LoginId>`), and key/value forms: `LoginId: x`, `LoginId=x`, `"LoginId": "x"`.
const XML = new RegExp(`<(${KEYS})>[^<]*</\\1>`, "gi");
// A value is a quoted string (spaces and all) or a bare token.
const PAIR = new RegExp(`(["']?)\\b(${KEYS})\\1(\\s*[:=]\\s*)(?:"[^"\\r\\n]*"|'[^'\\r\\n]*'|[^\\s"',;<>|)}\\]]+)`, "gi");

/** `text` with every identifier value replaced by `<redacted>`. */
export function redact(text) {
  if (typeof text !== "string" || text === "") return text;
  return text.replace(XML, "<$1><redacted></$1>").replace(PAIR, (whole, q, key, sep) => {
    const value = whole.slice(q.length * 2 + key.length + sep.length);
    const quote = value[0] === "\"" || value[0] === "'" ? value[0] : "";
    return `${q}${key}${q}${sep}${quote}<redacted>${quote}`;
  });
}

const KEY = new RegExp(`^(?:${KEYS})$`, "i");

/** Every string in `value` (arrays and plain objects, recursively) redacted, and the value of any key that is one. */
export function redactDeep(value) {
  if (typeof value === "string") return redact(value);
  if (Array.isArray(value)) return value.map(redactDeep);
  if (value && typeof value === "object" && Object.getPrototypeOf(value) === Object.prototype) {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, KEY.test(k) && v !== null && v !== undefined ? "<redacted>" : redactDeep(v)]));
  }
  return value;
}
