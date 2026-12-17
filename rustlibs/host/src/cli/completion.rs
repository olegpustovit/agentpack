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
    let action = if descriptions {
        "__complete"
    } else {
        "__completeNoDesc"
    };
    let template = match shell {
        "bash" => {
            r#"_ap_complete() {
    local line result
    COMPREPLY=()
    result=$("${COMP_WORDS[0]}" @ACTION@ "${COMP_WORDS[@]:1:COMP_CWORD-1}" "${COMP_WORDS[COMP_CWORD]}" 2>/dev/null)
    while IFS= read -r line; do
        [[ $line == :4 ]] && compopt +o default
        [[ $line == :* || -z $line ]] || COMPREPLY+=("${line%%$'\t'*}")
    done <<< "$result"
}
complete -o default -F _ap_complete ap agentpack
"#
        }
        "zsh" => {
            r#"#compdef ap agentpack
_ap_complete() {
    local -a candidates
    local line value description no_files
    for line in ${(f)"$("$words[1]" @ACTION@ "${(@)words[2,CURRENT-1]}" "$PREFIX" 2>/dev/null)"}; do
        case "$line" in
            :4) no_files=1 ;;
            :*) ;;
            *) value=${line%%$'\t'*}; description=${line#*$'\t'}
               if [[ $description != $value ]]; then candidates+=("${value//:/\\:}:$description");
               else candidates+=("${value//:/\\:}"); fi ;;
        esac
    done
    _describe 'ap' candidates || [[ -n $no_files ]] || _files
}
compdef _ap_complete ap agentpack
"#
        }
        "fish" => {
            r#"function __ap_candidates
    set -l words (commandline -opc)
    command $words[1] @ACTION@ $words[2..-1] (commandline -ct) 2>/dev/null | string match -rv '^:[0-9]+$'
end
complete -c ap -c agentpack -a '(__ap_candidates)'
"#
        }
        "powershell" => {
            r#"Register-ArgumentCompleter -Native -CommandName ap, agentpack -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)
    $elements = @($commandAst.CommandElements | Where-Object { $_.Extent.EndOffset -le ($cursorPosition - $wordToComplete.Length) } | ForEach-Object { $_.Value })
    $before = @($elements | Select-Object -Skip 1)
    & $elements[0] @ACTION@ @before $wordToComplete 2>$null | ForEach-Object {
        if ($_ -notmatch '^:\d+$') {
            $value, $description = $_ -split '\t', 2
            if (!$description) { $description = $value }
            [System.Management.Automation.CompletionResult]::new($value, $value, 'ParameterValue', $description)
        }
    }
}
"#
        }
        _ => unreachable!("unknown completion shell"),
    };
    print!("{}", template.replace("@ACTION@", action));
}
