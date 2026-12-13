# Parse the candidate and evaluate only selected helper definitions.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Require([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw "Fixture check failed: $Message" }
}

function Assert-Analysis([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw "SYNTHETIC-PRECONDITION: $Message" }
}

function Stop-OnAccessDenial($Record) {
    for ($failure = $Record.Exception; $null -ne $failure; $failure = $failure.InnerException) {
        if ($failure -is [UnauthorizedAccessException] -or $failure.HResult -eq -2147024891) { exit 4 }
    }
}

function Expect-Refusal([scriptblock]$Action, [string]$Message) {
    try { & $Action }
    catch {
        Stop-OnAccessDenial $_
        if ($_.Exception.Message -like 'SYNTHETIC-PRECONDITION:*' -and
            $_.Exception.Message.Contains($Message, [StringComparison]::OrdinalIgnoreCase)) { return }
        throw
    }
    throw "Fixture check failed: no synthetic refusal ($Message)"
}

function Commands($Node, [string]$Name) {
    $Node.FindAll({
        param($Item)
        $Item -is [Management.Automation.Language.CommandAst] -and $Item.GetCommandName() -eq $Name
    }, $true)
}

function Function-Node([string]$Name) {
    $found = @($script:tree.FindAll({
        param($Item)
        $Item -is [Management.Automation.Language.FunctionDefinitionAst] -and $Item.Name -ceq $Name
    }, $true))
    Require ($found.Count -eq 1) "single generated function $Name"
    return $found[0]
}

function Fixture-Definition([string]$Name, [hashtable]$Replace, [string[]]$Allowed,
    [switch]$SyntheticTypes, [hashtable]$StaticBoundary = @{}) {
    $definition = Function-Node $Name
    $body = $definition.Extent.Text
    $commands = @($definition.FindAll({ param($Item) $Item -is [Management.Automation.Language.CommandAst] }, $true))
    for ($index = $commands.Count - 1; $index -ge 0; $index--) {
        $nameElement = $commands[$index].CommandElements[0]
        $command = $commands[$index].GetCommandName()
        Require ($null -ne $command -and ($Replace.ContainsKey($command) -or $command -cin $Allowed)) "unsafe command: $command"
        if ($Replace.ContainsKey($command)) {
            $start = $nameElement.Extent.StartOffset - $definition.Extent.StartOffset
            $length = $nameElement.Extent.EndOffset - $nameElement.Extent.StartOffset
            $body = $body.Remove($start, $length).Insert($start, $Replace[$command])
        }
    }
    if ($SyntheticTypes) {
        foreach ($type in ('PSModuleInfo', 'CmdletInfo')) {
            $guard = "-is [Management.Automation.$type]"
            Require ($body.IndexOf($guard) -ge 0 -and $body.IndexOf($guard) -eq $body.LastIndexOf($guard)) "real type guard $type"
            $body = $body.Replace($guard, '-is [pscustomobject]')
        }
    }
    foreach ($token in $StaticBoundary.Keys) {
        Require ($body.Contains($token, [StringComparison]::Ordinal)) "native boundary $token"
        $body = $body.Replace($token, $StaticBoundary[$token])
    }
    return [scriptblock]::Create($body)
}

function Fake-ManagementRegistry([string]$Name, [switch]$All, [string]$ErrorAction) {
    Require ($Name -ceq 'Microsoft.PowerShell.Management' -and $All -and $ErrorAction -ceq 'Stop') 'query all registrations'
    $script:events.Add('registry')
    $script:registered
}

function Fake-ManagementImport([string]$Name, [string]$RequiredVersion, [string]$Scope,
    [string]$ErrorAction, [string]$WarningAction) {
    Require ($Name -ceq $script:fixed.manifest -and $RequiredVersion -ceq '7.0.0.0' -and
        $Scope -ceq 'Global' -and $ErrorAction -ceq 'Stop' -and $WarningAction -ceq 'Stop') 'fixed import arguments'
    $script:events.Add('import')
    Assert-Analysis (-not $script:importFails) 'fixture import failure'
}

