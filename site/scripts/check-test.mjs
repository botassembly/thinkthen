// Runs the site's check on a copy of the built site to show what it refuses: an example no
// page shows, an error code one list lacks or the contract lacks, and a site built without
// the program checked as a release checks it. Run it after a build with SITE_WITHOUT_PROGRAM=1.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'thinkthen-site-check-'));
try {
  const site = path.join(scratch, 'site');
  for (const entry of ['src', 'scripts', 'examples', 'public', 'questions', 'dist', 'product.config.mjs', 'package.json', 'astro.config.mjs']) {
    fs.cpSync(entry, path.join(site, entry), { recursive: true });
  }
  fs.symlinkSync(path.resolve('node_modules'), path.join(site, 'node_modules'));
  fs.copyFileSync('../Cargo.toml', path.join(scratch, 'Cargo.toml'));
  fs.mkdirSync(path.join(scratch, 'schemas'));
  const contract = JSON.parse(fs.readFileSync('../schemas/contract.json', 'utf8'));
  contract.codes.push({ ...contract.codes[0], name: 'usage.only-in-contract', value: 1999 });
  fs.writeFileSync(path.join(scratch, 'schemas/contract.json'), JSON.stringify(contract));
  const errorsFile = path.join(site, 'src/data/errors.json');
  const errorData = JSON.parse(fs.readFileSync(errorsFile, 'utf8'));
  errorData.codes['usage.only-in-list'] = Object.values(errorData.codes)[0];
  fs.writeFileSync(errorsFile, JSON.stringify(errorData));
  // A name made at run time, since the check counts an id this file spells out as named.
  const unshown = `unshown-${process.pid}`;
  fs.mkdirSync(path.join(site, 'examples', unshown));
  fs.writeFileSync(path.join(site, 'examples', unshown, 'run.sh'), 'echo shown nowhere\n');
  const git = (...args) => assert.equal(spawnSync('git', ['-C', scratch, ...args], { stdio: 'ignore' }).status, 0, `git ${args[0]}`);
  git('init', '-q');
  git('add', '-A');

  const check = (env) => {
    fs.rmSync(path.join(site, 'content-report.json'), { force: true });
    const result = spawnSync(process.execPath, ['scripts/check.mjs'], { cwd: site, encoding: 'utf8', env: { ...process.env, ...env } });
    assert.notEqual(result.status, 0, 'the check passed');
    return JSON.parse(fs.readFileSync(path.join(site, 'content-report.json'), 'utf8')).errors;
  };
  const found = check({ SITE_WITHOUT_PROGRAM: '1' });
  for (const expected of [
    `examples/${unshown}: no committed page`,
    'src/data/errors.json: lacks error code usage.only-in-contract',
    'src/content/docs/reference/troubleshooting.mdx: lacks error code usage.only-in-contract',
    'src/data/errors.json: lists error code usage.only-in-list',
  ]) assert.ok(found.some((error) => error.startsWith(expected)), `the check did not report: ${expected}`);
  assert.ok(!found.some((error) => error.includes('built without the program')), 'the site check refused its own build');

  const empty = path.join(scratch, 'no-program');
  fs.mkdirSync(empty);
  const release = check({ SITE_WITHOUT_PROGRAM: '', SITE_BIN_DIR: empty });
  assert.ok(release.some((error) => error.startsWith('dist/version.json: this site was built without the program')), 'a release check accepted a site built without the program');

  console.log('Site check controls pass: unshown example, error codes both ways, a release refuses a build without the program');
} finally {
  fs.rmSync(scratch, { recursive: true, force: true });
}
