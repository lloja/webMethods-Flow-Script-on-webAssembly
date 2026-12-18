# fsl-wasm

An interpreter for a subset of webMethods Flow Script Language (FSL), written in Rust and built
as WebAssembly. It runs `.flow` source in Node or in a browser, with no Integration Server.

It parses the FSL text itself and runs it against a JSON pipeline. It is not a compiler: the flow
text is interpreted at run time, so the same `.wasm` file runs any flow in the supported subset.

## What it is for

- Running the output of the `flow` code-generation skill and checking it behaves as expected,
  without deploying to a server.
- Running small, pure flows (string handling, arithmetic, branching, loops, error handling) at
  the edge, in a browser, or in a sandbox.

It does not run flows that call adapters, databases, or any `pub.*` service outside
the list in [`docs/supported-subset.md`](docs/supported-subset.md). Those fail with
`FlowException: service ... is not supported by the WASM runtime`.

## Build

You need the Rust toolchain with the WASM target, and `wasm-bindgen-cli` at the same version as
the `wasm-bindgen` crate (0.2.130 at the time of writing; check `Cargo.lock`).

```powershell
rustup target add wasm32-unknown-unknown
./build.ps1
```

`build.ps1` produces two packages from one `.wasm` build (about 1,370 KB each; `./build.ps1 -Regex`
adds the regex engine for `useRegex` and makes the module larger):

| Folder | Format | Use |
|---|---|---|
| `pkg/node` | CommonJS | `require('./pkg/node/fsl_wasm.js')` |
| `pkg/web` | ES module | `import init, { run } from './pkg/web/fsl_wasm.js'; await init();` |

## Use

```js
const { run, check, supportedServices, hasRegex } = require('./pkg/node/fsl_wasm.js');

const flow = `
interface demo
service greet (
    input  { String name; }
    output { String hello; }
) {
    INVOKE pub.string:concat {
        input  { set inString1 = "Hello, "; copy name -> inString2; }
        output { copy value -> hello; }
    }
}`;

const result = JSON.parse(run(flow, JSON.stringify({ name: 'Ada' })));
// { output: { hello: 'Hello, Ada' }, logs: [] }
```

| Function | Returns | Throws |
|---|---|---|
| `run(source, inputJson, optionsJson?)` | JSON string `{ "output": {...}, "logs": [...] }`, plus `"response"` when a flow called the `pub.flow` response services (see below) and `"trace"` when asked | `Error` with text `Name: message`, such as `ServiceException: / by zero` or `ParseError: ... (line 3, column 5)` |
| `check(source)` | JSON string `{ "name": "...", "outputs": [...] }` | `ParseError` |
| `supportedServices()` | array of service names (268) | never |
| `hasRegex()` | `true` when built with `-Regex`, so `useRegex` works | never |
| `configureRestDescriptors(json)` | nothing; sets the REST API descriptors for `pub.client:restClient`, a JSON object `{"<radName>": <Swagger 2.0 document>}` | `Error` when the text is not valid JSON |

`output` holds only the fields declared in the service's `output { }` signature. If the flow
declares none, it holds the whole pipeline. `logs` holds the messages written by
`pub.flow:debugLog` and `pub.flow:tracePipeline`.

**HTTP response.** When a flow calls `pub.flow:setHTTPResponse`, `setResponse`, `setResponse2`,
`setResponseCode`, `setResponseHeader` or `setResponseHeaders`, the result also holds
`"response"`: `{ "statusCode", "reasonPhrase", "headers": {name: value}, "contentType", "body" }`
(`body` is base64; a key is present only when it was set). The runtime has no connection, so the
host sends it: `server.cjs` uses it for the status line, the header fields and, when a body was
set, as the reply instead of the JSON result.

**Trace.** `run(flow, input, '{"trace": true}')` also returns `"trace"`: one entry per executed step,
`{ "step": "INVOKE pub.math:addInts", "depth": 1, "pipeline": {...} }`, where `pipeline` is a copy of the
whole pipeline when the step finished. `label` is added when the step has one and `error` when the step
failed and a `TRY` caught it. Entries come in the order steps finish, so a block (`IF`, `LOOP`, `TRY`)
comes after the steps inside it; `depth` is the nesting (top level is 1). Disabled steps are skipped.
At most 10,000 entries are kept; after that `"traceTruncated": true` is set. If the run fails, `run` throws
as usual and no trace is returned. Without the option the result is unchanged.

From Rust, call `fsl_wasm::run_flow(source, input_value)`, or `run_flow_traced(source, input_value, true)`
for `RunResult::trace`.

