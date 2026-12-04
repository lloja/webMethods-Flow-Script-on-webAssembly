# fsl-wasm: supported subset (v0.3)

This document records what the Rust interpreter in this crate supports, and why those items
were chosen. The fact files in `.bob/skills/wm-integration-skills/skills/flow/facts/` (YAML) are
the authority for syntax. The interpreter parses the subset below, not the whole language.

## How the subset was chosen

The service catalog (`common/service-catalogs/wm-service-catalog/*.yaml`, with `_index.yaml` as
the lookup) lists the signature of each `pub.*` service but not its implementation, so each
service has to be reimplemented.

Catalog size per folder, and what is covered (113 services total; `supportedServices()` returns
the same list):

| Folder | Services in catalog | In runtime | Description / Notes |
|---|---|---|---|
| `pub.string` | 32 | 32 | `concat`, `length`, `toUpper`, `toLower`, `trim`, `substring`, `indexOf`, `replace`, `padLeft`, `padRight`, `compareStrings`, `isNullOrBlank`, `isNullEmptyOrWhitespace`, `isNumber`, `tokenize`, `makeString`, `isAlphanumeric`, `URLEncode`, `URLDecode`, `HTMLEncode`, `HTMLDecode`, `base64Encode`, `base64Decode`, `bytesToString`, `stringToBytes`, `messageFormat`, `numericFormat`, `substitutePipelineVariables`, `objectToString`, `isDate`, `lookupDictionary`, `lookupTable`. |
| `pub.math` | 22 | 22 | `addInts`, `subtractInts`, `multiplyInts`, `divideInts`, `addFloats`, `subtractFloats`, `multiplyFloats`, `divideFloats`, `addObjects`, `subtractObjects`, `multiplyObjects`, `divideObjects`, `absoluteValue`, `max`, `min`, `addIntList`, `addFloatList`, `multiplyIntList`, `multiplyFloatList`, `roundNumber`, `toNumber`, `randomDouble`. |
| `pub.list` | 8 | 8 | `appendToStringList`, `sizeOfList`, `addToList`, `appendToDocumentList`, `stringListToDocumentList`, `listToArray`, `addItemToVector`, `vectorToArray`. A `java.util.Vector` is a plain array here, so `addItemToVector` and `vectorToArray` behave like `addToList` and `listToArray` with the Vector parameter names (`vector`, `item`, `itemList`, `addNulls`). |
| `pub.io` | 12 | 1 | `stringToStream`: returns `inputStream`, a value `{"$type": "inputStream", "bytes": "<Base64>"}` (the string encoded with `encoding`: UTF-8, US-ASCII or ISO-8859-1). A stream has no read position here; `pub.json:getArrayIterator` and `pub.json:jsonStreamToDocument` accept it as `jsonStream` and read all of it as UTF-8. `string` is required. No other service reads or writes streams yet. |
| `pub.utils` | 5 | 2 | `deepClone`, `generateUUID`. `deepClone` copies any pipeline value (all values are plain data here, so there is nothing to serialize); `originalObject` is required. |
| `pub.flow` | n/a | 3 | `getLastError`, `getLastFailureCaught`, `debugLog`. Needed for `TRY` / `CATCH`. |
| `pub.json` | 9 | 8 | `documentToJSONString`, `jsonStringToDocument`, `documentToJSON`, `jsonStreamToDocument`, `jsonToDocument`, `getArrayIterator`, `getNextBatch`, `closeArrayIterator`. Not provided: `json.schema:validate` (needs IS document types). The iterator services follow the IBM 12.1 documentation (`src/jsoniter.rs`). The pipeline holds a handle (`{"$type": "jsonArrayIterator", "id": n}`); the arrays and the position live in the runtime, so every copy of the handle sees `getNextBatch` advance, as the Java object does, and `closeArrayIterator` ends it. Iterators are forgotten at the end of a run. `arrayPaths` must be a String List (`set arrayPaths = ["/a"]`), and the paths are JSON Pointers. A batch never spans two arrays; objects come back in `batch/documents` and everything else in `batch/values` (an array that mixes them fills both, each in array order; the one that is not used is left out), and `iterationStatus` holds `hasNext`, `iteration`, `numberOfElementsInBatch` and `totalElementsParsed` (Strings). Checked against a real server (4 Dec 2026): `arrayPath` is `""` for a root array; a mixed array fills both lists; a null or empty element in `arrayPaths` is an error (`Input parameter "arrayPaths" contains an invalid path. An array path cannot be null or empty.`) and so is a repeated path (`[ISS.0086.9424] Duplicate array path "/a" found in the "arrayPaths" input parameter.`); a path that is missing or is not an array is skipped, and when no path is left the `batch` is `{arrayPath: "", documents: null, values: null}` with `hasNext` `"false"` and counters `"0"`; an empty array is not skipped but gives an empty batch of its own (`documents` and `values` null, `iteration` counted, `numberOfElementsInBatch` `"0"`), and `hasNext` is `"true"` while a later array is left, even an empty one; without `arrayPaths` a root that is not an array is an error (`[ISC.0076.9025] JSON input stream does not start with "[" character.`); `batchSize` errors are `[ISS.0148.9001]` (null), `[ISS.0148.9002]` (empty), `[ISS.0148.9008]` (not an integer) and `[ISS.0148.9019]` (zero or negative). A call after the last element (flow `testJSONServicesTwice`) returns the same empty `batch`, `hasNext` `"false"`, `numberOfElementsInBatch` `"0"`, and `iteration` and `totalElementsParsed` keep the values of the last real batch. Not confirmed yet: whether a second call after the end changes `iteration`; at most 1024 iterators can be open; a malformed JSON text is an error at `getArrayIterator` here, while the server reports it (a Jackson `JsonParseException`) when the batch is read. |
| `pub.xml` | 11 | 6 | `xmlStringToXMLNode`, `xmlStringToEnhancedXMLNode`, `xmlNodeToDocument`, `documentToXMLString`, `freeXMLNode`, `getXMLNodeType`. `getXMLNodeType` reads `rootNode`: `systemID` and `publicID` come from the DOCTYPE declaration (`SYSTEM "..."` or `PUBLIC "..." "..."`, kept on the node by the parser), `rootNSPrefix` and `rootLocalName` from splitting the root name at `:`, and `rootNamespace` from the root's `xmlns` (or `xmlns:prefix`) attribute. An output that does not apply is left out of the pipeline. Not provided, because they need Java objects, streams, XQL or HTTP: `getXMLNodeIterator`, `getNextXMLNode`, `queryXMLNode`, `loadXMLNode`, `loadEnhancedXMLNode`. |
| `pub.date` | 13 | 13 | `getCurrentDate`, `getCurrentDateString`, `formatDate`, `stringToDate`, `dateBuild`, `dateTimeBuild`, `dateTimeFormat`, `incrementDate`, `calculateDateDifference`, `compareDates`, `getWorkingDays`, `currentNanoTime`, `elapsedNanoTime`. |
| `pub.hashtable` | 7 | 7 | `createHashtable`, `put`, `get`, `containsKey`, `remove`, `size`, `listKeys`. |
| `pub.document` | 11 | 11 | `documentToDocumentList`, `documentListToDocument`, `insertDocument`, `deleteDocuments`, `sortDocuments`, `searchDocuments`, `groupDocuments`, `documentToBytes`, `bytesToDocument`, `documentToXMLValues`, `XMLValuesToDocument`. `searchDocuments` takes one `searchCriteria` document (`key`, `value`, `compareStringsAs`, `pattern`) and matches by equality in that mode; without `value` it finds documents whose key is null or missing; `sorted` is accepted and ignored (same result). `documentToBytes` produces a private encoding (header plus JSON text), not Java serialization: the bytes only work with `bytesToDocument` in this runtime. `groupDocuments` returns `documentGroups`, a list of `{documents: [...]}` (layout taken from Designer); documents are grouped when all `groupCriteria` keys are equal in their mode, groups come out in order of first appearance (the order on Integration Server is not specified and changed between versions), a missing key is its own group, and empty `groupCriteria` is an error (the behaviour on the server is not documented). The XMLValues services follow output of a real Integration Server (see `src/xmlvalues.rs`, whose tests hold that output) and support only what it showed: Strings, 32-bit Integers (`<number type="Integer">`), documents, String lists, String tables (two levels) and document lists. `documentToXMLValues` refuses null, booleans, other numbers, empty documents, empty or mixed lists. `XMLValuesToDocument` refuses other elements and number types. Not checked against a server: escaping (`&`, `<`, `>` in text), no line break after `</Values>`, and a whitespace-only value decodes to an empty String. |
| Everything else | `JDBC`, `JMS`, `CLIENT`, `FILE`, adapters, ... | 0 | Need host I/O, server connection, or external dependencies. |

