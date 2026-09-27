import { useEffect, type RefObject } from 'react'

// Both editors turn their persistent sidebars into modal drawers in narrow panes.
export function useDrawerFocus(root: RefObject<HTMLElement>, selector: string | undefined): void {
  useEffect(() => {
    const container = root.current
    const panel = selector ? container?.querySelector<HTMLElement>(selector) : undefined
    if (!container || !panel) return
    let release: (() => void) | undefined
    const update = () => {
      const modal = getComputedStyle(panel).position === 'absolute'
      if (!modal) { release?.(); release = undefined; return }
      if (release) return
      const previous = document.activeElement as HTMLElement | null
      const controls = () => [...panel.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), a[href], [tabindex="0"]')]
        .filter(element => element.getClientRects().length > 0 && getComputedStyle(element).visibility !== 'hidden')
      const first = () => controls()[0]?.focus()
      const keydown = (event: KeyboardEvent) => {
        if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); panel.querySelector<HTMLButtonElement>('.gac-drawer-close')?.click(); return }
        if (event.key !== 'Tab') return
        const items = controls(); const index = items.indexOf(document.activeElement as HTMLElement)
        if (!items.length) { event.preventDefault(); return }
        if (index < 0 || (event.shiftKey ? index === 0 : index === items.length - 1)) {
          event.preventDefault(); items[event.shiftKey ? items.length - 1 : 0].focus()
        }
      }
      const focus = (event: FocusEvent) => { if (!panel.contains(event.target as Node)) first() }
      panel.setAttribute('role', 'dialog'); panel.setAttribute('aria-modal', 'true')
      document.addEventListener('keydown', keydown, true); document.addEventListener('focusin', focus)
      first()
      release = () => {
        document.removeEventListener('keydown', keydown, true); document.removeEventListener('focusin', focus)
        panel.removeAttribute('role'); panel.removeAttribute('aria-modal')
        if (previous?.isConnected) previous.focus()
      }
    }
    update()
    const observer = new ResizeObserver(update); observer.observe(container)
    return () => { observer.disconnect(); release?.() }
  }, [root, selector])
}
