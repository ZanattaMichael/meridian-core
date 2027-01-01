# Stand-ins for the Hyper-V cmdlets meridian-hyperv.ps1 calls, keeping a
# host's switches, disks and machines in a JSON file
# ($global:HyperVMockState) so that one call sees what the last one made.
# Every call is appended to the file's `calls`, so a test can say what the
# script did. They take the parameters the script uses, and refuse what
# Hyper-V refuses where a test depends on it: changing a running machine's
# processors or memory.



function Read-MockState {
    $state = Get-Content -LiteralPath $global:HyperVMockState -Raw | ConvertFrom-Json -AsHashtable
    foreach ($k in 'switches', 'vhds', 'vms', 'netAdapters', 'calls') {
        if (-not $state.ContainsKey($k)) { $state[$k] = @() }
        $state[$k] = [System.Collections.ArrayList] @($state[$k])
    }
    $state
}

function Save-MockState($state) {
    $state | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $global:HyperVMockState
}

function Add-MockCall($state, [string] $call) {
    [void] $state.calls.Add($call)
}

function ConvertTo-MockVM($vm) {
    [pscustomobject] @{
        Name                 = $vm.Name
        Id                   = $vm.Id
        Generation           = $vm.Generation
        ProcessorCount       = $vm.ProcessorCount
        MemoryStartup        = $vm.MemoryStartup
        DynamicMemoryEnabled = $vm.DynamicMemoryEnabled
        Notes                = $vm.Notes
        State                = $vm.State
    }
}

function Find-MockVM($state, $VM) {
    $found = @($state.vms | Where-Object { $_.Name -eq $VM.Name })
    if ($found.Count -ne 1) { throw "mock: no machine '$($VM.Name)'" }
    $found[0]
}

function Get-VMSwitch {
    $state = Read-MockState
    foreach ($s in $state.switches) {
        [pscustomobject] @{
            Name = $s.Name; Id = $s.Id; SwitchType = $s.SwitchType; Notes = $s.Notes
            AllowManagementOS = $s.AllowManagementOS
            NetAdapterInterfaceDescription = $s.NetAdapterInterfaceDescription
        }
    }
}

function New-VMSwitch {
    param([string] $Name, [string] $SwitchType = 'Private', [string] $NetAdapterName,
        [Nullable[bool]] $AllowManagementOS, [string] $Notes = '')
    $state = Read-MockState
    $description = ''
    if ($NetAdapterName) {
        $adapter = @($state.netAdapters | Where-Object { $_.Name -eq $NetAdapterName })
        if ($adapter.Count -eq 0) { throw "mock: no network adapter '$NetAdapterName'" }
        $description = $adapter[0].InterfaceDescription
        $SwitchType = 'External'
    }
    $allow = if ($null -ne $AllowManagementOS) { [bool] $AllowManagementOS } else { $SwitchType -ne 'Private' }
    [void] $state.switches.Add(@{
            Name = $Name; Id = "switch-$($state.switches.Count + 1)"; SwitchType = $SwitchType
            Notes = $Notes; AllowManagementOS = $allow; NetAdapterInterfaceDescription = $description
        })
    Add-MockCall $state "New-VMSwitch $Name $SwitchType"
    Save-MockState $state
    Get-VMSwitch | Where-Object { $_.Name -eq $Name }
}

function Set-VMSwitch {
    param($VMSwitch, [string] $SwitchType, [string] $NetAdapterName, [Nullable[bool]] $AllowManagementOS, [string] $Notes)
    $state = Read-MockState
    $s = @($state.switches | Where-Object { $_.Name -eq $VMSwitch.Name })[0]
    if ($SwitchType) { $s.SwitchType = $SwitchType; $s.NetAdapterInterfaceDescription = '' }
    if ($NetAdapterName) {
        $s.SwitchType = 'External'
        $s.NetAdapterInterfaceDescription = @($state.netAdapters | Where-Object { $_.Name -eq $NetAdapterName })[0].InterfaceDescription
    }
    if ($null -ne $AllowManagementOS) { $s.AllowManagementOS = [bool] $AllowManagementOS }
    if ($PSBoundParameters.ContainsKey('Notes')) { $s.Notes = $Notes }
    Add-MockCall $state "Set-VMSwitch $($VMSwitch.Name) $(($PSBoundParameters.Keys | Where-Object { $_ -ne 'VMSwitch' } | Sort-Object) -join ',')"
    Save-MockState $state
}

