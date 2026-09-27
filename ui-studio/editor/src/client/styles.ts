export const styles = `
.gac-root {
  --gac-bg: #f3f6f4;
  --gac-panel: #ffffff;
  --gac-panel-2: #edf2ef;
  --gac-panel-3: #dfeae4;
  --gac-border: #d4ded8;
  --gac-text: #17231f;
  --gac-muted: #65756f;
  --gac-jade: #62d6a9;
  --gac-jade-strong: #2cab7d;
  --gac-gold: #d7aa5f;
  --gac-danger: #ee6e76;
  position: relative; height: calc(100vh - 112px); min-height: 640px; overflow: hidden; container-type: inline-size;
  display: flex; flex-direction: column; background: var(--gac-bg); color: var(--gac-text);
  font: 13px/1.45 Inter, ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
}
body[data-ds-dark-theme] .gac-root {
  --gac-bg: #0d1211;
  --gac-panel: #131a18;
  --gac-panel-2: #1a2421;
  --gac-panel-3: #263a33;
  --gac-border: #2a3733;
  --gac-text: #eff7f3;
  --gac-muted: #9aaba5;
}
.gac-root *, .gac-root *::before, .gac-root *::after { box-sizing: border-box; }
.gac-root button, .gac-root input, .gac-root select, .gac-root textarea { font: inherit; }
.gac-root button:focus-visible, .gac-root input:focus-visible, .gac-root select:focus-visible, .gac-root textarea:focus-visible { outline: 2px solid var(--gac-jade); outline-offset: 2px; }
.gac-header { min-height: 64px; padding: 9px 14px; display: flex; align-items: center; gap: 9px; border-bottom: 1px solid var(--gac-border); background: color-mix(in srgb, var(--gac-panel) 94%, transparent); backdrop-filter: blur(18px); z-index: 70; }
.gac-brand { min-width: max-content; display: flex; align-items: center; gap: 10px; margin-right: 4px; }
.gac-brand-mark { width: 38px; height: 38px; display: grid; place-items: center; border-radius: 12px; color: #10221c; background: linear-gradient(145deg, #83e6bf, #d8ad61); font-size: 17px; font-weight: 850; box-shadow: 0 8px 24px rgba(52, 189, 138, .2); }
.gac-brand > span:last-child { display: grid; line-height: 1.18; }
.gac-brand strong { font-size: 13px; letter-spacing: -.01em; }
.gac-brand small { color: var(--gac-muted); font-size: 10px; margin-top: 3px; }
.gac-spacer { flex: 1; }
.gac-select, .gac-field input, .gac-field select, .gac-field textarea, .gac-property-grid input { height: 44px; border: 1px solid var(--gac-border); border-radius: 10px; padding: 0 11px; color: var(--gac-text); background: var(--gac-panel-2); }
.gac-project { width: 164px; }
.gac-button { min-width: 44px; min-height: 44px; padding: 0 13px; display: inline-flex; align-items: center; justify-content: center; gap: 7px; white-space: nowrap; border: 1px solid var(--gac-border); border-radius: 10px; color: var(--gac-text); background: var(--gac-panel-2); cursor: pointer; }
.gac-button:hover:not(:disabled) { border-color: color-mix(in srgb, var(--gac-jade) 52%, var(--gac-border)); background: var(--gac-panel-3); }
.gac-button:disabled { opacity: .46; cursor: not-allowed; }
.gac-primary { border-color: #3fb889; color: #09241a; font-weight: 750; background: linear-gradient(145deg, #79e0b6, #4bc694); box-shadow: 0 7px 18px rgba(38, 173, 122, .18); }
.gac-primary:hover:not(:disabled) { color: #061b13; background: linear-gradient(145deg, #8ce9c2, #57ce9c); }
.gac-mobile, .gac-drawer-close { display: none; }
.gac-overflow { position: relative; flex: 0 0 auto; }
.gac-overflow summary { min-width: 54px; min-height: 44px; padding: 0 10px; display: flex; align-items: center; justify-content: center; border: 1px solid var(--gac-border); border-radius: 10px; color: var(--gac-text); background: var(--gac-panel-2); cursor: pointer; list-style: none; }
.gac-overflow summary::-webkit-details-marker { display: none; }
.gac-overflow summary::after { content: '⋯'; margin-left: 5px; color: var(--gac-muted); }
.gac-overflow-menu { position: fixed; z-index: 10020; right: 10px; top: 62px; width: 190px; padding: 7px; display: grid; gap: 3px; border: 1px solid var(--gac-border); border-radius: 11px; background: var(--gac-panel); box-shadow: 0 20px 52px rgba(0,0,0,.34); }
.gac-overflow-menu button { min-width: 44px; min-height: 44px; padding: 0 10px; border: 0; border-radius: 8px; color: var(--gac-text); text-align: left; background: transparent; cursor: pointer; }
.gac-overflow-menu button:hover:not(:disabled) { color: var(--gac-jade); background: var(--gac-panel-2); }
.gac-overflow-menu button:disabled { opacity: .42; cursor: not-allowed; }
.gac-eyebrow { color: var(--gac-jade); font-size: 10px; font-weight: 800; letter-spacing: .12em; }
.gac-layout-actions { margin: 0 auto 22px; width: min(1120px, 100%); display: grid; grid-template-columns: 1fr 1.35fr; gap: 12px; }
.gac-layout-actions article { min-height: 110px; padding: 16px; display: flex; align-items: center; gap: 13px; border: 1px solid var(--gac-border); border-radius: 14px; background: var(--gac-panel); }
.gac-layout-actions article > span { width: 42px; height: 42px; flex: 0 0 auto; display: grid; place-items: center; border-radius: 12px; color: #10221c; background: var(--gac-jade); font-size: 22px; }
.gac-layout-actions article > div { min-width: 0; flex: 1; }
.gac-layout-actions h2 { margin: 0; font-size: 15px; }
.gac-layout-actions p { margin: 4px 0 0; color: var(--gac-muted); font-size: 11px; }
.gac-layout-actions select { max-width: 210px; height: 42px; padding: 0 8px; border: 1px solid var(--gac-border); border-radius: 9px; color: var(--gac-text); background: var(--gac-panel-2); }
.gac-layout-library { margin: 0 auto 24px; width: min(1120px, 100%); }
.gac-section-title { margin-bottom: 10px; display: flex; align-items: end; justify-content: space-between; }
.gac-section-title h2 { margin: 2px 0 0; font-size: 18px; }
.gac-section-title small { color: var(--gac-muted); }
.gac-layout-library > div:last-child { display: grid; grid-template-columns: repeat(auto-fill, minmax(210px, 1fr)); gap: 9px; }
.gac-layout-library > div:last-child > button { min-height: 80px; padding: 12px; display: grid; grid-template-columns: 38px 1fr; grid-template-rows: auto auto; column-gap: 10px; border: 1px solid var(--gac-border); border-radius: 12px; color: var(--gac-text); text-align: left; background: var(--gac-panel); cursor: pointer; }
.gac-layout-library > div:last-child > button:hover { border-color: var(--gac-jade); background: var(--gac-panel-2); }
.gac-layout-library button > span { grid-row: 1 / 3; width: 38px; height: 38px; display: grid; place-items: center; border-radius: 9px; color: #10221c; background: linear-gradient(145deg, var(--gac-jade), var(--gac-gold)); font-weight: 850; }
.gac-layout-library button > strong { align-self: end; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.gac-layout-library button > small { align-self: start; overflow: hidden; color: var(--gac-muted); text-overflow: ellipsis; white-space: nowrap; }
.gac-conflict { position: absolute; z-index: 120; left: 50%; top: 78px; transform: translateX(-50%); width: min(680px, calc(100% - 24px)); padding: 12px 14px; display: flex; align-items: center; gap: 10px; border: 1px solid #b88c38; border-radius: 12px; color: var(--gac-text); background: color-mix(in srgb, var(--gac-panel) 92%, #b88c38); box-shadow: 0 15px 40px rgba(0,0,0,.3); }
.gac-conflict span { flex: 1; color: var(--gac-muted); }
.gac-runtime-notice { flex: none; padding: 8px 14px; border-bottom: 1px solid var(--gac-border); color: var(--gac-muted); background: var(--gac-panel); font-size: 12px; }
.gac-conflict button { min-height: 36px; padding: 0 10px; border: 1px solid var(--gac-border); border-radius: 8px; color: var(--gac-text); background: var(--gac-panel-2); cursor: pointer; }

.gac-root.gac-scene-root { height: 100%; min-height: 0; }
.gac-scene-root .gac-header { flex-wrap: wrap; }
.gac-scene-workspace { position: relative; min-height: 0; flex: 1; display: grid; grid-template-columns: 250px minmax(0,1fr) 300px; }
.gac-scene-tree-toggle, .gac-scene-inspect-toggle, .gac-scene-backdrop { display: none; }
.gac-scene-tree, .gac-scene-inspector { min-height: 0; overflow: auto; border-right: 1px solid var(--gac-border); background: var(--gac-panel); }
.gac-scene-inspector { border-right: 0; border-left: 1px solid var(--gac-border); }
.gac-scene-tree > button { width: 100%; min-height: 42px; padding: 5px 8px; display: grid; grid-template-columns: 18px minmax(0,1fr); grid-template-rows: auto auto; column-gap: 5px; border: 0; border-bottom: 1px solid color-mix(in srgb, var(--gac-border) 55%, transparent); color: var(--gac-text); text-align: left; background: transparent; cursor: pointer; }
.gac-scene-tree > button:hover, .gac-scene-tree > button.is-selected { background: var(--gac-panel-2); }
.gac-scene-tree > button.is-selected { box-shadow: inset 3px 0 var(--gac-jade); }
.gac-scene-tree button > span { grid-row: 1 / 3; align-self: center; color: var(--gac-jade); }
.gac-scene-tree button > strong, .gac-scene-tree button > small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.gac-scene-tree button > small { color: var(--gac-muted); font-size: 9px; }
.gac-scene-canvas { position: relative; display: flex; flex-direction: column; min-width: 0; min-height: 0; overflow: hidden; background: #080d0b; }
.gac-scene-toolbar { flex: 0 0 auto; display: flex; flex-wrap: wrap; align-items: center; gap: 4px; padding: 6px 12px; border-bottom: 1px solid var(--gac-border); color: #aab9b4; background: #101815; font-size: 11px; }
.gac-scene-toolbar > span { flex: 1 1 130px; }
.gac-scene-toolbar button { min-width: 44px; min-height: 44px; padding: 0 9px; border: 1px solid transparent; border-radius: 8px; color: var(--gac-jade); background: transparent; cursor: pointer; }
.gac-scene-toolbar button:hover, .gac-scene-toolbar button[aria-pressed="true"] { border-color: #355348; background: #1b2e26; }
.gac-scene-toolbar output { min-width: 40px; text-align: center; }
.gac-scene-scroll { flex: 1; min-height: 0; padding: 16px; overflow: auto; }
.gac-scene-size { position: relative; margin: auto; overflow: hidden; }
.gac-scene-artboard { position: relative; transform-origin: top left; background: #000; box-shadow: 0 20px 60px rgba(0,0,0,.55); }
.gac-scene-artboard > img { position: absolute; inset: 0; width: 100%; height: 100%; pointer-events: none; }
.gac-scene-artboard > button { position: absolute; padding: 0; border: 1px solid transparent; background: transparent; cursor: default; }
.gac-scene-artboard > button.is-editable { cursor: move; }
.gac-scene-artboard > button:hover { border-color: rgba(98,214,169,.55); background: rgba(98,214,169,.05); }
.gac-scene-artboard > button.is-selected { border: 2px solid var(--gac-jade); background: rgba(98,214,169,.08); box-shadow: 0 0 0 1px rgba(0,0,0,.7); }
.gac-scene-artboard > button.is-locked.is-selected { border-color: var(--gac-gold); }
.gac-scene-artboard > button:focus-visible { outline: 2px solid var(--gac-jade); outline-offset: 2px; }
.gac-scene-export { display: flex; flex: 0 0 auto; align-items: center; gap: 12px; padding: 9px 14px; border-bottom: 1px solid var(--gac-border); background: var(--gac-panel); font-size: 12px; }
.gac-scene-export > div { flex: 1; min-width: 0; }
.gac-scene-export strong, .gac-scene-export code { display: block; }
.gac-scene-export code { color: var(--gac-muted); overflow-wrap: anywhere; margin-top: 3px; font-size: 11px; user-select: text; }
.gac-scene-export > button { min-width: 32px; min-height: 32px; color: inherit; border: 0; border-radius: 6px; background: transparent; cursor: pointer; }
.gac-scene-reason { margin: 12px; padding: 10px; border-radius: 9px; color: var(--gac-muted); background: var(--gac-panel-2); }
.gac-scene-inspector .gac-lint-list { padding: 10px; }
@container (max-width: 980px) {
  .gac-scene-workspace { grid-template-columns: minmax(0,1fr); }
  .gac-scene-tree-toggle, .gac-scene-inspect-toggle { display: inline-flex; }
  .gac-scene-tree, .gac-scene-inspector { position: absolute; z-index: 85; top: 0; bottom: 0; width: min(88cqw, 350px); visibility: hidden; pointer-events: none; }
  .gac-scene-tree { left: 0; transform: translateX(-105%); box-shadow: 20px 0 50px rgba(0,0,0,.38); }
  .gac-scene-inspector { right: 0; transform: translateX(105%); box-shadow: -20px 0 50px rgba(0,0,0,.38); }
  .gac-scene-tree.is-open, .gac-scene-inspector.is-open { transform: none; visibility: visible; pointer-events: auto; }
  .gac-scene-tree .gac-drawer-close, .gac-scene-inspector .gac-drawer-close { display: block; width: 44px; height: 44px; border: 0; background: transparent; color: var(--gac-text); font-size: 23px; }
  .gac-scene-backdrop.is-visible { display: block; position: absolute; z-index: 80; inset: 0; border: 0; background: rgba(2,7,5,.6); }
  .gac-scene-root .gac-brand { min-width: 0; }
  .gac-scene-root .gac-brand > span:last-child { min-width: 0; }
  .gac-scene-root .gac-brand strong, .gac-scene-root .gac-brand small { max-width: 190px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
}

.gac-empty { flex: 1; min-height: 400px; display: grid; place-content: center; justify-items: center; padding: 36px; text-align: center; }
.gac-empty h2 { margin: 18px 0 6px; font-size: 20px; }
.gac-empty p { max-width: 420px; margin: 0; color: var(--gac-muted); }
.gac-empty-mark { width: 68px; height: 68px; display: grid; place-items: center; border: 1px solid color-mix(in srgb, var(--gac-jade) 35%, var(--gac-border)); border-radius: 22px; color: var(--gac-jade); background: color-mix(in srgb, var(--gac-jade) 9%, transparent); font-size: 28px; }
.gac-loader { width: 30px; height: 30px; border: 3px solid color-mix(in srgb, var(--gac-jade) 20%, transparent); border-top-color: var(--gac-jade); border-radius: 50%; animation: gac-spin .8s linear infinite; }
@keyframes gac-spin { to { transform: rotate(1turn); } }

.gac-welcome { flex: 1; overflow: auto; padding: clamp(24px, 4vw, 56px); background: radial-gradient(circle at 18% 0%, rgba(46, 143, 111, .17), transparent 36%), radial-gradient(circle at 86% 20%, rgba(191, 139, 65, .11), transparent 30%), var(--gac-bg); }
.gac-hero { max-width: 940px; margin: 0 auto 34px; }
.gac-hero h1 { max-width: 780px; margin: 10px 0 12px; font-size: clamp(30px, 4vw, 50px); line-height: 1.02; letter-spacing: -.045em; }
.gac-hero > p { max-width: 680px; margin: 0; color: var(--gac-muted); font-size: 15px; }
.gac-scan-summary { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 24px; }
.gac-scan-summary span { min-height: 44px; padding: 9px 14px; display: flex; align-items: baseline; gap: 7px; border: 1px solid var(--gac-border); border-radius: 12px; color: var(--gac-muted); background: color-mix(in srgb, var(--gac-panel) 86%, transparent); }
.gac-scan-summary strong { color: var(--gac-text); font-size: 17px; }
.gac-recommendations { max-width: 940px; margin: 0 auto; display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 16px; }
.gac-page-card { min-width: 0; overflow: hidden; border: 1px solid var(--gac-border); border-radius: 20px; background: var(--gac-panel); box-shadow: 0 16px 44px rgba(0,0,0,.13); }
.gac-page-featured { grid-row: span 2; border-color: color-mix(in srgb, var(--gac-jade) 42%, var(--gac-border)); }
.gac-page-preview { position: relative; min-height: 152px; padding: 16px; display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 8px; overflow: hidden; background: radial-gradient(circle at 50% 120%, #315047, #101916 70%); }
.gac-page-featured .gac-page-preview { min-height: 230px; }
.gac-page-preview img, .gac-preview-placeholder { width: 100%; min-height: 78px; max-height: 180px; object-fit: contain; align-self: center; border-radius: 10px; filter: drop-shadow(0 8px 12px rgba(0,0,0,.3)); }
.gac-preview-placeholder { background: linear-gradient(100deg, rgba(255,255,255,.04), rgba(255,255,255,.1), rgba(255,255,255,.04)); background-size: 200% 100%; animation: gac-shimmer 1.4s infinite; }
.gac-confidence { position: absolute; left: 14px; bottom: 12px; padding: 5px 9px; border: 1px solid rgba(255,255,255,.13); border-radius: 99px; color: #d9f6ea; background: rgba(8,20,16,.78); font-size: 10px; text-transform: capitalize; backdrop-filter: blur(8px); }
.gac-page-body { padding: 20px; }
.gac-page-title { display: flex; align-items: center; gap: 9px; }
.gac-page-title h2 { margin: 0; font-size: 19px; letter-spacing: -.02em; }
.gac-page-title span { padding: 3px 7px; border-radius: 99px; color: #15251f; background: var(--gac-gold); font-size: 9px; font-weight: 800; text-transform: uppercase; }
.gac-page-body > p { margin: 7px 0 14px; color: var(--gac-muted); }
.gac-reason { padding: 10px 12px; border-left: 2px solid var(--gac-jade); color: var(--gac-muted); background: color-mix(in srgb, var(--gac-jade) 6%, transparent); font-size: 11px; }
.gac-reason strong { display: block; margin-bottom: 3px; color: var(--gac-text); }
.gac-chain { margin: 12px 0; display: flex; flex-wrap: wrap; align-items: center; gap: 4px; color: var(--gac-muted); }
.gac-chain code { max-width: 140px; overflow: hidden; text-overflow: ellipsis; padding: 3px 6px; border-radius: 5px; background: var(--gac-panel-2); font-size: 9px; }
.gac-chain > span { color: var(--gac-gold); font-size: 9px; }
.gac-create { width: 100%; margin-top: 2px; }
.gac-autosave-note { display: block; margin-top: 8px; color: var(--gac-muted); text-align: center; font-size: 9px; }
.gac-text-button { display: block; min-height: 44px; margin: 24px auto 0; border: 0; color: var(--gac-muted); background: transparent; cursor: pointer; }
.gac-text-button:hover { color: var(--gac-jade); }

.gac-workspace { flex: 1; min-height: 0; position: relative; display: grid; grid-template-columns: 276px minmax(420px, 1fr) 300px; }
.gac-assets, .gac-inspector { min-width: 0; min-height: 0; display: flex; flex-direction: column; overflow: hidden; background: var(--gac-panel); }
.gac-assets { border-right: 1px solid var(--gac-border); }
.gac-inspector { border-left: 1px solid var(--gac-border); overflow-y: auto; }
.gac-panel-head { min-height: 67px; padding: 13px 14px 10px; display: flex; align-items: center; justify-content: space-between; border-bottom: 1px solid var(--gac-border); }
.gac-panel-head h2 { margin: 2px 0 0; font-size: 15px; }
.gac-search { position: relative; padding: 11px 12px 7px; display: block; }
.gac-search > span { position: absolute; left: 23px; top: 22px; color: var(--gac-muted); pointer-events: none; }
.gac-search input { width: 100%; height: 44px; padding: 0 10px 0 31px; border: 1px solid var(--gac-border); border-radius: 11px; color: var(--gac-text); background: var(--gac-panel-2); }
.gac-collections { max-height: min(320px, 35vh); flex-shrink: 0; padding: 3px 8px 8px; display: grid; grid-template-columns: 1fr 1fr; gap: 4px; overflow: auto; }
.gac-collections button { min-width: 0; min-height: 44px; padding: 5px 8px; display: flex; align-items: center; justify-content: space-between; gap: 5px; border: 1px solid transparent; border-radius: 8px; color: var(--gac-muted); background: transparent; cursor: pointer; }
.gac-collections button:hover { color: var(--gac-text); background: var(--gac-panel-2); }
.gac-collections button.is-active { border-color: color-mix(in srgb, var(--gac-jade) 24%, var(--gac-border)); color: var(--gac-jade); background: color-mix(in srgb, var(--gac-jade) 8%, transparent); }
.gac-collections button span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.gac-collections button small { color: inherit; opacity: .72; }
.gac-assets-meta { padding: 8px 12px; display: flex; justify-content: space-between; color: var(--gac-muted); font-size: 10px; font-weight: 750; letter-spacing: .04em; text-transform: uppercase; border-top: 1px solid var(--gac-border); }
.gac-replace-hint { margin: 0 10px 7px; padding: 8px 10px; display: grid; gap: 2px; border: 1px solid color-mix(in srgb, var(--gac-jade) 32%, var(--gac-border)); border-radius: 9px; color: var(--gac-muted); background: color-mix(in srgb, var(--gac-jade) 8%, var(--gac-panel)); font-size: 9px; }
.gac-replace-hint strong { color: var(--gac-jade); font-size: 10px; }
.gac-asset-grid { flex: 1; min-height: 0; overflow-y: auto; padding: 8px 10px 20px; display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); align-content: start; gap: 8px; }
.gac-asset-card { min-width: 0; min-height: 150px; padding: 0; overflow: hidden; display: flex; flex-direction: column; border: 1px solid var(--gac-border); border-radius: 12px; color: var(--gac-text); text-align: left; background: var(--gac-panel-2); cursor: grab; }
.gac-asset-card:hover { border-color: color-mix(in srgb, var(--gac-jade) 42%, var(--gac-border)); transform: translateY(-1px); box-shadow: 0 8px 22px rgba(0,0,0,.17); }
.gac-thumb { height: 102px; position: relative; display: grid; place-items: center; overflow: hidden; background-color: #18201e; background-image: linear-gradient(45deg, #202a27 25%, transparent 25%),linear-gradient(-45deg,#202a27 25%,transparent 25%),linear-gradient(45deg,transparent 75%,#202a27 75%),linear-gradient(-45deg,transparent 75%,#202a27 75%); background-size: 20px 20px; background-position: 0 0,0 10px,10px -10px,-10px 0; }
.gac-thumb img { width: 88%; height: 88%; object-fit: contain; filter: drop-shadow(0 6px 8px rgba(0,0,0,.25)); }
.gac-shimmer { width: 100%; height: 100%; background: linear-gradient(100deg, transparent, rgba(255,255,255,.08), transparent); background-size: 200% 100%; animation: gac-shimmer 1.4s infinite; }
@keyframes gac-shimmer { to { background-position: -200% 0; } }
.gac-readonly { position: absolute; top: 6px; right: 6px; padding: 2px 5px; border-radius: 5px; color: #eed9a8; background: rgba(20,18,13,.76); font-size: 8px; }
.gac-asset-copy { min-width: 0; padding: 8px 9px 9px; display: grid; }
.gac-asset-copy strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 10px; }
.gac-asset-copy small { margin-top: 2px; color: var(--gac-muted); font-size: 9px; }
.gac-panel-empty { padding: 24px 14px; color: var(--gac-muted); text-align: center; }

.gac-canvas-shell { min-width: 0; min-height: 0; position: relative; overflow: hidden; background-color: #0c1110; background-image: radial-gradient(circle at center, rgba(63,118,98,.12), transparent 55%), linear-gradient(rgba(255,255,255,.025) 1px,transparent 1px),linear-gradient(90deg,rgba(255,255,255,.025) 1px,transparent 1px); background-size: auto,24px 24px,24px 24px; }
.gac-canvas-shell.is-panning, .gac-canvas-shell.is-panning * { cursor: grabbing !important; }
.gac-canvas-topline { position: absolute; z-index: 45; left: 14px; right: 14px; top: 12px; min-height: 38px; padding: 7px 10px; display: flex; align-items: center; gap: 8px; border: 1px solid rgba(255,255,255,.1); border-radius: 10px; color: #aab9b4; background: rgba(12,18,16,.82); backdrop-filter: blur(12px); font-size: 10px; box-shadow: 0 8px 26px rgba(0,0,0,.16); }
.gac-canvas-topline i { width: 7px; height: 7px; display: inline-block; border-radius: 50%; background: var(--gac-jade); box-shadow: 0 0 12px rgba(98,214,169,.55); }
.gac-canvas-topline strong { color: #f1f7f4; }
.gac-canvas-topline > span:nth-child(2) { margin-left: auto; }
.gac-canvas-topline button { min-height: 44px; padding: 0 8px; border: 0; color: var(--gac-jade); background: transparent; cursor: pointer; }
.gac-save-state { margin-left: auto; color: #aab9b4; white-space: nowrap; }
.gac-save-state.is-pending, .gac-save-state.is-saving { color: #e5c37c; }
.gac-save-state.is-error { color: #ff9ca2; }
.gac-save-state.is-saved { color: #86d9ba; }
.gac-selection-tools { position: absolute; z-index: 47; left: 50%; top: 58px; max-width: calc(100% - 28px); min-height: 42px; padding: 4px; transform: translateX(-50%); display: flex; align-items: center; gap: 3px; overflow-x: auto; border: 1px solid rgba(117,225,184,.18); border-radius: 11px; color: #b5c7c0; background: rgba(13,22,19,.92); backdrop-filter: blur(12px); box-shadow: 0 10px 30px rgba(0,0,0,.25); }
.gac-selection-tools > span { padding: 0 8px; white-space: nowrap; color: #75e1b8; font-size: 9px; font-weight: 800; text-transform: uppercase; }
.gac-selection-tools button { min-height: 44px; padding: 0 9px; white-space: nowrap; border: 0; border-radius: 7px; color: #dce9e4; background: transparent; cursor: pointer; }
.gac-selection-tools button:hover:not(:disabled) { background: rgba(255,255,255,.08); }
.gac-selection-tools button:disabled { opacity: .34; cursor: not-allowed; }
.gac-canvas-transform { position: absolute; transform-origin: 0 0; box-shadow: 0 30px 80px rgba(0,0,0,.38); }
.gac-artboard { position: relative; overflow: hidden; background: #14201d; }
.gac-safe-area { position: absolute; z-index: 9995; border: 1px dashed rgba(111,224,181,.35); pointer-events: none; }
.gac-guide { position: absolute; z-index: 9997; display: block; pointer-events: none; background: #ffbd57; box-shadow: 0 0 0 1px rgba(78,42,3,.35), 0 0 9px rgba(255,189,87,.6); }
.gac-guide.is-vertical { top: 0; bottom: 0; width: 1px; }
.gac-guide.is-horizontal { left: 0; right: 0; height: 1px; }
.gac-design-element { position: absolute; user-select: none; touch-action: none; cursor: move; }
.gac-design-element.is-selected { outline: 2px solid #75e1b8; outline-offset: 2px; }
.gac-design-element.is-locked { cursor: default; }
.gac-design-group { position: absolute; z-index: 9996; border: 2px dashed #75e1b8; outline: 1px solid rgba(6,32,25,.7); outline-offset: 2px; background: rgba(117,225,184,.035); cursor: move; touch-action: none; }
.gac-design-group::after { content: ''; position: absolute; inset: 6px; border: 1px dashed rgba(117,225,184,.28); pointer-events: none; }
.gac-element-image { width: 100%; height: 100%; display: block; pointer-events: none; }
.gac-element-image.is-keep-aspect { object-fit: contain; }
.gac-element-image.is-keep-aspect-covered { object-fit: cover; }
.gac-element-image.is-scale { object-fit: fill; }
.gac-element-image.is-tile { object-fit: none; }
.gac-primitive { position: absolute; inset: 0; display: block; border-radius: 3px; pointer-events: none; }
.gac-primitive-panel { border: 2px solid rgba(217,172,95,.72); box-shadow: inset 0 0 0 2px rgba(0,0,0,.16), 0 14px 32px rgba(0,0,0,.22); }
.gac-primitive-button { border: 2px solid rgba(217,172,95,.75); border-radius: 10px; box-shadow: inset 0 0 20px rgba(255,255,255,.04); }
.gac-element-text { position: absolute; inset: 0; display: grid; place-items: center; padding: 4px; text-align: center; line-height: 1.12; font-weight: 700; text-shadow: 0 1px 3px rgba(0,0,0,.55); pointer-events: none; white-space: pre-wrap; }
.gac-selection-label { position: absolute; left: -2px; bottom: calc(100% + 5px); max-width: 220px; padding: 4px 7px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; border-radius: 5px; color: #072019; background: #75e1b8; font-size: 10px; font-weight: 750; pointer-events: none; }
.gac-resize-handle { position: absolute; right: -8px; bottom: -8px; width: 16px; height: 16px; border: 3px solid #75e1b8; border-radius: 3px; background: #10241d; cursor: nwse-resize; }
.gac-lock { position: absolute; left: 10px; top: 10px; padding: 5px 8px; border: 1px solid rgba(255,255,255,.13); border-radius: 7px; color: rgba(255,255,255,.72); background: rgba(6,14,11,.6); font-size: 9px; backdrop-filter: blur(7px); pointer-events: none; }
.gac-canvas-actions { position: absolute; z-index: 48; left: 14px; bottom: 14px; max-width: calc(100% - 28px); min-height: 52px; padding: 4px; display: flex; align-items: center; overflow-x: auto; border: 1px solid rgba(255,255,255,.11); border-radius: 11px; background: rgba(12,18,16,.86); backdrop-filter: blur(12px); box-shadow: 0 9px 26px rgba(0,0,0,.22); }
.gac-canvas-actions button { min-width: 44px; height: 44px; border: 0; border-radius: 7px; color: #dbe7e2; background: transparent; cursor: pointer; }
.gac-canvas-actions button:hover { background: rgba(255,255,255,.08); }
.gac-canvas-actions span { width: 50px; color: #9eada7; text-align: center; font-size: 10px; }
.gac-add-bar { position: absolute; z-index: 48; left: 50%; bottom: 78px; max-width: calc(100% - 28px); min-height: 52px; padding: 4px 5px; transform: translateX(-50%); display: flex; align-items: center; gap: 3px; overflow-x: auto; border: 1px solid rgba(255,255,255,.11); border-radius: 12px; background: rgba(12,18,16,.88); backdrop-filter: blur(12px); box-shadow: 0 9px 26px rgba(0,0,0,.22); }
.gac-add-bar > span { padding: 0 7px; color: var(--gac-muted); font-size: 9px; font-weight: 800; text-transform: uppercase; }
.gac-add-bar button { min-width: 44px; min-height: 44px; padding: 0 9px; border: 0; border-radius: 8px; color: #dbe7e2; background: transparent; cursor: pointer; }
.gac-add-bar button:disabled { opacity: .55; cursor: wait; }
.gac-add-bar button:hover { color: var(--gac-jade); background: rgba(255,255,255,.07); }
.gac-busy { position: absolute; z-index: 55; inset: 0; display: grid; place-content: center; justify-items: center; gap: 12px; color: #eff8f4; background: rgba(8,14,12,.68); backdrop-filter: blur(4px); }

.gac-inspector-kind { padding: 12px 14px; display: grid; gap: 5px; border-bottom: 1px solid var(--gac-border); }
.gac-inspector-kind span { width: max-content; padding: 3px 7px; border-radius: 6px; color: var(--gac-jade); background: color-mix(in srgb, var(--gac-jade) 9%, transparent); font-size: 10px; font-weight: 750; }
.gac-inspector-kind code { overflow: hidden; color: var(--gac-muted); font-size: 9px; text-overflow: ellipsis; }
.gac-inspector-section { padding: 14px; border-bottom: 1px solid var(--gac-border); }
.gac-editable-fields { min-width: 0; margin: 0; padding: 0; border: 0; }
.gac-inspector-section h3 { margin: 0 0 11px; color: var(--gac-muted); font-size: 10px; letter-spacing: .09em; text-transform: uppercase; }
.gac-property-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 7px; }
.gac-property-grid label, .gac-field { min-width: 0; display: grid; gap: 5px; color: var(--gac-muted); font-size: 10px; }
.gac-property-grid input { width: 100%; }
.gac-field { margin-top: 10px; }
.gac-field input, .gac-field select, .gac-field textarea { width: 100%; min-width: 0; }
.gac-field textarea { height: auto; min-height: 76px; padding: 10px 11px; resize: vertical; }
.gac-checkbox-field { display: flex; align-items: center; justify-content: space-between; min-height: 44px; font-size: 12px; }
.gac-checkbox-field input[type="checkbox"] { width: 18px; height: 18px; padding: 0; accent-color: var(--gac-jade); }
.gac-field input[type="range"] { height: 30px; padding: 0; accent-color: var(--gac-jade); }
.gac-help, .gac-provenance { margin: 9px 0 0; color: var(--gac-muted); font-size: 10px; line-height: 1.55; }
.gac-quality { display: inline-flex; margin-top: 10px; padding: 3px 7px; border-radius: 99px; font-size: 9px; text-transform: capitalize; }
.gac-exact { color: #89e4be; background: rgba(45,173,126,.12); }
.gac-inferred { color: #ecd29a; background: rgba(215,170,95,.12); }
.gac-manual { color: #b8c2ff; background: rgba(126,139,239,.12); }
.gac-inspector-actions { padding: 12px 14px; display: grid; grid-template-columns: 1fr 1fr; gap: 7px; }
.gac-inspector-actions button { min-height: 44px; border: 1px solid var(--gac-border); border-radius: 9px; color: var(--gac-text); background: var(--gac-panel-2); cursor: pointer; }
.gac-inspector-actions button.is-danger { color: var(--gac-danger); }
.gac-inspector-actions button:disabled { opacity: .4; }
.gac-verification-issues { max-height: 200px; overflow: auto; margin: 10px 0; padding: 0; list-style: none; }
.gac-verification-issues li { display: grid; gap: 4px; margin: 6px 0; padding: 8px; border-left: 2px solid var(--gac-gold); background: var(--gac-panel-2); overflow-wrap: anywhere; font-size: 11px; line-height: 1.5; }
.gac-verification-issues li.is-error { border-color: var(--gac-danger); }
.gac-verification-issues strong { color: var(--gac-muted); font-size: 9px; letter-spacing: .05em; }
.gac-lint-summary { padding: 10px; display: grid; gap: 3px; border-radius: 9px; background: var(--gac-panel-2); }
.gac-lint-summary strong.is-pass { color: var(--gac-jade); }
.gac-lint-summary strong.is-fail { color: var(--gac-danger); }
.gac-lint-summary span { color: var(--gac-muted); font-size: 10px; }
.gac-lint-list { margin-top: 7px; display: grid; gap: 5px; }
.gac-lint-list button { min-height: 46px; padding: 7px 8px; display: grid; gap: 2px; border: 0; border-left: 2px solid var(--gac-border); color: var(--gac-text); text-align: left; background: transparent; cursor: pointer; }
.gac-lint-list button.is-error { border-color: var(--gac-danger); }
.gac-lint-list button.is-warning { border-color: var(--gac-gold); }
.gac-lint-list button strong { font-size: 8px; letter-spacing: .06em; }
.gac-lint-list button span { color: var(--gac-muted); font-size: 9px; }
.gac-layer-list { display: grid; gap: 2px; }
.gac-layer-list button { min-width: 0; min-height: 44px; padding: 0 7px; display: grid; grid-template-columns: 20px minmax(0,1fr) auto; align-items: center; gap: 5px; border: 0; border-radius: 7px; color: var(--gac-muted); text-align: left; background: transparent; cursor: pointer; }
.gac-layer-list button:hover, .gac-layer-list button.is-selected { color: var(--gac-text); background: var(--gac-panel-2); }
.gac-layer-list button.is-hidden { opacity: .5; }
.gac-layer-list button > span { color: var(--gac-jade); text-align: center; }
.gac-layer-list button strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 10px; }
.gac-layer-list button small { font-size: 8px; }
.gac-exported code { display: block; margin-bottom: 9px; overflow-wrap: anywhere; color: var(--gac-muted); font-size: 9px; }
.gac-exported button { width: 100%; min-height: 44px; border: 1px solid var(--gac-border); border-radius: 8px; color: var(--gac-text); background: var(--gac-panel-2); }
.gac-exported p { font-weight: 800; }
.gac-exported p.is-pass { color: var(--gac-jade); }
.gac-exported p.is-partial { color: var(--gac-gold); }
.gac-exported p.is-fail { color: var(--gac-danger); }
.gac-toast { position: absolute; z-index: 100; top: 76px; left: 50%; max-width: min(620px, calc(100% - 24px)); min-height: 44px; padding: 9px 12px; transform: translateX(-50%); display: flex; align-items: center; gap: 12px; border: 1px solid var(--gac-border); border-radius: 11px; color: var(--gac-text); background: var(--gac-panel); box-shadow: 0 18px 54px rgba(0,0,0,.3); }
.gac-toast.is-error { border-color: color-mix(in srgb, var(--gac-danger) 50%, var(--gac-border)); color: var(--gac-danger); }
.gac-toast button { min-height: 30px; margin-left: auto; border: 0; color: inherit; background: transparent; cursor: pointer; }
.gac-godot-note { position: absolute; z-index: 20; right: 14px; bottom: 14px; max-width: 300px; padding: 9px 11px; border: 1px solid var(--gac-border); border-radius: 9px; color: var(--gac-muted); background: var(--gac-panel); font-size: 9px; }
.gac-backdrop { display: none; }
.gac-focus { position: fixed; z-index: 10000; inset: 0; width: 100vw; height: 100vh; min-height: 0; }
.gac-focus .gac-workspace { grid-template-columns: minmax(0,1fr); }
.gac-focus .gac-assets, .gac-focus .gac-inspector { display: none; }
@media (max-width: 1180px) {
  .gac-brand > span:last-child { display: none; }
  .gac-workspace { grid-template-columns: 226px minmax(360px, 1fr) 260px; }
  .gac-asset-grid { grid-template-columns: 1fr; }
  .gac-header { gap: 6px; }
  .gac-button { padding-inline: 10px; }
}
/* The embedded editor can be much narrower than the browser viewport when
   Harness navigation is open. AssetStudio assigns these classes from a root
   ResizeObserver, so drawers engage from the space actually available. */
.gac-root.gac-compact { height: calc(100vh - 96px); min-height: 620px; }
.gac-root.gac-compact .gac-header { min-height: 58px; gap: 6px; flex-wrap: wrap; }
.gac-root.gac-compact .gac-brand > span:last-child { display: none; }
.gac-root.gac-compact .gac-project { width: min(36cqw, 180px); min-width: 120px; }
.gac-root.gac-compact .gac-brand { margin-right: auto; }
.gac-root.gac-compact .gac-brand-mark { width: 44px; height: 44px; }
.gac-root.gac-compact .gac-workspace { grid-template-columns: minmax(0,1fr); }
.gac-root.gac-compact .gac-assets, .gac-root.gac-compact .gac-inspector { position: absolute; z-index: 85; top: 0; bottom: 0; width: min(88cqw, 350px); transition: transform .18s ease; box-shadow: 20px 0 50px rgba(0,0,0,.38); }
.gac-root.gac-compact .gac-assets { left: 0; transform: translateX(-105%); }
.gac-root.gac-compact .gac-inspector { right: 0; transform: translateX(105%); box-shadow: -20px 0 50px rgba(0,0,0,.38); }
.gac-root.gac-compact .gac-assets.is-open, .gac-root.gac-compact .gac-inspector.is-open { transform: translateX(0); }
.gac-root.gac-compact .gac-drawer-close { width: 44px; height: 44px; display: grid; place-items: center; border: 0; color: var(--gac-text); background: transparent; font-size: 23px; }
.gac-root.gac-compact .gac-backdrop { position: absolute; z-index: 80; inset: 0; border: 0; background: rgba(2,7,5,.6); }
.gac-root.gac-compact .gac-backdrop.is-visible { display: block; }
.gac-root.gac-compact .gac-recommendations { grid-template-columns: 1fr; }
.gac-root.gac-compact .gac-page-featured { grid-row: auto; }
.gac-root.gac-compact .gac-page-featured .gac-page-preview { min-height: 180px; }
.gac-root.gac-compact .gac-layout-actions { grid-template-columns: 1fr; }
.gac-root.gac-compact .gac-layout-actions article { min-height: 0; display: grid; grid-template-columns: 42px minmax(0,1fr) auto; }
.gac-root.gac-compact .gac-layout-actions article > span { grid-row: 1 / 3; }
.gac-root.gac-compact .gac-layout-actions article:first-child > div { grid-column: 2; }
.gac-root.gac-compact .gac-layout-actions article:first-child > button { grid-column: 3; grid-row: 1 / 3; }
.gac-root.gac-compact .gac-layout-actions article:nth-child(2) > div { grid-column: 2 / 4; }
.gac-root.gac-compact .gac-layout-actions article:nth-child(2) > select { grid-column: 2; width: 100%; max-width: none; }
.gac-root.gac-compact .gac-layout-actions article:nth-child(2) > button { grid-column: 3; grid-row: 2; }
.gac-root.gac-compact .gac-add-bar { left: auto; right: 12px; transform: none; }
.gac-root.gac-compact .gac-add-bar > span { display: none; }
.gac-root.gac-compact .gac-selection-tools { left: 12px; right: 12px; transform: none; }

.gac-root.gac-narrow { min-height: 590px; }
.gac-root.gac-narrow .gac-header { padding-inline: 7px; }
.gac-root.gac-narrow .gac-brand-mark { width: 44px; height: 44px; }
.gac-root.gac-narrow .gac-button { padding-inline: 9px; }
.gac-root.gac-narrow .gac-welcome { padding: 24px 15px 40px; }
.gac-root.gac-narrow .gac-hero h1 { font-size: 31px; }
.gac-root.gac-narrow .gac-scan-summary span { flex: 1 1 30%; justify-content: center; padding-inline: 8px; display: grid; text-align: center; }
.gac-root.gac-narrow .gac-layout-actions article { align-items: start; grid-template-columns: 42px minmax(0,1fr); }
.gac-root.gac-narrow .gac-layout-actions article > span { grid-row: 1 / 4; }
.gac-root.gac-narrow .gac-layout-actions article:first-child > div,
.gac-root.gac-narrow .gac-layout-actions article:first-child > button,
.gac-root.gac-narrow .gac-layout-actions article:nth-child(2) > div,
.gac-root.gac-narrow .gac-layout-actions article:nth-child(2) > select,
.gac-root.gac-narrow .gac-layout-actions article:nth-child(2) > button { grid-column: 2; grid-row: auto; }
.gac-root.gac-narrow .gac-layout-actions article > button { justify-self: start; }
.gac-root.gac-narrow .gac-page-body { padding: 16px; }
.gac-root.gac-narrow .gac-page-preview { min-height: 144px; }
.gac-root.gac-narrow .gac-canvas-topline > span:nth-child(2) { display: none; }
.gac-root.gac-narrow .gac-add-bar button { padding-inline: 7px; font-size: 10px; }
.gac-root.gac-narrow .gac-selection-tools button:nth-of-type(n+5) { display: none; }

@media (max-width: 820px) {
  /* Landing typography gets a viewport fallback before ResizeObserver's
     first frame; functional layout is driven by gac-compact/gac-narrow. */
  .gac-root { height: calc(100vh - 96px); }
  .gac-brand-mark { width: 36px; height: 36px; }
}
@media (max-width: 620px) {
  .gac-welcome { padding: 24px 15px 40px; }
  .gac-hero h1 { font-size: 31px; }
  .gac-scan-summary span { flex: 1 1 30%; justify-content: center; padding-inline: 8px; }
  .gac-scan-summary span { display: grid; text-align: center; }
  .gac-page-body { padding: 16px; }
  .gac-page-preview { min-height: 144px; }
  .gac-canvas-topline > span:nth-child(2) { display: none; }
}

.gac-project-trigger { width: 100%; min-height: 38px; padding: 8px 10px; display: flex; align-items: center; justify-content: center; gap: 9px; border: 0; border-radius: 8px; color: inherit; background: transparent; cursor: pointer; }
.gac-project-trigger:hover { background: color-mix(in srgb, currentColor 9%, transparent); }
.gac-project-trigger strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 12px; }
.gac-project-trigger span { color: #62d6a9; font-size: 15px; }
.gac-project-overlay { position: absolute; z-index: 12000; inset: 10px 10px 10px auto; width: clamp(420px, 46%, 760px); max-width: calc(100% - 64px); display: grid; grid-template-rows: 68px minmax(0,1fr); pointer-events: auto; overflow: hidden; border: 1px solid #2a3733; border-radius: 14px; color: #eff7f3; background: #0d1211; box-shadow: -28px 0 100px rgba(0,0,0,.48); }
.gac-project-header { padding: 9px 14px; display: flex; align-items: center; gap: 18px; border-bottom: 1px solid #2a3733; background: #131a18; }
.gac-project-header h1 { margin: 1px 0 0; font-size: 17px; }
.gac-project-header label { margin-left: auto; display: flex; align-items: center; gap: 8px; color: #9aaba5; font-size: 11px; }
.gac-project-header select { min-width: 180px; height: 40px; padding: 0 10px; border: 1px solid #2a3733; border-radius: 9px; color: #eff7f3; background: #1a2421; }
.gac-project-header > button { width: 42px; height: 42px; border: 0; border-radius: 9px; color: #eff7f3; background: #1a2421; font-size: 24px; cursor: pointer; }
.gac-project-body { min-height: 0; overflow: hidden; }
.gac-project-body > .gac-root { height: 100%; min-height: 0; }
.gac-project-empty { height: 100%; display: grid; place-content: center; text-align: center; color: #9aaba5; }
.gac-project-empty h2 { margin: 0; color: #eff7f3; }
@media (max-width: 620px) { .gac-project-overlay { inset: 0 0 0 auto; width: calc(100% - 56px); max-width: none; border-block: 0; border-right: 0; border-radius: 14px 0 0 14px; } .gac-project-header label span { display: none; } .gac-project-header select { min-width: 110px; max-width: 42vw; } }

.gac-runtime-import label{display:flex;align-items:center;gap:8px;margin-top:12px;font-size:12px;line-height:1.5}.gac-runtime-import input[type=number]{width:70px}.gac-runtime-import input[type=checkbox]{flex:none}.gac-runtime-import p{max-width:650px}
.gac-runtime-import input[type=number] { min-height: 40px; padding: 6px 10px; border: 1px solid var(--gac-border); border-radius: 8px; color: var(--gac-text); background: var(--gac-panel-2); }
.gac-capture-action { display: flex; align-items: center; flex-wrap: wrap; gap: 12px; margin-top: 16px; }
.gac-capture-action > span { color: var(--gac-muted); font-size: 12px; }
.gac-library-tabs { display: flex; gap: 4px; padding: 7px 10px; border-bottom: 1px solid var(--gac-border); }
.gac-library-tabs button { flex: 1; min-height: 40px; border: 1px solid transparent; border-radius: 8px; color: var(--gac-muted); background: transparent; cursor: pointer; }
.gac-library-tabs button[aria-selected=true] { color: var(--gac-jade); border-color: var(--gac-border); background: var(--gac-panel-2); }
.gac-library-content { display: flex; flex-direction: column; flex: 1; min-height: 0; }
.gac-layer-panel { overflow: auto; padding: 10px; }
.gac-retry-previews { margin: 0 10px 8px; }
.gac-thumb-state { position: absolute; inset: 0; display: grid; place-content: center; padding: 8px; color: var(--gac-muted); font-size: 11px; text-align: center; }
.gac-image-placeholder { position: absolute; inset: 0; display: grid; place-content: center; padding: 8px; border: 1px dashed var(--gac-gold); background: rgba(28,37,33,.92); color: var(--gac-text); font-size: 12px; text-align: center; overflow: hidden; }
.gac-image-placeholder strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.gac-runtime-notice { display: grid; gap: 4px; }
.gac-runtime-notice strong { color: var(--gac-text); }
.gac-tree-legend { padding: 0 12px; color: var(--gac-muted); font-size: 10px; line-height: 1.7; }
.gac-scene-tree > button.is-reference { opacity: .7; }
.gac-scene-artboard > button.is-editable { border: 1px dashed rgba(98,214,169,.6); }
.gac-scene-artboard > button.is-highlighted { outline: 2px solid var(--gac-jade); background: rgba(98,214,169,.12); }
.gac-scene-export > div { min-width: 0; flex: 1; }
.gac-scene-export code { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.gac-scene-export > button { flex-shrink: 0; min-height: 36px; padding: 0 8px; border: 1px solid var(--gac-border); border-radius: 8px; color: var(--gac-text); background: var(--gac-panel-2); }
.gac-scene-root .gac-header { flex-wrap: wrap; }
.gac-scene-root .gac-brand { min-width: 0; flex: 1 1 150px; }
.gac-scene-root .gac-brand > span:last-child { display: block; min-width: 0; }
.gac-scene-root .gac-brand strong, .gac-scene-root .gac-brand small { display: block; max-width: 260px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
@container (max-width: 860px) { .gac-scene-root .gac-brand-mark { display: none; } .gac-scene-root .gac-header { gap: 6px; } }
`

export function installStyles(): void {
  if (typeof document === 'undefined' || document.getElementById('ui-studio-styles')) return
  const element = document.createElement('style')
  element.id = 'ui-studio-styles'
  element.textContent = styles
  document.head.appendChild(element)
}
