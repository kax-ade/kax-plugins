import React from 'react'

import { AssetStudio } from './AssetStudio.js'
import type { UiStudioInjectedProps } from './contracts.js'

export function UiStudioView(props: UiStudioInjectedProps): React.ReactElement {
  return <AssetStudio {...props} />
}
