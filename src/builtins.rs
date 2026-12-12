use std::path::Path;

/// What follows a `cd` in `cd dir && command` or `cd dir; command`.
pub struct Then {
    /// the rest of the line, to be run by the shell in the new directory
    pub rest: String,
    /// `&&`: only if the `cd` worked; `;`: whatever happened to it
    pub only_if_ok: bool,
}

/// The names of the commands brash runs itself: they are completed and suggested like any other.
pub const NAMES: &[&str] = &["cd", "pushd", "popd", "clear", "exit", "quit", "export", "unset", "brash-version", "brash-update", "brash-themes", "brash-diff", "brash-share", "brash-watch", "brash-table", "brash-tour", "brash-config", "brash-json", "brash-pin", "brash-unpin", "brash-save", "brash-side", "brash-decode", "brash-every", "brash-alias", "brash-notify", "brash-doctor", "brash-session", "brash-stats", "brash-grep", "brash-trust", "brash-timer", "brash-log", "recipe"];

pub enum BuiltinResult {
    /// `output`: lines to show when nothing follows (`pushd` and `popd` print the stack)
    Cwd { new_cwd: String, error: Option<String>, then: Option<Then>, output: Vec<String> },
    Exit(i32),
    Clear,
    /// `brash` alone, inside brash: nothing to do (a brash in a brash is of no use to anyone)
    Nothing,
    /// `brash-update`: look for a new version and offer to install it, in the real terminal
    Update,
    /// `brash-themes`: the gallery, in the real terminal
    Themes,
    /// `export` / `unset` / `NAME=value` applied to brash's own environment.
    Env { error: Option<String>, output: Vec<String> },
    None,
}

/// Split `cd ARGS && REST` / `cd ARGS ; REST` at the first `&&` or `;` that is not quoted:
/// `(cd ARGS, only_if_ok, REST)`. None if the line has no such separator before anything else
/// the shell must deal with (a pipe, `&`, a redirection, `$(...)`, a backquote, a newline).
fn split_chain(cmd: &str) -> Option<(&str, bool, &str)> {
    let b = cmd.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) => {
                if c == b'\\' && q == b'"' {
                    i += 1; // an escaped character inside double quotes
                } else if c == q {
                    quote = None;
                } else if q == b'"' && (c == b'`' || (c == b'$' && b.get(i + 1) == Some(&b'('))) {
                    return None;
                }
            }
            None => match c {
                b'\'' | b'"' => quote = Some(c),
                b'\\' => i += 1,
                b'&' if b.get(i + 1) == Some(&b'&') => return Some((&cmd[..i], true, &cmd[i + 2..])),
                b';' => return Some((&cmd[..i], false, &cmd[i + 1..])),
                b'|' | b'&' | b'<' | b'>' | b'`' | b'\n' | b'(' | b')' => return None,
                b'$' if b.get(i + 1) == Some(&b'(') => return None,
                _ => {}
            },
        }
        i += 1;
    }
    None
}

