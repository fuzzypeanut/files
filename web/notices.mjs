// Puts the license texts of the npm packages in a bundle, fonts included, inside the bundle itself (platform PRD 0061,
// N-1 to N-5), so every copy of the module carries them. The list is what Vite rendered, not a hand-maintained one, and
// the build fails when a bundled package has no license text.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';

const lock = () => JSON.parse(readFileSync('package-lock.json', 'utf8')).packages;

/** The directory of the package a module belongs to, named as package-lock.json names it. */
function packageOf(id) {
  const file = id.replace(/^\0/, '').split('?')[0];
  const at = file.lastIndexOf('/node_modules/');
  if (at < 0) return null; // first-party source
  const parts = file.slice(at + '/node_modules/'.length).split('/');
  const name = parts.slice(0, parts[0].startsWith('@') ? 2 : 1).join('/');
  return path.relative(process.cwd(), file.slice(0, at) + '/node_modules/' + name);
}

/** The packages of the rendered modules, each with the packages its own modules import. */
function rendered(chunk, imports) {
  const found = new Map();
  for (const [id, module] of Object.entries(chunk.modules)) {
    const location = packageOf(id);
    // The JavaScript of a stylesheet is empty, but its content, for example a font, is in the bundle.
    if (!location || !(module.renderedLength > 0 || /\.css($|\?)/.test(id))) continue;
    if (!found.has(location)) found.set(location, new Set());
    for (const imported of imports(id)) found.get(location).add(packageOf(imported));
  }
  return found;
}

/** Adds what a pre-built package, one that imports none of its dependencies, already contains. */
function withEmbedded(found, packages) {
  const resolve = (from, name) => {
    for (let base = from; ; base = base.slice(0, Math.max(base.lastIndexOf('/node_modules/'), 0))) {
      const candidate = (base ? base + '/' : '') + 'node_modules/' + name;
      if (packages[candidate] && existsSync(candidate)) return candidate;
      if (!base) return null;
    }
  };
  const runtime = location => Object.keys({ ...packages[location]?.dependencies, ...packages[location]?.optionalDependencies })
    // A package limited to an operating system or processor is a native Node addon, which no bundle contains.
    .map(name => resolve(location, name)).filter(found => found && !packages[found].cpu && !packages[found].os);
  const all = new Set(found.keys());
  for (const [location, imported] of found) {
    const queue = runtime(location);
    if (queue.some(dependency => imported.has(dependency))) continue;
    while (queue.length) {
      const next = queue.shift();
      if (all.has(next)) continue;
      all.add(next);
      queue.push(...runtime(next));
    }
  }
  return all;
}

/** The license and notice files of a package, or the license section of its README. For a package that publishes
 *  neither, licenses/NAME-VERSION.txt holds its upstream text, so another version needs another look. */
export function licenseText(directory, reviewed) {
  const names = readdirSync(directory).sort();
  const texts = names.filter(name => /^(licen[cs]e|copying|notice|ofl)([.-].*)?$/i.test(name))
    .map(name => readFileSync(path.join(directory, name), 'utf8').trim());
  if (texts.length) return texts.join('\n\n');
  const readme = names.find(name => /^readme(\.|$)/i.test(name));
  const section = readme && readFileSync(path.join(directory, readme), 'utf8').split(/^#+ *licen[cs]e.*$/im)[1]?.trim();
  // A bare license name or link is not its text.
  if (section && /permission is hereby granted/i.test(section)) return section;
  return reviewed && existsSync(reviewed) ? readFileSync(reviewed, 'utf8').trim() : null;
}

export function notices() {
  return {
    name: 'license-notices',
    enforce: 'post',
    generateBundle(_options, bundle) {
      const packages = lock();
      const imports = id => {
        const module = this.getModuleInfo(id);
        return module ? [...module.importedIds, ...module.dynamicallyImportedIds] : [];
      };
      for (const chunk of Object.values(bundle)) {
        if (chunk.type !== 'chunk') continue;
        const users = new Map();
        const missing = [];
        for (const location of [...withEmbedded(rendered(chunk, imports), packages)].sort()) {
          const { name, version, license } = JSON.parse(readFileSync(path.join(location, 'package.json'), 'utf8'));
          const text = licenseText(location, `licenses/${name.replace('/', '__')}-${version}.txt`);
          if (!text) missing.push(`${name} ${version} (${license})`);
          else users.set(text, (users.get(text) ?? new Set()).add(`${name} ${version} (${license})`));
        }
        if (missing.length) throw new Error('No license text for bundled ' + missing.join(', '));
        if (!users.size) continue;
        const sections = [...users].map(([text, names]) => [...names].join(', ') + '\n\n' + text);
        chunk.code += '\n/*! @license\nThird-party software in this file\n\n' +
          sections.join('\n\n' + '-'.repeat(78) + '\n\n').replaceAll('*/', '* /') + '\n*/\n';
      }
    },
  };
}
