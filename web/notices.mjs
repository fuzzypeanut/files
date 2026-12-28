// The third-party code in a frontend bundle and its license texts (platform PRD 0061, N-1 to N-5). `notices()` is a Vite
// plugin that puts the texts inside the bundle, so every copy carries them, and fails the build when one is missing.
// Nothing here is a hand-maintained list of packages. The sources are:
//   - the modules Vite rendered, and for each package its license and notice files;
//   - copyright and license comments in those files and in the sources their source maps carry;
//   - for a pre-built file, the packages its source map names. The licenses directory beside this file must name each of
//     them in PACKAGE-VERSION.txt, reviewed for exactly that version. Without a source map or such a file, the runtime
//     dependencies in package-lock.json are taken instead.
// Vendored code that has no comment, no source map and no dependency entry cannot be found this way.
// The platform repository's tools/distribution/notices/notices.mjs is the original; the applications carry copies.
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const RULE = '-'.repeat(78);
const read = (...parts) => readFileSync(path.join(...parts), 'utf8');
const nameIn = rest => rest.split('/').slice(0, rest.startsWith('@') ? 2 : 1).join('/');

/** The file of a module, and the directory of its package as package-lock.json names it. */
function locate(id, root) {
  const file = id.replace(/^\0/, '').split('?')[0];
  const at = file.lastIndexOf('/node_modules/') + '/node_modules/'.length;
  if (at < '/node_modules/'.length) return null; // first-party source
  return { file, location: path.relative(root, file.slice(0, at) + nameIn(file.slice(at))) };
}

/** Comments that name a copyright or a license. */
function comments(source) {
  return [...source.matchAll(/\/\*[\s\S]*?\*\/|(?:^[ \t]*\/\/.*(?:\n|$))+/gm)].map(match => match[0].trim())
    .filter(text => text.length < 20000 && /copyright|licen[cs]ed?\b|©|\(c\)/i.test(text));
}

/** The texts of the package's files whose names match. */
const texts = (directory, pattern) => readdirSync(directory).filter(name => pattern.test(name)).sort()
  .map(name => read(directory, name).trim()).filter(Boolean).join('\n\n') || null;

/** The attribution of a package. It never stands for the license. */
const noticeText = directory => texts(directory, /^notice([.-].*)?$/i);