/// `cd`, `exit`, `clear`, `export`...: what brash does itself. `oldpwd` is where `cd -` goes.
pub fn handle_builtin(command: &str, cwd: &str, oldpwd: Option<&str>, dirs: &mut Vec<String>) -> BuiltinResult {
    if let Some(r) = handle_env(command) {
        return r;
    }
    let first = command.split_whitespace().next().unwrap_or("");
    if matches!(first, "pushd" | "popd" | "+" | "-") {
        return dir_stack(command, first, cwd, oldpwd, dirs);
    }
    if first == "cd" {
        let (head, then) = split_then(command);
        // quotes, escapes and $VAR in the directory; anything else (`cd $(pwd)`, `cd x | y`) is
        // not for us: the shell runs it (the directory will not change, but nothing is lost)
        let Some(words) = split_words(head) else { return BuiltinResult::None };
        return cd(&words[1..], cwd, oldpwd, then);
    }
    let parts: Vec<&str> = command.split_whitespace().collect();
    let cmd = match parts.first() {
        Some(c) => *c,
        None => return BuiltinResult::None,
    };

    match cmd {
        "exit" | "quit" => {
            let code = parts.get(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            BuiltinResult::Exit(code)
        }
        "clear" => BuiltinResult::Clear,
        "brash" if parts.len() == 1 => BuiltinResult::Nothing,
        "brash-version" if parts.len() == 1 => {
            BuiltinResult::Env { error: None, output: vec![format!("brash {}", env!("CARGO_PKG_VERSION"))] }
        }
        // `brash-upgrade` is the name it had before
        "brash-update" | "brash-upgrade" if parts.len() == 1 => BuiltinResult::Update,
        "brash-themes" if parts.len() == 1 => BuiltinResult::Themes,
        _ => BuiltinResult::None,
    }
}

/// `cd dir && command`: change directory here, and let the shell run the rest there.
fn split_then(command: &str) -> (&str, Option<Then>) {
    match split_chain(command) {
        Some((head, only_if_ok, rest)) if !rest.trim().is_empty() => {
            (head, Some(Then { rest: rest.trim().to_string(), only_if_ok }))
        }
        Some((head, _, _)) => (head, None),
        None => (command, None),
    }
}

/// The directory stack line: where you are, then the saved directories, the last one pushed first.
fn stack_line(cwd: &str, dirs: &[String]) -> String {
    let home = dirs::home_dir().map(|h| h.to_string_lossy().to_string()).unwrap_or_default();
    let short = |d: &str| match d.strip_prefix(&home) {
        Some("") if !home.is_empty() => "~".to_string(),
        Some(r) if !home.is_empty() && r.starts_with('/') => format!("~{r}"),
        _ => d.to_string(),
    };
    std::iter::once(cwd).chain(dirs.iter().rev().map(String::as_str)).map(short).collect::<Vec<_>>().join(" ")
}

/// `pushd [dir]` (`+ [dir]`) and `popd` (`-`): a stack of directories that only brash has (the
/// shell that runs a command cannot change brash's directory). `pushd dir` saves the current
/// directory and goes to `dir`; `pushd` alone swaps with the last saved one; `popd` goes back to
/// the last saved one and forgets it. Both print the stack. The stack only changes if the `cd` worked.
fn dir_stack(command: &str, first: &str, cwd: &str, oldpwd: Option<&str>, dirs: &mut Vec<String>) -> BuiltinResult {
    let pushing = matches!(first, "pushd" | "+");
    let name = if pushing { "pushd" } else { "popd" };
    let (head, then) = split_then(command);
    // `-` is a command only on its own: `- x` is for the shell
    let Some(words) = split_words(head) else { return BuiltinResult::None };
    if first == "-" && words.len() != 1 {
        return BuiltinResult::None;
    }
    let args = &words[1..];
    let fail = |msg: &str, then| BuiltinResult::Cwd { new_cwd: cwd.to_string(), error: Some(msg.to_string()), then, output: Vec::new() };
    let target: Vec<String>;
    let swap = pushing && args.is_empty();
    if pushing {
        if swap {
            match dirs.last() {
                Some(d) => target = vec![d.clone()],
                None => return fail("pushd: no other directory", then),
            }
        } else {
            target = args.to_vec();
        }
    } else if !args.is_empty() {
        return fail("popd: too many arguments", then);
    } else {
        match dirs.last() {
            Some(d) => target = vec![d.clone()],
            None => return fail("popd: directory stack empty", then),
        }
    }
    match cd(&target, cwd, oldpwd, then) {
        BuiltinResult::Cwd { new_cwd, error: None, then, .. } => {
            if pushing {
                if swap {
                    dirs.pop();
                }
                dirs.push(cwd.to_string());
            } else {
                dirs.pop();
            }
            let output = vec![stack_line(&new_cwd, dirs)];
            BuiltinResult::Cwd { new_cwd, error: None, then, output }
        }
        BuiltinResult::Cwd { new_cwd, error: Some(e), then, .. } => {
            let e = e.strip_prefix("cd:").map(|r| format!("{name}:{r}")).unwrap_or(e);
            BuiltinResult::Cwd { new_cwd, error: Some(e), then, output: Vec::new() }
        }
        other => other,
    }
}

fn cd(args: &[String], cwd: &str, oldpwd: Option<&str>, then: Option<Then>) -> BuiltinResult {
    let fail = |msg: String, then| BuiltinResult::Cwd { new_cwd: cwd.to_string(), error: Some(msg), then, output: Vec::new() };
    // options that only say how to treat symbolic links (`-L`, `-P`), and `--`
    let mut args = args;
    while let Some(a) = args.first() {
        match a.as_str() {
            "-L" | "-P" | "-e" | "-@" | "--" => args = &args[1..],
            _ => break,
        }
    }
    let home = dirs::home_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| ".".to_string());
    let raw: String = match args {
        [] => "~".to_string(),
        [one] => one.clone(),
        _ => return fail("cd: too many arguments".to_string(), then),
    };
    let expanded = if raw == "-" {
        match oldpwd {
            Some(p) => p.to_string(),
            None => return fail("cd: OLDPWD not set".to_string(), then),
        }
    } else if raw == "~" {
        home.clone()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        format!("{}/{}", home, rest)
    } else {
        raw.clone()
    };
    let resolved = if expanded.is_empty() {
        cwd.to_string() // `cd ""` stays where it is
    } else if Path::new(&expanded).is_absolute() {
        expanded
    } else {
        format!("{}/{}", cwd, expanded)
    };
    match std::fs::canonicalize(&resolved) {
        Ok(p) if p.is_dir() => BuiltinResult::Cwd { new_cwd: p.to_string_lossy().to_string(), error: None, then, output: Vec::new() },
        Ok(_) => fail(format!("cd: not a directory: {}", raw), then),
        Err(_) => fail(format!("cd: no such file or directory: {}", raw), then),
    }
}

