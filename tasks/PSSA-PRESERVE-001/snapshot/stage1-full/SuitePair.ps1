function Invoke-SuitePair {
    param([Parameter(Mandatory)][Collections.IDictionary]$Envelope)

    Assert-Probe ([object]::ReferenceEquals($Envelope, $script:report) -and $Envelope.case -ceq 'C06') 'C06Envelope'
    $Envelope.pair = @()
    $script:fixtureCalls = 0
    $script:testCalls = 0
    $script:checksCalls = 0

    foreach ($phase in 'Direct', 'Copy') {
        Test-Deadline
        $phaseReport = [ordered]@{
            schema = 'PSSA.CmdletReferenceProbe.1'; case = $phase
            observation = 'Partial'; expectation = 'NotEvaluated'
            pid = $Envelope.pid; argv = $Envelope.argv
            version = $Envelope.version; edition = $Envelope.edition
            module = $(if ($phase -ceq 'Direct') { $Envelope.module })
            cases = [Collections.Generic.List[object]]::new(); remaining = @($phase)
            reached = 'Ready'; active = $phase; failure = $null
            fixtureCalls = $script:fixtureCalls; checksCalls = $script:checksCalls
            testCallsConfirmed = $script:testCalls
            oldC06 = 'FAIL; exit2; unchanged; not executed'; r2 = 'NewFixtureObservationOnly'
            adoption = 'Deferred'
        }
        $Envelope.pair += @($phaseReport)
        $script:report = $phaseReport
        $script:active = $null
        $script:phaseWitness = $null
        $script:phaseSent = $null
        $script:phaseInner = $null
        $script:phaseMode = $null

        try {
            if ($phase -ceq 'Copy') {
                Assert-Probe ($script:fixtureCalls -eq 1 -and $script:testCalls -eq 1 -and
                    $script:checksCalls -eq 1) 'DirectNotComplete'
            }
            $phaseOutput = @(Invoke-FixturePhase -Phase $phase)
            Assert-Probe ($phaseOutput.Count -eq 0) 'C06UnexpectedPhaseOutput'
            $expectedCalls = $Envelope.pair.Count
            Assert-Probe ($script:fixtureCalls -eq $expectedCalls -and $script:testCalls -eq $expectedCalls -and
                $script:checksCalls -eq $expectedCalls) 'C06PhaseCallCounts'
            Assert-Probe ($phaseReport.cases.Count -eq 1 -and $phaseReport.cases[0].status -ceq 'Complete' -and
                $phaseReport.remaining.Count -eq 0 -and $phaseReport.reached -ceq 'Complete') 'C06PhaseCompletion'
            $phaseReport.elapsedMsBeforeSerialization = $script:caseClock.Elapsed.TotalMilliseconds
            Test-Deadline
            $phaseReport.active = $null
            $phaseReport.observation = 'Complete'
            $phaseReport.expectation = 'Matched'
        }
        catch {
            $phaseError = $_
            Stop-OnAccessDenial $phaseError
            $phaseReport.observation = 'Partial'
            $phaseReport.expectation = 'MismatchOrUnavailable'
            $phaseReport.failure = [ordered]@{
                type = $phaseError.Exception.GetType().FullName
                message = $phaseError.Exception.Message
                fqid = $phaseError.FullyQualifiedErrorId
                denialInspectionFailure = $script:denialInspectionFailure
            }
            if ($null -ne $script:active) {
                $script:active.reached = $phaseReport.reached
                if ($null -eq $script:active.failure) {
                    $script:active.failure = [ordered]@{
                        type = $phaseReport.failure.type; message = $phaseReport.failure.message
                        fqid = $phaseReport.failure.fqid
                    }
                }
            }
            throw
        }
        finally {
            if (-not $script:accessDenied) {
                $script:report = $Envelope
                $phaseReport.fixtureCalls = $script:fixtureCalls
                $phaseReport.testCallsConfirmed = $script:testCalls
                $phaseReport.checksCalls = $script:checksCalls
                $Envelope.fixtureCalls = $script:fixtureCalls
                $Envelope.testCalls = $script:testCalls
                $Envelope.checksCalls = $script:checksCalls
            }
        }
    }
}
