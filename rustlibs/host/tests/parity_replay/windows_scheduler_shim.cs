using System;
using System.IO;
using System.Net.Sockets;
using System.Text;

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
        int port = Int32.Parse(Environment.GetEnvironmentVariable("AGENTPACK_TEST_SCHEDULER_PORT"));
        using (var socket = new TcpClient("127.0.0.1", port))
        {
            socket.NoDelay = true;
            var stream = socket.GetStream();
            var writer = new StreamWriter(stream, new UTF8Encoding(false));
            writer.WriteLine(args[3]);
            writer.WriteLine(Convert.ToBase64String(Encoding.UTF8.GetBytes(Environment.GetEnvironmentVariable("AGENTPACK_HOME"))));
            writer.WriteLine(Convert.ToBase64String(Encoding.UTF8.GetBytes(Console.In.ReadToEnd())));
            writer.Flush();
            int code = stream.ReadByte() == '0' ? 0 : 1;
            (code == 0 ? Console.Out : Console.Error).Write(new StreamReader(stream).ReadToEnd());
            return code;
        }
    }
}