// ── export / unset / NAME=value ─────────────────────────────────────────────

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(f) if f.is_ascii_alphabetic() || f == '_')
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

/// Expand `$VAR` / `${VAR}` from the environment. `None` when there is a `$` this cannot
/// expand like a shell would (`${X:-d}`, `$1`, `$?`, `$$`...): the caller must not guess.
fn expand_vars(s: &str) -> Option<String> {
    let ch: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < ch.len() {
        if ch[i] == '$' && i + 1 < ch.len() {
            if ch[i + 1] == '{' {
                let end = ch[i + 2..].iter().position(|&c| c == '}')?;
                let name: String = ch[i + 2..i + 2 + end].iter().collect();
                if !is_ident(&name) {
                    return None;
                }
                out.push_str(&std::env::var(&name).unwrap_or_default());
                i += end + 3;
                continue;
            } else if ch[i + 1].is_ascii_alphabetic() || ch[i + 1] == '_' {
                let name: String = ch[i + 1..]
                    .iter()
                    .take_while(|c| c.is_ascii_alphanumeric() || **c == '_')
                    .collect();
                i += 1 + name.len();
                out.push_str(&std::env::var(&name).unwrap_or_default());
                continue;
            } else if ch[i + 1].is_ascii_digit() || "?$@*#!-".contains(ch[i + 1]) {
                return None;
            }
        }
        out.push(ch[i]);
        i += 1;
    }
    Some(out)
}

/// `~` and `~/...` at the start of a word, and after the `=` or `:` of an assignment, are the
/// home directory. `before` is the word so far; `raw` an unquoted run that continues it.
fn expand_tildes(before: &str, raw: &str) -> String {
    let home = dirs::home_dir().map(|h| h.to_string_lossy().to_string());
    let Some(home) = home else { return raw.to_string() };
    let is_assignment = |w: &str| w.split_once('=').is_some_and(|(n, _)| is_ident(n));
    let mut word = before.to_string();
    let mut out = String::new();
    let ch: Vec<char> = raw.chars().collect();
    for (i, &c) in ch.iter().enumerate() {
        let at_start = word.is_empty() || (is_assignment(&word) && (word.ends_with('=') || word.ends_with(':')));
        let alone = ch.get(i + 1).is_none_or(|&n| n == '/' || (is_assignment(&word) && n == ':'));
        let piece = if c == '~' && at_start && alone { home.clone() } else { c.to_string() };
        word.push_str(&piece);
        out.push_str(&piece);
    }
    out
}

