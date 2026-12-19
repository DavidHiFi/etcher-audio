// Route contract: every /app/... address the page calls must be one the
// server answers, so renaming a route can never leave a button talking to
// nothing. Standalone counterpart of tests\contract.rs, extended to the
// files the page actually lives in now (ui\js\*.js, ui\editor.js and
// ui\index.html), which the Rust test does not read.
//
// Run from the repo root:  node tests\route-contract.mjs
// Exit code 0 = every called address is served, 1 = something is missing
// (each missing call is printed as "file -> /app/...").
//
// Served routes are derived from src\serve.rs and src\editor.rs themselves
// (the ("GET", "/app/...") match arms), plus the paths serve.rs handles
// before the match (/app/meters, /app/vdev/icon) and the /app/editor/
// prefix it forwards to editor::route. No route list is copied by hand, so
// this file cannot drift from the server the way a second list would.
//
// Plain node only: no dependencies beyond the standard library.

import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = process.argv[2] ? join(process.argv[2]) : join(dirname(fileURLToPath(import.meta.url)), '..');

/** Every ("METHOD", "/app/...") tuple in a Rust source file. */
function tupleRoutes(text) {
  const out = new Set();
  const re = /\("[A-Z]+",\s*"(\/app\/[^"]*)"\)/g;
  let m;
  while ((m = re.exec(text)) !== null) out.add(m[1]);
  return out;
}

/** Paths compared with == before the match, e.g. req.path == "/app/meters". */
function exactPaths(text) {
  const out = new Set();
  const re = /req\.path\s*==\s*"(\/app\/[^"]*)"/g;
  let m;
  while ((m = re.exec(text)) !== null) out.add(m[1]);
  return out;
}

/**
 * The set of paths the server answers, plus the prefixes it forwards
 * wholesale (/app/editor/ goes to editor::route in src\editor.rs, whose own
 * tuples are included above, and /app/vdev/ is called with a built suffix).
 */
export function servedRoutes(base = root) {
  const serve = readFileSync(join(base, 'src', 'serve.rs'), 'utf8');
  const editor = readFileSync(join(base, 'src', 'editor.rs'), 'utf8');
  const served = new Set([...tupleRoutes(serve), ...tupleRoutes(editor), ...exactPaths(serve)]);
  // Handled before the match in serve.rs, so they never appear as tuples.
  served.add('/app/meters');
  served.add('/app/vdev/icon');
  // Prefixes: any path under these is answered (editor forwards to
  // editor::route; vdev sub-paths are served by their own tuples, and a
  // caller that builds the suffix, '/app/vdev/' + verb, lands here).
  const prefixes = ['/app/editor/', '/app/vdev/'];
  return { served, prefixes };
}

/**
 * Every quoted "/app/..." literal in a file, cut at the closing quote, a
 * query string, a template hole (${) or whitespace. Mirrors paths() in
 * tests\contract.rs, plus the rest of the page. Map: path -> [files].
 */
export function calledRoutes(base = root) {
  const files = [];
  const jsDir = join(base, 'ui', 'js');
  if (existsSync(jsDir)) {
    for (const name of readdirSync(jsDir).filter(n => n.endsWith('.js')).sort()) {
      files.push(join('ui', 'js', name));
    }
  }
  for (const f of ['ui/editor.js', 'ui/index.html']) {
    if (existsSync(join(base, f))) files.push(f);
  }
  const called = new Map();
  for (const rel of files) {
    const text = readFileSync(join(base, rel), 'utf8');
    for (const q of ['"', "'", '`']) {
      const pat = q + '/app/';
      let rest = text;
      let i;
      while ((i = rest.indexOf(pat)) >= 0) {
        const tail = rest.slice(i + 1);
        let end = tail.length;
        for (let j = 0; j < tail.length; j++) {
          const c = tail[j];
          if (c === q || c === '?' || c === '$' || c === '{' || /\s/.test(c)) { end = j; break; }
        }
        const p = tail.slice(0, end);
        if (!called.has(p)) called.set(p, new Set());
        called.get(p).add(rel);
        rest = tail.slice(end);
      }
    }
  }
  return { called, files };
}

/** Paths the page calls that no served route or prefix answers. */
export function missingRoutes(base = root) {
  const { served, prefixes } = servedRoutes(base);
  const { called, files } = calledRoutes(base);
  const missing = [];
  for (const [p, from] of called) {
    // A caller that builds the rest of the path ('/app/vdev/' + verb, or a
    // template hole) is answered if anything served sits under it.
    const covered = served.has(p)
      || (p.endsWith('/') && [...served].some(s => s.startsWith(p)))
      || prefixes.some(pre => p === pre.slice(0, -1) || p.startsWith(pre));
    if (!covered) for (const f of from) missing.push({ file: f, path: p });
  }
  return { served, prefixes, called, files, missing };
}

export function check(base = root) {
  const r = missingRoutes(base);
  const problems = [];
  // Sanity guards, so this can never silently regress to checking nothing
  // (the failure mode tests\contract.rs hit when the page split into ui\js\).
  if (r.served.size <= 20) problems.push(`only ${r.served.size} server routes found in src\\serve.rs + src\\editor.rs (expected > 20)`);
  if (r.files.length <= 10) problems.push(`only ${r.files.length} page files scanned (expected the ui\\js\\ split, > 10 files)`);
  if (r.called.size <= 30) problems.push(`only ${r.called.size} distinct /app/ addresses called from the page (expected > 30)`);
  return { ...r, problems };
}

const isMain = process.argv[1] && fileURLToPath(import.meta.url) === join(process.argv[1]);
if (isMain) {
  const r = check();
  for (const p of r.problems) console.log(`FAIL sanity: ${p}`);
  for (const m of r.missing) console.log(`FAIL ${m.file} -> ${m.path} (no server route answers this)`);
  if (r.problems.length || r.missing.length) {
    console.log(`route contract: ${r.missing.length} unanswered call(s), ${r.problems.length} sanity problem(s); ${r.called.size} called, ${r.served.size} served, ${r.files.length} files scanned`);
    process.exit(1);
  }
  console.log(`route contract: PASS (${r.called.size} called addresses, all served; ${r.served.size} server routes; ${r.files.length} files scanned)`);
}
