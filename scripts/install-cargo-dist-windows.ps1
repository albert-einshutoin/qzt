# Shared by the candidate, tag build and clean-room Windows CI builds.
$ErrorActionPreference = 'Stop'
$toolchain = '1.100.1-x86_64-pc-windows-msvc'
rustup toolchain install $toolchain --profile minimal --no-self-update
if ($LASTEXITCODE -ne 0) { throw 'Cannot install pinned Windows Rust toolchain' }

$archive = 'cargo-dist-x86_64-pc-windows-msvc.zip'
$expected = 'a14e17557b269b101405e0cc6b647581d56313c954a51c7fddd423bba21e17b2'
$path = Join-Path $env:RUNNER_TEMP $archive
Invoke-WebRequest "https://github.com/axodotdev/cargo-dist/releases/download/v0.31.0/$archive" -OutFile $path
if ((Get-FileHash -Algorithm SHA256 $path).Hash.ToLowerInvariant() -ne $expected) { throw 'cargo-dist SHA-256 mismatch' }
$destination = Join-Path $env:RUNNER_TEMP 'cargo-dist'
Expand-Archive -Path $path -DestinationPath $destination
Copy-Item (Join-Path $destination 'dist.exe') (Join-Path $env:USERPROFILE '.cargo\bin\dist.exe') -Force

# cargo-dist appends +crt-static to RUSTFLAGS. Keep /Brepro visible to the
# environment recorder and reject Cargo's higher-priority encoded flags.
if (Test-Path Env:CARGO_ENCODED_RUSTFLAGS) { throw 'Unexpected CARGO_ENCODED_RUSTFLAGS' }
'MSYS2_ENV_CONV_EXCL=RUSTFLAGS' >> $env:GITHUB_ENV
"RUSTUP_TOOLCHAIN=$toolchain" >> $env:GITHUB_ENV
'RUSTFLAGS=-Clink-arg=/Brepro' >> $env:GITHUB_ENV
