import * as React from 'react';
import { createRoot } from 'react-dom/client';
import { CadreBridge, installDialogs } from '@cadre/plugin-frame-runtime';
import { Studio } from './Studio.js';
export type { AnimationSpec, AssetCanvasDocument, AssetStudioProject, AssetStudioProjectSummary, AssetVersion } from 'dsh-game-asset-studio/core';
export async function mountAssetStudio(element: HTMLElement): Promise<() => void> {
  const bridge = new CadreBridge({ label: '2D Asset Studio', callTimeoutMs: 610_000 }), dialogs = installDialogs();
  await bridge.connect(); const root = createRoot(element); root.render(<Studio bridge={bridge} dialogs={dialogs} />);
  return () => { root.unmount(); bridge.dispose(); };
}