## Test

```powershell
cargo test --lib        # 322 unit tests
cargo test --test examples  # 56 integration tests
./build.ps1             # then:
node tests/smoke.cjs    # 24 checks against the compiled .wasm (run from fsl-wasm/)
node tests/cli-test.cjs   # tests cli.cjs (run from the repo root)
node tests/http-test.cjs  # 11 checks against server.cjs (run from the repo root)
node tests/flows.cjs      # cases of output/<ServiceName>/tests/cases.json (run from the repo root)
node tests/http-client-test.cjs  # 15 checks of pub.client:http and the OAuth service against a local echo server (repo root)
node tests/smtp-client-test.cjs  # 10 checks of pub.client:smtp against a fake SMTP server (repo root)
node tests/sync-bridge-test.cjs  # 4 checks of the worker bridge (repo root)
node tests/ftp-client-test.cjs   # 17 checks of the FTP services; starts tests/ftp-fake-server.cjs itself (repo root)
node tests/ldap-client-test.cjs  # 7 checks of the LDAP services; the protocol part needs an LDAP server on 127.0.0.1:1389 (repo root)
node tests/file-client-test.cjs  # 17 checks of the pub.file services in a temporary folder (repo root)
```

The integration tests in `tests/examples.rs` run the example flows from the `flow` skill. Three
of those examples do not follow the grammar and are expected to fail to parse; see the known
issues in [`docs/supported-subset.md`](docs/supported-subset.md).

`tests/fuzz.rs` checks that untrusted input cannot panic, hang or overflow the stack: random token
soup, mutated example flows, every prefix of every flow, deep nesting on a 1 MiB stack (the size of
a WebAssembly stack), and every supported service with hostile parameters read from the service
catalog. It uses a small built-in generator, so there is no extra dependency. Scale it with
`FSL_FUZZ_ITERS` (multiplier, default 1) and `FSL_FUZZ_SEED` (default 1); a failure prints the
input that caused it. For example: `$env:FSL_FUZZ_ITERS=10; $env:FSL_FUZZ_SEED=42; cargo test --test fuzz`.
Stack overflows and allocation failures abort the test process instead of failing a test; run
with `-- --nocapture` and read the last `fuzzing` or `case` line to find the culprit.

## Playground and CLI

`node server.cjs` (from the repo root, after `./build.ps1`) serves a browser page at
`http://localhost:3000/playground/`. It loads `pkg/web`, includes eight sample flows, a flow editor,
an input box, an interactive step tracer, HTTP response viewer, a Tests tab (cases in the format of
`tests/cases.json`, run in WebAssembly with a PASS/FAIL table and diffs), and `Run` (Ctrl+Enter) and `Validate` buttons.
It also has `Save` / `Delete` (flows kept in the browser's `localStorage`), `Download` / `Open` (`.flow`,
`.input.json` and `.tests.json` files) and `Deploy` (enabled only when the server runs with `FSL_DEPLOY=1`).
The page is `playground/index.html`; the smoke test runs every sample in it and the sample test cases, and runs the
comparison code of the Tests tab (the `<test-runner>` block of the page), so a sample or the runner that stops
working fails `node tests/smoke.cjs`.

A standalone CLI runner is available via `cli.cjs` (`--no-http` or `FSL_HTTP_CLIENT=0` disables `pub.client:http`; `--no-smtp` or `FSL_SMTP_CLIENT=0` disables `pub.client:smtp`; `--no-ftp` / `FSL_FTP_CLIENT=0` and `--no-ldap` / `FSL_LDAP_CLIENT=0` disable the FTP and LDAP services):
`node cli.cjs run <flow.flow> [input.json] [--trace]`, `node cli.cjs check <flow.flow>`, `node cli.cjs services`, `node cli.cjs test [ServiceName ...]` (runs `output/<name>/tests/cases.json`), and `node cli.cjs deploy <flow.flow> [--url] [--token] [--overwrite]` / `undeploy <ServiceName>` for a server started with `FSL_DEPLOY=1` (token from `FSL_DEPLOY_TOKEN`).

## Server

`node server.cjs` (`PORT`, default 3000) serves the flows in `output/<ServiceName>/flow.flow`. The
folder is read on every request, so a new flow needs no restart.

