# webMethods Flow Script on WebAssembly

Run webMethods Flow Script Language (FSL) flows in Node.js or in a browser, with no Integration
Server.

`fsl-wasm` is an interpreter for a subset of FSL, written in Rust and compiled to WebAssembly. It
reads `.flow` source text at run time and executes it against a JSON pipeline, so one `.wasm` file
(about 650 KB) runs any flow in the supported subset. Around it sit a small HTTP server that
publishes flows as REST endpoints, and a browser playground.

> **Status.** This is an independent project and an interpreter, not a webMethods product. Behaviour
> was matched to the service catalog, to documentation, and, where noted in
> [`fsl-wasm/docs/supported-subset.md`](fsl-wasm/docs/supported-subset.md), to checks against a
> real Integration Server. It has not been verified exhaustively, so edge cases can differ from a
> real server.

## What you can do with it

- **Test generated flows without deploying.** Run a `.flow` file against sample input and compare
  the output, in seconds.
- **Run small, pure flows anywhere.** String handling, arithmetic, dates, JSON and XML conversion,
  branching, loops and error handling run in a browser, at the edge or in a sandbox.
- **Expose flows over HTTP.** Drop a flow into `output/<ServiceName>/flow.flow` and call it with
  `GET` or `POST /invoke/<ServiceName>`. An OpenAPI document is built from the flow signatures.
- **Try flows in the playground.** A single page with a flow editor, an input box and `Run` and
  `Check` buttons.

## What it supports

| Area | Coverage |
|---|---|
| Steps | `MAP`, `MAPFOREACH`, `INVOKE`, `TRANSFORM`, `SEQUENCE`, `BRANCH`, `IF` / `ELSEIF` / `ELSE`, `SWITCH` / `CASE`, `LOOP`, `REPEAT`, `WHILE`, `DO` / `UNTIL`, `TRY` / `CATCH` / `FINALLY`, `EXIT`, `BREAK`, `CONTINUE` |
| Services | 113 `pub.*` services: `pub.string` (32), `pub.math` (22), `pub.date` (13), `pub.xml` (6), `pub.json` (8), `pub.document` (11), `pub.list` (8), `pub.hashtable` (7), `pub.flow` (3), `pub.utils` (2), `pub.io` (1) |
| Not supported | Adapters, HTTP, JDBC, JMS, files and any other service that needs host I/O or a server connection; `copy-if-disabled`; parallel `LOOP`; `INVOKE` inside a `MAPFOREACH` body |
| Optional | Regular expressions for `useRegex` (`./build.ps1 -Regex`; larger module) |

A flow that calls anything outside this list fails with
`FlowException: service ... is not supported by the WASM runtime`. The full list, the reasons, and
each place where behaviour is an assumption are in
[`fsl-wasm/docs/supported-subset.md`](fsl-wasm/docs/supported-subset.md).

## Quick start

You need Rust with the WebAssembly target, `wasm-bindgen-cli` at the version in
[`fsl-wasm/Cargo.lock`](fsl-wasm/Cargo.lock), and Node.js. The build script is PowerShell.

```powershell
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version <version from Cargo.lock>

cd fsl-wasm
./build.ps1            # writes pkg/node (CommonJS) and pkg/web (ES module)
```

Run a flow from Node:

```js
const { run } = require('./fsl-wasm/pkg/node/fsl_wasm.js');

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

`run` also takes `{"trace": true}` as a third argument to return one entry per executed step, with a
copy of the pipeline. `check(source)` parses a flow and returns its name and outputs without running
it.

Start the server and the playground from the repository root:

```powershell
node server.cjs        # PORT env variable, default 3000
```

| Route | Purpose |
|---|---|
| `GET /playground/` | Browser page: edit, check and run flows |
| `GET` / `POST /invoke/<ServiceName>` | Run a deployed flow (query string or JSON body; a raw XML body goes to the input field `xml`) |
| `POST /run` | `{"flow": "...", "input": {...}}` runs FSL source |
| `POST /check` | Parses a flow and returns its name, inputs and outputs |
| `GET /services` | Deployed flows and supported services |
| `GET /openapi.json` | OpenAPI document built from the flow signatures |
| `GET /health` | Status and list of endpoints |

A `Dockerfile` (Node 22 Alpine) packages the server, playground, flows and the built `pkg/`; run
`./build.ps1` first.

## Repository layout

| Path | Contents |
|---|---|
| [`fsl-wasm/`](fsl-wasm/) | The Rust crate: lexer, parser, interpreter, the `pub.*` services, build script, tests. See [`fsl-wasm/README.md`](fsl-wasm/README.md) for the API and internals |
| [`fsl-wasm/docs/supported-subset.md`](fsl-wasm/docs/supported-subset.md) | Supported steps and services, semantics and assumptions, size limits |
| [`output/`](output/) | Example flows, each in `<ServiceName>/flow.flow` with test cases in `tests/cases.json` |
| [`playground/`](playground/) | The browser page |
| [`server.cjs`](server.cjs) | HTTP wrapper around the WebAssembly module |
| [`tests/`](tests/) | Node test scripts for the HTTP server and for the flows in `output/` |

## Tests

```powershell
cd fsl-wasm
cargo test --lib             # unit tests
./build.ps1
node tests/smoke.cjs         # checks against the compiled .wasm (from fsl-wasm/)

cd ..
node tests/http-test.cjs     # checks against server.cjs (port 3333)
node tests/flows.cjs         # cases of output/<ServiceName>/tests/cases.json
```

Rebuild with `./build.ps1` after any change in `fsl-wasm/src`; the Node tests load `pkg/node`.

`cargo test --test examples`, `cargo test --test fuzz` and the playground samples in
`tests/smoke.cjs` read example flows and the service catalog from a code-generation skill that
lives outside this repository. Without it they cannot find their input files.

## Limits to know about

- A run stops with `StepLimitExceeded` after 5,000,000 steps, so a flow cannot hang the host. `TRY`
  cannot catch it.
- Untrusted input is bounded so it fails with an error instead of crashing the 1 MiB WebAssembly
  stack: steps nest at most 32 levels, expressions and XML 128 levels, and generated text is capped
  at 10,000,000 characters.
- Types in `mapSource` and `mapTarget` are parsed and ignored. Values keep the JSON type they were
  given, and services return Strings, as the real String-typed services do.
- Comparisons of numeric Strings are numeric here. On Integration Server, `>` and `<` on the String
  output of `pub.math:*Ints` and `*Floats` compare as text, so a flow can pass here and be wrong on a
  server. Use `pub.math:toNumber` before such a comparison.

## References

- [`fsl-wasm/README.md`](fsl-wasm/README.md): API, build options, trace mode, server routes, layout of the crate.
- [`fsl-wasm/docs/supported-subset.md`](fsl-wasm/docs/supported-subset.md): the supported subset, its sources and assumptions.
- [wasm-bindgen](https://github.com/rustwasm/wasm-bindgen): generates the JavaScript bindings for the WebAssembly module.
- Counts, routes and commands in this file were taken from the project's own files and from test runs on Windows with Rust (stable, MSVC) and Node.js v24.
