use super::{Command, Failure};

fn width() -> usize {
    std::env::var("__FANG_TEST_WIDTH")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(120)
        .clamp(20, 120)
}

fn title_word(text: &str) -> String {
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else {
        return String::new();
    };
    let mut result = String::new();
    let mut start = true;
    for c in first.chars() {
        if c.is_alphabetic() {
            if start {
                result.extend(c.to_uppercase());
            } else {
                result.extend(c.to_lowercase());
            }
            start = false;
        } else {
            start = c == '-';
            result.push(c);
        }
    }
    for word in words {
        result.push(' ');
        result.push_str(word);
    }
    result
}

fn usage(command: &Command, complete: bool) -> String {
    let mut result = String::new();
    if complete && !command.path.is_empty() {
        result.push_str("agentpack ");
        if !command.parent().is_empty() {
            result.push_str(command.parent());
            result.push(' ');
        }
    }
    let all = command.usage;
    let flags = all.contains("[flags]")
        || complete
        || command
            .flags
            .iter()
            .chain(command.persistent)
            .any(|flag| !flag.hidden);
    let all = all.replace("[flags]", "").replace("[command]", "");
    let (main, optional) = all
        .find('[')
        .map_or((all.as_str(), ""), |start| (&all[..start], &all[start..]));
    result.push_str(main.trim());
    if command.children().any(|c| !c.hidden) || command.usage.contains("[command]") {
        result.push_str(" [command]");
    }
    if !optional.trim().is_empty() {
        result.push(' ');
        result.push_str(optional.trim());
    }
    if flags {
        result.push_str(" [--flags]");
    }
    result
}

fn heading(text: &str) {
    let gap = " ".repeat(text.len() + 4);
    println!("{gap}\n  {text}  \n{gap}");
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    if text.chars().count() <= width {
        return vec![text.to_owned()];
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    for mut word in text.split(' ') {
        loop {
            let separator = if line.is_empty() { "" } else { " " };
            let remaining = width.saturating_sub(line.chars().count() + separator.len());
            if word.chars().count() <= remaining {
                line.push_str(separator);
                line.push_str(word);
                break;
            }
            let breakpoint = word.char_indices().take(remaining)
                .filter_map(|(index, ch)| (ch == '-').then_some(index + 1)).last();
            let end = breakpoint.or_else(|| line.is_empty().then(|| word.char_indices().nth(width).unwrap().0));
            if let Some(end) = end {
                line.push_str(separator);
                line.push_str(&word[..end]);
                word = &word[end..];
            }
            lines.push(std::mem::take(&mut line));
        }
    }
    lines.push(line);
    lines
}

pub(super) fn show(command: &Command) {
    let description = if command.long.is_empty() {
        command.short
    } else {
        command.long
    };
    if !description.is_empty() {
        println!();
        for line in description.split('\n') {
            for line in wrap(&line.replace('\t', "    "), width() - 2) {
                println!("  {line:<w$}", w = width() - 2);
            }
        }
    }
    heading("USAGE");
    println!("    {}  ", usage(command, true));
    if !command.examples.is_empty() {
        heading("EXAMPLES");
        for example in command.examples.trim().lines() {
            println!(
                "    {}  ",
                example.split_whitespace().collect::<Vec<_>>().join(" ")
            );
        }
    }
    let children: Vec<_> = command
        .children()
        .filter(|c| !c.hidden)
        .map(|child| (usage(child, false), title_word(child.short)))
        .collect();
    let mut flags: Vec<_> = command.all_flags().filter(|f| !f.hidden).collect();
    flags.sort_by_key(|f| f.name);
    flags.dedup_by_key(|f| f.name);
    let flags: Vec<_> = flags
        .into_iter()
        .map(|flag| {
            let key = if flag.short.is_empty() {
                format!("--{}", flag.name)
            } else {
                format!("-{} --{}", flag.short, flag.name)
            };
            let mut description = if flag.name == "help" {
                format!("Help for {}", command.name())
            } else {
                let (first, rest) = flag.usage.split_once('\n').unwrap_or((flag.usage, ""));
                let mut description = title_word(first);
                if !rest.is_empty() {
                    description.push('\n');
                    description.push_str(rest);
                }
                description
            };
            if !matches!(flag.default, "" | "false" | "0" | "[]") {
                description.push_str(&format!(" ({})", flag.default));
            }
            (key, description)
        })
        .collect();
    let column = children
        .iter()
        .chain(&flags)
        .map(|(key, _)| key.len() + 2)
        .max()
        .unwrap_or(10)
        .max(10);
    for (name, rows) in [("COMMANDS", children), ("FLAGS", flags)] {
        if rows.is_empty() {
            continue;
        }
        heading(name);
        for (key, value) in rows {
            let mut lines = value.split('\n');
            println!("    {key:<column$}{}", lines.next().unwrap());
            for line in lines {
                println!("{:width$}{line}", "", width = column + 4);
            }
        }
    }
    println!();
}

pub(super) fn error(failure: &Failure) {
    use std::io::Write;
    let mut stderr = std::io::stderr().lock();
    let width = width() - 4;
    let _ = writeln!(stderr, "          \n   ERROR  \n          ");
    for line in wrap(&format!("{}.", title_word(&failure.message)), width) {
        let _ = writeln!(stderr, "  {line:<width$}");
    }
    let _ = writeln!(stderr);
    if failure.usage {
        let _ = writeln!(stderr, "  Try --help for usage.\n");
    }
}

pub(super) fn unknown(command: &Command, value: &str) -> Failure {
    let mut message = format!("unknown command {value:?} for \"agentpack\"");
    let suggestions: Vec<_> = command
        .children()
        .filter(|child| {
            !child.hidden && (child.name().starts_with(value) || distance(child.name(), value) <= 2)
        })
        .map(Command::name)
        .collect();
    if !suggestions.is_empty() {
        message.push_str(" Did you mean this?");
        for name in suggestions {
            message.push_str(&format!("\n\tagentpack {name}"));
        }
        message.push(' ');
    }
    Failure::invalid(message)
}

fn distance(left: &str, right: &str) -> usize {
    let mut row: Vec<_> = (0..=right.len()).collect();
    for (i, a) in left.bytes().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, b) in right.bytes().enumerate() {
            let cost = (row[j + 1] + 1)
                .min(row[j] + 1)
                .min(previous + usize::from(a != b));
            previous = std::mem::replace(&mut row[j + 1], cost);
        }
    }
    row[right.len()]
}