## Steps

| Step | Status | Notes |
|---|---|---|
| `MAP` with `set`, `copy`, `copy-if`, `drop` | Supported | `set (variable)` substitutes `%name%`. |
| `MAP` with `mapSource` / `mapTarget` | Parsed, ignored | Types are not enforced; values keep the JSON type they were given. |
| `MAPFOREACH` | Supported | `inArray`, `outArray` (defaults to `inArray`), `condition` and `copyMode` (`OVERWRITE`, `APPEND`, `MERGE`). Nests. Paths in the body are relative to the input and output elements. `INVOKE` / `TRANSFORM` inside the body fail at run time. |
| `copy-if-disabled` | Rejected at parse time | |
| `INVOKE`, `TRANSFORM` | Supported | Same behaviour: input map, run service, output map. |
| `SEQUENCE` | Supported | `exitOn`: `FAILURE` (default), `SUCCESS`, `DONE`. |
| `BRANCH` | Supported | Exact label match, `$null`, `$default`, and `evaluateLabels: true` with an expression label. |
| `IF` / `ELSEIF` / `ELSE`, `SWITCH` / `CASE` | Supported | `$default` and `$null` case labels. No fall through. |
| `LOOP` | Supported | `inputArray`, `outputArray`; sets `$iterationCount`. Not parallel. |
| `REPEAT` | Supported | `count`, `repeatOn` (`FAILURE` or `SUCCESS`); sets `$retries`; `repeatInterval` is ignored. |
| `WHILE`, `DO` / `UNTIL` | Supported | `maxIteration` stops the loop silently; sets `$iterationCount`. |
| `TRY` / `CATCH` / `FINALLY` | Supported | First `CATCH` only; no failure filtering. |
| `EXIT` | Supported | `signal: FAILURE` raises an error. `SUCCESS` honours `exitFrom` `$flow`, `$parent` (default), `$loop` and `$iteration` (skip the rest of one `LOOP` pass). |
| `BREAK`, `CONTINUE` | Supported inside `DO` and `WHILE` | Anywhere else (including a `LOOP` or `REPEAT` that is not itself inside a `DO` or `WHILE`) is a parse error, like the Integration Server transpiler. Use `EXIT { exitFrom: "$parent" }` to leave a `LOOP`. |