function Remove-VMSwitch {
    param($VMSwitch, [switch] $Force)
    $state = Read-MockState
    $state.switches = [System.Collections.ArrayList] @($state.switches | Where-Object { $_.Name -ne $VMSwitch.Name })
    Add-MockCall $state "Remove-VMSwitch $($VMSwitch.Name)"
    Save-MockState $state
}

function Get-NetAdapter {
    param([string] $InterfaceDescription)
    $state = Read-MockState
    $state.netAdapters | Where-Object { $_.InterfaceDescription -eq $InterfaceDescription } |
        ForEach-Object { [pscustomobject] $_ }
}

function Get-VHD {
    [CmdletBinding()]
    param([string] $Path)
    $state = Read-MockState
    $found = @($state.vhds | Where-Object { $_.Path -eq $Path })
    if ($found.Count -eq 0) {
        Write-Error "mock: '$Path' is not a virtual hard disk file"
        return
    }
    [pscustomobject] @{ Path = $found[0].Path; Size = $found[0].Size; VhdType = $found[0].VhdType; ParentPath = $found[0].ParentPath }
}

function New-VHD {
    param([string] $Path, [uint64] $SizeBytes, [switch] $Dynamic, [switch] $Fixed, [string] $ParentPath, [switch] $Differencing)
    $state = Read-MockState
    $type = if ($Differencing) { 'Differencing' } elseif ($Fixed) { 'Fixed' } else { 'Dynamic' }
    if ($Differencing) {
        $parent = @($state.vhds | Where-Object { $_.Path -eq $ParentPath })
        if ($parent.Count -eq 0) { throw "mock: the parent '$ParentPath' does not exist" }
        if (-not $SizeBytes) { $SizeBytes = $parent[0].Size }
    }
    [void] $state.vhds.Add(@{ Path = $Path; Size = [int64] $SizeBytes; VhdType = $type; ParentPath = $ParentPath })
    Add-MockCall $state "New-VHD $Path $type $SizeBytes"
    Save-MockState $state
}

function Resize-VHD {
    param([string] $Path, [uint64] $SizeBytes)
    $state = Read-MockState
    (@($state.vhds | Where-Object { $_.Path -eq $Path })[0]).Size = [int64] $SizeBytes
    Add-MockCall $state "Resize-VHD $Path $SizeBytes"
    Save-MockState $state
}

function Remove-Item {
    param([string] $LiteralPath, [switch] $Force)
    $state = Read-MockState
    $state.vhds = [System.Collections.ArrayList] @($state.vhds | Where-Object { $_.Path -ne $LiteralPath })
    Add-MockCall $state "Remove-Item $LiteralPath"
    Save-MockState $state
}

function Get-VM {
    $state = Read-MockState
    foreach ($vm in $state.vms) { ConvertTo-MockVM $vm }
}

function New-VM {
    param([string] $Name, [int16] $Generation = 1, [int64] $MemoryStartupBytes, [string] $Path,
        [string] $VHDPath, [switch] $NoVHD, [string] $SwitchName)
    $state = Read-MockState
    $disks = @()
    if ($VHDPath) {
        if (@($state.vhds | Where-Object { $_.Path -eq $VHDPath }).Count -eq 0) { throw "mock: no disk '$VHDPath'" }
        $disks = @($VHDPath)
    }
    [void] $state.vms.Add(@{
            Name = $Name; Id = "vm-$($state.vms.Count + 1)"; Generation = [int] $Generation; ProcessorCount = 1
            MemoryStartup = $MemoryStartupBytes; DynamicMemoryEnabled = $false; Notes = ''; State = 'Off'
            SecureBoot = 'On'; Disks = $disks; Path = $Path; Snapshots = @()
            Adapters = @(@{ Name = 'Network Adapter'; Id = 'adapter-1'; SwitchName = $SwitchName; MacAddress = 'DYN0000000000'; IPAddresses = @(); DynamicMacAddressEnabled = $true })
        })
    Add-MockCall $state "New-VM $Name gen$Generation $MemoryStartupBytes"
    Save-MockState $state
    Get-VM | Where-Object { $_.Name -eq $Name }
}

