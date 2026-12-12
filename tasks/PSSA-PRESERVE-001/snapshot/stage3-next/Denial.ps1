function Stop-OnAccessDenial([object]$Failure) {
    try {
        $exception = $null
        if ($Failure -is [Management.Automation.ErrorRecord]) {
            if ($Failure.CategoryInfo.Category -eq [Management.Automation.ErrorCategory]::PermissionDenied) {
                $script:accessDenied = $true; exit 4
            }
            $exception = $Failure.Exception
        } elseif ($Failure -is [Exception]) { $exception = $Failure }
        if ($null -eq $exception) { return }
        $pending = [Collections.Generic.Queue[Exception]]::new()
        $seen = [Collections.Generic.List[Exception]]::new()
        $pending.Enqueue($exception)
        while ($pending.Count -gt 0) {
            $current = $pending.Dequeue()
            if ($null -eq $current) { continue }
            foreach ($visited in $seen) {
                if ([object]::ReferenceEquals($visited, $current)) { $current = $null; break }
            }
            if ($null -eq $current) { continue }
            if ($seen.Count -ge 64 -or $pending.Count -ge 64) {
                throw [InvalidOperationException]::new('DenialGraphLimit')
            }
            $seen.Add($current)
            if ($current -is [UnauthorizedAccessException] -or $current -is [Security.SecurityException] -or
                $current.HResult -eq -2147024891 -or
                ($current -is [ComponentModel.Win32Exception] -and $current.NativeErrorCode -eq 5)) {
                $script:accessDenied = $true; exit 4
            }
            if ($null -ne $current.InnerException) { $pending.Enqueue($current.InnerException) }
            if ($current -is [AggregateException]) {
                foreach ($inner in $current.InnerExceptions) { if ($null -ne $inner) { $pending.Enqueue($inner) } }
            }
            if ($current -is [Management.Automation.RuntimeException]) {
                $cachedProjection = $null
                if ($null -ne $script:evProjectionCache -and $script:evProjectionCache.TryGetValue($current,[ref]$cachedProjection)) {
                    $record = $cachedProjection.projection
                } else { $record = $current.ErrorRecord }
                if ($null -ne $record) {
                    if ($record.CategoryInfo.Category -eq [Management.Automation.ErrorCategory]::PermissionDenied) {
                        $script:accessDenied = $true; exit 4
                    }
                    $linked = $record.Exception
                    if ($null -ne $linked -and
                        $linked.GetType() -ne [Management.Automation.ParentContainsErrorRecordException]) {
                        $pending.Enqueue($linked)
                    }
                }
            }
        }
    } catch {
        if ($_.CategoryInfo.Category -eq [Management.Automation.ErrorCategory]::PermissionDenied -or
            $_.Exception -is [UnauthorizedAccessException] -or $_.Exception -is [Security.SecurityException] -or
            $_.Exception.HResult -eq -2147024891 -or
            ($_.Exception -is [ComponentModel.Win32Exception] -and $_.Exception.NativeErrorCode -eq 5)) {
            $script:accessDenied = $true; exit 4
        }
        $script:denialInspectionFailure = [ordered]@{
            type = $_.Exception.GetType().FullName; message = $_.Exception.Message
        }
    }
}
