// @ts-expect-error Vite resolves exported binary package assets to emitted URLs.
import night from "pbr-render/assets/env/night.hdr?url";
// @ts-expect-error Vite resolves exported binary package assets to emitted URLs.
import outdoor from "pbr-render/assets/env/outdoor.hdr?url";
// @ts-expect-error Vite resolves exported binary package assets to emitted URLs.
import studio from "pbr-render/assets/env/studio.hdr?url";
// @ts-expect-error Vite resolves exported binary package assets to emitted URLs.
import sunrise from "pbr-render/assets/env/sunrise.hdr?url";
// @ts-expect-error Vite resolves exported binary package assets to emitted URLs.
import sunset from "pbr-render/assets/env/sunset.hdr?url";

/** URLs the trusted host page may fetch; the sandboxed plugin frame receives only their bytes. */
export const PBR_ENV_ASSET_URLS = { night, outdoor, studio, sunrise, sunset } as const;

export type PbrEnvironment = keyof typeof PBR_ENV_ASSET_URLS;