function Set-VM {
    param($VM, [int64] $ProcessorCount, [int64] $MemoryStartupBytes, [string] $Notes, [switch] $DynamicMemory, [switch] $StaticMemory)
    $state = Read-MockState
    $vm = Find-MockVM $state $VM
    $offline = @('ProcessorCount', 'MemoryStartupBytes', 'DynamicMemory', 'StaticMemory') | Where-Object { $PSBoundParameters.ContainsKey($_) }
    if ($offline -and $vm.State -ne 'Off') { throw "mock: '$($vm.Name)' must be off to change $($offline -join ', ')" }
    if ($PSBoundParameters.ContainsKey('ProcessorCount')) { $vm.ProcessorCount = $ProcessorCount }
    if ($PSBoundParameters.ContainsKey('MemoryStartupBytes')) { $vm.MemoryStartup = $MemoryStartupBytes }
    if ($PSBoundParameters.ContainsKey('Notes')) { $vm.Notes = $Notes }
    if ($DynamicMemory) { $vm.DynamicMemoryEnabled = $true }
    if ($StaticMemory) { $vm.DynamicMemoryEnabled = $false }
    Add-MockCall $state "Set-VM $($vm.Name) $(($PSBoundParameters.Keys | Where-Object { $_ -ne 'VM' } | Sort-Object) -join ',')"
    Save-MockState $state
}

function Start-VM {
    param($VM)
    $state = Read-MockState
    $vm = Find-MockVM $state $VM
    $vm.State = 'Running'
    foreach ($a in $vm.Adapters) {
        if ($a.SwitchName) { $a.IPAddresses = @('fe80::15', '192.168.50.10') }
    }
    Add-MockCall $state "Start-VM $($vm.Name)"
    Save-MockState $state
}

function Stop-VM {
    param($VM, [switch] $Force, [switch] $TurnOff)
    $state = Read-MockState
    $vm = Find-MockVM $state $VM
    $vm.State = 'Off'
    foreach ($a in $vm.Adapters) { $a.IPAddresses = @() }
    Add-MockCall $state "Stop-VM $($vm.Name)$(if ($TurnOff) { ' -TurnOff' })"
    Save-MockState $state
}

function Remove-VM {
    param($VM, [switch] $Force)
    $state = Read-MockState
    $vm = Find-MockVM $state $VM
    if ($vm.State -ne 'Off') { throw "mock: '$($vm.Name)' is running" }
    $state.vms = [System.Collections.ArrayList] @($state.vms | Where-Object { $_.Name -ne $VM.Name })
    Add-MockCall $state "Remove-VM $($VM.Name)"
    Save-MockState $state
}

function Get-VMNetworkAdapter {
    param($VM)
    $state = Read-MockState
    $vm = Find-MockVM $state $VM
    $i = 0
    foreach ($a in @($vm.Adapters)) {
        [pscustomobject] @{
            VMName = $vm.Name; Index = $i; Name = $a.Name; Id = $a.Id
            SwitchName = $a.SwitchName; MacAddress = $a.MacAddress; IPAddresses = @($a.IPAddresses)
            DynamicMacAddressEnabled = [bool] $a['DynamicMacAddressEnabled']
        }
        $i++
    }
}

function Add-VMNetworkAdapter {
    param($VM, [string] $Name = 'Network Adapter', [string] $SwitchName, [string] $StaticMacAddress)
    $state = Read-MockState
    $vm = Find-MockVM $state $VM
    $count = @($vm.Adapters).Count
    $mac = if ($StaticMacAddress) { $StaticMacAddress } else { "DYN0000000$('{0:D2}' -f $count)" }
    $vm.Adapters = @($vm.Adapters) + @(@{
            Name = $Name; Id = "adapter-$($count + 1)"; SwitchName = $SwitchName
            MacAddress = $mac; IPAddresses = @()
            DynamicMacAddressEnabled = (-not $StaticMacAddress)
        })
    Add-MockCall $state "Add-VMNetworkAdapter $($vm.Name) $Name $SwitchName $mac"
    Save-MockState $state
}

