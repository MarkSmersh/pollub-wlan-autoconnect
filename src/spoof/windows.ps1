$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)

try {
    $adapters = @(Get-CimInstance -Namespace root/StandardCimv2 -ClassName MSFT_NetAdapter |
        Where-Object { $_.HardwareInterface -and ($_.NdisPhysicalMedium -in 1, 9 -or $_.InterfaceType -eq 6) })
    $operation = $env:POLLUB_WIFI_OPERATION

    if ($operation -eq 'connected') {
        $active = @(
            foreach ($adapter in $adapters) {
                if ($adapter.MediaConnectState -ne 1) { continue }
                $profile = Get-NetConnectionProfile -InterfaceIndex $adapter.InterfaceIndex -ErrorAction SilentlyContinue |
                    Select-Object -First 1
                if (!$profile.Name) { continue }
                [pscustomobject]@{
                    interface = [string]$adapter.InterfaceGuid
                    profile = [string]$profile.Name
                    name = [string]$profile.Name
                    adapter_name = [string](Get-NetAdapter -InterfaceIndex $adapter.InterfaceIndex).Name
                    kind = if ($adapter.NdisPhysicalMedium -in 1, 9) { 'wifi' } else { 'ethernet' }
                }
            }
        )
        ConvertTo-Json -InputObject $active -Compress
        exit 0
    }

    $target = @($adapters | Where-Object { $_.InterfaceGuid -eq $env:POLLUB_WIFI_INTERFACE })
    if ($target.Count -ne 1) { throw 'The selected network adapter is unavailable' }
    $adapter = $target[0]

    if ($operation -eq 'route') {
        $owners = @(Get-NetIPAddress -IPAddress $env:POLLUB_ROUTE_LOCAL -ErrorAction SilentlyContinue |
            Select-Object -ExpandProperty InterfaceIndex -Unique)
        if ($owners.Count -ne 1 -or $owners[0] -ne $adapter.InterfaceIndex) {
            'false'
            exit 0
        }
        $routes = @(Find-NetRoute -RemoteIPAddress $env:POLLUB_ROUTE_REMOTE -LocalIPAddress $env:POLLUB_ROUTE_LOCAL |
            Select-Object -ExpandProperty InterfaceIndex -Unique)
        ConvertTo-Json -InputObject ($routes.Count -eq 1 -and $routes[0] -eq $adapter.InterfaceIndex) -Compress
        exit 0
    }

    $name = [WildcardPattern]::Escape((Get-NetAdapter -InterfaceIndex $adapter.InterfaceIndex).Name)
    $arguments = @{ Name = $name; RegistryKeyword = 'NetworkAddress' }
    $property = Get-NetAdapterAdvancedProperty @arguments -AllProperties -ErrorAction SilentlyContinue
    if (!$property.DisplayName) { throw 'This driver does not expose a configurable Network Address' }

    if ($operation -eq 'read') {
        [string]($property.RegistryValue | Select-Object -First 1)
        exit 0
    }

    $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'MAC address could not be changed because administrator privileges were not granted.'
    }

    $value = $env:POLLUB_WIFI_VALUE -replace '[:-]', ''
    if ($value -and $value -notmatch '^[0-9A-Fa-f]{12}$') {
        throw 'The saved Windows adapter address has an invalid format'
    }
    if ($operation -eq 'rotate') {
        $profile = Get-NetConnectionProfile -InterfaceIndex $adapter.InterfaceIndex | Select-Object -First 1
        if ($adapter.MediaConnectState -ne 1 -or $profile.Name -cne $env:POLLUB_WIFI_PROFILE) {
            throw 'The selected adapter is no longer connected to this network'
        }
        Set-NetAdapterAdvancedProperty @arguments -RegistryValue $value -Confirm:$false
        for ($i = 0; $i -lt 12; $i++) {
            $address = (Get-NetAdapter -Name $name).MacAddress -replace '[:-]', ''
            if ($address -eq $value) { exit 0 }
            Start-Sleep -Milliseconds 500
        }
        throw 'The adapter driver did not apply the random address'
    }
    if ($operation -eq 'restore') {
        if ($value) {
            Set-NetAdapterAdvancedProperty @arguments -RegistryValue $value -Confirm:$false
        } else {
            Reset-NetAdapterAdvancedProperty -Name $name -DisplayName $property.DisplayName -Confirm:$false
        }
        exit 0
    }
    throw 'Unknown network adapter operation'
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