function Assert-ManagementPreamble($Config) { $script:events.Add('preamble'); $script:fixed }
function Get-ManagementCommands { $script:events.Add('definitions'); $script:definitions }
function Get-LoadedManagement($Config, $Fixed) { $script:events.Add('loaded'); $script:loaded }
function Assert-ManagementFiles($Config, $Fixed) { $script:events.Add('files') }
function Assert-ManagementWorkingDirectory($Cwd) { $script:events.Add('cwd') }
function Assert-AnalysisTime { }

class PexFixtureEnvironment {
    static [string] $Path
    static [string] GetEnvironmentVariable([string]$Name, [string]$Scope) {
        if ($Name -cne 'PATH' -or $Scope -cne 'Process') { throw 'Unexpected environment query' }
        return [PexFixtureEnvironment]::Path
    }
}

class PexFixtureDirectory {
    static [hashtable] $Entries = @{}
    static [string[]] GetFiles([string]$Directory, [string]$Pattern, [IO.SearchOption]$Scope) {
        return [PexFixtureDirectory]::GetFileSystemEntries($Directory, $Pattern, $Scope)
    }
    static [string[]] GetFileSystemEntries([string]$Directory, [string]$Pattern, [IO.SearchOption]$Scope) {
        if ($Scope -ne [IO.SearchOption]::TopDirectoryOnly) { throw 'Unexpected recursive search' }
        if (-not [PexFixtureDirectory]::Entries.ContainsKey($Directory)) { throw [IO.DirectoryNotFoundException]::new() }
        [string[]]$matches = @(foreach ($name in [PexFixtureDirectory]::Entries[$Directory]) {
            if ($name -like $Pattern) { [IO.Path]::Combine($Directory, $name) }
        })
        return $matches
    }
}

function Assert-GeneratedOrder {
    $pass = Function-Node 'Invoke-SerialPass'
    $selection = @(Commands $pass 'Assert-SerialSelection')
    $init = @(Commands $pass 'Initialize-Management')
    $launch = @(Commands $pass 'Assert-AnalysisLaunch')
    Require ($selection.Count -eq 1 -and $init.Count -eq 1 -and $launch.Count -eq 1) 'single launch seam'
    Require ($selection[0].Extent.EndOffset -lt $init[0].Extent.StartOffset -and
        $init[0].Extent.EndOffset -lt $launch[0].Extent.StartOffset) 'selection, initial import, launch order'
    $gate = $init[0].Parent
    while ($null -ne $gate -and $gate -isnot [Management.Automation.Language.IfStatementAst]) { $gate = $gate.Parent }
    Require ($null -ne $gate -and $gate.Clauses[0].Item1.Extent.Text -ceq '$FirstPass') 'first pass alone initializes'
    $bindings = Function-Node 'Assert-AnalysisBindings'
    Require (@(Commands $bindings 'Assert-ManagementIdentity').Count -eq 1) 'bound check revalidates loaded identity'
    $sites = @(Commands $pass 'Assert-AnalysisBindings')
    $capture = @(Commands $pass 'Invoke-AnalysisCapture')
    Require ($sites.Count -eq 2 -and $capture.Count -eq 1 -and
        $sites[0].Extent.EndOffset -lt $capture[0].Extent.StartOffset -and
        $capture[0].Extent.EndOffset -lt $sites[1].Extent.StartOffset) 'bindings before and after capture'
    $preamble = Function-Node 'Assert-ManagementPreamble'
    $moduleRoots = @(Commands $preamble 'Assert-ManagementModuleRoots')
    $externalCommands = @(Commands $preamble 'Assert-NoExternalManagementCommands')
    Require ($moduleRoots.Count -eq 1 -and $externalCommands.Count -eq 1) 'both searches once per preamble'
    foreach ($search in @($moduleRoots[0], $externalCommands[0])) {
        Require ($preamble.Body.EndBlock.Statements.Contains($search.Parent)) 'search is a direct preamble check'
    }
    $initializer = Function-Node 'Initialize-Management'
    $guard = @(Commands $initializer 'Assert-ManagementPreamble')
    $import = @(Commands $initializer 'Microsoft.PowerShell.Core\Import-Module')
    Require ($guard.Count -eq 1 -and $import.Count -eq 1 -and
        $guard[0].Extent.EndOffset -lt $import[0].Extent.StartOffset) 'both preamble searches complete before import'
    $discovery = @(Commands (Function-Node 'Get-ManagementCommands') 'Microsoft.PowerShell.Core\Get-Command')
    Require ($discovery.Count -eq 2 -and $discovery[0].Extent.Text.Contains("'[G]et-Location'") -and
        $discovery[1].Extent.Text.Contains("'[J]oin-Path'")) 'non-autoloading wildcard discovery'
    foreach ($call in $discovery) {
        Require ($call.Extent.Text -match '(?i)\s-ListImported\b' -and
            $call.Extent.Text -match '(?i)\s-All\b') 'all imported definitions queried'
    }
}

