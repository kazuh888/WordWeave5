#Requires -Version 7.6.11
# Negative controls operate on isolated shallow containers and private copies
# of every changed entry. Never invoke the save or the producer again.
function Test-SyntheticSaveControls {
    param([hashtable]$Fixture, [object[]]$Results, [hashtable]$Before)
    foreach ($name in 'MissingEvents','WrapperType','ProjectionIdentity','SecondaryOrder','PartialBytes') {
        Test-CaseDeadline
        $item = $Fixture.Clone()
        $item.state = $Fixture.state.Clone()
        $item.memory = $Fixture.memory.Clone()
        $item.memory.partial = $Fixture.memory.partial.Clone()
        $resultCopy = $Results[0].Clone()
        $resultCopy.secondaryErrors = $Results[0].secondaryErrors.Clone()
        $eventsCopy = [Activator]::CreateInstance($Fixture.state.saveEvents.GetType())
        [void]$eventsCopy.Add($Fixture.state.saveEvents[0].Clone())
        if ($name -cin 'WrapperType','ProjectionIdentity') { $item.state.saveEvents = $eventsCopy }
        switch -CaseSensitive ($name) {
            'MissingEvents' { $item.state.Remove('saveEvents') }
            'WrapperType' { $eventsCopy[0].wrapper = $Before.saveError.Exception }
            'ProjectionIdentity' { $eventsCopy[0].projection = $eventsCopy[0].caught }
            'SecondaryOrder' { $resultCopy.secondaryErrors[0] = $eventsCopy[0].caught }
            'PartialBytes' { $item.memory.partial[0] = $item.memory.partial[0] -bxor 1 }
        }
        $expected = 'C13 save: ' + $name
        $actual = $null
        try {
            $outcomes = @(Assert-SyntheticSave -Fixture $item -Results @($resultCopy) -Before $Before)
            if ($outcomes.Count -ne 0) { throw 'Negative test emitted unexpected output' }
        } catch {
            Stop-OnAccessDenial $_
            if ($null -ne $script:denialInspectionFailure) { throw }
            $actual = $_.Exception.Message
            if ($actual -cne $expected) { throw }
        }
        Assert-Probe ($actual -ceq $expected) "Save control false acceptance $name"
        [ordered]@{ id = $name; expected = $expected; actual = $actual }
    }
}
