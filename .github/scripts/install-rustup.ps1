# Installs rustup on a Windows runner whose image has none (the Arm one may
# come without it), for the machine's own architecture, and puts cargo on
# the PATH of the next steps. Does nothing where rustup is already there.
if (Get-Command rustup -ErrorAction SilentlyContinue) {
  rustup --version
  exit 0
}
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'aarch64' } else { 'x86_64' }
$installer = Join-Path $env:RUNNER_TEMP 'rustup-init.exe'
Invoke-WebRequest "https://static.rust-lang.org/rustup/dist/$arch-pc-windows-msvc/rustup-init.exe" -OutFile $installer
& $installer -y --default-toolchain none --profile minimal --no-modify-path
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Add-Content $env:GITHUB_PATH (Join-Path $env:USERPROFILE '.cargo\bin')
