# Runs meridian-hyperv.ps1 the way the plugin's runner does, with Hyper-V's
# cmdlets replaced by the functions in Mock-HyperV.ps1. Functions are found
# before cmdlets, so this works on a machine with Hyper-V too, and changes
# nothing there.
#
# Arguments: the JSON file that holds the mocked host's state, then what the
# runner passes PowerShell after its own args, starting at `-NoProfile`.

$global:HyperVMockState = $args[0]
$rest = @($args | Select-Object -Skip 1)
$at = [array]::IndexOf($rest, '-File')
$script = $rest[$at + 1]
$named = @{}
for ($i = $at + 2; $i -lt $rest.Count; $i += 2) {
    $named[$rest[$i].TrimStart('-')] = $rest[$i + 1]
}
. (Join-Path $PSScriptRoot 'Mock-HyperV.ps1')
& (Join-Path (Get-Location) $script) @named
exit $LASTEXITCODE
