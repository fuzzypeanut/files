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

/** How a license begins and ends, in its own words: a name, a link, a quotation or a text that is cut off is refused. */
const LICENSES = [
  ['permission is hereby granted, free of charge', 'dealings (in|with) the (font )?software'], // MIT, BSL-1.0, OFL-1.1, NCSA
  ['permission is hereby granted, free of charge', 'prior written authorization of the copyright holder'], // Unicode
  ['permission to use, copy, modify,?( and/or| and|/or)? distribute', 'use or performance of this software'], // ISC, 0BSD
  ['permission is granted to anyone to use this software', 'removed or altered from any source distribution'], // Zlib
  ['redistribution and use in source and binary forms', 'even if advised of the possibility of such damage'], // BSD
  ['terms and conditions for use, reproduction, and distribution', 'accepting any such warranty or additional liability'], // Apache-2.0
  ['mozilla public license', 'covered software', 'as defined by the mozilla public license, v. 2.0'], // MPL-2.0
  ['this is free and unencumbered software', 'dealings in the software'], // Unlicense
  ['creative commons', 'affirmer', 'duty or obligation with respect to this cc0'], // CC0-1.0
  ['creative commons', 'licensed material', 'legal processes of any jurisdiction or authority'], // CC-BY-4.0
  ['each contributor licenses you', 'under any kind of legal claim'], // BlueOak-1.0.0
  ['data recipient may use, modify, and share', 'results means any outcome obtained by computational analysis'], // CDLA-Permissive-2.0
  ['gnu (lesser |affero )?general public license', 'terms and conditions', 'end of terms and conditions'], // GPL, AGPL, LGPL-2.1
  ['gnu lesser general public license', 'permanent authorization for you to choose that version'], // LGPL-3.0
].map(parts => new RegExp(parts.join('.*'), 'i'));
const licensing = text => LICENSES.some(license => license.test(text.replace(/[\s>*#"“”]+/g, ' ')));

/** The attribution of a package. It never stands for the license. */
const noticeText = directory => texts(directory, /^notice([.-].*)?$/i);

/** The files of a package that are named like a license. */
const licenseFiles = directory => texts(directory, /^(licen[cs]e|copying|ofl)([.-].*)?(?<!\.([cm]?[jt]sx?|json|map|css))$/i);

/** The license files of a package, or the license section of its README. Null when neither has the text of a license. */
export function licenseText(directory) {
  const files = licenseFiles(directory);
  if (files && licensing(files)) return files;
  const readme = readdirSync(directory).sort().find(name => /^readme(\.|$)/i.test(name));
  const section = readme && read(directory, readme).split(/^#+ *licen[cs]e.*$/im)[1]?.trim();
  return section && licensing(section) ? section : null;
}

/** The script at `file`, or in that directory, that imports the package `name`. */
function user(file, name) {
  if (!existsSync(file) || path.basename(file) === 'node_modules') return null;
  if (statSync(file).isDirectory()) {
    for (const entry of readdirSync(file).sort()) {
      const found = user(path.join(file, entry), name);
      if (found) return found;
    }
    return null;
  }
  return /(^[^.]+|(?<!\.d)\.([cm]?[jt]s|svelte))$/.test(path.basename(file)) &&
    new RegExp(`(?:from|import|require)\\s*\\(?\\s*['"\`]${name.replaceAll('.', '\\.')}[/'"\`]`).test(readFileSync(file, 'utf8')) ? file : null;
}

/** Print each line once: several chunks and plugins may ask about the same package. */
const printed = new Set();
const warn = line => { if (!printed.has(line)) { printed.add(line); console.warn(line); } };

/**
 * The sections of a reviewed file: `name version (license)` and the text. A line `Reviewed exports: a, b.` before the
 * first section limits the review of the package itself to these exports.
 */
function reviewed(name, version, directories) {
  const found = directories.map(directory => path.join(directory, `${name.replace('/', '__')}-${version}.txt`)).find(existsSync);
  if (!found) return null;
  const [preamble, ...sections] = read(found).split(RULE + '\n');
  const exports = preamble.match(/^Reviewed exports: ([^.]+)\.\s*$/m)?.[1].split(/,\s*/);
  if (exports ? !exports.every(name => /^[\w$]+$/.test(name)) : /reviewed exports?\b/i.test(preamble)) {
    throw new Error(`${found}: expected "Reviewed exports: a, b." with a comma after each name and a period at the end`);
  }
  return sections.map(section => {
    const heading = section.match(/^(\S+) (\S+) \((.+)\)\n/);
    if (!heading) throw new Error(`${found}: a section needs a line "name version (license)"`);
    return { name: heading[1], version: heading[2], license: heading[3], text: section.slice(heading[0].length).trim(), exports };
  });
}

/**
 * Every package in the chunk: { name, version, license, text, refused, notice, comments, location, embeddedIn }. `text`,
 * its license, and `notice`, its attribution, are null when there is none; `refused` is then the content of a license
 * file that does not contain the license. A reviewed text for a package itself wins over its files. Throws when a source
 * map names a package that no reviewed file covers, or when the chunk uses an export that a review leaves out.
 */
export function bundled(chunk, imports, directories, root = process.cwd()) {
  const rendered = new Map();
  for (const [id, module] of Object.entries(chunk.modules)) {
    const at = locate(id, root);
    // The JavaScript of a stylesheet is empty, but its content, for example a font, is in the bundle.
    if (!at || !(module.renderedLength > 0 || /\.css($|\?)/.test(id))) continue;
    if (!rendered.has(at.location)) rendered.set(at.location, { files: new Set(), imported: new Set(), used: new Set() });
    rendered.get(at.location).files.add(at.file);
    for (const name of module.renderedExports ?? []) rendered.get(at.location).used.add(name);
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
    const directory = path.join(root, location);
    const text = reviewed(name, version, directories)?.find(section => section.name === name)?.text ?? licenseText(directory);
    return { name, version, license, text, refused: text ? null : licenseFiles(directory), notice: noticeText(directory),
      comments: [], location, ...extra };
  };

  const packages = [];
  const closures = new Map();
  const skipped = [];
  for (const [location, { files, imported, used }] of [...rendered].sort()) {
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
    const review = reviewed(host.name, host.version, directories) ?? [];
    const left = review[0]?.exports ? [...used].filter(name => !review[0].exports.includes(name)).sort() : [];
    if (left.length || (review[0]?.exports && !used.size)) {
      throw new Error(`The review of ${host.name} ${host.version} does not cover ${left.join(', ') || 'what the bundle uses'}. ` +
        `Check its license and add it to "Reviewed exports" in the licenses directory`);
    }
    const sections = review.filter(section => section.name !== host.name);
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
    const { bin } = JSON.parse(read(own, 'package.json'));
    const tools = typeof bin === 'string' ? [bin] : Object.values(bin ?? {});
    const parts = [...new Set([...files].map(file => path.relative(own, file).split('/')[0]).concat(tools))];
    const declared = runtime(location);
    const queue = !declared.some(dependency => imported.has(dependency)) ? declared : declared.filter(dependency => {
      const name = nameIn(dependency.slice(dependency.lastIndexOf('node_modules/') + 'node_modules/'.length));
      if (imported.has(dependency) || rendered.has(dependency) || name.startsWith('@types/')) return false;
      const script = parts.map(part => user(path.join(own, part), name)).find(Boolean);
      if (script) skipped.push({ host, dependency, reason: `${name} (${path.relative(own, script)})` });
      return !script;
    });
    while (queue.length) {
      const next = queue.shift();
      if (rendered.has(next) || closures.has(next)) continue;
      closures.set(next, host.name);
      queue.push(...runtime(next));
    }
  }
  for (const [location, embeddedIn] of closures) packages.push(describe(location, { embeddedIn }));
  for (const host of new Set(skipped.map(entry => entry.host))) {
    const reasons = skipped.filter(entry => entry.host === host && !closures.has(entry.dependency)).map(entry => entry.reason);
    if (reasons.length) {
      warn(`Notices of ${host.name} ${host.version}: not listed, because another script of the package imports them: ${reasons.join(', ')}`);
    }
  }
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
