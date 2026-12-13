"""Fixed PowerShell Management binding for the generated serial analysis."""

MODULE_PATH_HASH = "EB98F46BB759150B1E83DBBBE2B8474CBDE5FA4EEF740B1E259D398D2616CB5B"
MANIFEST = "Modules/Microsoft.PowerShell.Management/Microsoft.PowerShell.Management.psd1"
ASSEMBLY = "Microsoft.PowerShell.Commands.Management.dll"
PINS = {
    MANIFEST: dict(length=16052, sha256="E824426633C295ED111B69702F1D91B76294F2802DBD1D5409F8F7EB1C9322A9"),
    ASSEMBLY: dict(length=1124120, sha256="31A8FEAE2ED0C94F75C7973B7EA57A29F56C1FFA6300FFF82564C81EB71AB115"),
}

_HELPERS = rb"""function Assert-NoExternalManagementCommands {
    $pathValue = [Environment]::GetEnvironmentVariable('PATH', 'Process')
    Assert-Analysis ($null -ne $pathValue) 'Missing PATH'
    $seenPaths = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($directory in $pathValue.Split(';')) {
        Assert-AnalysisTime
        Assert-Analysis ($directory.Length -gt 0 -and $directory.IndexOf([char]34) -lt 0 -and
            $directory.IndexOf([char]39) -lt 0 -and
            -not $directory.StartsWith('\') -and -not $directory.StartsWith('/') -and
            [IO.Path]::IsPathFullyQualified($directory) -and
            [String]::Equals([IO.Path]::GetFullPath($directory), $directory, [StringComparison]::OrdinalIgnoreCase)) 'Invalid PATH entry'
        if (-not $seenPaths.Add($directory)) { continue }
        foreach ($name in 'Get-Location', 'Join-Path') {
            try {
                $files = [IO.Directory]::GetFiles($directory, $name + '*', [IO.SearchOption]::TopDirectoryOnly)
            }
            catch [IO.DirectoryNotFoundException] { continue }
            foreach ($file in $files) {
                $entry = [IO.Path]::GetFileName($file)
                Assert-Analysis (-not [String]::Equals($entry, $name, [StringComparison]::OrdinalIgnoreCase) -and
                    -not $entry.StartsWith($name + '.', [StringComparison]::OrdinalIgnoreCase)) 'External Management command candidate on PATH'
            }
        }
    }
}

function Assert-ManagementModuleRoots([string]$ModulePath, [string]$ExpectedHome) {
    $expectedRoot = [IO.Path]::Combine($ExpectedHome, 'Modules')
    $moduleName = 'Microsoft.PowerShell.Management'
    foreach ($root in $ModulePath.Split(';')) {
        Assert-AnalysisTime
        Assert-Analysis ($root.Length -gt 0 -and [IO.Path]::IsPathFullyQualified($root)) 'Invalid PSModulePath root'
        $normalized = [IO.Path]::GetFullPath($root).TrimEnd([char[]]@([char]92, [char]47))
        if ([String]::Equals($normalized, $expectedRoot, [StringComparison]::OrdinalIgnoreCase)) { return }
        try {
            $entries = [IO.Directory]::GetFileSystemEntries($root, $moduleName + '*', [IO.SearchOption]::TopDirectoryOnly)
        }
        catch [IO.DirectoryNotFoundException] { continue }
        foreach ($entry in $entries) {
            $name = [IO.Path]::GetFileName($entry)
            Assert-Analysis (-not [String]::Equals($name, $moduleName, [StringComparison]::OrdinalIgnoreCase) -and
                -not $name.StartsWith($moduleName + '.', [StringComparison]::OrdinalIgnoreCase)) 'Earlier Management module candidate'
        }
    }
    throw [InvalidOperationException]::new('PSHOME Management module root missing')
}

function Assert-ManagementFiles([Collections.IDictionary]$Config, [Collections.IDictionary]$Fixed) {
    $directories = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($pair in @(
        @($Fixed['manifest'], @{ length = @MANIFEST_LENGTH@L; sha256 = '@MANIFEST_HASH@' }),
        @($Fixed['assembly'], @{ length = @ASSEMBLY_LENGTH@L; sha256 = '@ASSEMBLY_HASH@' })
    )) {
        $path, $expected = $pair
        $pin = $Config['pins'][$path]
        Assert-Analysis ($path -cin $Config['pins'].Keys -and $pin -is [Collections.IDictionary] -and
            $pin['length'] -is [long] -and $pin['length'] -eq $expected['length'] -and
            $pin['sha256'] -is [string] -and $pin['sha256'] -ceq $expected['sha256']) 'Management pin mismatch'
        Assert-AnalysisFile $path $expected $directories
    }
}

function Assert-ManagementPreamble([Collections.IDictionary]$Config) {
    Assert-AnalysisTime
    $hostPath = $Config['host']
    Assert-Analysis ($hostPath -is [string] -and
        [String]::Equals([Environment]::ProcessPath, $hostPath, [StringComparison]::Ordinal)) 'Management process host mismatch'
    $expectedHome = [IO.Path]::GetDirectoryName($hostPath)
    Assert-Analysis ([IO.Path]::IsPathFullyQualified($expectedHome) -and
        [String]::Equals($PSHOME, $expectedHome, [StringComparison]::OrdinalIgnoreCase) -and
        [String]::Equals([IO.Path]::GetDirectoryName($utilityDll), $expectedHome,
            [StringComparison]::OrdinalIgnoreCase)) 'Management PSHOME mismatch'
    $manifestDirectory = [IO.Path]::Combine($expectedHome, 'Modules', 'Microsoft.PowerShell.Management')
    $fixed = @{
        home = $expectedHome
        manifest = [IO.Path]::Combine($manifestDirectory, 'Microsoft.PowerShell.Management.psd1')
        assembly = [IO.Path]::Combine($expectedHome, 'Microsoft.PowerShell.Commands.Management.dll')
    }
    $modulePath = [Environment]::GetEnvironmentVariable('PSModulePath', 'Process')
    $modulePathHash = $Config['modulePathHash']
    Assert-Analysis ($null -ne $modulePath -and $modulePathHash -is [string] -and
        $modulePathHash -ceq '@MODULE_PATH_HASH@') 'Missing or invalid Management module search binding'
    $modulePathBytes = $script:utf8.GetBytes($modulePath)
    Assert-Analysis ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($modulePathBytes)) -ceq
        $modulePathHash) 'Management module search path mismatch'
    Assert-ManagementModuleRoots $modulePath $expectedHome
    Assert-NoExternalManagementCommands
    Assert-ManagementFiles $Config $fixed
    $entries = [IO.Directory]::GetFileSystemEntries($manifestDirectory)
    Assert-Analysis ($entries.Length -eq 1 -and [String]::Equals($entries[0], $fixed['manifest'],
        [StringComparison]::OrdinalIgnoreCase)) 'Unexpected Management module directory contents'
    return $fixed
}

function Get-ManagementCommands {
    # Wildcards and ListImported keep the inspection from loading a module.
    return @{
        'Get-Location' = @(Microsoft.PowerShell.Core\Get-Command -Name '[G]et-Location' -ListImported -All -CommandType Alias,Function,Filter,Cmdlet -ErrorAction Stop)
        'Join-Path' = @(Microsoft.PowerShell.Core\Get-Command -Name '[J]oin-Path' -ListImported -All -CommandType Alias,Function,Filter,Cmdlet -ErrorAction Stop)
    }
}

function Assert-ManagementProperties([object]$Module, [string]$ExpectedManifest, [string]$ExpectedHome) {
    Assert-Analysis ($Module.Name -ceq 'Microsoft.PowerShell.Management') 'Management module name mismatch'
    Assert-Analysis ($Module.Guid -eq [Guid]'EEFCB906-B326-4E99-9F54-8B4BB6EF3C6D') 'Management module GUID mismatch'
    Assert-Analysis ($Module.Version.ToString() -ceq '7.0.0.0') 'Management module version mismatch'
    Assert-Analysis ([String]::Equals($Module.Path, $ExpectedManifest,
        [StringComparison]::OrdinalIgnoreCase)) 'Management module path mismatch'
    $actualBase = [string]$Module.ModuleBase
    Assert-Analysis ([IO.Path]::IsPathFullyQualified($actualBase) -and
        [String]::Equals([IO.Path]::TrimEndingDirectorySeparator($actualBase), $ExpectedHome,
            [StringComparison]::OrdinalIgnoreCase)) 'Management module base mismatch'
    $expectedParent = [IO.Path]::Combine($ExpectedHome, 'Modules', 'Microsoft.PowerShell.Management')
    Assert-Analysis ([String]::Equals([IO.Path]::GetDirectoryName($Module.Path), $expectedParent,
        [StringComparison]::OrdinalIgnoreCase)) 'Management manifest parent mismatch'
}

function Get-LoadedManagement([Collections.IDictionary]$Config, [Collections.IDictionary]$Fixed) {
    $modules = @(Microsoft.PowerShell.Core\Get-Module -Name Microsoft.PowerShell.Management -ErrorAction Stop)
    Assert-Analysis ($modules.Count -eq 1 -and $modules[0] -is [Management.Automation.PSModuleInfo]) 'Management module identity'
    $module = $modules[0]
    Assert-ManagementProperties $module $Fixed['manifest'] $Fixed['home']
    $directories = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    if (-not [String]::Equals($module.Path, $Fixed['manifest'], [StringComparison]::Ordinal)) {
        Assert-AnalysisFile $module.Path $Config['pins'][$Fixed['manifest']] $directories
    }
    $commands = Get-ManagementCommands
    foreach ($binding in @(
        @('Get-Location', 'Microsoft.PowerShell.Commands.GetLocationCommand'),
        @('Join-Path', 'Microsoft.PowerShell.Commands.JoinPathCommand')
    )) {
        $hits = $commands[$binding[0]]
        Assert-Analysis ($hits.Count -eq 1 -and $hits[0] -is [Management.Automation.CmdletInfo]) 'Management command identity'
        $command = $hits[0]
        $assemblyPath = $command.ImplementingType.Assembly.Location
        Assert-Analysis ($command.ImplementingType.FullName -ceq $binding[1] -and
            [String]::Equals($assemblyPath, $Fixed['assembly'], [StringComparison]::OrdinalIgnoreCase) -and
            [String]::Equals([IO.Path]::GetDirectoryName($assemblyPath), $Fixed['home'],
                [StringComparison]::OrdinalIgnoreCase) -and
            $command.ModuleName -ceq 'Microsoft.PowerShell.Management' -and
            $null -ne $command.Module -and
            $command.Module.Guid -eq $module.Guid -and $command.Module.Version -eq $module.Version -and
            [String]::Equals($command.Module.Path, $module.Path,
                [StringComparison]::OrdinalIgnoreCase)) 'Management command implementation mismatch'
        if (-not [String]::Equals($assemblyPath, $Fixed['assembly'], [StringComparison]::Ordinal)) {
            Assert-AnalysisFile $assemblyPath $Config['pins'][$Fixed['assembly']] $directories
        }
    }
    return $module
}

function Assert-ManagementLocation([object]$Location, [string]$JoinedPath, [string]$ExpectedCwd) {
    Assert-Analysis ($Location -is [Management.Automation.PathInfo] -and
        $Location.Provider.Name -ceq 'FileSystem' -and
        [String]::Equals($Location.Path, $ExpectedCwd, [StringComparison]::Ordinal) -and
        [String]::Equals($JoinedPath, [IO.Path]::Combine($ExpectedCwd, 'target'),
            [StringComparison]::Ordinal)) 'Management cwd, provider or joined path mismatch'
}

function Assert-ManagementWorkingDirectory([string]$ExpectedCwd) {
    $location = Microsoft.PowerShell.Management\Get-Location -ErrorAction Stop
    Assert-Analysis ($location -is [Management.Automation.PathInfo] -and $location.Provider.Name -ceq 'FileSystem' -and
        [String]::Equals($location.Path, $ExpectedCwd, [StringComparison]::Ordinal)) 'Management cwd or provider mismatch'
    $joined = Microsoft.PowerShell.Management\Join-Path -Path $location.Path -ChildPath 'target' -ErrorAction Stop
    Assert-ManagementLocation $location $joined $ExpectedCwd
}

function Initialize-Management([Collections.IDictionary]$Config) {
    $fixed = Assert-ManagementPreamble $Config
    $parameters = @{
        Name = $fixed['manifest']
        RequiredVersion = '7.0.0.0'
        Scope = 'Global'
        ErrorAction = 'Stop'
        WarningAction = 'Stop'
    }
    Assert-Analysis ($null -eq $script:serialManagement) 'Management already initialized'
    $modules = @(Microsoft.PowerShell.Core\Get-Module -Name Microsoft.PowerShell.Management -All -ErrorAction Stop)
    $commands = Get-ManagementCommands
    Assert-Analysis ($modules.Count -eq 0 -and $commands['Get-Location'].Count -eq 0 -and
        $commands['Join-Path'].Count -eq 0) 'Management or its commands registered before import'
    $null = Microsoft.PowerShell.Core\Import-Module @parameters
    $module = Get-LoadedManagement $Config $fixed
    Assert-ManagementFiles $Config $fixed
    Assert-ManagementWorkingDirectory $Config['cwd']
    $script:serialManagement = $module
}

function Assert-ManagementIdentity([Collections.IDictionary]$Config) {
    $fixed = Assert-ManagementPreamble $Config
    $module = Get-LoadedManagement $Config $fixed
    Assert-Analysis ([object]::ReferenceEquals($module, $script:serialManagement)) 'Management module was replaced'
    Assert-ManagementWorkingDirectory $Config['cwd']
}

"""