/** The license files of a package, or the license section of its README. */
export function licenseText(directory) {
  const files = texts(directory, /^(licen[cs]e|copying|ofl)([.-].*)?$/i);
  if (files) return files;
  const readme = readdirSync(directory).sort().find(name => /^readme(\.|$)/i.test(name));
  const section = readme && read(directory, readme).split(/^#+ *licen[cs]e.*$/im)[1]?.trim();
  // A bare license name or link is not its text.
  return section && /permission is hereby granted/i.test(section) ? section : null;
}

/** Whether a script at `file`, or in that directory, imports the package `name`. */
function usedIn(file, name) {
  if (!existsSync(file) || path.basename(file) === 'node_modules') return false;
  if (statSync(file).isDirectory()) return readdirSync(file).some(entry => usedIn(path.join(file, entry), name));
  return /(^[^.]+|(?<!\.d)\.([cm]?[jt]s|svelte))$/.test(path.basename(file)) &&
    new RegExp(`(?:from|import|require)\\s*\\(?\\s*['"\`]${name.replaceAll('.', '\\.')}[/'"\`]`).test(readFileSync(file, 'utf8'));
}

/** The sections of a reviewed file: `name version (license)` and the text. */
function reviewed(name, version, directories) {
  const found = directories.map(directory => path.join(directory, `${name.replace('/', '__')}-${version}.txt`)).find(existsSync);
  if (!found) return null;
  return read(found).split(RULE + '\n').slice(1).map(section => {
    const heading = section.match(/^(\S+) (\S+) \((.+)\)\n/);
    if (!heading) throw new Error(`${found}: a section needs a line "name version (license)"`);
    return { name: heading[1], version: heading[2], license: heading[3], text: section.slice(heading[0].length).trim() };
  });
}

/**
 * Every package in the chunk: { name, version, license, text, notice, comments, location, embeddedIn }. `text`, its
 * license, and `notice`, its attribution, are null when there is none. Throws when a source map names a package that
 * no reviewed file covers.
 */
export function bundled(chunk, imports, directories, root = process.cwd()) {
  const rendered = new Map();
  for (const [id, module] of Object.entries(chunk.modules)) {
    const at = locate(id, root);
    // The JavaScript of a stylesheet is empty, but its content, for example a font, is in the bundle.
    if (!at || !(module.renderedLength > 0 || /\.css($|\?)/.test(id))) continue;
    if (!rendered.has(at.location)) rendered.set(at.location, { files: new Set(), imported: new Set() });
    rendered.get(at.location).files.add(at.file);
    for (const imported of imports(id)) rendered.get(at.location).imported.add(locate(imported, root)?.location);
  }
  const lock = JSON.parse(read(root, 'package-lock.json')).packages;
  // Node resolution over the lock file: the nearest node_modules directory that holds the dependency.
  const resolve = (from, name) => {
    for (let base = from; ; base = base.slice(0, Math.max(base.lastIndexOf('/node_modules/'), 0))) {
      const candidate = (base ? base + '/' : '') + 'node_modules/' + name;
      if (lock[candidate] && existsSync(path.join(root, candidate))) return candidate;
      if (!base) return null;
    }
  };
  // A package limited to an operating system or processor is a native Node addon, which no bundle contains.
  const runtime = location => Object.keys({ ...lock[location]?.dependencies, ...lock[location]?.optionalDependencies })
    .map(name => resolve(location, name)).filter(found => found && !lock[found].cpu && !lock[found].os);
  const describe = (location, extra) => {
    const { name, version, license } = JSON.parse(read(root, location, 'package.json'));
    const own = reviewed(name, version, directories)?.find(section => section.name === name);
    return { name, version, license, text: licenseText(path.join(root, location)) ?? own?.text ?? null,
      notice: noticeText(path.join(root, location)), comments: [], location, ...extra };
  };

  const packages = [];
  const closures = new Map();
  for (const [location, { files, imported }] of [...rendered].sort()) {
    const host = describe(location);
    packages.push(host);
    const found = new Set();
    const named = new Set();
    for (const file of files) {
      const sources = [readFileSync(file, 'utf8')];
      if (existsSync(file + '.map')) {
        const map = JSON.parse(readFileSync(file + '.map', 'utf8'));
        sources.push(...(map.sourcesContent ?? []).filter(Boolean));
        for (const source of map.sources) {
          const vendored = source.match(/^.*(?:^|\/)(?:node_modules|external)\/(.+)$/)?.[1];
          // A dependency compiled from its own repository may appear as only its src directory.
          if (vendored?.includes('/') && !vendored.startsWith('src/')) named.add(nameIn(vendored));
        }
      }
      for (const source of sources) for (const text of comments(source)) found.add(text);
    }
    host.comments = [...found];
    named.delete(host.name);
    const sections = (reviewed(host.name, host.version, directories) ?? []).filter(section => section.name !== host.name);
    const unnamed = [...named].filter(name => !sections.some(section => section.name === name)).sort();
    if (unnamed.length) {
      throw new Error(`${host.name} ${host.version} contains ${unnamed.join(', ')}. Name them, with their license texts, in ` +
        `${host.name.replace('/', '__')}-${host.version}.txt in the licenses directory`);
    }
    if (sections.length) {
      packages.push(...sections.map(section => ({ ...section, comments: [], embeddedIn: host.name })));
      continue;
    }
    // A package whose modules import none of its dependencies may be pre-built and contain them. If they import some,
    // it may still contain another one, unless that is plainly for other parts of the package: a command line tool or a
    // script in the same directory imports it, as Svelte's compiler does. An @types package has no code.
    const own = path.join(root, location);
    const { bin = {} } = JSON.parse(read(own, 'package.json'));
    const parts = [...files].map(file => path.relative(own, file).split('/')[0]).concat(Object.values(bin));
    const declared = runtime(location);
    const queue = !declared.some(dependency => imported.has(dependency)) ? declared : declared.filter(dependency => {
      const name = nameIn(dependency.slice(dependency.lastIndexOf('node_modules/') + 'node_modules/'.length));
      return !imported.has(dependency) && !name.startsWith('@types/') &&
        ![...new Set(parts)].some(part => usedIn(path.join(own, part), name));
    });
    while (queue.length) {
      const next = queue.shift();
      if (rendered.has(next) || closures.has(next)) continue;
      closures.set(next, host.name);
      queue.push(...runtime(next));
    }
  }
  for (const [location, embeddedIn] of closures) packages.push(describe(location, { embeddedIn }));
  return packages;
}

/** The imports of a module, from inside a Rollup or Rolldown hook. */
export const importsOf = context => id => {
  const module = context.getModuleInfo(id);
  return module ? [...module.importedIds, ...module.dynamicallyImportedIds] : [];
};

export function notices(directories = [fileURLToPath(new URL('./licenses', import.meta.url))], root = process.cwd()) {
  return {
    name: 'license-notices',
    enforce: 'post',
    generateBundle(_options, bundle) {
      for (const chunk of Object.values(bundle)) {
        if (chunk.type !== 'chunk') continue;
        const packages = bundled(chunk, importsOf(this), directories, root);
        const missing = packages.filter(entry => !entry.text).map(entry => `${entry.name} ${entry.version} (${entry.license})`);
        if (missing.length) throw new Error('No license text for bundled ' + missing.join(', '));
        if (!packages.length) continue;
        const users = new Map();
        const add = (text, user) => users.set(text, (users.get(text) ?? new Set()).add(user));
        for (const { name, version, license, text, notice } of packages) {
          add([text, notice].filter(Boolean).join('\n\n'), `${name} ${version} (${license})`);
        }
        for (const { name, version, comments } of packages) for (const text of comments) add(text, `In the source of ${name} ${version}`);
        const sections = [...users].map(([text, names]) => [...names].join(', ') + '\n\n' + text);
        chunk.code += '\n/*! @license\nThird-party software in this file\n\n' +
          sections.join(`\n\n${RULE}\n\n`).replaceAll('*/', '* /') + '\n*/\n';
      }
    },
  };
}
