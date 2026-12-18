// pub.file:* through the real host (file-client.cjs). Run from the repo root after
// fsl-wasm/build.ps1: node tests/file-client-test.cjs
// The host works inside a temporary folder; nothing outside it is touched.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { run } = require('../fsl-wasm/pkg/node/fsl_wasm.js');
const { install, create } = require('../file-client.cjs');

/** A flow with one INVOKE: every input and output is passed through under its own name. */
function flowFor(service, ins, outs) {
  const decl = (list) => list.map(([n, t]) => `        ${t} ${n};`).join('\n');
  const fields = (list) => list.map(([n, t]) => `                ${t} ${n};`).join('\n');
  const copies = (list) => list.map(([n]) => `            copy ${n} -> ${n};`).join('\n');
  return `interface Common

service testFileCall (
    input {
${decl(ins)}
    }
    output {
${decl(outs)}
    }
) {
    INVOKE ${service} {
        input {
            mapSource {
${fields(ins)}
            }
            mapTarget {
${fields(ins)}
            }
${copies(ins)}
        }
        output {
            mapSource {
${fields(outs)}
            }
            mapTarget {
${fields(outs)}
            }
${copies(outs)}
        }
    }
}
`;
}

const S = 'String';
const SIGNATURES = {
  stringToFile: [[['fileName', S], ['data', S], ['append', S], ['encoding', S]], []],
  checkFileExistence: [[['fileName', S]], [['exists', S], ['isDirectory', S]]],
  getFileProperties: [[['filePath', S]], [['createdDate', S], ['modifiedDate', S], ['fileSize', S], ['fileType', S]]],
  listFiles: [[['directory', S], ['filter', S]], [['numFiles', S], ['fileList', 'String[]']]],
  copyFile: [[['fileName', S], ['targetDirectory', S], ['appendTimestamp', S]], [['targetFileName', S]]],
  moveFile: [[['fileName', S], ['targetDirectory', S], ['appendTimestamp', S], ['appendTimeStamp', S]], [['status', S], ['targetFileName', S]]],
  deleteFile: [[['fileName', S]], [['status', S]]],
  getFile: [[['filename', S], ['loadAs', S], ['encoding', S]], [['body', 'Object']]],
};

const flows = {};
for (const [name, [ins, outs]] of Object.entries(SIGNATURES)) flows[name] = flowFor(`pub.file:${name}`, ins, outs);

/** Runs `pub.file:<name>` with `input` (keys that are not set are left out). */
function call(name, input) {
  return JSON.parse(run(flows[name], JSON.stringify(input))).output;
}

function fails(name, input, text) {
  assert.throws(() => call(name, input), (e) => {
    assert.ok(e.message.includes(text), `"${e.message}" does not contain "${text}"`);
    return true;
  });
}

// streamToFile and readerToFile need a stream or a reader, which a flow makes first. The handle
// leaks from the first INVOKE into the pipeline, like on Integration Server.
function chainFlow(maker, makerInput, writer, handle, made = handle) {
  return `interface Common

service testFileChain (
    input {
        String fileName;
        String text;
    }
    output {
    }
) {
    INVOKE ${maker} {
        input {
            mapSource {
                String text;
            }
            mapTarget {
                String ${makerInput};
            }
            copy text -> ${makerInput};
        }
    }
    INVOKE ${writer} {
        input {
            mapSource {
                String fileName;
                Object ${made};
            }
            mapTarget {
                String fileName;
                Object ${handle};
            }
            copy fileName -> fileName;
            copy ${made} -> ${handle};
        }
    }
}
`;
}
const STREAM_FLOW = chainFlow('pub.io:stringToStream', 'string', 'pub.file:streamToFile', 'stream', 'inputStream');
const READER_FLOW = chainFlow('pub.io:stringToReader', 'string', 'pub.file:readerToFile', 'reader');

// ----- the checks -------------------------------------------------------------------------

const base = fs.mkdtempSync(path.join(os.tmpdir(), 'fsl-file-'));
const root = path.join(base, 'root');
fs.mkdirSync(root);
const at = (...p) => path.join(root, ...p);
const hex = (file) => fs.readFileSync(file).toString('hex');