function Test-Initialization {
    $script:events = [Collections.Generic.List[string]]::new()
    $script:fixed = @{ home = [IO.Path]::GetTempPath(); manifest = 'synthetic-management.psd1' }
    $cfg = @{ cwd = $script:fixed.home }
    $script:loaded = [pscustomobject]@{ Id = 'synthetic module' }
    $script:serialManagement = $null
    $script:importFails = $false
    $replace = @{ 'Microsoft.PowerShell.Core\Get-Module' = 'Fake-ManagementRegistry';
        'Microsoft.PowerShell.Core\Import-Module' = 'Fake-ManagementImport' }
    $allowed = @('Assert-ManagementPreamble', 'Assert-Analysis', 'Get-ManagementCommands',
        'Get-LoadedManagement', 'Assert-ManagementFiles', 'Assert-ManagementWorkingDirectory')
    . (Fixture-Definition 'Initialize-Management' $replace $allowed)
    . (Fixture-Definition 'Assert-ManagementIdentity' @{} $allowed)
    foreach ($prior in ('registered management', 'Get-Location', 'Join-Path')) {
        $script:events.Clear()
        $script:registered = @()
        if ($prior -ceq 'registered management') { $script:registered = @($script:loaded) }
        $script:definitions = @{ 'Get-Location' = @(); 'Join-Path' = @() }
        if ($script:definitions.ContainsKey($prior)) { $script:definitions[$prior] = @('synthetic definition') }
        Expect-Refusal { Initialize-Management $cfg } 'before import'
        Require (($script:events -join ',') -ceq 'preamble,registry,definitions') "existing $prior bars import and use"
    }
    $script:registered = @()
    $script:definitions = @{ 'Get-Location' = @(); 'Join-Path' = @() }
    $script:events.Clear()
    $script:importFails = $true
    Expect-Refusal { Initialize-Management $cfg } 'fixture import failure'
    Require (($script:events -join ',') -ceq 'preamble,registry,definitions,import') 'import error bars use'
    Require ($null -eq $script:serialManagement) 'failed import never marks initialized'
    $script:importFails = $false
    $script:events.Clear()
    Initialize-Management $cfg
    Require (($script:events -join ',') -ceq 'preamble,registry,definitions,import,loaded,files,cwd') 'initialize before use'
    $script:events.Clear()
    foreach ($passName in ('Base-after', 'Help-before', 'Help-after', 'Reserved-before', 'Reserved-after')) {
        Assert-ManagementIdentity $cfg
    }
    Require (($script:events -join ',') -ceq
        ('preamble,loaded,cwd' + ',preamble,loaded,cwd' * 4)) 'later rechecks never import'
    $script:loaded = [pscustomobject]@{ Id = 'different instance' }
    Expect-Refusal { Assert-ManagementIdentity $cfg } 'replaced'
    Expect-Refusal { Initialize-Management $cfg } 'already initialized'
}

