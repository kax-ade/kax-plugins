export const GITHUB_PREVIEW = { pluginId: "cadre.github", contributionId: "cadre.github.service", method: "linkPreview" } as const;

/** Only canonical item URLs. Never forward query parameters, fragments or embedded credentials. */
export function githubPreviewTarget(href: string) {
  const path = href.split(/[?#]/u, 1)[0] ?? "";
  const prefix = "https://github.com/";
  if (!path.toLowerCase().startsWith(prefix)) return undefined;
  // Match the raw path; URL normalization would turn a dot-segment link into a different target.
  const match = /^([\w-]{1,39})\/([\w.-]{1,100})\/(issues|pull|commit)\/([a-fA-F\d]+)\/?$/u.exec(path.slice(prefix.length));
  if (!match) return undefined;
  const [, owner, repo, route, id] = match;
  if (!id || !route || repo === "." || repo === "..") return undefined;
  const kind = route === "commit" ? "commit" : route === "pull" ? "pull" : "issue";
  if (kind === "commit" ? !/^[a-f\d]{7,40}$/iu.test(id) : !/^[1-9]\d{0,11}$/u.test(id)) return undefined;
  return {
    kind, href: `https://github.com/${owner}/${repo}/${route}/${id}`,
    reference: `${owner}/${repo}${kind === "commit" ? "@" + id.slice(0, 7) : "#" + id}`,
  };
}

export function githubPreviewValue(value: unknown) {
  if (!value || typeof value !== "object") return undefined;
  const { title, summary, author, state } = value as Record<string, unknown>;
  if (typeof title !== "string" || !title) return undefined;
  return {
    title,
    summary: typeof summary === "string" ? summary : undefined,
    author: typeof author === "string" ? author : undefined,
    state: typeof state === "string" ? state : undefined,
  };
}
