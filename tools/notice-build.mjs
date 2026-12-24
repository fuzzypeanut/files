// Run beside web/ in the exported browser sources. The platform collector must
// inspect the exact module bytes produced by the independent Web.Dockerfile build.
import {readFileSync} from 'node:fs'
import config from './web/vite.config.mjs'

config.plugins.push({
  name: 'verify-notice-build',
  writeBundle() {
    if (!readFileSync('dist/main.js').equals(readFileSync('expected.js'))) {
      throw new Error('Notice collection produced a different Files module')
    }
  }
})
export default config