const checks = [
  ['without FSL_FILE_ROOT the services are not available', () => {
    delete process.env.FSL_FILE_ROOT;
    delete globalThis.__fslFileRequest;
    assert.equal(install(), false);
    fails('checkFileExistence', { fileName: at('a.txt') }, 'pub.file is not available');
    assert.equal(install(root), true);
  }],
  ['input checks keep the server texts and order', () => {
    fails('stringToFile', {}, '[ISS.0086.9249] Missing Parameter: data');
    fails('stringToFile', { fileName: at('a') }, 'Missing Parameter: data');
    fails('stringToFile', { data: 'x' }, 'Missing Parameter: fileName');
    fails('stringToFile', { data: 'x', fileName: '' }, '[ISS.0086.9272] fileName cannot be empty');
    fails('stringToFile', { data: '', fileName: at('a') }, '[ISS.0086.9272] data cannot be empty');
    fails('getFile', {}, '[ISS.0086.9019] No filename supplied');
    fails('copyFile', { fileName: at('a') }, 'Missing Parameter: targetDirectory');
    fails('listFiles', { directory: '' }, 'directory cannot be empty');
    fails('getFileProperties', {}, 'Missing Parameter: filePath');
  }],
  ['stringToFile writes UTF-8 as typed, appends and creates folders', () => {
    call('stringToFile', { fileName: at('a.txt'), data: 'h\u00e9llo\nworld' });
    assert.equal(hex(at('a.txt')), '68c3a96c6c6f0a776f726c64');
    call('stringToFile', { fileName: at('a.txt'), data: '!', append: 'true' });
    assert.equal(fs.readFileSync(at('a.txt'), 'utf8'), 'h\u00e9llo\nworld!');
    call('stringToFile', { fileName: at('a.txt'), data: 'new', append: 'junk' });
    assert.equal(fs.readFileSync(at('a.txt'), 'utf8'), 'new');
    call('stringToFile', { fileName: at('deep', 'er', 'x.txt'), data: 'x' });
    assert.equal(fs.readFileSync(at('deep', 'er', 'x.txt'), 'utf8'), 'x');
  }],
  ['stringToFile encodings', () => {
    call('stringToFile', { fileName: at('l.txt'), data: '\u00e9', encoding: 'ISO-8859-1' });
    assert.equal(hex(at('l.txt')), 'e9');
    call('stringToFile', { fileName: at('ascii.txt'), data: '\u20ac', encoding: 'US-ASCII' });
    assert.equal(hex(at('ascii.txt')), '3f');
    call('stringToFile', { fileName: at('e.txt'), data: '\u20ac', encoding: '' });
    assert.equal(hex(at('e.txt')), 'e282ac');
    fails('stringToFile', { fileName: at('n.txt'), data: 'x', encoding: 'nope' }, 'java.nio.charset.UnsupportedCharsetException: nope');
    assert.equal(fs.existsSync(at('n.txt')), false);
  }],
  ['paths outside the root are refused with the server text', () => {
    const outside = path.join(base, 'outside.txt');
    fails('stringToFile', { fileName: outside, data: 'x' }, `[ISS.0086.9263] The specified path [${outside}] is not in the allowed list of the server configuration parameter [watt.server.file.canWritePaths].`);
    fails('checkFileExistence', { fileName: outside }, 'canReadPaths');
    fails('deleteFile', { fileName: outside }, 'canDeletePaths');
    fails('stringToFile', { fileName: 'rel.txt', data: 'x' }, 'canWritePaths');
    fails('stringToFile', { fileName: at('..', 'esc.txt'), data: 'x' }, 'canWritePaths');
    fails('listFiles', { directory: at('..') }, 'canReadPaths');
    // a sibling folder whose name starts with the root's name
    fs.mkdirSync(root + '2');
    fails('stringToFile', { fileName: path.join(root + '2', 'p.txt'), data: 'x' }, 'canWritePaths');
    fails('getFile', { filename: path.join(root + '2', 'p.txt') }, 'canReadPaths');
    assert.equal(fs.existsSync(outside), false);
  }],
  ['a link that leads out of the root is refused', (skip) => {
    const target = path.join(base, 'target');
    fs.mkdirSync(target);
    fs.writeFileSync(path.join(target, 'secret.txt'), 'secret');
    try {
      fs.symlinkSync(target, at('link'), 'junction');
    } catch (e) {
      return skip('cannot create a link here');
    }
    fails('getFile', { filename: at('link', 'secret.txt') }, 'canReadPaths');
    fails('stringToFile', { fileName: at('link', 'new.txt'), data: 'x' }, 'canWritePaths');
    assert.equal(fs.existsSync(path.join(target, 'new.txt')), false);
  }],
  ['checkFileExistence', () => {
    fs.mkdirSync(at('d1'), { recursive: true });
    assert.deepEqual(call('checkFileExistence', { fileName: at('a.txt') }), { exists: 'true', isDirectory: 'false' });
    assert.deepEqual(call('checkFileExistence', { fileName: at('d1') }), { exists: 'true', isDirectory: 'true' });
    assert.deepEqual(call('checkFileExistence', { fileName: at('nope') }), { exists: 'false', isDirectory: 'false' });
    assert.deepEqual(call('checkFileExistence', { fileName: at('no', 'x') }), { exists: 'false', isDirectory: 'false' });
  }],
  ['getFile loads bytes, string or stream', () => {
    call('stringToFile', { fileName: at('g.txt'), data: 'h\u00e9llo' });
    assert.deepEqual(call('getFile', { filename: at('g.txt') }).body, { bytes: [104, 195, 169, 108, 108, 111] });
    assert.deepEqual(call('getFile', { filename: at('g.txt'), loadAs: 'BYTES' }).body, { bytes: [104, 195, 169, 108, 108, 111] });
    assert.deepEqual(call('getFile', { filename: at('g.txt'), loadAs: 'string' }).body, { string: 'h\u00e9llo' });
    assert.deepEqual(call('getFile', { filename: at('g.txt'), loadAs: 'String', encoding: 'ISO-8859-1' }).body, { string: 'h\u00c3\u00a9llo' });
    assert.equal(call('getFile', { filename: at('g.txt'), loadAs: 'stream' }).body.stream.$type, 'inputStream');
    assert.deepEqual(call('getFile', { filename: at('g.txt'), loadAs: 'junk' }).body, {});
    assert.deepEqual(call('getFile', { filename: at('g.txt'), loadAs: '' }).body, { bytes: [104, 195, 169, 108, 108, 111] });
    fs.writeFileSync(at('empty.txt'), '');
    assert.deepEqual(call('getFile', { filename: at('empty.txt'), loadAs: 'string' }).body, { string: '' });
    assert.deepEqual(call('getFile', { filename: at('empty.txt'), loadAs: 'bytes' }).body, { bytes: [] });
  }],
  ['getFile errors', () => {
    fails('getFile', { filename: at('nope.txt') }, `[ISS.0086.9256] File [${at('nope.txt')}] does not exist`);
    fails('getFile', { filename: at('d1') }, `[ISS.0086.9257] File [${at('d1')}] exists, but is a directory`);
    fails('getFile', { filename: at('g.txt'), loadAs: 'string', encoding: 'nope' }, 'java.io.UnsupportedEncodingException: nope');
    assert.deepEqual(call('getFile', { filename: at('g.txt'), loadAs: 'bytes', encoding: 'nope' }).body.bytes.length, 6);
  }],
  ['getFileProperties', () => {
    fs.writeFileSync(at('x.tar.gz'), 'abc');
    fs.writeFileSync(at('noext'), 'abcd');
    fs.writeFileSync(at('.hidden'), 'a');
    fs.writeFileSync(at('UP.TXT'), 'a');
    const o = call('getFileProperties', { filePath: at('x.tar.gz') });
    assert.equal(o.fileType, 'gz');
    assert.equal(o.fileSize, '3');
    assert.match(o.createdDate, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/);
    assert.equal(o.modifiedDate, fs.statSync(at('x.tar.gz')).mtime.toISOString().replace(/\.\d+Z$/, 'Z'));
    assert.equal(call('getFileProperties', { filePath: at('noext') }).fileType, '');
    assert.equal(call('getFileProperties', { filePath: at('.hidden') }).fileType, '');
    assert.equal(call('getFileProperties', { filePath: at('UP.TXT') }).fileType, 'TXT');
    fails('getFileProperties', { filePath: at('nope') }, '[ISS.0086.9256]');
    fails('getFileProperties', { filePath: at('d1') }, '[ISS.0086.9257]');
  }],
  ['listFiles lists files only, sorted, with a * filter', () => {
    const dir = at('ls');
    fs.mkdirSync(path.join(dir, 'sub'), { recursive: true });
    for (const n of ['b.log', 'a.txt', 'C.TXT', 'noext', '.hidden', 'x.tar.gz']) fs.writeFileSync(path.join(dir, n), n);
    const all = ['.hidden', 'a.txt', 'b.log', 'C.TXT', 'noext', 'x.tar.gz'];
    assert.deepEqual(call('listFiles', { directory: dir }), { numFiles: '6', fileList: all });
    assert.deepEqual(call('listFiles', { directory: dir, filter: '' }).fileList, all);
    assert.deepEqual(call('listFiles', { directory: dir + path.sep }).fileList, all);
    assert.deepEqual(call('listFiles', { directory: dir, filter: '*.txt' }), { numFiles: '2', fileList: ['a.txt', 'C.TXT'] });
    assert.deepEqual(call('listFiles', { directory: dir, filter: 'noext' }).fileList, ['noext']);
    assert.deepEqual(call('listFiles', { directory: dir, filter: 'a?txt' }).fileList, []);
    assert.deepEqual(call('listFiles', { directory: dir, filter: '.*\\.txt' }).fileList, []);
    assert.deepEqual(call('listFiles', { directory: dir, filter: '*.zip' }), { numFiles: '0', fileList: [] });
    assert.deepEqual(call('listFiles', { directory: dir + path.sep + 'sub' }), { numFiles: '0', fileList: [] });
    fails('listFiles', { directory: at('nope') }, `[ISS.0086.9260] Directory [${at('nope')}] does not exist`);
    fails('listFiles', { directory: at('a.txt') }, `[ISS.0086.9261] [${at('a.txt')}] is not a directory`);
  }],
  ['copyFile creates the folder, refuses an existing target and can add a time stamp', () => {
    const o = call('copyFile', { fileName: at('a.txt'), targetDirectory: at('cp') });
    assert.equal(o.targetFileName, at('cp') + path.sep + 'a.txt');
    assert.equal(fs.readFileSync(at('cp', 'a.txt'), 'utf8'), 'new');
    assert.equal(fs.existsSync(at('a.txt')), true);
    fails('copyFile', { fileName: at('a.txt'), targetDirectory: at('cp') }, `[ISS.0086.9266] File [${at('cp', 'a.txt')}] already exists`);
    const t = call('copyFile', { fileName: at('a.txt'), targetDirectory: at('cp') + path.sep, appendTimestamp: 'true' });
    assert.match(t.targetFileName, /cp[\\/]a\.txt-\d{14}$/);
    assert.equal(fs.existsSync(t.targetFileName), true);
    const n = call('copyFile', { fileName: at('noext'), targetDirectory: at('cp'), appendTimestamp: 'true' });
    assert.match(n.targetFileName, /cp[\\/]noext-\d{14}$/);
    fails('copyFile', { fileName: at('nope'), targetDirectory: at('cp') }, '[ISS.0086.9256]');
    fails('copyFile', { fileName: at('d1'), targetDirectory: at('cp') }, '[ISS.0086.9257]');
    fails('copyFile', { fileName: at('a.txt'), targetDirectory: path.join(base, 'out') }, 'canWritePaths');
    fails('copyFile', { fileName: at('a.txt'), targetDirectory: at('noext') }, 'java.io.FileNotFoundException');
  }],
  ['moveFile moves, needs the folder and ignores the catalog spelling of the time stamp', () => {
    fs.mkdirSync(at('mv'));
    fs.writeFileSync(at('m1.txt'), 'one');
    const o = call('moveFile', { fileName: at('m1.txt'), targetDirectory: at('mv') });
    assert.deepEqual(o, { status: 'true', targetFileName: at('mv') + path.sep + 'm1.txt' });
    assert.equal(fs.existsSync(at('m1.txt')), false);
    fs.writeFileSync(at('m1.txt'), 'two');
    fails('moveFile', { fileName: at('m1.txt'), targetDirectory: at('mv'), appendTimeStamp: 'true' }, '[ISS.0086.9266]');
    assert.equal(fs.existsSync(at('m1.txt')), true);
    const t = call('moveFile', { fileName: at('m1.txt'), targetDirectory: at('mv'), appendTimestamp: 'true' });
    assert.match(t.targetFileName, /mv[\\/]m1\.txt-\d{14}$/);
    fs.writeFileSync(at('m2.txt'), 'x');
    fails('moveFile', { fileName: at('m2.txt'), targetDirectory: at('newdir') }, `java.io.FileNotFoundException: ${at('newdir')}${path.sep}m2.txt (The system cannot find the path specified)`);
    assert.equal(fs.existsSync(at('newdir')), false);
    assert.equal(fs.existsSync(at('m2.txt')), true);
    fails('moveFile', { fileName: at('m2.txt'), targetDirectory: at('mv') + path.sep + 'sub', appendTimestamp: '' }, 'java.io.FileNotFoundException');
    fails('moveFile', { fileName: at('nope'), targetDirectory: at('mv') }, '[ISS.0086.9256]');
    fails('moveFile', { fileName: at('d1'), targetDirectory: at('mv') }, '[ISS.0086.9257]');
  }],
  ['deleteFile', () => {
    fs.writeFileSync(at('del.txt'), 'x');
    assert.deepEqual(call('deleteFile', { fileName: at('del.txt') }), { status: 'true' });
    assert.equal(fs.existsSync(at('del.txt')), false);
    assert.deepEqual(call('deleteFile', { fileName: at('del.txt') }), { status: 'false' });
    fails('deleteFile', { fileName: at('d1') }, `[ISS.0086.9257] File [${at('d1')}] exists, but is a directory`);
    assert.equal(fs.existsSync(at('d1')), true);
  }],
  ['streamToFile and readerToFile', () => {
    JSON.parse(run(STREAM_FLOW, JSON.stringify({ fileName: at('s.bin'), text: 'stream \u00e9' })));
    assert.equal(fs.readFileSync(at('s.bin'), 'utf8'), 'stream \u00e9');
    JSON.parse(run(READER_FLOW, JSON.stringify({ fileName: at('r.txt'), text: 'reader \u00e9' })));
    assert.equal(fs.readFileSync(at('r.txt'), 'utf8'), 'reader \u00e9');
  }],
  ['a file bigger than 8,000,000 bytes is refused', () => {
    fs.writeFileSync(at('big.bin'), Buffer.alloc(8000001));
    fails('getFile', { filename: at('big.bin') }, 'larger than 8000000 bytes');
  }],
  ['unknown operations and broken requests give an error answer', () => {
    const request = create(root);
    assert.match(JSON.parse(request('{"op":"nope"}')).error.message, /unknown file operation/);
    assert.match(JSON.parse(request('{"op":"constructor"}')).error.message, /unknown file operation/);
    assert.ok(JSON.parse(request('not json')).error.message);
  }],
];

let failed = 0;
for (const [name, fn] of checks) {
  let skipped = null;
  try {
    fn((why) => {
      skipped = why;
    });
    console.log(skipped ? `skip  ${name} (${skipped})` : `ok    ${name}`);
  } catch (e) {
    failed++;
    console.log(`FAIL  ${name}\n      ${String(e.message).split('\n').join('\n      ')}`);
  }
}
fs.rmSync(base, { recursive: true, force: true });
console.log(failed ? `${failed} of ${checks.length} checks failed` : `all ${checks.length} checks passed`);
process.exit(failed ? 1 : 0);
