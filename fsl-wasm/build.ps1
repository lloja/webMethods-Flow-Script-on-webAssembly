#Requires -Version 5.1
<#
  Builds the WebAssembly packages.

  Needs: the Rust toolchain with the wasm32-unknown-unknown target, and wasm-bindgen-cli at the
  same version as the `wasm-bindgen` crate in Cargo.lock (check with `wasm-bindgen --version`).

  -Regex   also compiles the regular-expression engine, so `useRegex` works in
           pub.string:replace and pub.string:tokenize (the module gets larger).

  Output:
    pkg/node  CommonJS package for Node (require)
    pkg/web   ES module package for browsers (call init() first)
#>
param([switch]$Regex)

# Native tools print progress on stderr; Windows PowerShell 5.1 would turn that into errors under
# 'Stop', so failures are detected through $LASTEXITCODE instead.
$ErrorActionPreference = 'Continue'
Set-Location $PSScriptRoot
$env:Path = "$HOME\.cargo\bin;$env:Path"

$features = if ($Regex) { @('--features', 'regex') } else { @() }
cargo build --target wasm32-unknown-unknown --release @features
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

$wasm = 'target/wasm32-unknown-unknown/release/fsl_wasm.wasm'
foreach ($target in 'nodejs', 'web') {
    $out = if ($target -eq 'nodejs') { 'pkg/node' } else { 'pkg/web' }
    wasm-bindgen $wasm --target $target --out-dir $out --out-name fsl_wasm
    if ($LASTEXITCODE -ne 0) { throw "wasm-bindgen --target $target failed" }
}

Get-ChildItem pkg -Recurse -Filter *.wasm | ForEach-Object {
    '{0}  {1:N0} bytes' -f $_.FullName.Substring($PSScriptRoot.Length + 1), $_.Length
}
