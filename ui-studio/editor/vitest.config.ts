import { defineConfig } from 'vitest/config'

export default defineConfig({
  test: {
    // Independent QA may leave executable evidence under artifacts/qa. Keep
    // release tests deterministic and scoped to the maintained product suite.
    include: ['tests/**/*.test.ts', 'tests/**/*.test.tsx'],
  },
})
