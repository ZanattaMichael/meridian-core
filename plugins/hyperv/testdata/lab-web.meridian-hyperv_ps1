# The script Meridian's hyperv target runs on a Hyper-V host. It is the same
# file for every document: it reads the document's desired state, or the
# steps of an apply, as JSON data and calls Hyper-V's own cmdlets. Nothing in
# it is built from a document.
#
#   -Action read  -Path hyperv.json   prints one JSON object: what the host
#                                     has of each object in the document
#   -Action apply -Path steps.json    carries out each step in order, printing
#                                     {"done": "<id>"} after each, and on the
#                                     first failure {"failed": "<id>",
#                                     "message": "..."} and exit code 1
#
# With -ComputerName, the work runs on that host through PowerShell remoting
# (Invoke-Command) as the identity this process runs as.
#
# Objects are found with Where-Object on their exact name, never with a
# cmdlet's -Name, which reads wildcards.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('read', 'apply')]
    [string] $Action,

    [Parameter(Mandatory = $true)]
    [string] $Path,

    [string] $ComputerName = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

$core = {
    param([string] $Action, [string] $Json)

    $ErrorActionPreference = 'Stop'
    Set-StrictMode -Version 3

    function Get-Prop($object, [string] $name) {
        $p = $object.properties.PSObject.Properties[$name]
        if ($null -eq $p) { return $null }
        return $p.Value
    }

    function Find-Switch([string] $name) {
        @(Get-VMSwitch | Where-Object { $_.Name -eq $name })
    }

    function Find-VM([string] $name) {
        @(Get-VM | Where-Object { $_.Name -eq $name })
    }

    function Find-Machine($object) {
        $name = [string] (Get-Prop $object 'vm')
        One (Find-VM $name) 'machine' $name
    }

    function Find-AdapterOn($vm, [string] $name) {
        $found = @(Get-VMNetworkAdapter -VM $vm | Where-Object { $_.Name -eq $name })
        if ($found.Count -gt 1) {
            throw "machine '$($vm.Name)' has $($found.Count) adapters named '$name'; Meridian finds one by its name"
        }
        if ($found.Count -eq 0) { return $null }
        return $found[0]
    }

    function Find-CheckpointOn($vm, [string] $name) {
        $found = @(Get-VMSnapshot -VMName $vm.Name | Where-Object { $_.Name -eq $name })
        if ($found.Count -gt 1) {
            throw "machine '$($vm.Name)' has $($found.Count) checkpoints named '$name'; Meridian finds one by its name"
        }
        if ($found.Count -eq 0) { return $null }
        return $found[0]
    }

    function One($found, [string] $what, [string] $name) {
        $found = @($found)
        if ($found.Count -gt 1) {
            throw "there are $($found.Count) of $what '$name' on the host; Meridian finds one by its name"
        }
        if ($found.Count -eq 0) { return $null }
        return $found[0]
    }

    function Read-Switch($object) {
        $sw = One (Find-Switch $object.name) 'switch' $object.name
        if ($null -eq $sw) { return @{ id = $object.id; exists = $false } }
        $props = @{
            switchType        = [string] $sw.SwitchType
            notes             = [string] $sw.Notes
            allowManagementOS = [bool] $sw.AllowManagementOS
        }
        if ([string] $sw.SwitchType -eq 'External' -and $sw.NetAdapterInterfaceDescription) {
            $adapter = @(Get-NetAdapter -InterfaceDescription $sw.NetAdapterInterfaceDescription)
            if ($adapter.Count -gt 0) { $props.netAdapterName = [string] $adapter[0].Name }
        }
        @{ id = $object.id; exists = $true; hostId = [string] $sw.Id; properties = $props }
    }

    function Read-Vhd($object) {
        $vhd = Get-VHD -Path $object.name -ErrorAction SilentlyContinue
        if ($null -eq $vhd) { return @{ id = $object.id; exists = $false } }
        $props = @{
            sizeBytes = [int64] $vhd.Size
            type      = [string] $vhd.VhdType
        }
        if ($vhd.ParentPath) { $props.parentPath = [string] $vhd.ParentPath }
        @{ id = $object.id; exists = $true; hostId = [string] $vhd.Path; properties = $props }
    }

    function Read-VM($object) {
        $vm = One (Find-VM $object.name) 'machine' $object.name
        if ($null -eq $vm) { return @{ id = $object.id; exists = $false } }
        $adapters = @(Get-VMNetworkAdapter -VM $vm)
        $props = @{
            generation         = [int] $vm.Generation
            processorCount     = [int] $vm.ProcessorCount
            memoryStartupBytes = [int64] $vm.MemoryStartup
            dynamicMemory      = [bool] $vm.DynamicMemoryEnabled
            notes              = [string] $vm.Notes
            running            = ([string] $vm.State -eq 'Running')
            vhd                = @(Get-VMHardDiskDrive -VM $vm | ForEach-Object { [string] $_.Path })
            switch             = ''
        }
        if ($adapters.Count -gt 0 -and $adapters[0].SwitchName) {
            $props.switch = [string] $adapters[0].SwitchName
        }
        if ([int] $vm.Generation -eq 2) {
            $props.secureBoot = ([string] (Get-VMFirmware -VM $vm).SecureBoot -eq 'On')
        }
        $addresses = @($adapters | ForEach-Object { $_.IPAddresses } | Where-Object { $_ } | ForEach-Object { [string] $_ })
        @{ id = $object.id; exists = $true; hostId = [string] $vm.Id; properties = $props; addresses = $addresses }
    }

    function Read-Adapter($object) {
        $vm = Find-Machine $object
        if ($null -eq $vm) { return @{ id = $object.id; exists = $false } }
        $adapter = Find-AdapterOn $vm $object.name
        if ($null -eq $adapter) { return @{ id = $object.id; exists = $false } }
        $switch = ''
        if ($adapter.SwitchName) { $switch = [string] $adapter.SwitchName }
        # A dynamic address is not the fixed one the document asks for, even
        # when the address happens to be the same.
        $props = @{
            switch            = $switch
            macAddress        = [string] $adapter.MacAddress
            dynamicMacAddress = [bool] $adapter.DynamicMacAddressEnabled
        }
        @{ id = $object.id; exists = $true; hostId = [string] $adapter.Id; properties = $props }
    }

    function Read-Checkpoint($object) {
        $vm = Find-Machine $object
        if ($null -eq $vm) { return @{ id = $object.id; exists = $false } }
        $checkpoint = Find-CheckpointOn $vm $object.name
        if ($null -eq $checkpoint) { return @{ id = $object.id; exists = $false } }
        @{ id = $object.id; exists = $true; hostId = [string] $checkpoint.Id; properties = @{} }
    }

    function New-Switch($object) {
        $type = Get-Prop $object 'switchType'
        $params = @{ Name = $object.name }
        if ($type -eq 'External') {
            $params.NetAdapterName = Get-Prop $object 'netAdapterName'
            $allow = Get-Prop $object 'allowManagementOS'
            if ($null -ne $allow) { $params.AllowManagementOS = [bool] $allow }
        } else {
            $params.SwitchType = $type
        }
        $notes = Get-Prop $object 'notes'
        if ($null -ne $notes) { $params.Notes = $notes }
        New-VMSwitch @params | Out-Null
        "New-VMSwitch $($object.name)"
    }

    function Set-Switch($object, $set) {
        $sw = One (Find-Switch $object.name) 'switch' $object.name
        $names = @($set.PSObject.Properties.Name | Where-Object { $_ })
        if ($names -contains 'switchType' -or $names -contains 'netAdapterName') {
            if ((Get-Prop $object 'switchType') -eq 'External') {
                Set-VMSwitch -VMSwitch $sw -NetAdapterName (Get-Prop $object 'netAdapterName')
            } else {
                Set-VMSwitch -VMSwitch $sw -SwitchType (Get-Prop $object 'switchType')
            }
        }
        if ($names -contains 'allowManagementOS') {
            Set-VMSwitch -VMSwitch $sw -AllowManagementOS ([bool] $set.allowManagementOS)
        }
        if ($names -contains 'notes') { Set-VMSwitch -VMSwitch $sw -Notes $set.notes }
        "Set-VMSwitch $($object.name)"
    }

    function Remove-Switch($object) {
        $sw = One (Find-Switch $object.name) 'switch' $object.name
        if ($null -ne $sw) { Remove-VMSwitch -VMSwitch $sw -Force }
        "Remove-VMSwitch $($object.name)"
    }

    function New-Disk($object) {
        $params = @{ Path = $object.name }
        $parent = Get-Prop $object 'parentPath'
        $size = Get-Prop $object 'sizeBytes'
        if ($null -ne $parent) {
            $params.ParentPath = $parent
            $params.Differencing = $true
        } elseif ((Get-Prop $object 'type') -eq 'Fixed') {
            $params.Fixed = $true
        } else {
            $params.Dynamic = $true
        }
        if ($null -ne $size) { $params.SizeBytes = [uint64] $size }
        New-VHD @params | Out-Null
        "New-VHD $($object.name)"
    }

    function Resize-Disk($object, $set) {
        Resize-VHD -Path $object.name -SizeBytes ([uint64] $set.sizeBytes)
        "Resize-VHD $($object.name)"
    }

    function Remove-Disk($object) {
        if ($null -ne (Get-VHD -Path $object.name -ErrorAction SilentlyContinue)) {
            Remove-Item -LiteralPath $object.name -Force
        }
        "Remove-Item $($object.name)"
    }

    function Set-Running($vm, [bool] $running) {
        $now = ([string] $vm.State -eq 'Running')
        if ($running -and -not $now) { Start-VM -VM $vm }
        if (-not $running -and $now) { Stop-VM -VM $vm -Force }
    }

    function Set-Settings($vm, $object, [string[]] $names, $values) {
        $set = @{}
        if ($names -contains 'processorCount') { $set.ProcessorCount = [int64] $values.processorCount }
        if ($names -contains 'memoryStartupBytes') { $set.MemoryStartupBytes = [int64] $values.memoryStartupBytes }
        if ($names -contains 'notes') { $set.Notes = [string] $values.notes }
        if ($names -contains 'dynamicMemory') {
            if ([bool] $values.dynamicMemory) { $set.DynamicMemory = $true } else { $set.StaticMemory = $true }
        }
        if ($set.Count -gt 0) { Set-VM -VM $vm @set }
        if ($names -contains 'secureBoot') {
            $state = if ([bool] $values.secureBoot) { 'On' } else { 'Off' }
            Set-VMFirmware -VM $vm -EnableSecureBoot $state
        }
        if ($names -contains 'vhd') {
            Add-VMHardDiskDrive -VM $vm -Path ([string] $values.vhd)
        }
        if ($names -contains 'switch') {
            $adapter = @(Get-VMNetworkAdapter -VM $vm)
            if ($adapter.Count -gt 0) {
                Connect-VMNetworkAdapter -VMNetworkAdapter $adapter[0] -SwitchName ([string] $values.switch)
            } else {
                Add-VMNetworkAdapter -VM $vm -SwitchName ([string] $values.switch)
            }
        }
    }

    function New-Machine($object) {
        $params = @{
            Name               = $object.name
            Generation         = [int16] (Get-Prop $object 'generation')
            MemoryStartupBytes = [int64] 1GB
        }
        $memory = Get-Prop $object 'memoryStartupBytes'
        if ($null -ne $memory) { $params.MemoryStartupBytes = [int64] $memory }
        $where = Get-Prop $object 'path'
        if ($null -ne $where) { $params.Path = $where }
        $disk = Get-Prop $object 'vhd'
        if ($null -ne $disk) { $params.VHDPath = $disk } else { $params.NoVHD = $true }
        $switch = Get-Prop $object 'switch'
        if ($null -ne $switch) { $params.SwitchName = $switch }
        $vm = New-VM @params
        $names = @($object.properties.PSObject.Properties.Name | Where-Object {
                $_ -in @('processorCount', 'notes', 'dynamicMemory', 'secureBoot')
            })
        Set-Settings $vm $object $names $object.properties
        Set-Running $vm ([bool] (Get-Prop $object 'running'))
        "New-VM $($object.name)"
    }

    function Set-Machine($object, $set, [bool] $stopFirst) {
        $vm = One (Find-VM $object.name) 'machine' $object.name
        $names = @($set.PSObject.Properties.Name | Where-Object { $_ -and $_ -ne 'running' })
        if ($stopFirst) { Stop-VM -VM $vm -Force }
        Set-Settings $vm $object $names $set
        $vm = One (Find-VM $object.name) 'machine' $object.name
        Set-Running $vm ([bool] (Get-Prop $object 'running'))
        "Set-VM $($object.name)"
    }

    function Remove-Machine($object) {
        $vm = One (Find-VM $object.name) 'machine' $object.name
        if ($null -ne $vm) {
            if ([string] $vm.State -ne 'Off') { Stop-VM -VM $vm -TurnOff -Force }
            Remove-VM -VM $vm -Force
        }
        "Remove-VM $($object.name)"
    }

    function New-Adapter($object) {
        $vm = Find-Machine $object
        if ($null -eq $vm) { throw "no machine '$([string] (Get-Prop $object 'vm'))' on the host" }
        $params = @{ VM = $vm; Name = $object.name }
        $switch = Get-Prop $object 'switch'
        if ($null -ne $switch) { $params.SwitchName = [string] $switch }
        $mac = Get-Prop $object 'macAddress'
        if ($null -ne $mac) { $params.StaticMacAddress = [string] $mac }
        Add-VMNetworkAdapter @params | Out-Null
        "Add-VMNetworkAdapter $($object.name)"
    }

    function Set-Adapter($object, $set) {
        $vm = Find-Machine $object
        if ($null -eq $vm) { throw "no machine '$([string] (Get-Prop $object 'vm'))' on the host" }
        $adapter = Find-AdapterOn $vm $object.name
        if ($null -eq $adapter) { throw "machine '$($vm.Name)' has no adapter '$($object.name)'" }
        $names = @($set.PSObject.Properties.Name | Where-Object { $_ })
        $did = @()
        if ($names -contains 'switch') {
            Connect-VMNetworkAdapter -VMNetworkAdapter $adapter -SwitchName ([string] $set.switch)
            $did += "Connect-VMNetworkAdapter $($object.name)"
        }
        if ($names -contains 'macAddress') {
            Set-VMNetworkAdapter -VMNetworkAdapter $adapter -StaticMacAddress ([string] $set.macAddress)
            $did += "Set-VMNetworkAdapter $($object.name)"
        }
        $did -join ' and '
    }

    function Remove-Adapter($object) {
        $vm = Find-Machine $object
        if ($null -ne $vm) {
            $adapter = Find-AdapterOn $vm $object.name
            if ($null -ne $adapter) { Remove-VMNetworkAdapter -VMNetworkAdapter $adapter }
        }
        "Remove-VMNetworkAdapter $($object.name)"
    }

    function New-Checkpoint($object) {
        $vm = Find-Machine $object
        if ($null -eq $vm) { throw "no machine '$([string] (Get-Prop $object 'vm'))' on the host" }
        Checkpoint-VM -VM $vm -SnapshotName $object.name | Out-Null
        "Checkpoint-VM $($object.name)"
    }

    function Remove-Checkpoint($object) {
        $vm = Find-Machine $object
        if ($null -ne $vm) {
            $checkpoint = Find-CheckpointOn $vm $object.name
            if ($null -ne $checkpoint) { Remove-VMSnapshot -VMSnapshot $checkpoint -Confirm:$false }
        }
        "Remove-VMSnapshot $($object.name)"
    }

    function Invoke-Step($step) {
        $object = $step.object
        switch ("$($object.type)/$($step.op)") {
            'vmSwitch/create' { return New-Switch $object }
            'vmSwitch/update' { return Set-Switch $object $step.set }
            'vmSwitch/replace' { Remove-Switch $object | Out-Null; return New-Switch $object }
            'vmSwitch/delete' { return Remove-Switch $object }
            'vhd/create' { return New-Disk $object }
            'vhd/update' { return Resize-Disk $object $step.set }
            'vhd/replace' { Remove-Disk $object | Out-Null; return New-Disk $object }
            'vhd/delete' { return Remove-Disk $object }
            'virtualMachine/create' { return New-Machine $object }
            'virtualMachine/update' { return Set-Machine $object $step.set ([bool] $step.stopFirst) }
            'virtualMachine/replace' { Remove-Machine $object | Out-Null; return New-Machine $object }
            'virtualMachine/delete' { return Remove-Machine $object }
            'vmNetworkAdapter/create' { return New-Adapter $object }
            'vmNetworkAdapter/update' { return Set-Adapter $object $step.set }
            'vmNetworkAdapter/delete' { return Remove-Adapter $object }
            'vmCheckpoint/create' { return New-Checkpoint $object }
            'vmCheckpoint/delete' { return Remove-Checkpoint $object }
            default { throw "this script has no step '$($object.type)/$($step.op)'" }
        }
    }

    $data = $Json | ConvertFrom-Json
    if ($Action -eq 'read') {
        $objects = New-Object System.Collections.ArrayList
        foreach ($object in @($data.objects)) {
            try {
                $read = switch ($object.type) {
                    'vmSwitch' { Read-Switch $object }
                    'vhd' { Read-Vhd $object }
                    'virtualMachine' { Read-VM $object }
                    'vmNetworkAdapter' { Read-Adapter $object }
                    'vmCheckpoint' { Read-Checkpoint $object }
                    default { throw "this script cannot read a '$($object.type)'" }
                }
                [void] $objects.Add($read)
            } catch {
                return @{ failed = $object.id; message = $_.Exception.Message }
            }
        }
        return @{ objects = @($objects) }
    }
    foreach ($step in @($data)) {
        try {
            $did = Invoke-Step $step
            @{ done = $step.object.id; did = [string] $did }
        } catch {
            @{ failed = $step.object.id; message = $_.Exception.Message }
            return
        }
    }
}

$json = Get-Content -LiteralPath $Path -Raw
try {
    if ($ComputerName) {
        $results = @(Invoke-Command -ComputerName $ComputerName -ScriptBlock $core -ArgumentList $Action, $json)
    } else {
        $results = @(& $core $Action $json)
    }
} catch {
    [pscustomobject] @{ failed = ''; message = $_.Exception.Message } | ConvertTo-Json -Compress
    exit 1
}
$failed = $false
foreach ($result in $results) {
    $result = [pscustomobject] $result
    if ($result.PSObject.Properties['failed']) { $failed = $true }
    $result | ConvertTo-Json -Compress -Depth 8
}
if ($failed) { exit 1 }
exit 0