function Test-FixedIdentity {
    . (Fixture-Definition 'Assert-ManagementProperties' @{} @('Assert-Analysis'))
    . (Fixture-Definition 'Assert-ManagementLocation' @{} @('Assert-Analysis'))
    $separator = [string][IO.Path]::DirectorySeparatorChar
    $expectedHome = [IO.Path]::Combine([IO.Path]::GetTempPath(), 'SyntheticHome')
    $parent = [IO.Path]::Combine($expectedHome, 'Modules', 'Microsoft.PowerShell.Management')
    $manifest = [IO.Path]::Combine($parent, 'Microsoft.PowerShell.Management.psd1')
    $fields = @{
        Name = 'Microsoft.PowerShell.Management'
        Guid = [Guid]'EEFCB906-B326-4E99-9F54-8B4BB6EF3C6D'
        Version = [version]'7.0.0.0'
        Path = $manifest
        ModuleBase = $expectedHome
    }
    foreach ($base in @($expectedHome, $expectedHome.ToUpperInvariant(), ($expectedHome + $separator))) {
        $module = [pscustomobject]($fields.Clone())
        $module.ModuleBase = $base
        Assert-ManagementProperties $module $manifest $expectedHome
    }
    $bad = @(
        @('ModuleBase', $parent, 'module base'),
        @('ModuleBase', ($expectedHome + $separator + $separator), 'module base'),
        @('ModuleBase', 'relative', 'module base'),
        @('Path', [IO.Path]::Combine($expectedHome, 'other.psd1'), 'module path'),
        @('Name', 'Other.Management', 'module name'),
        @('Guid', [Guid]::Empty, 'module GUID'),
        @('Version', [version]'7.1.0.0', 'module version')
    )
    foreach ($case in $bad) {
        $field, $value, $failure = $case
        $module = [pscustomobject]($fields.Clone())
        $module.$field = $value
        Expect-Refusal { Assert-ManagementProperties $module $manifest $expectedHome } $failure
    }
    $location = $ExecutionContext.SessionState.Path.CurrentFileSystemLocation
    $cwd = $location.Path
    $joined = [IO.Path]::Combine($cwd, 'target')
    Assert-ManagementLocation $location $joined $cwd
    Expect-Refusal { Assert-ManagementLocation $location ($joined + '-other') $cwd } 'joined path'
    Expect-Refusal { Assert-ManagementLocation $location $joined ($cwd + '-other') } 'cwd'
    Expect-Refusal { Assert-ManagementLocation ([pscustomobject]@{ Path = $cwd }) $joined $cwd } 'provider'
}

function Test-ProcessHome {
    # Evaluate only the host and home assertions.
    $statements = (Function-Node 'Assert-ManagementPreamble').Body.EndBlock.Statements
    $guard = foreach ($statement in $statements) {
        $statement.Extent.Text
        if ($statement.Extent.Text.Contains('$utilityDll')) { break }
    }
    Require (@($guard).Count -eq 5 -and $guard[-1].Contains('$utilityDll')) 'host and home prefix'
    $newline = [Environment]::NewLine
    $hostChecks = [scriptblock]::Create('param([Collections.IDictionary]$Config)' + $newline + ($guard -join $newline))
    $processPath = [Environment]::ProcessPath
    $homePath = [IO.Path]::GetDirectoryName($processPath)
    $utilityDll = [IO.Path]::Combine($homePath, 'synthetic-utility.dll')
    & $hostChecks @{ host = $processPath }
    $otherHost = [IO.Path]::Combine($homePath, 'synthetic-other-host.exe')
    Expect-Refusal { & $hostChecks @{ host = $otherHost } } 'process host'
    & {
        $utilityDll = [IO.Path]::Combine($homePath, 'other', 'synthetic-utility.dll')
        Expect-Refusal { & $hostChecks @{ host = $processPath } } 'PSHOME'
    }
}

