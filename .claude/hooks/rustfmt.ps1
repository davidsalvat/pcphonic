# Formats with rustfmt the .rs file Claude just edited or created.
$payload = [Console]::In.ReadToEnd() | ConvertFrom-Json
$path = $payload.tool_input.file_path
if ($path -and $path.EndsWith('.rs') -and (Test-Path $path)) {
    rustfmt --edition 2024 $path 2>$null
}
exit 0
