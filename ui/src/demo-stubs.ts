// Browser stand-ins for the two Node imports of tests/helpers.ts (aliased in vite.demo.config.ts).
export const readFileSync = () => ""
export const expect = () => ({ toMatchObject() {} })
