// node licenses.mjs <output> [--renderer <version>] [--crates <cargo about JSON>] [--libs <folder>] [<list>...]:
// one licence list, in the apps' shape, from lists in it, the crates cargo-about lists, a libs release's
// licenses folder, and the renderer's own.
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

/** Each text once, and each library with the texts that are its licence. */
export function licenceList() {
  const texts = [];
  const libraries = [];
  const seen = new Set();
  return {
    add(library, ofTexts) {
      const key = `${library.name}@${library.version ?? ''}`;
      if (seen.has(key)) return;
      seen.add(key);
      const ids = ofTexts.map((text) => {
        const at = texts.indexOf(text);
        return at >= 0 ? at : texts.push(text) - 1;
      });
      libraries.push({ ...library, texts: ids });
    },
    json: () => JSON.stringify({ texts, libraries }),
  };
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [output, ...args] = process.argv.slice(2);
  const out = licenceList();
  for (let i = 0; i < args.length; i++) {
    if (args[i] === '--renderer') {
      const text = readFileSync(join(import.meta.dirname, '../LICENSE'), 'utf8').trim();
      // A fork's builds hold its own source.
      const url = `https://github.com/${process.env.GITHUB_REPOSITORY ?? 'AIOStreams/renderer'}`;
      out.add({ name: 'AIOStreams renderer', version: args[++i], licence: 'AGPL-3.0-only', url }, [text]);
      const chromium = readFileSync(join(import.meta.dirname, '../dom/LICENSE.chromium'), 'utf8').trim();
      out.add({ name: 'Chromium', licence: 'BSD-3-Clause', url: 'https://www.chromium.org' }, [chromium]);
    } else if (args[i] === '--crates') {
      const about = JSON.parse(readFileSync(args[++i], 'utf8'));
      const crates = new Map();
      for (const licence of about.licenses) {
        for (const { crate } of licence.used_by) {
          const key = `${crate.name}@${crate.version}`;
          if (!crates.has(key)) crates.set(key, { crate, texts: [] });
          crates.get(key).texts.push(licence.text);
        }
      }
      for (const { crate, texts } of crates.values()) {
        const url = crate.repository ?? `https://crates.io/crates/${crate.name}`;
        out.add({ name: crate.name, version: crate.version, licence: crate.license, url }, texts);
      }
    } else if (args[i] === '--libs') {
      const folder = args[++i];
      const index = JSON.parse(readFileSync(join(folder, 'index.json'), 'utf8'));
      for (const { name, pins = {}, files = [] } of index.libraries) {
        const version = pins[`v_${name.replaceAll('-', '_')}`] ?? Object.values(pins)[0];
        out.add({ name, version }, files.map((file) => readFileSync(join(folder, name, file), 'utf8').trim()));
      }
    } else {
      const { texts, libraries } = JSON.parse(readFileSync(args[i], 'utf8'));
      for (const { texts: ids, ...library } of libraries) out.add(library, ids.map((id) => texts[id]));
    }
  }
  writeFileSync(output, out.json());
}
