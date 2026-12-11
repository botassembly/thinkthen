// One home per fact: src/data/site.json, its version from Cargo.toml. Pages read facts through <Fact k="..."/>.
import site from './site.mjs';
import contract from '../../../schemas/contract.json' with { type: 'json' };

export function fact(key) {
  if (key === 'counts.errorCodes') return String(contract.codes.length);
  const v = key.split('.').reduce((o, k) => (o == null ? o : o[k]), site);
  if (v === undefined) throw new Error(`unknown fact: ${key}`);
  return String(v);
}

// A command a page shows on several lines, as one line for a table cell: an open bracket and a
// backslash-newline join the next line; any other line break separates commands with "; ".
export function oneLine(cmd) {
  return cmd.replace(/([([])\n\s*/g, '$1').replace(/\s*\\\n\s*/g, ' ').replace(/\n\s*/g, '; ');
}

// A file of this release, such as thinkthen-c-{version}-linux-x86_64.tar.gz: its name and address.
export function releaseFile(file) {
  const name = file.replaceAll('{version}', site.version);
  return { name, url: `${site.repo}/releases/download/v${site.version}/${name}` };
}