function Fake-SingleModule([string]$Name, [string]$ErrorAction) {
    Require ($Name -ceq 'Microsoft.PowerShell.Management' -and $ErrorAction -ceq 'Stop') 'read loaded Management by name'
    $script:registered
}

function Test-LoadedCommandIdentity {
    . (Fixture-Definition 'Assert-ManagementProperties' @{} @('Assert-Analysis'))
    $replace = @{ 'Microsoft.PowerShell.Core\Get-Module' = 'Fake-SingleModule' }
    # Guard native types in the source and supply inert objects for the runtime property checks.
    . (Fixture-Definition 'Get-LoadedManagement' $replace @('Assert-Analysis',
        'Assert-AnalysisFile', 'Assert-ManagementProperties', 'Get-ManagementCommands') -SyntheticTypes)
    function Assert-AnalysisFile($File, $Pin, $Directories) {
        $script:events.Add("verify:$File")
        Require ($Pin.kind -ceq 'synthetic-pin') 'runtime alias inspection uses the bound pin'
    }
    $script:events = [Collections.Generic.List[string]]::new()
    $homePath = [IO.Path]::Combine([IO.Path]::GetTempPath(), 'SyntheticHome')
    $fixed = @{ home = $homePath
        manifest = [IO.Path]::Combine($homePath, 'Modules', 'Microsoft.PowerShell.Management', 'Microsoft.PowerShell.Management.psd1')
        assembly = [IO.Path]::Combine($homePath, 'Microsoft.PowerShell.Commands.Management.dll') }
    $config = @{ pins = @{} }
    $config.pins[$fixed.manifest] = @{ kind = 'synthetic-pin' }
    $config.pins[$fixed.assembly] = @{ kind = 'synthetic-pin' }
    $module = [pscustomobject]@{
        Name = 'Microsoft.PowerShell.Management'
        Guid = [Guid]'EEFCB906-B326-4E99-9F54-8B4BB6EF3C6D'
        Version = [version]'7.0.0.0'
        Path = $fixed.manifest
        ModuleBase = $homePath
    }
    $script:registered = @($module)
    $script:definitions = @{}
    foreach ($entry in @(@('Get-Location', 'GetLocationCommand'), @('Join-Path', 'JoinPathCommand'))) {
        $name, $type = $entry
        $script:definitions[$name] = @([pscustomobject]@{
            ImplementingType = @{ FullName = "Microsoft.PowerShell.Commands.$type"; Assembly = @{ Location = $fixed.assembly } }
            ModuleName = 'Microsoft.PowerShell.Management'
            Module = $module
        })
    }
    Require ([object]::ReferenceEquals((Get-LoadedManagement $config $fixed), $module)) 'exact loaded instance'
    foreach ($name in @('Get-Location', 'Join-Path')) {
        $command = $script:definitions[$name][0]
        $script:definitions[$name] = @($command, 'synthetic competitor')
        Expect-Refusal { Get-LoadedManagement $config $fixed } 'command identity'
        $script:definitions[$name] = @('synthetic non-cmdlet')
        Expect-Refusal { Get-LoadedManagement $config $fixed } 'command identity'
        $script:definitions[$name] = @($command)
        $correctType = $command.ImplementingType.FullName
        $command.ImplementingType.FullName = 'Microsoft.PowerShell.Commands.OtherCommand'
        Expect-Refusal { Get-LoadedManagement $config $fixed } 'command implementation'
        $command.ImplementingType.FullName = $correctType
        foreach ($badDll in @([IO.Path]::Combine($homePath, 'wrong.dll'),
            [IO.Path]::Combine($homePath, 'other', [IO.Path]::GetFileName($fixed.assembly)))) {
            $command.ImplementingType.Assembly.Location = $badDll
            Expect-Refusal { Get-LoadedManagement $config $fixed } 'command implementation'
        }
        $command.ImplementingType.Assembly.Location = $fixed.assembly
        $command.ModuleName = 'Some.Other.Management'
        Expect-Refusal { Get-LoadedManagement $config $fixed } 'command implementation'
        $command.ModuleName = 'Microsoft.PowerShell.Management'
        $command.Module = [pscustomobject]@{ Guid = [Guid]::Empty; Version = $module.Version; Path = $module.Path }
        Expect-Refusal { Get-LoadedManagement $config $fixed } 'command implementation'
        $command.Module = $module
        $script:events.Clear()
        $caseDll = $fixed.assembly.ToUpperInvariant()
        $command.ImplementingType.Assembly.Location = $caseDll
        $null = Get-LoadedManagement $config $fixed
        Require (($script:events -join ',') -ceq "definitions,verify:$caseDll") 'case variation rechecks the actual DLL path'
        $command.ImplementingType.Assembly.Location = $fixed.assembly
    }
    $script:events.Clear()
    $caseManifest = $fixed.manifest.ToUpperInvariant()
    $module.Path = $caseManifest
    $null = Get-LoadedManagement $config $fixed
    Require (($script:events -join ',') -ceq "verify:$caseManifest,definitions") 'case variation rechecks the actual manifest path'
}

