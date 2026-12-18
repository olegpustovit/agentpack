param([string]$name, [string]$fixture)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
while ($true) {
    $pipe = [IO.Pipes.NamedPipeServerStream]::new($name, [IO.Pipes.PipeDirection]::InOut, 1)
    try {
        $pipe.WaitForConnection()
        $request = [IO.BinaryReader]::new($pipe)
        $encoded = $request.ReadString()
        $env:AGENTPACK_HOME = $request.ReadString()
        $inputText = $request.ReadString()
        $original = [Console]::In
        [Console]::SetIn([IO.StringReader]::new($inputText))
        try {
            $output = (& $fixture $encoded | Out-String)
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
    } finally {
        $pipe.Dispose()
    }
}
