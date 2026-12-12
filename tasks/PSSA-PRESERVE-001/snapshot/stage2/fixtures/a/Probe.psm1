function Get-ProbeItem {
    <#
    .SYNOPSIS
        Return a fixed isolated probe value.
    .DESCRIPTION
        Supply a clean exported function for the analyzer comparison.
    .EXAMPLE
        Get-ProbeItem
    #>
    [CmdletBinding()]
    [OutputType([string])]
    param()

    'probe'
}

Export-ModuleMember -Function 'Get-ProbeItem'
