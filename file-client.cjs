'use strict';
// File host for pub.file:*.
//
// The interpreter calls globalThis.__fslFileRequest(requestJson) and needs the answer at once, so
// this host uses Node's synchronous `fs` (no child process, nothing to block but the disk). The
// formats are described in fsl-wasm/src/file.rs.
//
// A flow that can call pub.file could read or delete any file the process can reach, so this host is
// OFF unless FSL_FILE_ROOT names a folder; every path must then be absolute and inside that folder
// (after links are resolved). install() enables it from the environment.
const fs = require('node:fs');
const path = require('node:path');

const MAX_FILE = 8000000;

/** An error the interpreter shows to the flow as it is. */
class FileError extends Error {}

const denied = (p, kind) =>
  new FileError(
    `[ISS.0086.9263] The specified path [${p}] is not in the allowed list of the server configuration parameter [watt.server.file.can${kind}Paths].`,
  );

/** Java `FileNotFoundException` text for the failures a write, copy or move can run into. */
function javaError(e, p) {
  if (e instanceof FileError) return e;
  const code = e && e.code;
  if (code === 'ENOENT' || code === 'ENOTDIR' || code === 'EEXIST') return new FileError(`java.io.FileNotFoundException: ${p} (The system cannot find the path specified)`);
  if (code === 'EACCES' || code === 'EPERM' || code === 'EISDIR') return new FileError(`java.io.FileNotFoundException: ${p} (Access is denied)`);
  return new FileError(`java.io.IOException: ${(e && e.message) || e}`);
}

/**
 * The path guard for files below `rootDir`: `allow(given, kind)` returns the absolute path of
 * `given` when it is inside the root (links resolved), else throws the server's error for `kind`
 * (`Read`, `Write` or `Delete`). `inside(candidate, base)` is the folder test it uses. Shared by
 * this host and by the FTP host (`mget`, `mput`), so both keep to the same folder.
 */
function createGuard(rootDir) {
  const root = path.resolve(rootDir);
  const rootReal = fs.realpathSync(root);
  const fold = process.platform === 'win32' ? (t) => t.toLowerCase() : (t) => t;

  const inside = (candidate, base) => {
    const a = fold(candidate);
    const b = fold(base);
    if (a === b) return true;
    const prefix = b.endsWith(path.sep) ? b : b + path.sep;
    return a.startsWith(prefix);
  };

  function allow(given, kind) {
    if (!path.isAbsolute(given)) throw denied(given, kind);
    const resolved = path.resolve(given);
    if (!inside(resolved, root)) throw denied(given, kind);
    // A link inside the root must not lead out of it: check the nearest part that exists.
    let probe = resolved;
    for (;;) {
      try {
        fs.lstatSync(probe);
        break;
      } catch (e) {
        const up = path.dirname(probe);
        if (up === probe) throw denied(given, kind);
        probe = up;
      }
    }
    let real;
    try {
      real = fs.realpathSync(probe);
    } catch (e) {
      throw denied(given, kind);
    }
    if (!inside(real, rootReal)) throw denied(given, kind);
    return resolved;
  }

  return { allow, inside, root };
}

