use super::{catalog, parse};
use std::ffi::OsString;

pub(super) fn complete(args: &[OsString]) {
    let descriptions = args[0] == "__complete";
    let (prefix, words) = args[1..]
        .split_last()
        .map_or(("", &[][..]), |(prefix, words)| {
            (prefix.to_str().unwrap_or_default(), words)
        });
    let command = parse::find(&catalog::COMMANDS[0], words);
    let show = |name: &str, description: &str| {
        if name.starts_with(prefix) {
            if descriptions && !description.is_empty() {
                println!("{name}\t{description}");
            } else {
                println!("{name}");
            }
        }
    };
    let mut no_files = false;
    if prefix.starts_with('-') && !words.iter().any(|word| word == "--") {
        let mut flags: Vec<_> = command.all_flags().filter(|flag| !flag.hidden).collect();
        flags.sort_by_key(|flag| flag.name);
        flags.dedup_by_key(|flag| flag.name);
        for flag in flags {
            show(&format!("--{}", flag.name), flag.usage);
            if !flag.short.is_empty() && prefix != "-" {
                show(&format!("-{}", flag.short), flag.usage);
            }
        }
        no_files = true;
    } else if parse::parse(command, words).is_ok_and(|inv| inv.positionals.is_empty()) {
        for child in command.children().filter(|c| !c.hidden) {
            show(child.name(), child.short);
            no_files = true;
        }
    }
    println!(":{}", if no_files { 4 } else { 0 });
    eprintln!(
        "Completion ended with directive: {}",
        if no_files {
            "ShellCompDirectiveNoFileComp"
        } else {
            "ShellCompDirectiveDefault"
        }
    );
}

pub(super) fn script(shell: &str, descriptions: bool) {
    // Regenerate each template with the pinned Go CLI's 'ap completion SHELL'.
    let template = match shell {
        "bash" => include_str!("completion/bash.txt"),
        "zsh" => include_str!("completion/zsh.txt"),
        "fish" => include_str!("completion/fish.txt"),
        "powershell" => include_str!("completion/powershell.txt"),
        _ => unreachable!("unknown completion shell"),
    };
    if descriptions {
        print!("{template}");
    } else {
        print!("{}", template.replacen(" __complete ", " __completeNoDesc ", 1));
    }
}
