// The site's facts: src/data/site.json with each {version} filled from the workspace's Cargo.toml,
// the one place the release version is written. The site builds from site/, below Cargo.toml.
import fs from 'node:fs';
import path from 'node:path';
import data from '../data/site.json' with { type: 'json' };

const cargo = fs.readFileSync(path.resolve('../Cargo.toml'), 'utf8');
const version = cargo.match(/^\[workspace\.package\]\n(?:[^[].*\n)*?version = "([^"]+)"/m)?.[1];
if (!version) throw new Error('../Cargo.toml: no version in [workspace.package]');
const fill = (value) => typeof value === 'string' ? value.replaceAll('{version}', version)
  : Array.isArray(value) ? value.map(fill)
  : value && typeof value === 'object' ? Object.fromEntries(Object.entries(value).map(([k, v]) => [k, fill(v)]))
  : value;

export default { ...fill(data), version };