## Runtime semantics, and where they are assumptions

These choices are not defined by the grammar or the catalog. Each one is a place where the
runtime may differ from a real Integration Server.

- **Shared pipeline.** `INVOKE` writes its input map into the shared pipeline, the service reads
  and writes the same pipeline, and the output map then copies out of it. This reproduces the
  "leak" behaviour that `extended-skill/custom-instructions.md` tells you to clean up with `drop`.
- **JSON handling.** `pub.json:*` translates directly between `serde_json::Value` Document objects and JSON strings.
- **XML handling.** `pub.xml:*` parses XML tags, attributes (prefixed with `@`), entity references, and child nodes into `Document` IData structures, and supports serializing `Document` back to XML strings.
- **Loop variable.** Inside `LOOP`, the array name holds the current element; the array is
  restored afterwards. With `outputArray`, the body sets a variable with the output array's name,
  and its value after each pass is collected into the array (`null` when the body did not set it).
- **System variables.** `$iterationCount` (0-based, `LOOP`, `WHILE`, `DO`) and `$retries`
  (0-based, `REPEAT`) are put in the pipeline while the loop runs and removed or restored
  afterwards, so they never reach the output. `%list[$iterationCount]%` works inside
  `set (variable)`, as the project's references use it.
- **Unresolved tokens.** `set (variable)` leaves a `%name%` token as it is when the variable is
  missing.
