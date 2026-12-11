// Writes the site page of each guide from docs/surfaces/ before the build, so a guide is
// committed once. src/data/guides.json gives each page its address, its front matter, its
// first example, shown after the lead, and any example shown after a line of the guide
// (null: at the end). The pages go in src/content/docs/guides/, which Git ignores.
import fs from 'node:fs';
import YAML from 'yaml';
import guides from '../src/data/guides.json' with { type: 'json' };

const docs = new URL('../src/content/docs/guides/', import.meta.url);
const surfaces = new URL('../../docs/surfaces/', import.meta.url);
fs.rmSync(docs, { recursive: true, force: true });
fs.mkdirSync(docs, { recursive: true });
for (const [route, { guide, example, after = [], ...front }] of Object.entries(guides)) {
  // The front matter's title replaces the guide's heading.
  let body = fs.readFileSync(new URL(`${guide}.md`, surfaces), 'utf8').replace(/^# .*\n+/, '').trimEnd();
  for (const [line, text] of after) {
    if (line === null) { body += `\n\n${text}`; continue; }
    if (!body.includes(`\n${line}\n`)) throw new Error(`src/data/guides.json: docs/surfaces/${guide}.md has no line ${line}`);
    body = body.replace(`\n${line}\n`, `\n${line}\n\n${text}\n`);
  }
  if (example) body = body.replace('\n\n', `\n\n<Example id="${example}" />\n\n`);
  fs.writeFileSync(new URL(`${guide}.mdx`, docs), `---\n${YAML.stringify({ slug: route, ...front })}---\nimport Example from '../../../components/Example.astro';\n\n${body}\n`);
}
console.log(`guide pages: ${Object.keys(guides).length} written from docs/surfaces/`);