| Route | Purpose |
|---|---|
| `GET /health` | Status, `deployEnabled`, `deployTokenRequired`, `uptimeSeconds`, `memory`, `deployedFlows`, `caches` and list of endpoints |
| `POST /deploy` | `{"flow": "...", "overwrite": true}` writes `output/<ServiceName>/flow.flow`; off unless `FSL_DEPLOY=1` |
| `DELETE /deploy/<ServiceName>` | Removes `output/<ServiceName>/flow.flow` (same switch) |
| `GET /export` | JSON bundle (`fsl-bundle`, version 1) of every deployed flow with its `tests/cases.json` and `caches.json` |
| `POST /import` | Deploys a bundle, all or nothing (same switch, origin check and token as `/deploy`; `overwrite` in the body or `?overwrite=true`) |
| `GET /services` | Deployed flows and supported `pub.*` services |
| `GET /openapi.json` | OpenAPI document built from the flow signatures |
| `GET /docs` | Interactive API page (`playground/docs.html`): try every route from the browser; reads `/openapi.json`, no CDN |
| `POST /check` | `{"flow": "..."}` parses a flow and returns its name, inputs and outputs |
| `POST /run` | `{"flow": "...", "input": {...}}` runs FSL source |
| `GET` / `POST /invoke/<ServiceName>` | Runs a deployed flow (query string or JSON body; raw XML goes to `xml`) |
| `GET /playground/` | The browser page |

`POST /deploy` and `DELETE /deploy/<ServiceName>` are off unless the server starts with `FSL_DEPLOY=1`.
Deploy parses the flow, accepts names of letters, digits and underscores (at most 64), answers 409 when the flow
exists (unless `"overwrite": true`), refuses a request whose `Origin` differs from `Host` (403), limits the body
to 1 MB (413) and writes the file atomically. Undeploy removes `output/<ServiceName>/flow.flow` (keeping any `tests/`
subfolder, and removing the service folder only when empty).
When `FSL_DEPLOY_TOKEN` is set, these endpoints and `GET /export` require `Authorization: Bearer <token>` (401 otherwise).
Without a token, it has no authentication: any client that can reach the port can add or remove flows.
Details: "Keeping your own flows" in the root `README.md`.

`FSL_CORS_ORIGIN` (unset or `*` = any origin, `none` = no CORS headers, or a comma list of allowed origins) and
`FSL_LOG_LEVEL` (`silent` default, `info` or `debug`: one JSON line per request, never the query string, body or token)
are read on every request. `FSL_CORS_ORIGIN` never opens deploy, undeploy, import or export to another origin.

`pub.client:http` is enabled by default in Node via `http-client.cjs` (disable with `FSL_HTTP_CLIENT=0`
or `cli.cjs --no-http`). Each request runs in a child Node process, so the server waits while a call runs
and a flow can reach any URL the machine can. The browser has no such host. Rules and unverified
points: header comment of `src/http.rs` and `docs/supported-subset.md`. The module is about 1,400 KB.

`pub.client:smtp` has its own host, `smtp-client.cjs`, which is enabled by default (disable with
`FSL_SMTP_CLIENT=0` or `cli.cjs --no-smtp`); a flow can send real mail. Rules: header comment of `src/smtp.rs` and `docs/supported-subset.md`.

The FTP services (`src/ftp.rs`, host `ftp-client.cjs`) and the LDAP services (`src/ldap.rs`, host `ldap-client.cjs`) keep connections open between flow steps, so their hosts run in a worker thread behind `sync-bridge.cjs` and the caller blocks while a step runs. Both are enabled by default in Node (disable with `FSL_FTP_CLIENT=0` / `cli.cjs --no-ftp` and `FSL_LDAP_CLIENT=0` / `cli.cjs --no-ldap`). Rules: header comments of `src/ftp.rs` and `src/ldap.rs`, and `docs/supported-subset.md`.

The file services (`src/file.rs`, host `file-client.cjs`) are **off by default**: a flow that can call them could read or delete any file the process can reach. `FSL_FILE_ROOT=<folder>` (or `cli.cjs --file-root <folder>`) turns them on for that folder only. Rules: header comment of `src/file.rs` and `docs/supported-subset.md`.

A `Dockerfile` (Node 22 Alpine) copies the server, playground, `output/` and the built `pkg/`;
run `./build.ps1` first. Podman builds the same file: `podman build -t fsl-wasm .`, then `podman run -p 3000:3000 fsl-wasm`.
`POST /deploy` is off in the image; start it with `-e FSL_DEPLOY=1` (and mount a folder over `/app/output` to keep deployed flows). Checked with Podman on 2026-12-16: 403 without the variable, a deploy and an `/invoke` call with it.

## Generating flows for this runtime

`.bob/skills/wm-integration-skills/skills/flow/extended-skill/wasm-target.md` is the extended
skill file that restricts the generator to this subset. Use it when you ask for a flow that has to
run here.