/** Builds the request function for files below `rootDir`. */
function create(rootDir) {
  const { allow } = createGuard(rootDir);

  const statOrNull = (p) => {
    try {
      return fs.statSync(p);
    } catch (e) {
      return null;
    }
  };

  /** The stat of a file that has to be there, or the server's error. */
  function existingFile(given, resolved) {
    const st = statOrNull(resolved);
    if (!st) throw new FileError(`[ISS.0086.9256] File [${given}] does not exist`);
    if (st.isDirectory()) throw new FileError(`[ISS.0086.9257] File [${given}] exists, but is a directory`);
    return st;
  }

  const isoSeconds = (d) => d.toISOString().replace(/\.\d{3}Z$/, 'Z');
  const pad = (n) => String(n).padStart(2, '0');
  const stamp = (d) => `${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}${pad(d.getHours())}${pad(d.getMinutes())}${pad(d.getSeconds())}`;

  /** `*` is any text, everything else is literal, case is ignored. */
  function matcher(filter) {
    if (!filter) return () => true;
    const source = filter.split('*').map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('.*');
    const re = new RegExp(`^${source}$`, 'is');
    return (name) => re.test(name);
  }

  /** Where copy and move put the file: the folder, one separator, the name and maybe a stamp. */
  function targetOf(req, resolvedSource) {
    const folder = req.target.replace(/[\\/]+$/, '');
    const name = path.basename(resolvedSource) + (req.timestamp ? '-' + stamp(new Date()) : '');
    return { folder: req.target, file: folder + path.sep + name };
  }

  const ops = {
    exists(req) {
      const p = allow(req.path, 'Read');
      const st = statOrNull(p);
      return { exists: !!st, isDirectory: !!st && st.isDirectory() };
    },
    read(req) {
      const p = allow(req.path, 'Read');
      const st = existingFile(req.path, p);
      if (st.size > MAX_FILE) throw new FileError(`java.io.IOException: the file is larger than ${MAX_FILE} bytes`);
      return { content: fs.readFileSync(p).toString('base64') };
    },
    props(req) {
      const p = allow(req.path, 'Read');
      const st = existingFile(req.path, p);
      const base = path.basename(p);
      const dot = base.lastIndexOf('.');
      return {
        createdDate: isoSeconds(st.birthtimeMs ? st.birthtime : st.ctime),
        modifiedDate: isoSeconds(st.mtime),
        fileSize: String(st.size),
        fileType: dot > 0 ? base.slice(dot + 1) : '',
      };
    },
    list(req) {
      const p = allow(req.path, 'Read');
      const st = statOrNull(p);
      if (!st) throw new FileError(`[ISS.0086.9260] Directory [${req.path}] does not exist`);
      if (!st.isDirectory()) throw new FileError(`[ISS.0086.9261] [${req.path}] is not a directory`);
      const match = matcher(req.filter);
      const files = fs
        .readdirSync(p)
        .filter((n) => {
          const e = statOrNull(path.join(p, n));
          return e && e.isFile() && match(n);
        })
        .sort((a, b) => (a.toLowerCase() < b.toLowerCase() ? -1 : a.toLowerCase() > b.toLowerCase() ? 1 : a < b ? -1 : a > b ? 1 : 0));
      return { files };
    },
    write(req) {
      const p = allow(req.path, 'Write');
      const data = Buffer.from(req.content || '', 'base64');
      if (data.length > MAX_FILE) throw new FileError(`java.io.IOException: the file is larger than ${MAX_FILE} bytes`);
      try {
        fs.mkdirSync(path.dirname(p), { recursive: true });
        if (req.append) fs.appendFileSync(p, data);
        else fs.writeFileSync(p, data);
      } catch (e) {
        throw javaError(e, req.path);
      }
      return {};
    },
    copy(req) {
      const src = allow(req.path, 'Read');
      allow(req.target, 'Write');
      existingFile(req.path, src);
      const { folder, file } = targetOf(req, src);
      const dest = allow(file, 'Write');
      try {
        fs.mkdirSync(path.resolve(folder), { recursive: true });
        if (statOrNull(dest)) throw new FileError(`[ISS.0086.9266] File [${file}] already exists`);
        fs.copyFileSync(src, dest, fs.constants.COPYFILE_EXCL);
      } catch (e) {
        throw javaError(e, file);
      }
      return { targetFileName: file };
    },
    move(req) {
      const src = allow(req.path, 'Read');
      allow(req.target, 'Write');
      existingFile(req.path, src);
      const { file } = targetOf(req, src);
      const dest = allow(file, 'Write');
      if (statOrNull(dest)) throw new FileError(`[ISS.0086.9266] File [${file}] already exists`);
      const folderStat = statOrNull(path.dirname(dest));
      if (!folderStat || !folderStat.isDirectory()) throw javaError({ code: 'ENOENT' }, file);
      try {
        try {
          fs.renameSync(src, dest);
        } catch (e) {
          if (e.code !== 'EXDEV') throw e;
          fs.copyFileSync(src, dest, fs.constants.COPYFILE_EXCL);
          fs.unlinkSync(src);
        }
      } catch (e) {
        throw javaError(e, file);
      }
      return { targetFileName: file };
    },
    delete(req) {
      const p = allow(req.path, 'Delete');
      const st = statOrNull(p);
      if (!st) return { status: false };
      if (st.isDirectory()) throw new FileError(`[ISS.0086.9257] File [${req.path}] exists, but is a directory`);
      try {
        fs.unlinkSync(p);
      } catch (e) {
        throw javaError(e, req.path);
      }
      return { status: true };
    },
  };

  /** Answers one request as JSON text. Never throws. */
  return function request(requestJson) {
    try {
      const req = JSON.parse(requestJson);
      const op = Object.prototype.hasOwnProperty.call(ops, req.op) ? ops[req.op] : null;
      if (!op) throw new FileError(`unknown file operation ${req.op}`);
      return JSON.stringify(op(req));
    } catch (e) {
      return JSON.stringify({ error: { message: e instanceof FileError ? e.message : javaError(e, '').message } });
    }
  };
}

/**
 * Makes pub.file available to the WebAssembly module when FSL_FILE_ROOT names an existing folder
 * (or `root` is given). Returns true when it did. Without a root the services stay unavailable.
 * A `root` given here is also put in FSL_FILE_ROOT, which is how the FTP host (it runs in a worker
 * thread that starts later and copies the environment) learns the folder for `mget` and `mput`.
 */
function install(root) {
  const dir = root || process.env.FSL_FILE_ROOT;
  if (!dir) return false;
  let request;
  try {
    request = create(dir);
  } catch (e) {
    console.error(`FSL_FILE_ROOT [${dir}] is not usable: ${e.message}. pub.file stays off.`);
    return false;
  }
  if (root) process.env.FSL_FILE_ROOT = root;
  globalThis.__fslFileRequest = request;
  return true;
}

module.exports = { install, create, createGuard, javaError, denied, FileError, MAX_FILE };