/// Split like a (very) small POSIX shell: single quotes are literal, double quotes
/// allow `\" \\ \$ \``, a backslash outside quotes escapes the next char, and `$VAR`
/// is expanded outside single quotes. Returns None if the line uses shell syntax
/// we do not handle (pipes, `;`, `&&`, redirections, `$(...)`, backticks), so the
/// real shell can deal with it.
fn split_words(s: &str) -> Option<Vec<String>> {
    let ch: Vec<char> = s.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut i = 0;
    while i < ch.len() {
        match ch[i] {
            c if c.is_whitespace() => {
                if in_word { words.push(std::mem::take(&mut cur)); in_word = false; }
                i += 1;
            }
            '\'' => {
                in_word = true;
                i += 1;
                while i < ch.len() && ch[i] != '\'' { cur.push(ch[i]); i += 1; }
                if i >= ch.len() { return None; }
                i += 1;
            }
            '"' => {
                in_word = true;
                i += 1;
                let mut seg = String::new();
                while i < ch.len() && ch[i] != '"' {
                    if ch[i] == '\\' && i + 1 < ch.len() && "\"\\$`".contains(ch[i + 1]) {
                        // keep \$ escaped from the var expansion below
                        if ch[i + 1] == '$' { seg.push('\u{1}'); } else { seg.push(ch[i + 1]); }
                        i += 2;
                    } else if ch[i] == '`' || (ch[i] == '$' && ch.get(i + 1) == Some(&'(')) {
                        return None;
                    } else {
                        seg.push(ch[i]);
                        i += 1;
                    }
                }
                if i >= ch.len() { return None; }
                i += 1;
                cur.push_str(&expand_vars(&seg)?.replace('\u{1}', "$"));
            }
            '\\' => {
                in_word = true;
                if i + 1 < ch.len() { cur.push(ch[i + 1]); }
                i += 2;
            }
            ';' | '&' | '|' | '<' | '>' | '`' | '\n' | '(' | ')' => return None,
            '$' if ch.get(i + 1) == Some(&'(') => return None,
            _ => {
                in_word = true;
                let start = i;
                while i < ch.len() && !ch[i].is_whitespace() && !"'\"\\;&|<>`\n()".contains(ch[i]) {
                    i += 1;
                }
                let raw: String = ch[start..i].iter().collect();
                let raw = expand_tildes(&cur, &raw);
                cur.push_str(&expand_vars(&raw)?);
            }
        }
    }
    if in_word { words.push(cur); }
    Some(words)
}

/// Is there an operator (`; & | < >`, a new line) outside quotes, escapes and `$(...)`? Then the
/// line is more than an assignment and the shell must run all of it.
fn has_top_level_operator(command: &str) -> bool {
    let (mut quote, mut escaped, mut depth) = (None::<char>, false, 0i32);
    for c in command.chars() {
        if escaped {
            escaped = false;
        } else if c == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(q) = quote {
            if c == q { quote = None }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
        } else if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth -= 1;
        } else if depth <= 0 && ";&|<>\n".contains(c) {
            return true;
        }
    }
    false
}

