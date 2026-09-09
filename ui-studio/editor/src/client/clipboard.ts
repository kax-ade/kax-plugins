/** Opaque plugin frames lack Clipboard API access, but support user-initiated
 * selection copying. Keep the fallback inside the click's activation. */
export async function copyText(value: string): Promise<void> {
  if (navigator.clipboard) {
    try { await navigator.clipboard.writeText(value); return } catch { /* Try selection copying. */ }
  }
  const previous = document.activeElement as HTMLElement | null
  const field = document.createElement('textarea')
  field.value = value
  field.readOnly = true
  field.style.cssText = 'position:fixed;opacity:0;pointer-events:none'
  document.body.appendChild(field)
  field.select()
  try {
    if (!document.execCommand('copy')) throw new Error('This browser could not copy the export path.')
  } finally { field.remove(); previous?.focus({ preventScroll: true }) }
}
