using System;

public static class LauncherFixture
{
    public static int Main(string[] args)
    {
        if (args.Length == 1 && args[0] == "--version")
        {
            Console.WriteLine("1.2.3");
            return 0;
        }
        if (Array.IndexOf(args, "--fixture-exit-37") >= 0)
            return 37;
        Console.OutputEncoding = new System.Text.UTF8Encoding(false);
        Console.Write(Environment.CurrentDirectory + "\0");
        foreach (var arg in args)
            Console.Write(arg + "\0");
        return 0;
    }
}
