param([string]$name, [string]$fixture)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$pipe = [IO.Pipes.NamedPipeServerStream]::new($name, [IO.Pipes.PipeDirection]::InOut, 1)
try {
    . $fixture -Setup
    while ($true) {
        $pipe.WaitForConnection()
        try {
            $request = [IO.BinaryReader]::new($pipe)
            $encoded = $request.ReadString()
            $env:AGENTPACK_HOME = $request.ReadString()
            $inputText = $request.ReadString()
            $original = [Console]::In
            [Console]::SetIn([IO.StringReader]::new($inputText))
            try {
                $script = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($encoded))
                $output = (& ([scriptblock]::Create($script)) | Out-String)
                $status = 0
            } catch {
                $output = ($_ | Out-String)
                $status = 1
            } finally {
                [Console]::SetIn($original)
            }
            $reply = [IO.BinaryWriter]::new($pipe)
            $reply.Write([int]$status)
            $reply.Write([string]$output)
            $reply.Flush()
            $pipe.WaitForPipeDrain()
        } finally {
            $pipe.Disconnect()
        }
    }
} finally {
    $pipe.Dispose()
}