## Layout

| Path | Role |
|---|---|
| `src/lexer.rs`, `src/parser.rs`, `src/ast.rs` | Hand-written lexer and recursive-descent parser for the subset |
| `src/interp.rs` | Tree-walking interpreter: steps, loops, `TRY`, `EXIT`, expressions |
| `src/pipeline.rs`, `src/value.rs` | JSON pipeline paths, `%token%` substitution, number and text conversion |
| `src/services.rs`, `src/collections.rs`, `src/compress.rs`, `src/datetime.rs`, `src/javatime.rs`, `src/decimal.rs`, `src/xml.rs`, `src/xmlvalues.rs`, `src/jsoniter.rs`, `src/iostreams.rs`, `src/jsonschema.rs`, `src/storage.rs`, `src/synchronization.rs`, `src/cache.rs`, `src/flowsvc.rs`, `src/httpresp.rs`, `src/xmldata.rs`, `src/mime.rs`, `src/hash.rs`, `src/http.rs`, `src/oauth.rs`, `src/smtp.rs`, `src/ftp.rs`, `src/ldap.rs`, `src/restclient.rs`, `src/file.rs`, `src/host.rs` | The `pub.*` services (268) and their helpers; `restclient.rs` is `pub.client:restClient` (descriptors set with `configureRestDescriptors`, it calls `pub.client:http`); `http.rs` is `pub.client:http`, `oauth.rs` is `pub.client.oauth:getExternalAccessToken` and `smtp.rs` is `pub.client:smtp`, `ftp.rs` is `pub.client:ftp` and `pub.client.ftp:*`, `ldap.rs` is `pub.client.ldap:*`; all of them ask the host (`host.rs`) to do the network work |
| `src/regex.rs` | Optional regex engine, compiled in only with the `regex` feature |
| `src/lib.rs` | Rust API and the `wasm-bindgen` exports |
| `docs/supported-subset.md` | What is supported, why, and which behaviours are assumptions |

## Compatibility

Flows generated by **webMethods Integration Flow Pilot 12.1.0.4** and edited in **webMethods
Service Designer 12.1 R04** are the target input. The FSL syntax facts
(`.bob/skills/wm-integration-skills/skills/flow/facts/*.yaml`) and service catalog
(`.bob/skills/.../wm-service-catalog/*.yaml`) bundled with that version are what the lexer,
parser and service implementations were written against.

Flows from other versions will likely work for the common subset, but have not been tested.

## Limits to know about

- Behaviour was matched to the project's examples, test fixtures and service catalog. It has not
  been compared with a running Integration Server, so edge cases may differ. The assumptions are
  listed in `docs/supported-subset.md`.
- A run stops with `StepLimitExceeded` after 5,000,000 steps, so a flow cannot hang the host.
  That error cannot be caught by `TRY`.
- Input is bounded so that it fails with an error instead of crashing: steps nest at most 32
  levels, expressions and XML 128 levels, and `padLeft`, `padRight` and `replace` build at most
  10,000,000 characters. See "Size limits" in `docs/supported-subset.md`.
- Types in `mapSource` / `mapTarget` declarations are parsed and ignored. Values keep the JSON
  type they were given, and services return strings, like the real String-typed services.
- `copy-if-disabled`, parallel `LOOP`, and `INVOKE` inside a `MAPFOREACH` body are not supported.
  Regular expressions work only in a `-Regex` build.
- `BREAK` and `CONTINUE` are valid only inside `DO` and `WHILE`; elsewhere they are a parse error.

## References

- `docs/supported-subset.md`: the subset, its sources, and the assumptions behind it.
- `.bob/skills/wm-integration-skills/skills/flow/facts/*.yaml`: the FSL syntax facts the parser follows (they replace the old `grammar/*.g4` files as the authority).
- `.bob/skills/wm-integration-skills/skills/flow/examples/**`: the example flows used as tests.
- `.bob/skills/wm-integration-skills/skills/common/service-catalogs/wm-service-catalog/*.yaml` (lookup in `_index.yaml`): service signatures.
- `wasm-bindgen` 0.2.130 release (`wasm-bindgen-0.2.130-x86_64-pc-windows-msvc.tar.gz`, from the project's GitHub releases): the CLI used to generate the JavaScript bindings.
- The build and test commands in this file were run on Windows with Rust 1.100.1 (stable, MSVC) and Node v24.18.0. The `pkg/web` package was also loaded and run in headless Microsoft Edge through the playground (all four samples, plus the check button, then labelled `Check`, on a bad flow).
 `Check`, on a bad flow).
