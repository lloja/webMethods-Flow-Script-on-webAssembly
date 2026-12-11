# testFlowServer

Real-server probe for the `pub.flow` services the WASM runtime does not implement yet, and for the behaviours of the implemented ones that were guessed from the documentation.

The runtime supports all the services used here (`getRetryCount`, `throwExceptionForRetry` and `getCallerIdentity` included), so every case also runs locally (`node tests/flows.cjs testFlowServer`), which is useful to compare the local result with the server.

## How to run

1. Import `flow.flow` into Designer (service `Sandbox/testFlowServer`) or deploy it as a FlowScript service.
2. Run it once per case. Each run sets the input `case`; the other inputs are only needed where listed.
3. Send back the output of each run, plus the items marked **report** below.

## Cases

| `case` | Extra inputs | What it tests | Output fields to report |
|---|---|---|---|
| 1 | none | `getRetryCount` outside a trigger | `RetryCount`, `MaxRetryCount` (also say if the fields are missing, empty or `0`) |
| 2 | none | `throwExceptionForRetry` inside `TRY`/`CATCH` | `Caught`, `FailureMessage`, `FailureName`, `AfterTry` |
| 3 | none | `throwExceptionForRetry`, not caught | the **exact error text** the server returns; whether `AfterTry` appears |
| 4 | none | `getCallerIdentity` | `UserId`, `IsAdministrator`, `OpenId`, `OAuth` (type and content of each document). Run it as `Administrator` and as another user if you can |
| 5 | `marker=orig` | `savePipeline`, change the pipeline, `restorePipeline` (default `$merge`) | `NameAfterRestore` (is `$name` still in the pipeline?), `MarkerAfterRestore`, `ExtraAfterRestore` |
| 6 | `marker=orig` | `restorePipeline` with `$merge=true`, `$remove=true`, then a second restore of the same name | `Marker`, `Extra`, `SecondRestoreError` |
| 7 | none | `restorePipeline` with an unknown name and with no `$name` | `UnknownError`, `MissingError` (exact text) |
| 8 | `num1=2`, `num2=3` | `invokeService` on `pub.math:addInts`, no `pipeline` | `Value` |
| 9 | `num1=2`, `num2=3`, `pnum1=10`, `pnum2=5` | `invokeService` with a `pipeline` document | `Value`, `PipelineValue`, `PipelineNum1`. `Value` 15 means the service read the document; 5 means it read the top-level pipeline |
| 10 | none | `invokeService` with an unknown service and with no names | `InvokeError`, `MissingIfcError` (exact text) |
| 11 | `marker=orig`, `a=A` | `tracePipeline` with the default level and with `level=Debug` | `Done`, plus the **server log lines** (Server log, Integration Server `server.log` / Designer log): the exact format, and whether the Debug run logs at the default log level |
| 12 | none | `getCallingService` called from a top-level run | `SvcName`, `PkgName` (missing is a valid answer) |
| 13 | `a=A`, `b=B`, `c=C` | `clearPipeline` with `preserve = ["a","c"]` | `a`, `b`, `c`, `PreserveLeft` |

## Local result for cases 5 to 13

Run on the WASM runtime with `marker=orig`, `num1=2`, `num2=3`, `pnum1=10`, `pnum2=5`, `a=A`, `b=B`, `c=C`. The rows marked guess are the ones still to confirm on the server.

| `case` | Local output |
|---|---|
| 5 | `NameAfterRestore=s1` (guess), `MarkerAfterRestore=orig`, no `ExtraAfterRestore` |
| 6 | `Marker=orig`, `Extra=now`, `SecondRestoreError="[ISS.0086.9025] Saved pipeline s2 does not exist"` (merge, remove and the text confirmed on the server on 9 Dec 2026) |
| 7 | `UnknownError="[ISS.0086.9025] Saved pipeline nope does not exist"` (text confirmed for a name that was removed; an unknown name is assumed to give the same), `MissingError="$name is required"` (guess) |
| 8 | `Value=5` (confirmed) |
| 9 | `Value=15` (guess: the `pipeline` document is used), `PipelineNum1=10` |
| 10 | `InvokeError="service pub.nonexistent:nothing is not supported by the WASM runtime"` (the server will say something else), `MissingIfcError="ifcname and svcname are required"` (guess) |
| 11 | `--- START tracePipeline ---`, `0 <name> {java.lang.String} = '<value>'` per field, `--- END tracePipeline ---` (layout confirmed on the server for String fields; the server's START line also has a date and time) |
| 12 | no `SvcName`, no `PkgName` (confirmed) |
| 13 | `a=A`, `c=C`, `b` gone (confirmed) |

## Already confirmed on the server

The earlier flow `Sandbox:testFlowServices` (five cases, `output/testFlowServices`) ran on Integration Server 11.1 on 9 Dec 2026 with user `Administrator`. It confirmed `clearPipeline` (everything but the preserved fields is removed, including `case`), `restorePipeline` merge and remove, the error text `[ISS.0086.9025] Saved pipeline two does not exist` (a `ServiceException`), `invokeService` on `pub.math:addInts` with the top-level pipeline (`value` 5), `invokeService` on `pub.client:http` (runs the real service: `[ISS.0086.9004] URL is null`), `getCallingService` at top level (no outputs) and the `tracePipeline` log layout. After a caught failure the server leaves `failure`, `failureName` and `failureMessage` in the pipeline.

## References

- [Flow Folder, IBM webMethods Integration Server 11.1.0](https://www.ibm.com/docs/en/webmethods-integration/wm-integration-server/11.1.0?topic=guide-flow-folder): documented semantics of the `pub.flow` services used here.
- The local results were produced by running the flow on the WASM runtime in this repo. The "confirmed" notes come from calls to `http://localhost:5555/invoke/Sandbox/testFlowServices` and from `C:\wMServiceDesigner\IntegrationServer\logs\server.log` on 9 Dec 2026. Rows marked guess are not verified.