def instrument(source: bytes) -> bytes:
    """Insert the fixed Management checks at unique boundaries of the serial source."""
    def replace(old: bytes, new: bytes, name: str) -> None:
        nonlocal source
        if source.count(old) != 1:
            raise ValueError(f"Management {name}: expected exactly one replacement span")
        source = source.replace(old, new, 1)

    helpers = _HELPERS.replace(b"@MODULE_PATH_HASH@", MODULE_PATH_HASH.encode("ascii"))
    for label, path in ((b"MANIFEST", MANIFEST), (b"ASSEMBLY", ASSEMBLY)):
        pin = PINS[path]
        helpers = helpers.replace(b"@" + label + b"_LENGTH@", str(pin["length"]).encode("ascii"))
        helpers = helpers.replace(b"@" + label + b"_HASH@", pin["sha256"].encode("ascii"))

    replace(b"$script:serialAnalyzer = $null\n",
            b"$script:serialAnalyzer = $null\n$script:serialManagement = $null\n", "state")
    replace(b"function Assert-AnalysisBindings(", helpers + b"function Assert-AnalysisBindings(", "helpers")
    replace(b"    Assert-JsonIdentity $utilityPath $utilityDll\n    $expectedModulePathHash",
            b"    Assert-JsonIdentity $utilityPath $utilityDll\n    Assert-ManagementIdentity $Config\n"
            b"    $expectedModulePathHash", "binding checks")
    selection = b"        Assert-SerialSelection $config ([IO.Path]::GetFileName($root))\n"
    launch = b"        Assert-AnalysisLaunch $config\n"
    replace(selection + launch,
            selection + b"        if ($FirstPass) {\n            Initialize-Management $config\n"
            b"        } else {\n            Assert-ManagementIdentity $config\n        }\n" + launch,
            "initialization")
    return source
