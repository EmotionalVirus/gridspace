# Build the release programs and zip them (CI runs this; needs cargo-about, installed when missing):
#   out\release\gridspace-<version>-windows-x64.zip
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
if ($env:GITHUB_REF -like "refs/tags/*" -and $env:GITHUB_REF -ne "refs/tags/v$version") {
    throw "tag $env:GITHUB_REF does not match version $version in Cargo.toml"
}

# Rust puts source paths, and so the builder's Windows user name, into the
# programs. Rename them, in a build folder of its own: changed flags would make
# every normal build start over.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE ".rustup" }
$build = Join-Path $root "out\release-build"
$flagsBefore = $env:CARGO_ENCODED_RUSTFLAGS
$env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$root=gridspace", "--remap-path-prefix=$cargoHome=cargo",
    "--remap-path-prefix=$rustupHome=rustup") -join [char]0x1f
$ErrorActionPreference = "Continue"  # 5.1 can turn cargo's stderr progress into errors
cargo build --release --locked --target-dir $build
$built = $LASTEXITCODE
$ErrorActionPreference = "Stop"
$env:CARGO_ENCODED_RUSTFLAGS = $flagsBefore
if ($built -ne 0) { throw "cargo build failed" }

$out = Join-Path $root "out\release"
$dir = Join-Path $out "gridspace-$version-windows-x64"
if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
New-Item -ItemType Directory -Force $dir | Out-Null
foreach ($exe in "gridspace.exe", "gridspace-hook.exe", "gridspace-codex.exe") {
    $src = Join-Path $build "release\$exe"
    # A MinGW runtime DLL would be missing on other PCs.
    $foreign = objdump -p $src | Select-String "DLL Name: (libgcc|libstdc|libwinpthread|vcruntime|msvcp)"
    if ($LASTEXITCODE -ne 0) { throw "objdump failed on $src" }
    if ($foreign) { throw "$exe needs a DLL that Windows does not have: $foreign" }
    $bytes = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($src))
    foreach ($private in $env:USERPROFILE, $env:USERPROFILE.Replace("\", "/"), $root) {
        if ($bytes.IndexOf($private, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "$exe contains the path $private" }
    }
    Copy-Item $src $dir
}
Copy-Item scripts\install.ps1, README.md, LICENSE, vendor\conpty\conpty.dll, vendor\conpty\OpenConsole.exe $dir

if (-not (Get-Command cargo-about -ErrorAction SilentlyContinue)) {
    cargo install cargo-about --locked --features cli
    if ($LASTEXITCODE -ne 0) { throw "cargo-about did not install" }
}
cargo about generate --fail -o (Join-Path $dir "THIRD-PARTY-LICENSES.txt") about.hbs
if ($LASTEXITCODE -ne 0) { throw "cargo about failed" }
# cargo-about only knows Rust crates.
Add-Content (Join-Path $dir "THIRD-PARTY-LICENSES.txt") -Encoding UTF8 -Value (@(("=" * 80), "MIT License", "", "Used by:",
    "  - conpty.dll and OpenConsole.exe (https://github.com/microsoft/terminal)", "") + (Get-Content vendor\conpty\LICENSE))

$zip = "$dir.zip"
Compress-Archive -Path $dir -DestinationPath $zip -Force
"packaged: $zip"
