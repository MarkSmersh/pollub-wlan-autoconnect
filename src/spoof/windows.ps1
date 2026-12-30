$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)

try {
    $wifi = @(Get-CimInstance -Namespace root/StandardCimv2 -ClassName MSFT_NetAdapter |
        Where-Object { $_.HardwareInterface -and $_.NdisPhysicalMedium -in 1, 9 })
    $operation = $env:POLLUB_WIFI_OPERATION

    if ($operation -eq 'current') {
        $active = @($wifi | Where-Object { $_.MediaConnectState -eq 1 })
        if ($active.Count -ne 1) {
            throw 'Connect to the campus Wi-Fi and leave just one Wi-Fi interface active'
        }
        $adapter = $active[0]
        $profile = Get-NetConnectionProfile -InterfaceIndex $adapter.InterfaceIndex
        if (!$profile.Name) { throw 'Windows could not identify the active Wi-Fi network' }
        [pscustomobject]@{
            interface = [string]$adapter.InterfaceGuid
            profile = [string]$profile.Name
            name = [string]$profile.Name
        } | ConvertTo-Json -Compress
        exit 0
    }

    $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Run the app as administrator to change the Wi-Fi adapter address'
    }
    $target = @($wifi | Where-Object { $_.InterfaceGuid -eq $env:POLLUB_WIFI_INTERFACE })
    if ($target.Count -ne 1) { throw 'The original Wi-Fi adapter is unavailable' }
    $adapter = $target[0]
    $name = [WildcardPattern]::Escape((Get-NetAdapter -InterfaceIndex $adapter.InterfaceIndex).Name)
    $arguments = @{ Name = $name; RegistryKeyword = 'NetworkAddress' }
    $property = Get-NetAdapterAdvancedProperty @arguments -AllProperties -ErrorAction SilentlyContinue
    if (!$property.DisplayName) { throw 'This Wi-Fi driver does not expose a configurable Network Address' }

    if ($operation -eq 'read') {
        [string]($property.RegistryValue | Select-Object -First 1)
        exit 0
    }

    $value = $env:POLLUB_WIFI_VALUE -replace '[:-]', ''
    if ($value -and $value -notmatch '^[0-9A-Fa-f]{12}$') {
        throw 'The saved Windows adapter address has an invalid format'
    }
    if ($operation -eq 'rotate') {
        $profile = Get-NetConnectionProfile -InterfaceIndex $adapter.InterfaceIndex
        if ($profile.Name -cne $env:POLLUB_WIFI_PROFILE) {
            throw 'The selected Wi-Fi network is no longer active'
        }
        Set-NetAdapterAdvancedProperty @arguments -RegistryValue $value -Confirm:$false
        for ($i = 0; $i -lt 12; $i++) {
            $address = (Get-NetAdapter -Name $name).MacAddress -replace '[:-]', ''
            if ($address -eq $value) { exit 0 }
            Start-Sleep -Milliseconds 500
        }
        throw 'The Wi-Fi driver did not apply the random address'
    }
    if ($operation -eq 'restore') {
        if ($value) {
            Set-NetAdapterAdvancedProperty @arguments -RegistryValue $value -Confirm:$false
        } else {
            Reset-NetAdapterAdvancedProperty -Name $name -DisplayName $property.DisplayName -Confirm:$false
        }
        exit 0
    }
    throw 'Unknown Wi-Fi address operation'
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