- **Regular expressions.** `useRegex: true` on `pub.string:replace` and `pub.string:tokenize`
  raises a `ServiceException` in the default build. `./build.ps1 -Regex` compiles a small
  backtracking regex engine (`src/regex.rs`) that makes it work; the module gets larger.
  `hasRegex()` tells a caller which build it has loaded.
- **Decimal numbers.** `pub.math:roundNumber` and `pub.string:numericFormat` use exact decimal
  arithmetic (`src/decimal.rs`), so `1.005` rounds to `1.01` with `ROUND_HALF_UP`, not to `1.00`.
- **Nano time.** `currentNanoTime` and `elapsedNanoTime` use a monotonic host clock (`performance.now()` in WebAssembly) with an arbitrary origin, like `System.nanoTime()`; `nanoTime` and `elapsedNanoTime` are numbers (`java.lang.Long`), `elapsedNanoTimeStr` is a String. Only differences between two readings mean anything.
- **`locale` / `lenient`.** The `pub.date` services accept `locale` (and `lenient` on `dateTimeFormat`) but ignore them: names are English and parsing is always lenient.
- **`isDate`.** Parses the start of `inString` with `pattern`, strictly, like `SimpleDateFormat`
  with `setLenient(false)` and a `ParsePosition`: blanks before a field are skipped, text after
  the pattern is ignored (`2024-02-29x` is a date), and out-of-range fields are rejected
  (`2024-02-30`, month 13, hour 24). A missing or empty `inString` gives `false`; a missing or
  invalid `pattern` raises an error.
- **`lookupDictionary` / `lookupTable`.** A hashtable is a JSON object (see `pub.hashtable`). A
  missing key gives a `null` `value`. `lookupTable` returns the first row whose key column matches
  (default columns 0 and 1). With `useRegex`, the key column holds whole-string regular
  expressions (needs the `regex` build; with `ignoreCase`, the pattern and key are lower-cased and
  escapes like `\D` are kept). `regexTimeout` is ignored.
- **`ifPresent`.** `isNullOrBlank` and `isNullEmptyOrWhitespace` raise
  `[ISS.0086.9252] key[inString] does not exist in the pipeline` when `inString` is absent from
  the pipeline, unless `ifPresent` is `"true"`; a null `inString` is always accepted. `isNullOrBlank`
  sets both `isNullOrBlank` (what the server returns) and the catalog's `isNullorBlank`.
- **`max` / `min`.** The result keeps the text the winning list element had (`"10"`, not
  `"10.0"`). The catalog does not say how the real service formats it.
- **`precision`.** The `precision` input of the `*Floats` services is ignored.
- **`addObjects`, `subtractObjects`, `multiplyObjects`, `divideObjects`.** The catalog types the
  operands as `java.lang.Number` and applies Java's binary numeric promotion. The runtime has no
  Java types, so the type is read from the value: text without a `.` or an exponent (or a JSON
  integer) is an integer, anything else that parses is a Double. If either operand is a Double
  the result is a Double (formatted like `Double.toString`, `"3.5"`, `"6.0"`); otherwise both are
  64-bit integers and the result is plain text (`"5"`). `divideObjects` on two integers truncates
  and raises `/ by zero` for a zero divisor, like `divideInts`; with a Double it gives `Infinity`
  or `NaN`, like `divideFloats`. **Differs from Integration Server:** Byte, Short, Integer and Long
  are all 64-bit here, so an Integer sum that wraps at 32 bits on a server does not wrap here and
  fails only past 64 bits. Float is treated as Double, so a Float result has Double precision.
  The `value` output is a String, as `pub.math:toNumber` gives.
