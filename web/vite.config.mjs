import {defineConfig} from 'vite'
import {svelte, vitePreprocess} from '@sveltejs/vite-plugin-svelte'
import {notices} from './notices.mjs'

// The signed entry carries its stylesheet as a constructable sheet: the Shell CSP forbids inline <style>.
export default defineConfig({
  plugins:[svelte({preprocess:vitePreprocess({script:true})}), {
    name:'signed-entry-styles',
    enforce:'post',
    generateBundle(_options, bundle) {
      const entry = bundle['main.js']
      const css = Object.values(bundle).filter(file => file.type === 'asset' && file.fileName.endsWith('.css'))
      if (!entry || entry.type !== 'chunk' || css.length !== 1) throw new Error('Expected one signed entry and stylesheet')
      entry.code += '\nconst filesStyles = ' + JSON.stringify(String(css[0].source)) + ';\n'
      delete bundle[css[0].fileName]
    }
  }, notices()],
  build:{
    target:'es2022',
    minify:'esbuild',
    lib:{entry:'web/main.ts',formats:['es'],fileName:()=>'main.js'},
    rollupOptions:{output:{inlineDynamicImports:true}}
  }
})