function Test-SearchCandidates {
    $fixtureDirectory = [PexFixtureDirectory]
    $fixtureEnvironment = [PexFixtureEnvironment]
    $directoryFacade = @{ '[IO.Directory]' = '$fixtureDirectory' }
    $pathFacade = $directoryFacade.Clone()
    $pathFacade['[Environment]'] = '$fixtureEnvironment'
    $allowed = @('Assert-Analysis', 'Assert-AnalysisTime')
    . (Fixture-Definition 'Assert-NoExternalManagementCommands' @{} $allowed -StaticBoundary $pathFacade)
    . (Fixture-Definition 'Assert-ManagementModuleRoots' @{} $allowed -StaticBoundary $directoryFacade)
    $homePath = [IO.Path]::Combine([IO.Path]::GetTempPath(), 'SyntheticHome')
    $earlier = [IO.Path]::Combine($homePath, 'Earlier')
    $fixed = [IO.Path]::Combine($homePath, 'Modules')
    $absent = [IO.Path]::Combine($homePath, 'Absent')
    [PexFixtureEnvironment]::Path = "$earlier;$absent"
    [PexFixtureDirectory]::Entries = @{}
    [PexFixtureDirectory]::Entries[$earlier] = @('Get-LocationHelper.exe', 'Join-PathHelper.exe')
    Assert-NoExternalManagementCommands
    foreach ($name in @('Get-Location.exe', 'Join-Path.cmd', 'Get-Location', 'Join-Path')) {
        [PexFixtureDirectory]::Entries[$earlier] = @($name)
        Expect-Refusal { Assert-NoExternalManagementCommands } 'external Management command'
    }
    [PexFixtureDirectory]::Entries[$earlier] = @('Microsoft.PowerShell.ManagementHelper')
    Assert-ManagementModuleRoots "$absent;$earlier;$fixed" $homePath
    foreach ($name in @('Microsoft.PowerShell.Management', 'Microsoft.PowerShell.Management.psd1')) {
        [PexFixtureDirectory]::Entries[$earlier] = @($name)
        Expect-Refusal { Assert-ManagementModuleRoots "$earlier;$fixed" $homePath } 'earlier Management module'
    }
    Assert-ManagementModuleRoots "$fixed;$earlier" $homePath
}

try {
    $tokens = $null
    $parseErrors = $null
    $script:tree = [Management.Automation.Language.Parser]::ParseInput([Console]::In.ReadToEnd(),
        [ref]$tokens, [ref]$parseErrors)
    Require ($parseErrors.Count -eq 0) ($parseErrors -join ' / ')
    Assert-GeneratedOrder
    Test-Initialization
    Test-FixedIdentity
    Test-ProcessHome
    Test-LoadedCommandIdentity
    Test-SearchCandidates
    [Console]::WriteLine('PEX-S01/S02 synthetic PowerShell controls passed')
} catch {
    Stop-OnAccessDenial $_
    throw
}
