use std::{
    env,
    path::PathBuf,
    process::{self, Command},
};

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let [profile, interactive, kind, value] = args.as_slice() else {
        process::exit(2);
    };
    if profile != "-NoProfile" || interactive != "-NonInteractive" {
        process::exit(2);
    }
    let offline = env::var("AGENTPACK_TEST_SCHEDULER_OFFLINE").as_deref() == Ok("1");
    if kind == "-Command" && value == "if ((Get-Service Schedule).Status -ne 'Running') { exit 1 }"
    {
        process::exit(i32::from(offline));
    }
    if offline || kind != "-EncodedCommand" {
        process::exit(2);
    }
    let powershell = PathBuf::from(env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let status = Command::new(powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(env::var_os("AGENTPACK_TEST_SCHEDULER_SCRIPT").unwrap())
        .arg(value)
        .status()
        .unwrap();
    process::exit(status.code().unwrap_or(1));
}
