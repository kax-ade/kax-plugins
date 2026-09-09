// @vitest-environment jsdom
import React from 'react'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'

import { GodotProjectButton, GodotProjectOverlay } from '../../src/client/ProjectPage.js'

describe('Godot project page', () => {
  it('opens from the sidebar without requiring a Session', async () => {
    render(<><GodotProjectButton wide/><GodotProjectOverlay useWorkspaces={selector => selector({ items: [] })} propsFor={() => { throw new Error('No workspace should be resolved') }}/></>)
    await userEvent.click(screen.getByRole('button', { name: 'Open UI Studio' }))
    const panel = screen.getByRole('complementary', { name: 'UI Studio project panel' })
    expect(panel.getAttribute('aria-modal')).toBeNull()
    expect(screen.getByText('No workspace is registered')).toBeTruthy()
  })
})