- **Other ignored catalog parameters.** These inputs are accepted and have no effect (checked
  against `src/*.rs` on 2026-12-03). Do not rely on them in a generated flow.
  - `pub.string:toUpper`, `toLower`: `language`, `country`, `variant` (case mapping is locale
    independent). `pub.string:bytesToString`: `ignoreBOMChars`.
  - `pub.flow:debugLog`: `function`, `level`.
  - `pub.json:*`: `jsonDocumentTypeName`, `strict`, `unescapeSpecialChars`, `documentTypeName`
    and the `encode*` / `decode*` options.
  - `pub.xml:*`: `expandDTD`, `isXML`, `expandGeneralEntities`, `validateXML`, `inputProcessing`,
    `partitionSize`, `nsDecls`, `documentTypeName`, `mixedModel`, `encode`, `dtdHeaderInfo`,
    `bufferSize` and the other options of `xmlNodeToDocument` and `documentToXMLString`;
    `freeXMLNode`: `rootNode`.
- **`getLastError`.** `lastError` is a document with `error`, `errorType` and `localizedError`.
  The real service also returns a stack dump and the pipeline; those are left out.
- **`SEQUENCE` `exitOn`.** `SUCCESS` stops at the first child that succeeds and ignores failures
  before it (if every child fails, the last error is raised). `DONE` stops after the first child
  and ignores its failure. Both are readings of the Integration Server option names.
- **Operators.** `!=` and `<>` both mean not-equals.
- **Number comparison.** If both sides of `==`, `<` and so on parse as numbers, they are compared
  as numbers (so `"05" == 5`). Otherwise they are compared as strings. A missing value equals
  only another missing value. **Differs from Integration Server:** there, `>`, `<`, `>=` and `<=`
  on the String `value` output of `pub.math:*Ints` / `*Floats` compare as text (`"9" > "70"` is
  true), so a flow can pass here and be wrong on a server. Insert `pub.math:toNumber` before such
  a condition (rule in the skill's `dsl-validation.md`).
- **Expression precedence.** The grammar parses `a op b op c` as a flat list. The interpreter
  uses the usual precedence: `||`, then `&&`, then comparisons, then `+ -`, then `* / %`.
- **Number formatting.** `*Ints` services use 64-bit integers (the project's own
  `addTwoNumbers` test fixtures say `addInts` supports up to 64-bit long and fails on `3.14`).
  `*Floats` services format like Java's `Double.toString` (`3.0`, `1.0E7`). The real server may
  differ depending on `watt.server.math.floatOperation.mode`.
- **Strings.** Lengths and indexes count Unicode scalar values. `trim` strips characters up to
  U+0020, like Java's `String.trim`.
- **No sleeping.** `repeatInterval` and `timeout` are accepted and ignored.
- **Step limit.** Execution stops with an error after 5,000,000 steps, so an infinite loop cannot
  hang the host.
- **Size limits (not in Integration Server).** They exist so that untrusted input fails with an
  error instead of overflowing the 1 MiB WebAssembly stack or aborting on an allocation failure:
  - Steps nest at most 32 levels (`parser::MAX_STEP_DEPTH`); an expression nests at most 128
    levels, where each link of `a + b + c` or `a && b && c` counts as one
    (`parser::MAX_EXPR_DEPTH`). Deeper input is a `ParseError`.
  - XML elements nest at most 128 levels (`xml::MAX_XML_DEPTH`); JSON is limited to 128 levels by
    `serde_json`. Deeper input is a service error.
  - `pub.string:padLeft`, `padRight` and `replace` refuse a result of more than 10,000,000
    characters. The `useRegex` form of `replace` is not checked, because the result size is only
    known after matching.
  - `pub.date` accepts years from -1,000,000,000 to 1,000,000,000 and results that fit in a
    64-bit millisecond count; anything else is "the date is out of range".
  - `pub.math:roundNumber` with a digit count that does not fit in a 32-bit scale fails like any
    other overflow.

## Verification

- `cargo test`: 73 unit tests and 48 integration tests pass, plus 11 robustness tests in
  `tests/fuzz.rs` (see the README).
- `node tests/smoke.cjs`: 15 checks pass against the compiled `.wasm` (default build, no regex).
- `node tests/http-test.cjs` (from the repo root): 5 checks pass against `server.cjs`.
