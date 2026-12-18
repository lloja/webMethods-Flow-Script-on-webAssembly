// REST API descriptors for pub.client:restClient.
//
// The real Integration Server keeps one consumer REST API descriptor (RAD) per radName, e.g.
// "orders:petstore". This runtime has no packages, so the host supplies the same thing as plain
// Swagger 2.0 files: the file descriptors/orders/petstore.json is the radName "orders:petstore".
//   descriptors/a/b/c.json  ->  radName "a.b:c"   (folders are the namespace, the file is the name)
//   descriptors/c.json      ->  radName "c"
// Only *.json files are read. The folder is read again when a file is added, removed or changed;
// that also replaces every earlier descriptor (see configureRestDescriptors).
const fs = require('node:fs');
const path = require('node:path');

const MAX_DEPTH = 8;

function walk(dir, parts, found, depth) {
  if (depth > MAX_DEPTH) throw new Error(`descriptors: folders nested deeper than ${MAX_DEPTH} levels under ${dir}`);
  for (const entry of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : 1))) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walk(full, [...parts, entry.name], found, depth + 1);
    } else if (entry.isFile() && entry.name.toLowerCase().endsWith('.json')) {
      const stem = entry.name.slice(0, -'.json'.length);
      const radName = parts.length ? `${parts.join('.')}:${stem}` : stem;
      found.push({ radName, file: full });
    }
  }
}

/** The descriptor files of a folder: [{radName, file}]. A missing folder has none. */
function listDescriptors(dir) {
  const found = [];
  if (fs.existsSync(dir) && fs.statSync(dir).isDirectory()) walk(dir, [], found, 0);
  return found;
}

/** The text configureRestDescriptors takes: {"<radName>": <Swagger document>, ...}. */
function loadDescriptors(dir) {
  const rads = {};
  for (const { radName, file } of listDescriptors(dir)) {
    try {
      rads[radName] = JSON.parse(fs.readFileSync(file, 'utf8'));
    } catch (e) {
      throw new Error(`descriptor ${file} is not valid JSON: ${e.message}`);
    }
  }
  return JSON.stringify(rads);
}

/** A cheap fingerprint of the folder (names, sizes and times), to see when to read it again. */
function signature(dir) {
  return listDescriptors(dir)
    .map(({ radName, file }) => {
      const s = fs.statSync(file);
      return `${radName}|${s.size}|${s.mtimeMs}`;
    })
    .join('\n');
}

/**
 * Returns a function that calls configure(loadDescriptors(dir)) when the folder is new or has
 * changed since the last call. A folder that never existed is not configured at all.
 */
function makeSync(dir, configure) {
  let last = null;
  return function sync() {
    const now = signature(dir);
    if (now === last || (last === null && now === '')) return;
    configure(loadDescriptors(dir));
    last = now;
  };
}

module.exports = { listDescriptors, loadDescriptors, signature, makeSync };