/// The words of the line as written (quotes and `$(...)` kept, split at the spaces outside them).
fn top_level_words(command: &str) -> Vec<String> {
    let (mut words, mut cur) = (Vec::new(), String::new());
    let (mut quote, mut escaped, mut depth) = (None::<char>, false, 0i32);
    for c in command.chars() {
        if escaped {
            escaped = false;
        } else if c == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(q) = quote {
            if c == q { quote = None }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
        } else if c == '(' || c == '{' {
            depth += 1;
        } else if c == ')' || c == '}' {
            depth -= 1;
        } else if c.is_whitespace() && depth <= 0 {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// How long a `$(...)` in an assignment may take.
const EVAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// For an assignment brash cannot expand itself (`export X=$(date)`, `A=${B:-c}`): run it in
/// `sh`, and take over the environment that comes out. Returns what to show as an error.
fn eval_in_shell(command: &str) -> Option<String> {
    use std::process::{Command, Stdio};
    // what the line prints goes to the error stream, so that standard output is only the
    // environment (`env -0`: names and values may hold anything)
    let before: std::collections::HashMap<String, String> = std::env::vars().collect();
    let script = format!("set -a; {{ {}\n}} 1>&2; env -0", command);
    let mut c = Command::new("sh");
    c.args(["-c", &script]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let Some((status, out)) = crate::executor::output_within(&mut c, EVAL_TIMEOUT) else {
        return Some(format!("{}: took too long, gave up", command.split_whitespace().next().unwrap_or("")));
    };
    let mut after = std::collections::HashMap::new();
    for entry in out.split(|&b| b == 0).filter(|e| !e.is_empty()) {
        let text = String::from_utf8_lossy(entry);
        if let Some((k, v)) = text.split_once('=') {
            after.insert(k.to_string(), v.to_string());
        }
    }
    if after.is_empty() {
        return Some("could not evaluate it".to_string());
    }
    // only what the line changed is taken over (compared with the environment as it was when it
    // started), and what the shell itself sets on its own is not the user's doing
    const OWN: [&str; 4] = ["_", "PWD", "OLDPWD", "SHLVL"];
    for (k, v) in &after {
        if !OWN.contains(&k.as_str()) && before.get(k) != Some(v) {
            std::env::set_var(k, v);
        }
    }
    for k in before.keys() {
        if !OWN.contains(&k.as_str()) && !after.contains_key(k) {
            std::env::remove_var(k);
        }
    }
    (!status.success()).then(|| "the command failed".to_string())
}

fn handle_env(command: &str) -> Option<BuiltinResult> {
    let first = command.split_whitespace().next()?;
    let is_assign = first.split_once('=').is_some_and(|(n, _)| is_ident(n));
    if first != "export" && first != "unset" && !is_assign {
        return None;
    }
    if has_top_level_operator(command) {
        return None; // more than an assignment: the shell runs it all
    }
    let Some(words) = split_words(command) else {
        // `$(...)`, `${X:-y}`, `$?`...: only a shell can say what it is worth. But only for lines
        // that are nothing else than assignments: `A=$(x) prog` runs `prog`, which is the
        // shell's to do (once, and with its output).
        let only_assignments = first == "export"
            || first == "unset"
            || top_level_words(command).iter().all(|w| w.split_once('=').is_some_and(|(n, _)| is_ident(n)));
        if !only_assignments {
            return None;
        }
        return Some(BuiltinResult::Env { error: eval_in_shell(command), output: Vec::new() });
    };
    let mut err: Option<String> = None;
    let mut output = Vec::new();

    match words.first().map(String::as_str) {
        Some("export") => {
            let args = &words[1..];
            if args.is_empty() {
                let mut vars: Vec<(String, String)> = std::env::vars().collect();
                vars.sort();
                output = vars.into_iter().map(|(k, v)| format!("export {}='{}'", k, v.replace('\'', "'\\''"))).collect();
            }
            for a in args {
                let (name, val) = match a.split_once('=') {
                    Some((n, v)) => (n, Some(v)),
                    None => (a.as_str(), None),
                };
                if !is_ident(name) {
                    err = Some(format!("export: `{}': not a valid identifier", a));
                } else if let Some(v) = val {
                    std::env::set_var(name, v);
                }
            }
        }
        Some("unset") => {
            for a in &words[1..] {
                if is_ident(a) {
                    std::env::remove_var(a);
                } else {
                    err = Some(format!("unset: `{}': not a valid identifier", a));
                }
            }
        }
        // bare `NAME=value` (one or more assignments, no command)
        _ => {
            let mut pairs = Vec::new();
            for a in &words {
                match a.split_once('=') {
                    Some((n, v)) if is_ident(n) => pairs.push((n, v)),
                    _ => return None, // `FOO=1 cmd`: let the shell run it, and set nothing here
                }
            }
            for (n, v) in pairs {
                std::env::set_var(n, v);
            }
        }
    }
    Some(BuiltinResult::Env { error: err, output })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(c: &str) -> Option<(&str, bool, &str)> {
        split_chain(c)
    }

    #[test]
    fn a_cd_chain_is_split_at_the_first_separator() {
        assert_eq!(chain("cd /usr && ls"), Some(("cd /usr ", true, " ls")));
        assert_eq!(chain("cd /usr; ls -l"), Some(("cd /usr", false, " ls -l")));
        assert_eq!(chain("cd 'a;b' && x"), Some(("cd 'a;b' ", true, " x")));
        assert_eq!(chain(r#"cd "a && b"; x"#), Some((r#"cd "a && b""#, false, " x")));
        assert_eq!(chain(r"cd a\;b && x"), Some((r"cd a\;b ", true, " x")));
        // the first one wins, the rest is the shell's
        assert_eq!(chain("cd a && b && c"), Some(("cd a ", true, " b && c")));
    }

    #[test]
    fn what_the_shell_must_see_is_not_split() {
        for c in ["cd a", "cd a | wc", "cd a || b", "cd a & b", "cd a > f; x", "cd $(pwd); x", "cd `pwd` && x", "cd \"$(pwd)\" && x", "cd (a)", "cd a\nb"] {
            assert_eq!(chain(c), None, "{c}");
        }
    }

    /// A directory tree for `cd` to walk: <tmp>/<tag>/{a, "with space", file}
    fn tree(tag: &str) -> String {
        let d = std::env::temp_dir().join(format!("brash-cd-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a")).unwrap();
        std::fs::create_dir_all(d.join("with space")).unwrap();
        std::fs::write(d.join("file"), "").unwrap();
        d.canonicalize().unwrap().to_string_lossy().to_string()
    }

    fn cd_to(cmd: &str, cwd: &str, old: Option<&str>) -> (String, Option<String>, Option<(String, bool)>) {
        match handle_builtin(cmd, cwd, old, &mut Vec::new()) {
            BuiltinResult::Cwd { new_cwd, error, then, .. } => (new_cwd, error, then.map(|t| (t.rest, t.only_if_ok))),
            _ => panic!("`{cmd}` is not a cd"),
        }
    }

    fn dirs_cmd(cmd: &str, cwd: &str, stack: &mut Vec<String>) -> (String, Option<String>, Vec<String>) {
        match handle_builtin(cmd, cwd, None, stack) {
            BuiltinResult::Cwd { new_cwd, error, output, .. } => (new_cwd, error, output),
            _ => panic!("`{cmd}` is not a directory stack command"),
        }
    }

    #[test]
    fn pushd_and_popd_keep_a_stack_and_plus_and_minus_are_their_aliases() {
        let t = tree("stack");
        let mut st: Vec<String> = Vec::new();
        // nothing saved yet
        assert_eq!(dirs_cmd("pushd", &t, &mut st).1.as_deref(), Some("pushd: no other directory"));
        assert_eq!(dirs_cmd("popd", &t, &mut st).1.as_deref(), Some("popd: directory stack empty"));
        assert_eq!(dirs_cmd("-", &t, &mut st).1.as_deref(), Some("popd: directory stack empty"));
        // pushd dir: saves where it was and goes there
        let (cwd, err, out) = dirs_cmd("pushd a", &t, &mut st);
        assert_eq!((cwd.as_str(), err), (format!("{t}/a").as_str(), None));
        assert_eq!(st, [t.clone()]);
        assert_eq!(out, [format!("{t}/a {t}")]);
        // `+ dir` is pushd
        let a = format!("{t}/a");
        let (cwd, _, _) = dirs_cmd("+ ..", &a, &mut st);
        assert_eq!(cwd, t);
        assert_eq!(st, [t.clone(), a.clone()]);
        // pushd alone swaps with the last saved
        let (cwd, _, _) = dirs_cmd("pushd", &t, &mut st);
        assert_eq!(cwd, a);
        assert_eq!(st, [t.clone(), t.clone()]);
        // `-` is popd
        let (cwd, err, _) = dirs_cmd("-", &a, &mut st);
        assert_eq!((cwd, err), (t.clone(), None));
        assert_eq!(st, [t.clone()]);
        // a failed pushd leaves the stack alone and names itself in the error
        let (_, err, _) = dirs_cmd("pushd nowhere", &t, &mut st);
        assert_eq!(err.as_deref(), Some("pushd: no such file or directory: nowhere"));
        assert_eq!(st, [t.clone()]);
        // `- x` is not ours; `pushd dir && ls` goes on with `ls` from there
        assert!(matches!(handle_builtin("- x", &t, None, &mut st), BuiltinResult::None));
        match handle_builtin("pushd a && ls", &t, None, &mut st) {
            BuiltinResult::Cwd { then: Some(th), error: None, .. } => assert_eq!((th.rest.as_str(), th.only_if_ok), ("ls", true)),
            _ => panic!("expected a pushd with something after it"),
        }
    }

    #[test]
    fn cd_goes_where_it_is_told() {
        let t = tree("go");
        assert_eq!(cd_to("cd a", &t, None).0, format!("{t}/a"));
        assert_eq!(cd_to("cd ./a/..", &t, None).0, t);
        assert_eq!(cd_to(&format!("cd {t}/a"), "/", None).0, format!("{t}/a"));
        // quotes and escapes
        assert_eq!(cd_to("cd 'with space'", &t, None).0, format!("{t}/with space"));
        assert_eq!(cd_to("cd \"with space\"", &t, None).0, format!("{t}/with space"));
        assert_eq!(cd_to(r"cd with\ space", &t, None).0, format!("{t}/with space"));
        // variables, and the options that only talk about symbolic links
        std::env::set_var("BRASH_CD_TEST", "a");
        assert_eq!(cd_to("cd $BRASH_CD_TEST", &t, None).0, format!("{t}/a"));
        assert_eq!(cd_to("cd -P -- a", &t, None).0, format!("{t}/a"));
        // no argument: home; `cd -`: where it was
        let home = dirs::home_dir().unwrap().canonicalize().unwrap().to_string_lossy().to_string();
        assert_eq!(cd_to("cd", &t, None).0, home);
        assert_eq!(cd_to("cd ~", &t, None).0, home);
        assert_eq!(cd_to("cd -", &t, Some(&format!("{t}/a"))).0, format!("{t}/a"));
        assert_eq!(cd_to("cd \"\"", &t, None).0, t);
    }

    #[test]
    fn cd_says_what_went_wrong() {
        let t = tree("err");
        let (cwd, err, _) = cd_to("cd nowhere", &t, None);
        assert_eq!((cwd.as_str(), err.as_deref()), (t.as_str(), Some("cd: no such file or directory: nowhere")));
        assert_eq!(cd_to("cd file", &t, None).1.as_deref(), Some("cd: not a directory: file"));
        assert_eq!(cd_to("cd a b", &t, None).1.as_deref(), Some("cd: too many arguments"));
        assert_eq!(cd_to("cd -", &t, None).1.as_deref(), Some("cd: OLDPWD not set"));
        // a quoted name with a space is one argument, not two
        assert!(cd_to("cd 'with space'", &t, None).1.is_none());
    }

    #[test]
    fn what_follows_a_cd_is_kept_for_the_shell() {
        let t = tree("then");
        let (cwd, err, then) = cd_to("cd a && echo hi there", &t, None);
        assert_eq!((cwd.as_str(), err), (format!("{t}/a").as_str(), None));
        assert_eq!(then, Some(("echo hi there".to_string(), true)));
        assert_eq!(cd_to("cd a; ls", &t, None).2, Some(("ls".to_string(), false)));
        // a failed cd still reports what was to follow, and how
        let (cwd, err, then) = cd_to("cd nowhere && ls", &t, None);
        assert_eq!((cwd.as_str(), err.is_some(), then), (t.as_str(), true, Some(("ls".to_string(), true))));
        // nothing after the separator: a plain cd
        assert_eq!(cd_to("cd a;", &t, None).2, None);
        assert_eq!(cd_to("cd a &&  ", &t, None).2, None);
    }

    #[test]
    fn what_cd_cannot_do_is_left_to_the_shell() {
        let t = tree("shell");
        for c in ["cd $(pwd)", "cd a | cat", "cd a > f", "cd a &"] {
            assert!(matches!(handle_builtin(c, &t, None, &mut Vec::new()), BuiltinResult::None), "{c}");
        }
        // and other commands that merely mention cd are not touched
        assert!(matches!(handle_builtin("echo a && cd b", &t, None, &mut Vec::new()), BuiltinResult::None));
        assert!(matches!(handle_builtin("cdrecord x", &t, None, &mut Vec::new()), BuiltinResult::None));
    }

    // these tests change the environment of the process: they take the same lock as the others
    // that do (the prompt's), so that none sees what another has set
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        crate::segments::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn env_cmd(c: &str) -> (Option<String>, Vec<String>) {
        match handle_env(c) {
            Some(BuiltinResult::Env { error, output }) => (error, output),
            _ => panic!("not handled as an environment command: {c}"),
        }
    }
    fn var(n: &str) -> String {
        std::env::var(n).unwrap_or_else(|_| "<unset>".to_string())
    }

    #[test]
    fn the_tilde_is_the_home_directory_where_a_shell_would_say_so() {
        let _g = env_lock();
        let home = dirs::home_dir().unwrap().to_string_lossy().to_string();
        env_cmd("export BRASH_T1=~/bin");
        assert_eq!(var("BRASH_T1"), format!("{home}/bin"));
        env_cmd("BRASH_T2=~");
        assert_eq!(var("BRASH_T2"), home);
        env_cmd("export BRASH_T3=/a:~/b:~");
        assert_eq!(var("BRASH_T3"), format!("/a:{home}/b:{home}"));
        // not where a shell would not: quoted, in the middle of a word, `~user`
        env_cmd("export BRASH_T4='~/x' BRASH_T5=\"~/y\" BRASH_T6=a~b BRASH_T7=~root");
        assert_eq!((var("BRASH_T4").as_str(), var("BRASH_T5").as_str(), var("BRASH_T6").as_str(), var("BRASH_T7").as_str()), ("~/x", "~/y", "a~b", "~root"));
        for n in ["BRASH_T1", "BRASH_T2", "BRASH_T3", "BRASH_T4", "BRASH_T5", "BRASH_T6", "BRASH_T7"] {
            std::env::remove_var(n);
        }
    }

    #[test]
    fn what_a_shell_expands_is_asked_to_a_shell() {
        let _g = env_lock();
        let (err, _) = env_cmd("export BRASH_E1=$(echo from-sh)");
        assert_eq!((err, var("BRASH_E1").as_str()), (None, "from-sh"));
        env_cmd("BRASH_E2=${BRASH_NOPE:-fallback}");
        assert_eq!(var("BRASH_E2"), "fallback");
        env_cmd("export BRASH_E3=\"$(echo a b)\" BRASH_E4=$((6*7))");
        assert_eq!((var("BRASH_E3").as_str(), var("BRASH_E4").as_str()), ("a b", "42"));
        // a variable that is already set is seen by the shell that expands the line
        env_cmd("export BRASH_E6=base");
        env_cmd("export BRASH_E7=\"${BRASH_E6}-$(echo plus)\"");
        assert_eq!(var("BRASH_E7"), "base-plus");
        // what the line prints is not for the environment
        env_cmd("export BRASH_E8=$(echo noisy >&2; echo quiet)");
        assert_eq!(var("BRASH_E8"), "quiet");
        for n in ["BRASH_E1", "BRASH_E2", "BRASH_E3", "BRASH_E4", "BRASH_E6", "BRASH_E7", "BRASH_E8"] {
            std::env::remove_var(n);
        }
    }

    #[test]
    fn a_line_that_is_more_than_an_assignment_is_left_to_the_shell() {
        let _g = env_lock();
        let marker = std::env::temp_dir().join(format!("brash-env-marker-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        for c in [
            format!("BRASH_X=$(echo 1) touch {}", marker.display()),
            format!("export BRASH_X=1; touch {}", marker.display()),
            format!("export BRASH_X=1 && touch {}", marker.display()),
            format!("export BRASH_X=$(date) | cat > {}", marker.display()),
        ] {
            assert!(handle_env(&c).is_none(), "{c}");
        }
        assert!(!marker.exists());
        assert_eq!(var("BRASH_X"), "<unset>");
        // `A=1 cmd`: nothing is set here, not even the first assignment
        assert!(handle_env("BRASH_Y=1 BRASH_Z").is_none());
        assert_eq!(var("BRASH_Y"), "<unset>");
    }

    #[test]
    fn export_prints_values_that_a_shell_reads_back() {
        let _g = env_lock();
        std::env::set_var("BRASH_Q", "it's a 'test'");
        let (_, out) = env_cmd("export");
        let line = out.iter().find(|l| l.starts_with("export BRASH_Q=")).unwrap().clone();
        let shown = std::process::Command::new("sh").args(["-c", &format!("{line}; printf %s \"$BRASH_Q\"")]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&shown.stdout), "it's a 'test'");
        std::env::remove_var("BRASH_Q");
    }

    #[test]
    fn dollars_that_are_not_variables_are_not_guessed() {
        assert_eq!(expand_vars("a$"), Some("a$".to_string()));
        assert_eq!(expand_vars("5$ and $"), Some("5$ and $".to_string()));
        for bad in ["$1", "$?", "$$", "$@", "${X:-d}", "${X", "${1}"] {
            assert_eq!(expand_vars(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_line_changes_only_what_it_names() {
        let _g = env_lock();
        // a variable that someone else sets while the shell runs is not undone, nor brought back
        std::env::set_var("BRASH_BYSTANDER", "mine");
        env_cmd("export BRASH_N1=$(sleep 0.3; echo done)");
        std::env::remove_var("BRASH_BYSTANDER");
        assert_eq!(var("BRASH_N1"), "done");
        // (the bystander was removed while the shell ran: still gone)
        assert_eq!(var("BRASH_BYSTANDER"), "<unset>");
        std::env::remove_var("BRASH_N1");
    }
}
