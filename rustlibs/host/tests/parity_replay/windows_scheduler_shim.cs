using System;
using System.IO;
using System.IO.Pipes;

public static class SchedulerShim
{
    public static int Main(string[] args)
    {
        if (args.Length != 4 || args[0] != "-NoProfile" || args[1] != "-NonInteractive")
            return 2;
        bool offline = Environment.GetEnvironmentVariable("AGENTPACK_TEST_SCHEDULER_OFFLINE") == "1";
        if (args[2] == "-Command" && args[3] == "if ((Get-Service Schedule).Status -ne 'Running') { exit 1 }")
            return offline ? 1 : 0;
        if (offline || args[2] != "-EncodedCommand")
            return 2;
        string name = Environment.GetEnvironmentVariable("AGENTPACK_TEST_SCHEDULER_PIPE");
        using (var pipe = new NamedPipeClientStream(".", name, PipeDirection.InOut))
        {
            pipe.Connect(900);
            var request = new BinaryWriter(pipe);
            request.Write(args[3]);
            request.Write(Environment.GetEnvironmentVariable("AGENTPACK_HOME"));
            request.Write(Console.In.ReadToEnd());
            request.Flush();
            var response = new BinaryReader(pipe);
            int code = response.ReadInt32();
            (code == 0 ? Console.Out : Console.Error).Write(response.ReadString());
            return code;
        }
    }
}
