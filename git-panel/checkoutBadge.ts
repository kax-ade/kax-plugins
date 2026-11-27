/** Presentation data owned by Git, using the actual checkout ref, not a guessed branch name. */
export function gitCheckoutBadge(name: string, checkout?: { ref: string; isPrimary: boolean }) {
  if (!checkout) return undefined;
  const branch = checkout.ref === "HEAD" ? undefined : checkout.ref.replace(/^refs\/heads\//u, "");
  return {
    kind: checkout.isPrimary && branch ? "branch" as const : "worktree" as const,
    name: checkout.isPrimary && branch ? branch : name,
    detail: checkout.isPrimary ? undefined : branch,
  };
}