function Set-VMNetworkAdapter {
    param($VMNetworkAdapter, [string] $StaticMacAddress)
    $state = Read-MockState
    $vm = @($state.vms | Where-Object { $_.Name -eq $VMNetworkAdapter.VMName })[0]
    $a = @($vm.Adapters | Where-Object { $_.Name -eq $VMNetworkAdapter.Name })[0]
    if ($PSBoundParameters.ContainsKey('StaticMacAddress')) {
        $a.MacAddress = $StaticMacAddress
        $a['DynamicMacAddressEnabled'] = $false
    }
    Add-MockCall $state "Set-VMNetworkAdapter $($vm.Name) $($a.Name) $(($PSBoundParameters.Keys | Where-Object { $_ -ne 'VMNetworkAdapter' } | Sort-Object) -join ',')"
    Save-MockState $state
}

function Remove-VMNetworkAdapter {
    param($VMNetworkAdapter)
    $state = Read-MockState
    $vm = @($state.vms | Where-Object { $_.Name -eq $VMNetworkAdapter.VMName })[0]
    $vm.Adapters = @($vm.Adapters | Where-Object { $_.Name -ne $VMNetworkAdapter.Name })
    Add-MockCall $state "Remove-VMNetworkAdapter $($vm.Name) $($VMNetworkAdapter.Name)"
    Save-MockState $state
}

function Checkpoint-VM {
    param($VM, [string] $VMName, [string] $SnapshotName)
    $state = Read-MockState
    $name = if ($VM) { $VM.Name } else { $VMName }
    $vm = @($state.vms | Where-Object { $_.Name -eq $name })[0]
    if ($null -eq $vm) { throw "mock: no machine '$name'" }
    $count = @($vm.Snapshots).Count
    $vm.Snapshots = @($vm.Snapshots) + @(@{ Name = $SnapshotName; Id = "checkpoint-$($count + 1)" })
    Add-MockCall $state "Checkpoint-VM $name $SnapshotName"
    Save-MockState $state
}

function Get-VMSnapshot {
    param($VM, [string] $VMName)
    $state = Read-MockState
    $name = if ($VM) { $VM.Name } else { $VMName }
    $vm = @($state.vms | Where-Object { $_.Name -eq $name })[0]
    if ($null -eq $vm) { throw "mock: no machine '$name'" }
    foreach ($s in @($vm.Snapshots)) {
        if ($s) { [pscustomobject] @{ Name = $s.Name; Id = $s.Id; VMName = $vm.Name } }
    }
}

function Remove-VMSnapshot {
    param($VMSnapshot, [switch] $Confirm)
    $state = Read-MockState
    $vm = @($state.vms | Where-Object { $_.Name -eq $VMSnapshot.VMName })[0]
    $vm.Snapshots = @($vm.Snapshots | Where-Object { $_.Name -ne $VMSnapshot.Name })
    Add-MockCall $state "Remove-VMSnapshot $($vm.Name) $($VMSnapshot.Name)"
    Save-MockState $state
}

function Connect-VMNetworkAdapter {
    param($VMNetworkAdapter, [string] $SwitchName)
    $state = Read-MockState
    $vm = @($state.vms | Where-Object { $_.Name -eq $VMNetworkAdapter.VMName })[0]
    @($vm.Adapters)[$VMNetworkAdapter.Index].SwitchName = $SwitchName
    Add-MockCall $state "Connect-VMNetworkAdapter $($vm.Name) $SwitchName"
    Save-MockState $state
}

function Get-VMHardDiskDrive {
    param($VM)
    $state = Read-MockState
    $vm = Find-MockVM $state $VM
    foreach ($d in @($vm.Disks)) { [pscustomobject] @{ Path = $d } }
}

function Add-VMHardDiskDrive {
    param($VM, [string] $Path)
    $state = Read-MockState
    $vm = Find-MockVM $state $VM
    $vm.Disks = @($vm.Disks) + @($Path)
    Add-MockCall $state "Add-VMHardDiskDrive $($vm.Name) $Path"
    Save-MockState $state
}

function Get-VMFirmware {
    param($VM)
    $state = Read-MockState
    $vm = Find-MockVM $state $VM
    [pscustomobject] @{ SecureBoot = $vm.SecureBoot }
}

function Set-VMFirmware {
    param($VM, [string] $EnableSecureBoot)
    $state = Read-MockState
    $vm = Find-MockVM $state $VM
    if ($vm.State -ne 'Off') { throw "mock: '$($vm.Name)' must be off to change Secure Boot" }
    $vm.SecureBoot = $EnableSecureBoot
    Add-MockCall $state "Set-VMFirmware $($vm.Name) $EnableSecureBoot"
    Save-MockState $state
}
