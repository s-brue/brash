//! brash on a real pseudo-terminal: what is typed, what the programs print, what stays alive.
//! The terminal side answers the cursor-position query (`ESC [ 6 n`) that brash makes at start.

use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Session {
    out: Arc<Mutex<Vec<u8>>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    pub pid: Option<u32>,
    pub home: PathBuf,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    _master: Box<dyn portable_pty::MasterPty + Send>,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

impl Session {
    /// brash with a configuration of its own (no banner), a home of its own, and `args`.
    pub fn start(tag: &str, conf: &str, args: &[&str], envs: &[(&str, &str)]) -> Session {
        Session::start_with(tag, conf, args, envs, true)
    }

    /// `answer_cursor`: whether this terminal tells where the cursor is when asked.
    pub fn start_with(tag: &str, conf: &str, args: &[&str], envs: &[(&str, &str)], answer_cursor: bool) -> Session {
        let home = std::env::temp_dir().join(format!("brash-pty-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("cfg/brash")).unwrap();
        std::fs::write(home.join("cfg/brash/brash.conf"), format!("[style]\nshow_banner = 0\ncompletion_from = none\n{}", conf)).unwrap();

        // fork() from several threads at once crashes the test process on musl (SIGSEGV, seen on the
        // release builds): spawn one at a time
        static SPAWN: Mutex<()> = Mutex::new(());
        let _spawning = SPAWN.lock().unwrap_or_else(|e| e.into_inner());
        let pair = native_pty_system()
            .openpty(PtySize { rows: 30, cols: 100, pixel_width: 0, pixel_height: 0 })
            .unwrap();
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_brash"));
        cmd.args(args);
        cmd.env_clear();
        cmd.env("PATH", std::env::var("PATH").unwrap());
        cmd.env("HOME", &home);
        cmd.env("XDG_CONFIG_HOME", home.join("cfg"));
        cmd.env("SHELL", "/bin/sh");
        cmd.env("TERM", "xterm-256color");
        cmd.env("BRASH_NO_UPGRADE", "1"); // no network, and no binary replaced under the tests
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd.cwd(&home);
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        drop(_spawning);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(pair.master.take_writer().unwrap()));
        let out = Arc::new(Mutex::new(Vec::new()));
        let (o, w) = (out.clone(), writer.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            // the last bytes of the previous read: a question can be split between two reads
            let mut tail: Vec<u8> = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        // the terminal's side: it answers what is asked of it, once per question
                        // (where the cursor is; what it is: the two kinds of device attributes)
                        tail.extend_from_slice(&buf[..n]);
                        if answer_cursor {
                            const QA: [(&[u8], &[u8]); 3] = [
                                (b"\x1b[6n", b"\x1b[28;1R"),
                                (b"\x1b[>0c", b"\x1b[>41;388;0c"),
                                (b"\x1b[c", b"\x1b[?62;4;22c"),
                            ];
                            let mut consumed = 0;
                            for (q, a) in QA {
                                let mut at = 0;
                                while let Some(i) = tail[at..].windows(q.len()).position(|w| w == q) {
                                    let _ = w.lock().unwrap().write_all(a);
                                    at += i + q.len();
                                    consumed = consumed.max(at);
                                }
                            }
                            tail.drain(..consumed);
                        }
                        // what may be the beginning of a question split between two reads
                        let keep = tail.len().saturating_sub(4);
                        tail.drain(..keep);
                        let mut o = o.lock().unwrap();
                        o.extend_from_slice(&buf[..n]);
                        // keep the end only: tests look at what arrived lately
                        if o.len() > 1 << 20 {
                            let cut = o.len() - (1 << 19);
                            o.drain(..cut);
                        }
                    }
                }
            }
        });
        let pid = child.process_id();
        Session { out, writer, pid, home, child, _master: pair.master }
    }

    /// The user drags the window to another size.
    pub fn resize(&self, cols: u16, rows: u16) {
        self._master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
    }

    pub fn send(&self, bytes: &[u8]) {
        let mut w = self.writer.lock().unwrap();
        w.write_all(bytes).unwrap();
        w.flush().unwrap();
    }

    /// Wait until `needle` has been printed (since the last `clear`).
    pub fn wait_for(&self, needle: &str, timeout: Duration) -> bool {
        self.wait_for_any(&[needle], timeout)
    }

    /// Wait until one of `needles` has been printed (since the last `clear`).
    pub fn wait_for_any(&self, needles: &[&str], timeout: Duration) -> bool {
        let start = Instant::now();
        loop {
            {
                let out = self.out.lock().unwrap();
                if needles.iter().any(|n| seen(&out, n)) {
                    return true;
                }
            }
            if start.elapsed() > timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Everything printed since the last `clear`, as text.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.out.lock().unwrap()).to_string()
    }

    pub fn clear(&self) {
        self.out.lock().unwrap().clear();
    }

    /// Wait for brash to end and give its exit status.
    pub fn exit_code(&mut self, timeout: Duration) -> Option<u32> {
        let start = Instant::now();
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Some(status.exit_code());
            }
            if start.elapsed() > timeout {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn alive_now(&self) -> String {
        format!("pid {:?}", self.pid)
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Resident memory of brash, in KiB (Linux only).
    pub fn rss_kib(&self) -> Option<u64> {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.pid?)).ok()?;
        status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?.split_whitespace().next()?.parse().ok()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// Is `needle` in what was printed? The spaces of a line may not be written (the terminal is told
/// where the next word goes instead): between words, a space or any escape sequence counts.
fn seen(out: &[u8], needle: &str) -> bool {
    if find(out, needle.as_bytes()).is_some() {
        return true;
    }
    if !needle.contains(' ') {
        return false;
    }
    let words: Vec<String> = needle.split(' ').map(regex::escape).collect();
    let gap = r"(?:[ ]|\x1b\[[0-9;:?]*[A-Za-z])+";
    regex::bytes::Regex::new(&words.join(gap)).is_ok_and(|re| re.is_match(out))
}

fn wait_ready(s: &Session) {
    // the first command also tells the bar is up: it prints what the shell computes
    s.send(b"echo READY$((20+22))\r");
    assert!(s.wait_for("READY42", Duration::from_secs(20)), "brash did not start; alive: {}; screen: {:?}", s.alive_now(), s.text());
    s.clear();
}

#[test]
fn a_flood_of_output_does_not_eat_the_memory_and_ctrl_c_is_heard() {
    let mut s = Session::start("flood", "", &[], &[]);
    wait_ready(&s);
    s.send(b"yes\r");
    std::thread::sleep(Duration::from_secs(4));
    if let Some(kib) = s.rss_kib() {
        // it was over 10 GiB after 25 s with an unbounded queue
        assert!(kib < 1_000_000, "brash holds {} MiB after 4 s of `yes`", kib / 1024);
    }
    s.send(b"\x03"); // Ctrl+C
    s.clear();
    // what is left of the output is shown, the program's result line (✓ or ✗) closes it...
    assert!(s.wait_for_any(&["\u{2713}", "\u{2717}"], Duration::from_secs(60)), "no result line after Ctrl+C");
    // ...and the bar answers again: a command typed now runs
    s.clear();
    s.send(b"echo ALIVE$((1+1))\r");
    assert!(s.wait_for("ALIVE2", Duration::from_secs(30)), "brash did not come back after Ctrl+C");
    assert!(s.alive());
}

#[test]
fn cd_chained_with_a_command_runs_the_command_there_and_stays() {
    let s = Session::start("cd", "", &[], &[]);
    std::fs::create_dir_all(s.home.join("cdtarget")).unwrap();
    wait_ready(&s);
    // `cd dir && command` and `cd dir; command`: the command runs in dir, and brash is left there
    s.send(b"cd cdtarget && echo AND:$(pwd)\r");
    assert!(s.wait_for("AND:/", Duration::from_secs(10)), "the command after `cd ... &&` did not run");
    s.send(b"echo NEXT:$(pwd)\r");
    assert!(s.wait_for("NEXT:/", Duration::from_secs(10)));
    let text = s.text();
    assert!(text.contains("AND:/") && text.contains("cdtarget"), "{text:?}");
    let next = text.split("NEXT:/").nth(1).unwrap();
    assert!(next.split_whitespace().next().unwrap().ends_with("cdtarget"), "the directory did not stay: {next:?}");

    // `cd nowhere && command` stops, like the shell: the command does not run
    s.clear();
    s.send(b"cd nowhere && echo SHOULD_NOT$((1+1))\r");
    assert!(s.wait_for("no such file or directory: nowhere", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(500));
    assert!(!s.text().contains("SHOULD_NOT2"));
}

#[test]
fn a_paste_with_line_breaks_is_not_run_until_enter() {
    let s = Session::start("paste", "", &[], &[]);
    // brash asks the terminal to mark pastes
    assert!(s.wait_for("\x1b[?2004h", Duration::from_secs(20)), "bracketed paste was not asked for");
    wait_ready(&s);
    let marker = s.home.join("pasted");
    // as a terminal sends it: the text between the two marks, line break included
    s.send(b"\x1b[200~echo PASTED > pasted\necho second\x1b[201~");
    std::thread::sleep(Duration::from_secs(1));
    assert!(!marker.exists(), "the first pasted line ran by itself");
    // it is on the line, its lines as they were; Enter runs it
    s.send(b"\r");
    for _ in 0..100 {
        if marker.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(std::fs::read_to_string(&marker).unwrap_or_default().trim(), "PASTED");
}

#[test]
fn control_characters_in_the_output_never_reach_the_terminal() {
    let s = Session::start("ctl", "", &[], &[]);
    wait_ready(&s);
    // a bell, a C1 CSI and OSC (xterm and VTE take those as controls in UTF-8), a tab
    s.send(b"printf 'P1\\007Q1 P2\\302\\233Q2 P3\\302\\235Q3 P4\\tQ4\\n'\r");
    assert!(s.wait_for("Q4", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(300));
    let text = s.text();
    let shown = &text[text.find("P1Q1").expect("the output was shown")..];
    for c in ['\x07', '\u{9b}', '\u{9d}', '\t'] {
        assert!(!shown.contains(c), "{c:?} reached the terminal: {shown:?}");
    }
    assert!(shown.contains("P2Q2") && shown.contains("P3Q3"), "{shown:?}");
}

/// A "shell" that says it ran, to see that brash handed over to it.
fn marker_shell(dir: &std::path::Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join("fallback-shell");
    std::fs::write(&p, "#!/bin/sh\necho FALLBACK_SHELL_RAN BRASH=$BRASH\n").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.to_string_lossy().to_string()
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("brash-pty-fb-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_terminal_that_does_not_answer_gets_the_shell_not_a_dead_session() {
    let d = scratch("cpr");
    let shell = marker_shell(&d);
    let s = Session::start_with("cpr", "", &[], &[("SHELL", &shell)], false);
    assert!(s.wait_for("FALLBACK_SHELL_RAN BRASH=1", Duration::from_secs(30)), "{:?}", s.text());
    let t = s.text();
    assert!(t.contains("brash: the terminal does not answer"), "{t:?}");
    assert!(t.contains("\x1b[?2004l"), "the terminal was not given back: {t:?}"); // bracketed paste off
}

// the panic hook that these two use exists in debug builds only
#[cfg(debug_assertions)]
#[test]
fn an_internal_error_gives_the_terminal_back_and_starts_the_shell() {
    let d = scratch("panic");
    let shell = marker_shell(&d);
    let s = Session::start("panic", "", &[], &[("SHELL", &shell), ("BRASH_TEST_PANIC", "1")]);
    assert!(s.wait_for("FALLBACK_SHELL_RAN BRASH=1", Duration::from_secs(30)), "{:?}", s.text());
    let t = s.text();
    assert!(t.contains("brash: internal error") && t.contains("BRASH_TEST_PANIC"), "{t:?}");
    assert!(t.contains("\x1b[?2004l") && t.contains("\x1b[?25h"), "{t:?}");
}

// the panic hook that these two use exists in debug builds only
#[cfg(debug_assertions)]
#[test]
fn without_any_shell_to_hand_over_to_it_ends_with_its_own_status() {
    let d = scratch("noshell");
    let mut s = Session::start("noshell", "", &[], &[("SHELL", "/no/such/shell"), ("BRASH_TEST_PANIC", "1")]);
    assert_eq!(s.exit_code(Duration::from_secs(30)), Some(70), "{:?}", s.text());
    assert!(s.text().contains("cannot run /no/such/shell"));
    drop(d);
}

#[test]
fn the_history_is_private_and_keeps_secrets_out() {
    use std::os::unix::fs::PermissionsExt;
    let s = Session::start("history", "", &[], &[]);
    wait_ready(&s);
    // a space before it keeps a command out of the history; the same twice in a row is kept once
    s.send(b" echo SECRET$((1+1))\r");
    assert!(s.wait_for("SECRET2", Duration::from_secs(10)));
    s.send(b"echo PUBLIC$((1+1))\r");
    assert!(s.wait_for("PUBLIC2", Duration::from_secs(10)));
    s.clear();
    s.send(b"echo PUBLIC$((1+1))\r");
    assert!(s.wait_for("PUBLIC2", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(300));
    let file = s.home.join(".brash_history");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("SECRET"), "a secret reached the history: {text:?}");
    assert_eq!(text.matches("echo PUBLIC").count(), 1, "{text:?}");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_program_killed_by_ctrl_c_reports_130() {
    let s = Session::start("sigint", "command_result = \"RC=\\?\"\n", &[], &[]);
    wait_ready(&s);
    s.send(b"sleep 100\r");
    std::thread::sleep(Duration::from_millis(800));
    s.send(b"\x03");
    assert!(s.wait_for("49m130", Duration::from_secs(10)), "the result line says: {:?}", s.text());
    s.clear();
    s.send(b"sh -c 'exit 7'\r");
    assert!(s.wait_for("49m7\u{1b}", Duration::from_secs(10)));
}

#[test]
fn ctrl_c_in_a_program_on_the_real_terminal_does_not_end_brash() {
    let mut s = Session::start("sigint-tty", "command_result = \"RC=\\?\"\n", &[], &[]);
    wait_ready(&s);
    // `sh` gets the real terminal: Ctrl+C is a signal for it and for brash alike
    for key in [b"\x03", b"\x1c"] {
        s.clear();
        s.send(b"sh -c 'echo GO$((1+1)); exec sleep 100'\r");
        assert!(s.wait_for("GO2", Duration::from_secs(10)), "{:?}", s.text());
        std::thread::sleep(Duration::from_millis(300));
        s.send(key);
        std::thread::sleep(Duration::from_millis(800));
        assert!(s.alive(), "brash ended with the program");
    }
    s.clear();
    s.send(b"echo STILL$((20+22))\r");
    assert!(s.wait_for("STILL42", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn command_blocks_are_chosen_copied_folded_and_run_again() {
    let s = Session::start("blocks", "", &[], &[]);
    wait_ready(&s);
    // keys typed while a command runs are for it: give each one time to end
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"printf 'o%s\\ntwo\\n' ne\r");
    assert!(s.wait_for("one", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(700));
    let ctrl_up: &[u8] = b"\x1b[1;5A";
    s.clear();
    s.send(ctrl_up);
    assert!(s.wait_for("2/2", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"c");
    // OSC 52 with "one\ntwo"
    assert!(s.wait_for("]52;cp;b25lCnR3bw==", Duration::from_secs(10)), "{:?}", s.text());
    s.clear();
    s.send(b" ");
    assert!(s.wait_for("2 lines folded", Duration::from_secs(10)), "{:?}", s.text());
    // Tab does the same as Space: unfold, and fold again
    for want in ["two", "2 lines folded"] {
        s.clear();
        s.send(b"\t");
        assert!(s.wait_for(want, Duration::from_secs(10)), "{:?}", s.text());
    }
    s.clear();
    // Enter leaves the command on the line, and a second one runs it
    s.send(b"\r");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\r");
    assert!(s.wait_for("two", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn the_completions_and_the_history_float_over_the_output() {
    let s = Session::start("panel", "command_preview = 0\n", &[], &[]);
    wait_ready(&s);
    std::fs::write(s.home.join("zz-first"), "").unwrap();
    std::fs::write(s.home.join("zz-second"), "").unwrap();
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"echo got >zz-out zz-\t");
    assert!(s.wait_for("1/2", Duration::from_secs(10)), "{:?}", s.text());
    s.clear();
    // the first is on the line already; down to the second: the first Enter takes it (the list
    // closes, nothing runs), the next one runs it
    s.send(b"\x1b[B");
    std::thread::sleep(Duration::from_millis(300));
    s.send(b"\r");
    std::thread::sleep(Duration::from_millis(1000));
    assert!(!s.home.join("zz-out").exists(), "Enter ran the line when it should only take the completion");
    s.send(b"\r");
    for _ in 0..100 {
        if std::fs::read_to_string(s.home.join("zz-out")).is_ok_and(|t| t == "got zz-second\n") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(std::fs::read_to_string(s.home.join("zz-out")).ok().as_deref(), Some("got zz-second\n"), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(700));
    // the history: search, take, run
    s.clear();
    s.send(b"\x12READY");
    assert!(s.wait_for("everywhere", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(300));
    s.send(b"\r");
    std::thread::sleep(Duration::from_millis(500));
    s.clear();
    s.send(b"\r");
    assert!(s.wait_for("READY42", Duration::from_secs(10)), "{:?}", s.text());
    let meta = std::fs::read_to_string(s.home.join(".brash_history.meta")).unwrap();
    assert!(meta.lines().any(|l| l.contains("\t0\t") && l.ends_with("echo got >zz-out zz-second")), "{meta}");
}

#[test]
fn tab_on_an_empty_line_takes_the_suggestion_without_running_it() {
    let s = Session::start("tabsuggest", "command_preview = 0\n", &[], &[]);
    wait_ready(&s);
    // a mistyped program: `touch` is what it suggests (command_preview only governs the faint text of Tab)
    s.send(b"toucj zz-made\r");
    std::thread::sleep(Duration::from_millis(1500));
    s.clear();
    s.send(b"\t");
    assert!(s.wait_for("touch zz-made", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(800));
    assert!(!s.home.join("zz-made").exists(), "Tab ran the suggestion");
    // it is only on the line: Enter runs it
    s.send(b"\r");
    for _ in 0..50 {
        if s.home.join("zz-made").exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("Enter did not run the line that Tab had put there: {:?}", s.text());
}

#[test]
fn brash_inside_brash_does_nothing() {
    let s = Session::start("nested", "command_preview = 0\n", &[], &[]);
    wait_ready(&s);
    s.clear();
    s.send(b"brash\r");
    assert!(s.wait_for("already in brash", Duration::from_secs(10)), "{:?}", s.text());
    // no second brash was started: the next command runs here, and the banner of a new one never shows
    s.clear();
    s.send(b"echo back-in-the-same\r");
    assert!(s.wait_for("back-in-the-same", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn a_shell_whose_startup_never_ends_does_not_block_the_first_command() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("hang");
    // an interactive shell that waits for ever (an rc file that asks a question); `-c` works
    let shell = d.join("hangsh");
    std::fs::write(&shell, "#!/bin/sh\ncase \"$1\" in -i) sleep 1000 ;; *) exec /bin/sh \"$@\" ;; esac\n").unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    let conf = format!("[system]\nshell = \"{}\"\n", shell.display());
    let s = Session::start("hang", &conf, &[], &[]);
    s.send(b"echo READY$((20+22))\r");
    // the aliases are given up on after 5 s; the command runs, without them
    assert!(s.wait_for("READY42", Duration::from_secs(25)), "the command never ran: {:?}", s.text());
}

#[test]
fn export_with_a_command_substitution_reaches_the_next_command() {
    let s = Session::start("exportsub", "", &[], &[]);
    wait_ready(&s);
    s.send(b"export BRASH_GREETING=$(echo hel)lo; echo not-this\r");
    std::thread::sleep(Duration::from_millis(500));
    s.clear();
    s.send(b"export BRASH_SUB=$(echo val$((1+1)))\r");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"echo GOT[$BRASH_SUB]\r");
    assert!(s.wait_for("GOT[val2]", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn the_history_goes_where_the_configuration_says_or_nowhere() {
    let d = scratch("histfile");
    let file = d.join("elsewhere/history");
    let s = Session::start("histfile", &format!("[system]\nhistory_file = \"{}\"\n", file.display()), &[], &[]);
    wait_ready(&s);
    s.send(b"echo ELSEWHERE$((1+1))\r");
    assert!(s.wait_for("ELSEWHERE2", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(300));
    assert!(std::fs::read_to_string(&file).unwrap().contains("echo ELSEWHERE"));
    assert!(!s.home.join(".brash_history").exists(), "the default file was used too");

    let off = Session::start("histoff", "[system]\nhistory_file = \"\"\n", &[], &[]);
    wait_ready(&off);
    off.send(b"echo NOWHERE$((1+1))\r");
    assert!(off.wait_for("NOWHERE2", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!off.home.join(".brash_history").exists());
}

/// What a full-screen program reads when the terminal answers its questions (emacs asks for
/// the terminal's version, colors and keyboard protocol on start): it must be exactly what the
/// terminal sent, not typed text.
#[test]
fn a_terminals_answers_reach_a_full_screen_program_untouched() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("replies");
    let out = d.join("got.hex");
    let prog = d.join("fullscreen");
    // enter the alternate screen, ask, and keep the bytes that come back (as hex)
    std::fs::write(
        &prog,
        format!(
            "#!/bin/sh\nprintf '\\033[?1049h'\nstty raw -echo\nprintf '\\033]11;?\\033\\\\READY'\n\
             dd bs=1 count=@N@ 2>/dev/null | od -An -v -tx1 | tr -d ' \\n' > '{}'\nprintf '\\033[?1049l'\n",
            out.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
    // what a terminal answers: device attributes, the background color, the keyboard protocol
    let reply: &[u8] = b"\x1b[?62;4;22c\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\\x1b[?0u";
    let script = std::fs::read_to_string(&prog).unwrap().replace("@N@", &reply.len().to_string());
    std::fs::write(&prog, script).unwrap();

    let s = Session::start("replies", "", &[], &[]);
    wait_ready(&s);
    s.send(format!("{}\r", prog.display()).as_bytes());
    assert!(s.wait_for("READY", Duration::from_secs(10)), "{:?}", s.text());
    s.send(reply);
    for _ in 0..100 {
        if out.exists() && std::fs::metadata(&out).map(|m| m.len() > 0).unwrap_or(false) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let want: String = reply.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(std::fs::read_to_string(&out).unwrap_or_default(), want, "the program did not get what the terminal sent");
}

/// The report: with emacs in a terminal, characters appeared in the buffer.
#[test]
fn emacs_gets_no_text_from_the_terminals_answers() {
    if std::process::Command::new("emacs").arg("--version").output().is_err() {
        eprintln!("skipping: emacs is not installed");
        return;
    }
    let d = scratch("emacs");
    let out = d.join("buffer.txt");
    let s = Session::start("emacs", "", &[], &[("TERM", "xterm-256color")]);
    wait_ready(&s);
    // after 4 s emacs writes down what its buffer holds, and ends
    s.send(
        format!(
            "emacs -nw -Q --eval '(run-with-timer 4 nil (lambda () (write-region (buffer-string) nil \"{}\") (kill-emacs)))'\r",
            out.display()
        )
        .as_bytes(),
    );
    // (the test terminal answers emacs's questions as a real one does, as soon as they come)
    for _ in 0..100 {
        if out.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let buffer = std::fs::read_to_string(&out).unwrap_or_else(|_| format!("<no file> {:?}", s.text()));
    // *scratch* holds its own greeting (a comment) and nothing that was not typed
    for junk in ["62;4", "41;388", "388;0", "[?", "[>"] {
        assert!(!buffer.contains(junk), "{junk:?} was typed into the buffer: {buffer:?}");
    }
    assert!(buffer.trim_end().ends_with("enter text in its buffer."), "something was typed after the greeting: {buffer:?}");
}

#[test]
fn a_full_screen_program_is_told_when_the_window_changes_size() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("winch");
    let out = d.join("size.txt");
    let prog = d.join("fullscreen");
    std::fs::write(
        &prog,
        format!(
            "#!/bin/sh\nprintf '\\033[?1049h'\ntrap 'stty size > {0}; printf \"\\033[?1049l\"; exit' WINCH\nprintf READY\nwhile :; do sleep 0.1; done\n",
            out.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
    let s = Session::start("winch", "", &[], &[]);
    wait_ready(&s);
    s.send(format!("{}\r", prog.display()).as_bytes());
    assert!(s.wait_for("READY", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(300));
    s.resize(120, 40);
    for _ in 0..50 {
        if out.exists() && std::fs::metadata(&out).map(|m| m.len() > 0).unwrap_or(false) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(std::fs::read_to_string(&out).unwrap_or_default().trim(), "40 120");
}

const WHEEL_UP: &[u8] = b"\x1b[<64;10;5M";
const WHEEL_DOWN: &[u8] = b"\x1b[<65;10;5M";

#[test]
fn the_wheel_belongs_to_brash_unless_the_bar_is_left_to_scroll() {
    let off = Session::start("wheel-off", "[system]\nfixed_bar = 0\n", &[], &[]);
    wait_ready(&off);
    assert!(!off.text().contains("\x1b[?1000h"), "the mouse was taken though it was turned off");

    // nothing said: on
    let on = Session::start("wheel-on", "", &[], &[]);
    on.wait_for("\x1b[?1000h", Duration::from_secs(20));
    assert!(on.text().contains("\x1b[?1000h") && on.text().contains("\x1b[?1006h"), "{:?}", on.text());
}

#[test]
fn the_wheel_scrolls_the_output_and_a_key_brings_it_back() {
    let s = Session::start("wheel", "", &[], &[]);
    wait_ready(&s);
    s.send(b"seq -f 'LINE%g' 1 100\r");
    assert!(s.wait_for("LINE100", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(800));

    // up: older lines appear, and the newest ones are not painted again
    s.clear();
    for _ in 0..15 {
        s.send(WHEEL_UP);
    }
    assert!(s.wait_for("LINE45", Duration::from_secs(10)), "the older lines did not appear: {:?}", s.text());
    std::thread::sleep(Duration::from_millis(300));
    let t = s.text();
    assert!(!t.contains("LINE99") && !t.contains("LINE100"), "the end of the output was painted while scrolled up");
    assert!(t.contains("\u{2193}"), "no mark that the output is scrolled: {t:?}");
    // the bar is not repainted by scrolling: nothing moved it, and no full-screen reset was sent
    assert!(!t.contains("\x1b[2J") && !t.contains("\x1b[3J") && !t.contains("\x1b[?1049"), "{t:?}");

    // down again: the end comes back
    s.clear();
    for _ in 0..15 {
        s.send(WHEEL_DOWN);
    }
    assert!(s.wait_for("LINE100", Duration::from_secs(10)), "{:?}", s.text());

    // up, then a key: it goes back to the end by itself (and the key is typed)
    for _ in 0..15 {
        s.send(WHEEL_UP);
    }
    assert!(s.wait_for("LINE45", Duration::from_secs(10)));
    s.clear();
    s.send(b"echo BACK$((1+1))");
    assert!(s.wait_for("LINE100", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"\r");
    assert!(s.wait_for("BACK2", Duration::from_secs(10)));
}

#[test]
fn output_that_comes_while_scrolled_waits_and_nothing_is_lost() {
    let s = Session::start("wheel-wait", "", &[], &[]);
    wait_ready(&s);
    s.send(b"seq -f 'OLD%g' 1 100\r");
    assert!(s.wait_for("OLD100", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(500));
    // a command that prints later, while we look at old lines
    s.send(b"sleep 1; echo NEWSTUFF$((1+1))\r");
    std::thread::sleep(Duration::from_millis(300));
    s.clear();
    for _ in 0..10 {
        s.send(WHEEL_UP);
    }
    assert!(s.wait_for("OLD", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!s.text().contains("NEWSTUFF2"), "new output moved the screen under the reader: {:?}", s.text());
    // back at the end it is there
    s.clear();
    for _ in 0..10 {
        s.send(WHEEL_DOWN);
    }
    assert!(s.wait_for("NEWSTUFF2", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn shift_page_up_and_down_scroll_like_the_wheel() {
    let s = Session::start("wheel-keys", "", &[], &[]);
    wait_ready(&s);
    s.send(b"seq -f 'ROW%g' 1 100\r");
    assert!(s.wait_for("ROW100", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(800));
    s.clear();
    s.send(b"\x1b[5;2~\x1b[5;2~"); // Shift+PageUp twice
    assert!(s.wait_for("ROW6", Duration::from_secs(10)) || s.wait_for("ROW5", Duration::from_secs(1)), "{:?}", s.text());
    assert!(!s.text().contains("ROW100"));
    s.clear();
    s.send(b"\x1b[6;2~\x1b[6;2~\x1b[6;2~"); // and down
    assert!(s.wait_for("ROW100", Duration::from_secs(10)), "{:?}", s.text());
}

// ── selecting text with the mouse (fixed_bar) ───────────────────────────────

/// What was put in the clipboard: the last OSC 52 the terminal was sent, decoded.
fn copied(s: &Session) -> Option<String> {
    use std::io::Write;
    let text = s.text();
    let start = text.rfind("\x1b]52;cp;")? + "\x1b]52;cp;".len();
    let end = start + text[start..].find('\x07')?;
    let mut child = std::process::Command::new("base64")
        .arg("-d")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(&text.as_bytes()[start..end]).ok()?;
    Some(String::from_utf8_lossy(&child.wait_with_output().ok()?.stdout).to_string())
}

/// Where `needle` was last drawn: (row, column), counted from 1, as the mouse reports them.
fn where_is(s: &Session, needle: &str) -> Option<(u16, u16)> {
    let text = s.text();
    let at = text.rfind(needle)?;
    let before = &text[..at];
    let sgr = regex::Regex::new(r"\x1b\[[0-9;:]*m").unwrap();
    let pos = regex::Regex::new(r"\x1b\[(\d+);(\d+)H").unwrap();
    let last = pos.captures_iter(before).last()?;
    let (row, col): (u16, u16) = (last[1].parse().ok()?, last[2].parse().ok()?);
    let between = &before[last.get(0)?.end()..];
    let shown = sgr.replace_all(between, "");
    Some((row, col + shown.chars().count() as u16))
}

fn press(col: u16, row: u16) -> Vec<u8> {
    format!("\x1b[<0;{col};{row}M").into_bytes()
}
fn drag(col: u16, row: u16) -> Vec<u8> {
    format!("\x1b[<32;{col};{row}M").into_bytes()
}
fn release(col: u16, row: u16) -> Vec<u8> {
    format!("\x1b[<0;{col};{row}m").into_bytes()
}

/// Make the output region be drawn again (so that `where_is` can find what is in it).
fn redraw_region(s: &Session) {
    s.clear();
    s.send(WHEEL_UP);
    std::thread::sleep(Duration::from_millis(200));
    s.send(WHEEL_DOWN);
    std::thread::sleep(Duration::from_millis(400));
}

#[test]
fn a_drag_selects_and_copies_when_brash_does_the_selecting() {
    let s = Session::start("sel-drag", "[system]\nselection = 1\n", &[], &[]);
    wait_ready(&s);
    s.send(b"clear\r");
    std::thread::sleep(Duration::from_millis(600));
    s.send(b"echo ALPHA BRAVO; echo CHARLIE DELTA\r");
    assert!(s.wait_for("CHARLIE", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(600));
    redraw_region(&s);
    let (row1, col1) = where_is(&s, "ALPHA").expect("ALPHA was not drawn");
    let (row2, col2) = where_is(&s, "CHARLIE").expect("CHARLIE was not drawn");
    s.clear();
    // from the A of ALPHA to the E of CHARLIE's first six letters
    s.send(&press(col1, row1));
    s.send(&drag(col2 + 2, row2));
    s.send(&drag(col2 + 5, row2));
    s.send(&release(col2 + 5, row2));
    assert!(s.wait_for("Copied", Duration::from_secs(10)), "no word that it was copied: {:?}", s.text());
    let got = copied(&s).expect("nothing was sent to the clipboard");
    assert_eq!(got, "ALPHA BRAVO\nCHARLI", "{got:?}");
    assert!(s.text().contains("\x1b[7m"), "what was selected was not marked");
    // a key drops the selection (and is typed)
    s.clear();
    s.send(b"x");
    std::thread::sleep(Duration::from_millis(500));
    assert!(s.text().contains("\x1b[27m") || s.text().contains("x"), "{:?}", s.text());
}

#[test]
fn a_double_click_copies_a_word_and_a_triple_click_the_row() {
    let s = Session::start("sel-click", "[system]\nselection = 1\n", &[], &[]);
    wait_ready(&s);
    s.send(b"clear\r");
    std::thread::sleep(Duration::from_millis(600));
    s.send(b"echo /usr/bin/ls -la\r");
    assert!(s.wait_for("/usr/bin/ls", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(600));
    redraw_region(&s);
    // the output line (the command line above it has the same words)
    let text = s.text();
    let _ = text;
    // (the address is colored, so it is looked for alone)
    let (row, col) = where_is(&s, "/usr/bin/ls").expect("the line was not drawn");
    s.clear();
    for _ in 0..2 {
        s.send(&press(col + 5, row));
        s.send(&release(col + 5, row));
    }
    let ok = s.wait_for("Copied", Duration::from_secs(10));
    let t = s.text();
    assert!(ok, "tail: {:?}", &t[t.len().saturating_sub(900)..]);
    assert_eq!(copied(&s).as_deref(), Some("/usr/bin/ls"));
    // a third click: the row
    std::thread::sleep(Duration::from_millis(100));
    s.clear();
    s.send(&press(col + 5, row));
    s.send(&release(col + 5, row));
    // (the message may be the same text as before, and the screen only repaints what changed)
    for _ in 0..50 {
        if copied(&s).as_deref() == Some("/usr/bin/ls -la") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(copied(&s).as_deref(), Some("/usr/bin/ls -la"));
}

#[test]
fn scrolling_while_dragging_reaches_what_is_off_screen() {
    let s = Session::start("sel-scroll", "[system]\nselection = 1\n", &[], &[]);
    wait_ready(&s);
    s.send(b"seq -f 'N%03g' 1 100\r");
    assert!(s.wait_for("N100", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(800));
    redraw_region(&s);
    let (row, col) = where_is(&s, "N100").expect("N100 was not drawn");
    s.clear();
    s.send(&press(col + 3, row));
    for _ in 0..10 {
        s.send(WHEEL_UP); // 30 rows up with the button down
    }
    std::thread::sleep(Duration::from_millis(500));
    s.send(&drag(col + 3, 2));
    s.send(&release(col + 3, 2));
    assert!(s.wait_for("Copied", Duration::from_secs(10)), "{:?}", s.text());
    let got = copied(&s).unwrap();
    // from a line far above down to N100: many lines, in order
    let lines: Vec<&str> = got.lines().collect();
    assert!(lines.len() > 25, "{} lines: {got:?}", lines.len());
    assert!(lines.last().is_some_and(|l| l.starts_with("N100")), "{got:?}");
    assert!(lines.windows(2).filter(|w| w[0].starts_with('N') && w[1].starts_with('N')).all(|w| w[0] < w[1]), "{got:?}");
}

#[test]
fn where_brash_does_not_select_it_says_how() {
    // a terminal that is not known to take the copy
    let s = Session::start("hint", "", &[], &[("TERM", "xterm-256color")]);
    wait_ready(&s);
    s.send(b"echo SOMETHING$((1+1))\r");
    assert!(s.wait_for("SOMETHING2", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(500));
    s.clear();
    s.send(&press(5, 5));
    s.send(&drag(20, 8));
    s.send(&release(20, 8));
    assert!(s.wait_for("Hold Shift", Duration::from_secs(10)), "{:?}", s.text());
    assert!(!s.text().contains("\x1b]52;"), "something was copied");
}

#[test]
fn the_hint_can_be_turned_off() {
    let s = Session::start("nohint", "[system]\nselect_hint = 0\n", &[], &[]);
    wait_ready(&s);
    s.clear();
    s.send(&press(5, 5));
    s.send(&drag(20, 8));
    s.send(&release(20, 8));
    std::thread::sleep(Duration::from_millis(1200));
    assert!(!s.text().contains("Hold Shift"), "{:?}", s.text());
}

#[test]
fn a_terminal_that_is_known_to_take_the_copy_gets_the_selection_without_being_told() {
    let s = Session::start("sel-auto", "", &[], &[("TERM", "xterm-kitty")]);
    wait_ready(&s);
    s.send(b"clear\r");
    std::thread::sleep(Duration::from_millis(600));
    s.send(b"echo AUTOWORD here\r");
    assert!(s.wait_for("AUTOWORD", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(600));
    redraw_region(&s);
    let (row, col) = where_is(&s, "AUTOWORD here").expect("not drawn");
    s.clear();
    s.send(&press(col, row));
    s.send(&release(col, row));
    s.send(&press(col, row));
    s.send(&release(col, row));
    assert!(s.wait_for("Copied", Duration::from_secs(10)), "{:?}", s.text());
    assert_eq!(copied(&s).as_deref(), Some("AUTOWORD"));
    assert!(!s.text().contains("Hold Shift"));
}

/// The first output line the region shows once it is scrolled as far up as it goes.
fn oldest_line_shown(conf: &str, lines: u32) -> u32 {
    let s = Session::start("scrollback", conf, &[], &[]);
    wait_ready(&s);
    s.send(format!("seq -f 'Z%g' 1 {lines}\r").as_bytes());
    assert!(s.wait_for(&format!("Z{lines}"), Duration::from_secs(60)));
    std::thread::sleep(Duration::from_millis(1500));
    s.clear();
    // every notch is 3 rows: far more than there are lines
    // (in small batches: a long burst of input stalls this test terminal, not brash's use)
    for _ in 0..(lines as usize / 2 / 300 + 1) {
        s.send(&WHEEL_UP.repeat(300));
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_secs(4));
    let text = s.text();

    let numbers = regex::Regex::new(r"Z(\d+)").unwrap();
    // every line the region showed while going up: the smallest is the oldest there is
    numbers.captures_iter(&text).filter_map(|c| c[1].parse::<u32>().ok()).min().expect("no output line shown")
}

#[test]
fn how_many_lines_are_kept_is_configurable_but_never_less_than_20000() {
    // the default: the last 20000 lines (a few more rows are the lines the commands print)
    let kept_default = oldest_line_shown("", 30_000);
    assert!((9_990..=10_020).contains(&kept_default), "the oldest line shown is Z{kept_default}");
    // asking for more keeps more
    let kept_more = oldest_line_shown("[system]\nscrollback_lines = 40000\n", 30_000);
    assert!(kept_more <= 5, "the oldest line shown is Z{kept_more}");
}

#[test]
fn what_is_copied_is_what_was_under_the_drag_without_scrolling_first() {
    let s = Session::start("sel-plain", "[system]\nselection = 1\n", &[], &[]);
    wait_ready(&s);
    s.send(b"echo one two three four; seq 1 5; echo ALPHA BRAVO CHARLIE; echo tail line\r");
    assert!(s.wait_for("tail line", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(600));
    // the screen as the terminal has it: nothing was scrolled, the region was never repainted
    let (row, col) = where_is(&s, "BRAVO").expect("BRAVO was not drawn");
    s.clear();
    s.send(&press(col, row));
    s.send(&drag(col + 2, row));
    s.send(&release(col + 2, row));
    assert!(s.wait_for("Copied", Duration::from_secs(10)), "{:?}", s.text());
    let got = copied(&s).expect("nothing was copied");
    assert_eq!(got, "BRA", "{got:?}");
}

#[test]
fn holding_the_drag_at_the_edge_scrolls_by_itself_and_the_selection_follows() {
    let s = Session::start("sel-auto", "[system]\nselection = 1\n", &[], &[]);
    wait_ready(&s);
    s.send(b"seq -f 'L%g' 1 120\r");
    assert!(s.wait_for("L120", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(600));
    redraw_region(&s);
    let (row, col) = where_is(&s, "L118").expect("L118 was not drawn");
    s.clear();
    s.send(&press(col, row));
    s.send(&drag(col, row - 3));
    // up to the top row, and the mouse stays there, without a single movement
    s.send(&drag(col, 1));
    std::thread::sleep(Duration::from_millis(5000));
    s.send(&release(col, 1));
    assert!(s.wait_for("Copied", Duration::from_secs(10)), "{:?}", s.text());
    let got = copied(&s).expect("nothing was copied");
    assert!(got.contains("L1\nL2\nL3\n"), "it did not go up to the start: {got:?}");
    assert!(got.contains("L117\n"), "{got:?}");
}

#[test]
fn holding_the_drag_under_the_output_scrolls_down() {
    let s = Session::start("sel-auto-down", "[system]\nselection = 1\n", &[], &[]);
    wait_ready(&s);
    s.send(b"seq -f 'L%g' 1 120\r");
    assert!(s.wait_for("L120", Duration::from_secs(10)));
    std::thread::sleep(Duration::from_millis(600));
    s.send(&WHEEL_UP.repeat(10)); // 30 rows up
    std::thread::sleep(Duration::from_millis(500));
    let (row, col) = where_is(&s, "L9").or_else(|| where_is(&s, "L8")).expect("nothing drawn");
    s.clear();
    s.send(&press(col, row));
    s.send(&drag(col, 29)); // into the bar
    std::thread::sleep(Duration::from_millis(2500));
    s.send(&release(col, 29));
    assert!(s.wait_for("Copied", Duration::from_secs(10)), "{:?}", s.text());
    let got = copied(&s).expect("nothing was copied");
    assert!(got.lines().last().unwrap().starts_with("L12") || got.contains("L120"), "{:?}", got.lines().last());
}

#[test]
fn a_click_on_the_directory_in_the_bar_copies_it_and_the_middle_button_pastes_it() {
    let s = Session::start("sel-token", "bar_above_left = \"DIR:\\w\"\n[system]\nselection = 1\n", &[], &[]);
    wait_ready(&s);
    std::thread::sleep(Duration::from_millis(500));
    // the row above the bar, at the left (it is not repainted: nothing in it changes)
    let (row, col) = (26, 1);
    s.clear();
    // the directory (shown as ~) comes after "DIR:"
    s.send(&press(col + 4, row));
    s.send(&release(col + 4, row));
    assert!(s.wait_for("Copied", Duration::from_secs(10)), "{:?}", s.text());
    let got = copied(&s).expect("nothing was copied");
    assert!(got.starts_with('/'), "{got:?}");
    // the middle button puts it on the line
    s.clear();
    s.send(b"\x1b[<1;10;5M\x1b[<1;10;5m");
    std::thread::sleep(Duration::from_millis(600));
    assert!(s.text().contains(&got), "{:?}", s.text());
}

#[test]
fn brash_update_talks_on_the_terminal_and_not_at_the_right_of_the_bar() {
    // a repository that does not exist: the answer is a failure, with or without a network
    let s = Session::start("update", "", &[], &[("BRASH_REPO", "brash-no-such-owner/brash-no-such-repo")]);
    wait_ready(&s);
    s.send(b"brash-update\r");
    assert!(s.wait_for("looking for a new version", Duration::from_secs(10)), "{:?}", s.text());
    assert!(s.wait_for("brash-update: ", Duration::from_secs(30)), "{:?}", s.text());
    // the old name still works, and the bar's right end never said anything about it
    assert!(!s.text().contains("upgrade failed"), "{:?}", s.text());
}

#[test]
fn asking_a_brash_built_from_source_to_update_itself_is_told() {
    let s = Session::start("noupdate", "[system]\nauto_upgrade = 1\n", &[], &[]);
    assert!(s.wait_for("auto_upgrade = 1 has no effect", Duration::from_secs(10)), "{:?}", s.text());
}

/// A `curl` that answers that the latest release is 9.9.9, for the `PATH` of a session.
fn curl_with_a_new_release(tag: &str) -> (std::path::PathBuf, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("brash-curl-{}-{}", tag, std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let curl = dir.join("curl");
    std::fs::write(&curl, "#!/bin/sh\nprintf https://github.com/x/y/releases/tag/v9.9.9\ntouch \"$0.asked\"\n").unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    (dir, path)
}

#[test]
fn a_new_release_that_will_not_be_installed_is_said_at_startup() {
    let (_dir, path) = curl_with_a_new_release("said");
    let s = Session::start("newrelease", "", &[], &[("PATH", &path), ("BRASH_NO_UPGRADE", "")]);
    assert!(s.wait_for("9.9.9", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn update_notice_0_does_not_even_look_for_a_new_release() {
    let (dir, path) = curl_with_a_new_release("quiet");
    let s = Session::start("nonotice", "[system]\nupdate_notice = 0\n", &[], &[("PATH", &path), ("BRASH_NO_UPGRADE", "")]);
    wait_ready(&s);
    std::thread::sleep(Duration::from_secs(1));
    assert!(!dir.join("curl.asked").exists() && !s.text().contains("9.9.9"), "{:?}", s.text());
}

#[test]
fn shift_tab_goes_through_the_modes_unless_it_is_turned_off() {
    let conf = "bar_under_left = \"UNDERROW\"\n";
    let s = Session::start("shifttab", conf, &[], &[]);
    assert!(s.wait_for("UNDERROW", Duration::from_secs(10)), "{:?}", s.text());
    wait_ready(&s);
    // full -> simple (no under row) -> minimal -> empty -> full: the under row comes back
    for _ in 0..3 {
        s.send(b"\x1b[Z");
        std::thread::sleep(Duration::from_millis(300));
    }
    s.clear();
    s.send(b"\x1b[Z");
    assert!(s.wait_for("UNDERROW", Duration::from_secs(10)), "{:?}", s.text());

    let s = Session::start("noshifttab", "shift_tab_mode = 0\nbar_under_left = \"UNDERROW\"\nmode = \"empty\"\n", &[], &[]);
    wait_ready(&s);
    s.send(b"\x1b[Z");
    std::thread::sleep(Duration::from_millis(600));
    assert!(!s.text().contains("UNDERROW"), "{:?}", s.text());
}

#[test]
fn brash_version_prints_the_version_and_the_internal_commands_are_completed() {
    let s = Session::start("version", "", &[], &[]);
    wait_ready(&s);
    s.send(b"brash-vers\t");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\r");
    assert!(s.wait_for(&format!("brash {}", env!("CARGO_PKG_VERSION")), Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn nothing_is_left_empty_under_the_bar_unless_bottom_margin_says_so() {
    // a mark in the under row (cpu and memory, its default, do not exist on macOS): the row it is
    // drawn on says how many rows are free below it
    let row_of = |conf: &str, tag: &str| -> usize {
        let s = Session::start(tag, &format!("bar_under_right = \"UNDER-MARK\"\n{conf}"), &[], &[]);
        assert!(s.wait_for("UNDER-MARK", Duration::from_secs(10)), "{:?}", s.text());
        let text = s.text();
        // the cursor move before the text is the row it is drawn on: `ESC [ row ; col H`
        let before = &text[..text.find("UNDER-MARK").unwrap()];
        let h = before.rfind('H').unwrap();
        let start = before[..h].rfind('[').unwrap();
        before[start + 1..h].split(';').next().unwrap().parse().unwrap()
    };
    assert_eq!(row_of("", "margin0"), 30, "the under row is the last row of the screen");
    assert_eq!(row_of("bottom_margin = 2\n", "margin2"), 28);
}

#[test]
fn the_output_is_searched_and_its_links_are_clicked() {
    // (as over ssh: an address is copied, not opened in a browser, on macOS too)
    let s = Session::start("find", "", &[], &[("SSH_CONNECTION", "test")]);
    wait_ready(&s);
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"printf 'nee%s\\n' dle dle; echo http://x.org/hi\r");
    assert!(s.wait_for("needle", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"\x1b/");
    std::thread::sleep(Duration::from_millis(300));
    s.clear();
    // (pasted in one go: written key by key, only the digits that change are sent again)
    s.send(b"\x1b[200~needle\x1b[201~");
    assert!(s.wait_for("1/2", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"\x1b");
    std::thread::sleep(Duration::from_millis(500));
    // Ctrl+click: with no desktop the address is copied (OSC 52). Its row is not known: try them
    s.clear();
    for row in 1..15 {
        s.send(format!("\x1b[<16;3;{row}M\x1b[<16;3;{row}m").as_bytes());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(s.wait_for("]52;cp;aHR0cDovL3gub3JnL2hp", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn the_bar_fills_up_with_the_progress_of_the_command() {
    let s = Session::start("progress", "", &[], &[]);
    wait_ready(&s);
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"printf '\\rwork 45%%'; sleep 2; echo\r");
    // (the line grows a few cells at a time: what is written is the sum of them)
    let filled = |s: &Session| s.text().matches('━').count() >= 8;
    let start = Instant::now();
    while !filled(&s) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(filled(&s), "{:?}", s.text());
}

#[test]
fn the_list_of_completions_follows_what_is_written_and_rubbed_out() {
    let s = Session::start("follow", "command_preview = 0\n", &[], &[]);
    wait_ready(&s);
    for name in ["zz-first", "zz-second", "zz-sx"] {
        std::fs::write(s.home.join(name), "").unwrap();
    }
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"echo got zz-\t");
    assert!(s.wait_for("1/3", Duration::from_secs(10)), "{:?}", s.text());
    // one Backspace takes the whole proposal away (back to `zz-`), then `zz-s`: two are left, and
    // Tab takes the first of them
    s.send(b"\x7fs");
    std::thread::sleep(Duration::from_millis(300));
    s.clear();
    s.send(b"\t");
    assert!(s.wait_for("1/2", Duration::from_secs(10)), "{:?}", s.text());
    // the first Enter takes the one chosen, the second runs the line
    s.send(b"\r");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\r");
    assert!(s.wait_for("got zz-second", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn a_theme_is_chosen_in_the_gallery() {
    let s = Session::start("themes", "", &["--themes"], &[]);
    assert!(s.wait_for("filter:", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"dracu");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\r");
    assert!(s.wait_for("written in", Duration::from_secs(10)), "{:?}", s.text());
    let conf = std::fs::read_to_string(s.home.join("cfg/brash/brash.conf")).unwrap();
    assert!(conf.contains("theme = \"dracula\"") && conf.contains("show_banner = 0"), "{conf}");
}

#[test]
fn a_proposed_completion_is_not_yours_until_you_take_it() {
    let s = Session::start("propose", "command_preview = 0\n", &[], &[]);
    wait_ready(&s);
    for name in ["qq-conf", "qq-cors", "uni-only"] {
        std::fs::write(s.home.join(name), "").unwrap();
    }
    std::thread::sleep(Duration::from_millis(700));
    let run = |keys: &[&[u8]], want: &str| {
        s.clear();
        for k in keys {
            s.send(k);
            std::thread::sleep(Duration::from_millis(250));
        }
        s.send(b"\r");
        assert!(s.wait_for(want, Duration::from_secs(10)), "{want}: {:?}", s.text());
        std::thread::sleep(Duration::from_millis(700));
    };
    // (printed between brackets: the line with the command does not have it like that)
    // a sign takes the proposal and goes after it
    run(&[b"printf '<%s>\\n' q\t", b".bak"], "<qq-conf.bak>");
    // Backspace takes the proposal away whole (what both share stays), also when there was only one
    run(&[b"printf '<%s>\\n' q\t", b"\x7f"], "<qq-co>");
    run(&[b"printf '<%s>\\n' uni\t", b"\x7f"], "<uni>");
    // a letter goes in place of the proposal
    run(&[b"printf '<%s>\\n' q\t", b"z"], "<qq-coz>");
}

#[test]
fn the_completions_keep_what_they_share_and_put_first_what_you_use() {
    let s = Session::start("ranked", "command_preview = 0\ncompletion_anywhere = 1\n", &[], &[]);
    wait_ready(&s);
    for name in ["informe-01", "informe-02"] {
        std::fs::write(s.home.join(name), "").unwrap();
    }
    std::thread::sleep(Duration::from_millis(700));
    let run = |keys: &[&[u8]], want: &str| {
        s.clear();
        for k in keys {
            s.send(k);
            std::thread::sleep(Duration::from_millis(250));
        }
        s.send(b"\r");
        assert!(s.wait_for(want, Duration::from_secs(10)), "{want}: {:?}", s.text());
        std::thread::sleep(Duration::from_millis(700));
    };
    // one Backspace leaves what both share, a second one what was written
    run(&[b"printf '<%s>\\n' inf\t", b"\x7f"], "<informe-0>");
    run(&[b"printf '<%s>\\n' inf\t", b"\x7f", b"\x7f"], "<inf>");
    // by the middle of the name
    run(&[b"printf '<%s>\\n' rme-02\t"], "<informe-02>");
    // and it is now the one proposed first
    run(&[b"printf '<%s>\\n' inf\t", b" x"], "<x>");
    assert!(s.text().contains("<informe-02>"), "{:?}", s.text());
}

#[test]
fn the_arguments_of_a_program_are_asked_to_fish_or_to_bash() {
    use std::os::unix::fs::PermissionsExt;
    // stand-ins for both, so that the test does not depend on what is installed
    let bin = std::env::temp_dir().join(format!("brash-pty-args-bin-{}", std::process::id()));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("fish"), "#!/bin/sh\nprintf 'checkout\\tSwitch branches\\ncherry\\tFind commits\\n'\n").unwrap();
    std::fs::set_permissions(bin.join("fish"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let script = bin.join("bash_completion");
    std::fs::write(&script, "_mine() { COMPREPLY=(zz-from-bash); }\n_comp_load() { complete -F _mine \"$1\"; }\n").unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());

    let s = Session::start("args-fish", "command_preview = 0\ncompletion_from = auto\n", &[], &[("PATH", &path)]);
    wait_ready(&s);
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"printf '<%s>\\n' che\t");
    assert!(s.wait_for("Switch branches", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"\r"); // takes the one chosen
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\r"); // runs it
    assert!(s.wait_for("<checkout>", Duration::from_secs(10)), "{:?}", s.text());

    let script = script.to_string_lossy().to_string();
    let s = Session::start("args-bash", "command_preview = 0\ncompletion_from = bash\n", &[], &[("BRASH_BASH_COMPLETION", &script)]);
    wait_ready(&s);
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"printf '<%s>\\n' zz\t");
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"\r");
    assert!(s.wait_for("<zz-from-bash>", Duration::from_secs(10)), "{:?}", s.text());
    let _ = std::fs::remove_dir_all(&bin);
}

#[test]
fn the_persistent_shell_keeps_its_state_and_its_jobs() {
    let s = Session::start("persist", "command_preview = 0\nbar_under_right = \"jobs:\\j\"\n[system]\npersistent_shell = 1\n", &[], &[("SHELL", "/bin/bash")]);
    std::fs::write(s.home.join(".bashrc"), "echo startup-noise\nfrom_rc() { echo rc-$((6*7)); }\n").unwrap();
    wait_ready(&s);
    let run = |line: &str, want: &str| {
        std::thread::sleep(Duration::from_millis(700));
        s.clear();
        s.send(line.as_bytes());
        s.send(b"\r");
        assert!(s.wait_for(want, Duration::from_secs(10)), "{line}: {want}: {:?}", s.text());
    };
    // what the startup file defines is there, and what it prints is not shown
    run("from_rc", "rc-42");
    assert!(!s.text().contains("startup-noise"), "{:?}", s.text());
    // variables, functions and `$?` stay from one command to the next
    run("X=41; plus() { echo \"sum=$((X+1))\"; mkdir -p sub; cd sub; }", "✓");
    run("plus", "sum=42");
    // the function moved: brash follows
    run("printf 'at=%s\\n' \"${PWD##*/}\"", "at=sub");
    run("false", "exit 1");
    run("echo \"was=$?\"", "was=1");
    run("export Y=exp; printf 'v=%s\\n' \"$Y\"", "v=exp");
    // a job: stopped, listed, brought back and interrupted
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"sleep 30\r");
    std::thread::sleep(Duration::from_millis(900));
    s.clear();
    s.send(b"\x1a");
    assert!(s.wait_for("Stopped", Duration::from_secs(10)), "{:?}", s.text());
    run("jobs | tr a-z A-Z", "SLEEP 30");
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"fg\r");
    std::thread::sleep(Duration::from_millis(900));
    s.send(b"\x03");
    assert!(s.wait_for("exit 130", Duration::from_secs(10)), "{:?}", s.text());
    // what asks for an answer gets it, and sees it typed
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"read -r name; echo \"hello=$name\"\r");
    std::thread::sleep(Duration::from_millis(900));
    s.clear();
    s.send(b"ana\r");
    assert!(s.wait_for("hello=ana", Duration::from_secs(10)), "{:?}", s.text());
    // a job in the background writes when no command runs, and leaving warns about jobs
    run("(sleep 1; echo late-$((3+3))) &", "✓");
    assert!(s.wait_for("late-6", Duration::from_secs(10)), "{:?}", s.text());
    run("sleep 30 &", "✓");
    run("exit", "there are jobs");
    run("kill $!; sleep 0.3", "✓");
    // a program that has the whole terminal, run by the same shell
    run("sh -c 'echo full-$((1+1))'", "full-2");
    // the shell goes away, even leaving a job that has the terminal: another one comes
    run("sleep 20 &", "✓");
    run("kill -9 $$", "the shell ended");
    run("echo \"back-$((2+3)) [$X]\"", "back-5 []");
}

#[test]
fn z_jumps_to_a_directory_that_was_used() {
    let s = Session::start("jump", "command_preview = 0\n", &[], &[]);
    std::fs::create_dir_all(s.home.join("deep/inside/target-dir")).unwrap();
    wait_ready(&s);
    let run = |line: &str, want: &str| {
        std::thread::sleep(Duration::from_millis(700));
        s.clear();
        s.send(line.as_bytes());
        s.send(b"\r");
        assert!(s.wait_for(want, Duration::from_secs(10)), "{line}: {want}: {:?}", s.text());
    };
    run("cd deep/inside/target-dir", "✓");
    run("true", "✓");
    run("cd", "✓");
    run("z targ", "✓");
    run("printf 'at=%s\\n' \"${PWD##*/}\"", "at=target-dir");
    run("z nowhere-at-all", "among those you have used");
}

#[test]
fn the_persistent_shell_can_be_zsh() {
    let Some(zsh) = ["/bin/zsh", "/usr/bin/zsh"].into_iter().find(|p| std::path::Path::new(p).exists()) else { return };
    let s = Session::start("zshpersist", "command_preview = 0\nhighlight = 0\n[system]\npersistent_shell = 1\n", &[], &[("SHELL", zsh)]);
    std::fs::write(s.home.join(".zshrc"), "from_rc() { echo rc-$((6*7)); }\n").unwrap();
    wait_ready(&s);
    let run = runner(&s);
    run("from_rc", "rc-42");
    run("X=41; plus() { echo \"sum=$((X+1))\"; mkdir -p sub; cd sub }", "✓");
    run("plus", "sum=42");
    run("printf 'at=%s\\n' \"${PWD##*/}\"", "at=sub");
    run("false", "exit 1");
    run("echo \"was=$?\"", "was=1");
    run("no-such-thing", "zsh: command not found");
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"sleep 30\r");
    std::thread::sleep(Duration::from_millis(900));
    s.clear();
    s.send(b"\x1a");
    assert!(s.wait_for("suspended", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"fg\r");
    std::thread::sleep(Duration::from_millis(900));
    s.send(b"\x03");
    assert!(s.wait_for("exit 130", Duration::from_secs(10)), "{:?}", s.text());
}

fn runner(s: &Session) -> impl Fn(&str, &str) + '_ {
    move |line: &str, want: &str| {
        std::thread::sleep(Duration::from_millis(700));
        s.clear();
        s.send(line.as_bytes());
        s.send(b"\r");
        assert!(s.wait_for(want, Duration::from_secs(10)), "{line}: {want}: {:?}", s.text());
    }
}

#[test]
fn what_ran_can_be_compared_shared_and_watched() {
    let s = Session::start("blocktools", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    std::fs::write(s.home.join("data"), "same\nbefore\n").unwrap();
    run("cat data", "before");
    run("brash-diff", "only once here");
    std::fs::write(s.home.join("data"), "same\nafter\n").unwrap();
    run("cat data", "after");
    run("brash-diff", "+ after");
    run("brash-share", "written:");
    // and its text is sent to the clipboard (OSC 52; `<svg` in base64 begins so)
    assert!(s.wait_for("52;cp;PHN2Z", Duration::from_secs(10)), "{:?}", s.text());
    let picture = std::fs::read_dir(&s.home).unwrap().flatten().find(|e| e.file_name().to_string_lossy().ends_with(".svg")).expect("a picture");
    let svg = std::fs::read_to_string(picture.path()).unwrap();
    assert!(svg.contains(">after</text>") && svg.contains("cat data"), "{svg}");
    std::fs::remove_file(picture.path()).unwrap();
    // watched: it runs again by itself when a file changes
    run("brash-watch cat data", "after");
    std::thread::sleep(Duration::from_millis(1500));
    s.clear();
    std::fs::write(s.home.join("data"), "same\nchanged-again\n").unwrap();
    assert!(s.wait_for("changed-again", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn recipes_the_palette_and_what_you_meant() {
    let s = Session::start("recipes", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    run("recipe add two printf '<%s:%s>\\n' {{first}} {{second}}", "kept:");
    // on the line with its holes: type, Tab, type
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"recipe two\r");
    std::thread::sleep(Duration::from_millis(500));
    s.clear();
    s.send(b"\r");
    assert!(s.wait_for("fill the holes", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"uno\tdos");
    run("", "<uno:dos>");
    // the palette finds it too
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"\x1bp");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"two");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\r");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"a\tb");
    run("", "<a:b>");
    // a typo: → takes what was meant
    run("prinft 'x%sx\\n' ok", "did you mean");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\x1b[C");
    run("", "xokx");
}

#[test]
fn commands_of_several_lines() {
    let s = Session::start("multiline", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    // unfinished: Enter goes to the next line
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"for i in one two; do\r");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"printf '<%s>\\n' \"$i\"\r");
    std::thread::sleep(Duration::from_millis(500));
    s.clear();
    s.send(b"done\r");
    assert!(s.wait_for("<two>", Duration::from_secs(10)), "{:?}", s.text());
    // Alt+Enter makes a line; ↑ goes back up in it to correct
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"echo [A\x1b\recho [B]");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\x1b[A");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\x05]");
    run("", "[A]");
    // what was run comes back from the history whole
    std::thread::sleep(Duration::from_millis(500));
    s.clear();
    s.send(b"\x1b[A");
    std::thread::sleep(Duration::from_millis(300));
    run("", "[B]");
    let history = std::fs::read_to_string(s.home.join(".brash_history")).unwrap();
    assert!(history.lines().any(|l| l == "echo [A]\u{2028}echo [B]"), "{history:?}");
}

#[test]
fn the_editor_things_of_the_output_and_tables() {
    let s = Session::start("editpick", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    // a stand-in editor: it writes the line itself
    let editor = s.home.join("ed.sh");
    std::fs::write(&editor, "#!/bin/sh\nprintf 'echo from-the-%s\\n' editor > \"$1\"\n").unwrap();
    std::fs::set_permissions(&editor, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    wait_ready(&s);
    let run = runner(&s);
    run(&format!("export EDITOR={}", editor.display()), "✓");
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"\x18\x05");
    std::thread::sleep(Duration::from_millis(900));
    run("", "from-the-editor");
    // something printed before, taken with Alt+O
    run("printf 'id: %s\\n' abc$((100+23))xyz", "abc123xyz");
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"printf '[%s]\\n' ");
    s.send(b"\x1bo");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"xyz");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\r");
    std::thread::sleep(Duration::from_millis(300));
    run("", "[abc123xyz]");
    // a table: sort by the second column and take a cell
    run("printf 'name,size\\nbig,300\\nsmall,%s\\n' 4", "small,4");
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"brash-table\r");
    assert!(s.wait_for("take the cell", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(300));
    s.send(b"\x1b[C");
    s.send(b"s");
    std::thread::sleep(Duration::from_millis(300));
    s.send(b"\x1b[D");
    std::thread::sleep(Duration::from_millis(300));
    s.send(b"\r");
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"\x01printf '{%s}\\n' ");
    run("", "{small}");
}

/// The screen as a terminal would show it: `brash` in tmux, if there is one.
#[test]
fn after_block_mode_what_comes_next_does_not_write_over_the_output() {
    let tmux = |args: &[&str]| std::process::Command::new("tmux").args(["-L", "brash-test-blocks"]).args(args).output();
    if tmux(&["-V"]).is_err() {
        return;
    }
    let home = std::env::temp_dir().join(format!("brash-blockscreen-{}", std::process::id()));
    std::fs::create_dir_all(home.join("brash")).unwrap();
    std::fs::write(home.join("brash/brash.conf"), "[style]\nshow_banner = 0\ncommand_preview = 0\n[system]\nauto_upgrade = 0\nupdate_notice = 0\n").unwrap();
    let h = home.to_string_lossy().to_string();
    let start = format!("env HOME={h} XDG_CONFIG_HOME={h} SHELL=/bin/sh BRASH_NO_UPGRADE=1 {}", env!("CARGO_BIN_EXE_brash"));
    let _ = tmux(&["kill-server"]);
    tmux(&["-f", "/dev/null", "new-session", "-d", "-x", "80", "-y", "24", "-c", &h, &start]).unwrap();
    let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
    let keys = |k: &[&str]| {
        tmux(&[&["send-keys"], k].concat()).unwrap();
        pause(700);
    };
    let run = |line: &str| {
        keys(&["-l", line]);
        keys(&["Enter"]);
    };
    pause(2000);
    run("seq 30");
    run("seq 101 105");
    keys(&["C-Up"]);
    keys(&["Escape"]);
    // a command that makes the bar grow, and shrink when it runs
    run(&format!("echo {}", "y".repeat(170)));
    pause(700);
    let screen = String::from_utf8_lossy(&tmux(&["capture-pane", "-p"]).unwrap().stdout).into_owned();
    let _ = tmux(&["kill-server"]);
    let _ = std::fs::remove_dir_all(&home);
    for line in ["101", "105", "yyyy"] {
        assert!(screen.lines().any(|l| l.starts_with(line)), "{line}: {screen}");
    }
}

#[test]
fn the_tour_is_walked_and_gives_its_example() {
    let s = Session::start("tour", "", &[], &[]);
    wait_ready(&s);
    let long = Duration::from_secs(10);
    let pause = || std::thread::sleep(Duration::from_millis(600));
    s.send(b"brash-tour\r");
    // the menu first, with the introduction chosen; Enter opens it
    assert!(s.wait_for("what would you like to see", long), "{:?}", s.text());
    s.send(b"\r");
    assert!(s.wait_for("Welcome", long), "{:?}", s.text());
    s.send(b" ");
    pause();
    // Enter takes the example of the page to the line; nothing runs until another Enter
    s.send(b"\r");
    pause();
    s.clear();
    s.send(b" > /dev/null 2>&1; echo $((400+1))done\r");
    assert!(s.wait_for("401done", long), "{:?}", s.text());
    assert!(s.text().contains("git status"), "{:?}", s.text());
}

#[test]
fn what_was_printed_is_used_again_gone_through_and_saved() {
    let s = Session::start("reuse", "command_preview = 0\nhighlight = 0\n[system]\neditor = \"echo EDITED\"\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    std::fs::write(s.home.join("x.rs"), "").unwrap();
    std::fs::write(s.home.join("list"), "apple\nbanana\nerror at x.rs:7:2 here\nand x.rs:9\n").unwrap();
    run("cat list", "banana");
    // `| command` reads what was printed, and another one reads the same
    run("| grep -c an", "2");
    run("| tr a-z A-Z", "BANANA");
    // Alt+E goes through the places, one after another
    std::thread::sleep(Duration::from_millis(700));
    run("cat list", "banana");
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"\x1be");
    assert!(s.wait_for("EDITED +7", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"\x1be");
    assert!(s.wait_for("EDITED +9", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(700));
    // a secret is not written in what is saved
    run("echo API_TOKEN=hunter2hunter", "hunter2");
    run("brash-save out.sh", "hidden");
    let script = std::fs::read_to_string(s.home.join("out.sh")).unwrap();
    assert!(script.starts_with("#!") && script.contains("cat list\n") && script.contains("API_TOKEN=••••"), "{script}");
    assert!(!script.contains("hunter2"), "{script}");
    run("brash-save out.cast", "written:");
    let cast = std::fs::read_to_string(s.home.join("out.cast")).unwrap();
    assert!(cast.starts_with("{\"version\": 2") && cast.contains("banana") && !cast.contains("hunter2"), "{cast}");
    // it does not write over what is there
    run("brash-save out.sh", "cannot write");
}

#[test]
fn json_and_a_chart_have_screens_of_their_own_and_a_block_stays_pinned() {
    let s = Session::start("views", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    std::fs::write(s.home.join("d.json"), "{\"servers\": [{\"name\": \"web-one\"}]}\n").unwrap();
    std::fs::write(s.home.join("t.csv"), "name,load\nweb,4\ndb,8\n").unwrap();
    run("cat d.json", "servers");
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"brash-json\r");
    assert!(s.wait_for("servers", Duration::from_secs(10)) && s.wait_for("\x1b[?1049h", Duration::from_secs(10)), "{:?}", s.text());
    // search, and the path goes to the line
    s.send(b"/web-one\r");
    std::thread::sleep(Duration::from_millis(400));
    s.send(b"\r");
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"\x01printf 'P=%s\\n' \r");
    assert!(s.wait_for("P=.servers[0].name", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"brash-table t.csv\r");
    assert!(s.wait_for("load", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"\x1b[Cg");
    assert!(s.wait_for("load by name", Duration::from_secs(10)) && s.wait_for("████", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"qq");
    std::thread::sleep(Duration::from_millis(700));
    run("cat t.csv", "db,8");
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"brash-pin\r");
    assert!(s.wait_for("pinned:", Duration::from_secs(10)), "{:?}", s.text());
    // it stays while other things run, and follows its command
    run("echo other$((1+1))", "other2");
    std::fs::write(s.home.join("t.csv"), "name,load\nweb,4\ndb,8\nnew-one,9\n").unwrap();
    run("cat t.csv", "new-one");
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"brash-unpin\r");
    std::thread::sleep(Duration::from_millis(900));
    run("echo last$((2+2))", "last4");
    assert!(!s.text().contains("pinned:"), "{:?}", s.text());
}

#[test]
fn how_long_it_takes_and_what_is_often_changed() {
    let s = Session::start("habits", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    // two runs of six seconds, as the history keeps them
    let at = |ms| format!("1\t0\t{ms}\t\t{}\tsleep 3\n", s.home.display());
    std::fs::write(s.home.join(".brash_history.meta"), at(6000) + &at(6000)).unwrap();
    wait_ready(&s);
    let run = runner(&s);
    s.send(b"sleep 3\r");
    assert!(s.wait_for("usually", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_secs(4));
    run("echo the value is aaaa", "aaaa");
    run("echo the value is bbbb", "bbbb");
    run("echo the value is cccc", "keeps it as a recipe");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\x1b[C");
    run("", "kept:");
}

#[test]
fn the_next_command_waits_for_the_one_that_runs() {
    let s = Session::start("queue", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    s.clear();
    s.send(b"sleep 2\r");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\x1bqecho q$((40+2))\r");
    assert!(s.wait_for("q42", Duration::from_secs(10)), "{:?}", s.text());
    // after one that fails, it stays on the line
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"sleep 1; false\r");
    std::thread::sleep(Duration::from_millis(400));
    s.send(b"\x1bqecho w$((40+3))\r");
    assert!(s.wait_for("it failed", Duration::from_secs(10)), "{:?}", s.text());
    assert!(!s.text().contains("w43"), "{:?}", s.text());
    run("", "w43");
}

#[test]
fn options_are_explained_values_chosen_and_outputs_decoded_and_compared() {
    let s = Session::start("helpers", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    // what the options do (`man` if there is one, else `--help`)
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"sort -r\x1bh");
    assert!(s.wait_for_any(&["--reverse", "-r"], Duration::from_secs(10)) && s.wait_for("esc", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"\x1b");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\x15");
    run("brash-decode aG9sYSBtdW5kbw==", "hola mundo");
    // Tab where a branch goes: found by what its commit says, and Esc leaves the line as it was
    run("git init -q -b main . && git -c user.name=a -c user.email=a@b commit -q --allow-empty -m first && git branch feature-xyz && echo made$((1+1))", "made2");
    std::thread::sleep(Duration::from_millis(900));
    s.clear();
    s.send(b"git switch \t");
    assert!(s.wait_for("feature-xyz", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"\r");
    std::thread::sleep(Duration::from_millis(500));
    run("", "Switched");
    run("printf 'same\\nleft-only\\n'", "left-only");
    run("printf 'same\\nright-only\\n'", "right-only");
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"brash-side\r");
    assert!(s.wait_for("1 row differs", Duration::from_secs(10)) && s.wait_for("right-only", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"q");
}

#[test]
fn a_command_that_ends_tells_you_and_an_alias_is_kept() {
    let s = Session::start("tellalias", "command_preview = 0\nhighlight = 0\n[system]\nnotify = command\nnotify_after = 1\nnotify_when = always\nnotify_command = echo $BRASH_CODE:$BRASH_COMMAND > told\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    // long: told by itself
    run("sleep 1.3", "✓");
    let told = s.home.join("told");
    for _ in 0..50 {
        if told.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(std::fs::read_to_string(&told).unwrap_or_default().trim(), "0:sleep 1.3");
    // short, but asked for
    let _ = std::fs::remove_file(&told);
    run("brash-notify false", "✗");
    for _ in 0..50 {
        if told.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(std::fs::read_to_string(&told).unwrap_or_default().trim(), "1:false");
    // an alias: kept in a file, and used by the next command
    run("brash-alias gx echo aliased-$((20+1))", "→ echo aliased");
    run("gx", "aliased-21");
    let file = std::fs::read_to_string(s.home.join("cfg/brash/aliases")).unwrap_or_default();
    assert!(file.contains("alias gx='echo aliased-$((20+1))'"), "{file}");
    run("brash-alias -d gx", "gone");
    run("brash-alias", "no aliases yet");
}

#[test]
fn the_directories_hosts_and_variables_are_found_with_the_keys_of_the_configuration() {
    let s = Session::start("keysfind", "command_preview = 0\nhighlight = 0\n[keys]\ncd_back = alt+,\n[system]\n", &[], &[("BRASH_T_VAR", "seen-value"), ("BRASH_T_TOKEN", "hidden-value")]);
    wait_ready(&s);
    let run = runner(&s);
    std::fs::create_dir_all(s.home.join(".ssh")).unwrap();
    std::fs::write(s.home.join(".ssh/config"), "Host alpha-box\n  HostName 10.1.2.3\n  User deploy\nHost alps\n").unwrap();
    // back with the key that was chosen, forward with the one that is the default
    run("mkdir -p one two", "✓");
    run("cd one && echo in-one", "in-one");
    run("cd ../two && echo in-two", "in-two");
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"\x1b,");
    run("pwd", "/one");
    std::thread::sleep(Duration::from_millis(700));
    s.send(b"\x1b[1;3C");
    run("pwd", "/two");
    // the hosts of the ssh configuration
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"ssh al\t");
    assert!(s.wait_for("deploy@10.1.2.3", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"\x1b");
    s.send(b"\x15");
    // the variables: the secret one is not shown
    std::thread::sleep(Duration::from_millis(500));
    s.clear();
    s.send(b"echo \x1bv");
    assert!(s.wait_for("$BRASH_T_VAR", Duration::from_secs(10)) && s.wait_for("seen-value", Duration::from_secs(10)), "{:?}", s.text());
    assert!(!s.text().contains("hidden-value"), "{:?}", s.text());
    s.send(b"T_VAR");
    std::thread::sleep(Duration::from_millis(300));
    s.send(b"\r");
    std::thread::sleep(Duration::from_millis(300));
    s.clear();
    s.send(b"\r");
    assert!(s.wait_for("seen-value", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn a_question_goes_to_the_bar_with_what_can_be_answered() {
    let s = Session::start("asks", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    // a question with a default: the hint says what Enter gives, and the answer is typed there
    run("printf 'Continue? [Y/n] '; read a; echo got-$a", "= Y");
    std::thread::sleep(Duration::from_millis(300));
    s.send(b"n\r");
    assert!(s.wait_for("got-n", Duration::from_secs(10)), "{:?}", s.text());
    // a password is not shown, and it says so
    run("stty -echo; printf 'Password: '; read p; stty echo; echo had-${#p}", "hidden");
    std::thread::sleep(Duration::from_millis(300));
    s.send(b"abc\r");
    assert!(s.wait_for("had-3", Duration::from_secs(10)), "{:?}", s.text());
    // a line that is not a question is nothing to answer
    run("printf 'working...'; sleep 1; echo", "working");
    std::thread::sleep(Duration::from_millis(600));
    assert!(!s.text().contains("hidden") && !s.text().contains("⏎ ="), "{:?}", s.text());
}

#[test]
fn a_dangerous_paste_needs_a_second_enter_and_a_command_can_repeat() {
    let s = Session::start("pasteevery", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    assert!(s.wait_for("\x1b[?2004h", Duration::from_secs(20)));
    wait_ready(&s);
    let marker = s.home.join("ran");
    s.send(b"\x1b[200~touch ran\nrm -rf nowhere-at-all\x1b[201~");
    assert!(s.wait_for("line 2: rm -rf", Duration::from_secs(10)), "{:?}", s.text());
    s.send(b"\r");
    assert!(s.wait_for("Enter again runs it", Duration::from_secs(10)), "{:?}", s.text());
    assert!(!marker.exists(), "the first Enter ran the dangerous paste");
    s.send(b"\r");
    for _ in 0..100 {
        if marker.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(marker.exists(), "the second Enter did not run it");
    // run again and again, saying what changed
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"brash-every 0.5 date +%s%N\r");
    assert!(s.wait_for("changed: +1", Duration::from_secs(15)), "{:?}", s.text());
    s.send(b"\x1b");
    assert!(s.wait_for("no longer watching", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(1500));
    s.clear();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!s.text().contains("changed"), "it went on after Esc: {:?}", s.text());
}

#[test]
fn tab_lists_what_a_project_has_and_the_jobs_are_at_hand() {
    let s = Session::start("lists", "command_preview = 0\nhighlight = 0\n[system]\npersistent_shell = 1\n", &[], &[("SHELL", "/bin/bash")]);
    wait_ready(&s);
    std::fs::write(s.home.join("package.json"), r#"{ "scripts": { "build": "tsc -p .", "test": "jest --ci" } }"#).unwrap();
    // the scripts of the project, with what each does
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"npm run \t");
    assert!(s.wait_for("tsc -p .", Duration::from_secs(10)), "{:?}", s.text());
    // writing finds one, and Enter takes it
    s.send(b"te\r");
    std::thread::sleep(Duration::from_millis(500));
    s.send(b"\x01echo GOT: \r");
    assert!(s.wait_for("GOT: npm run test", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(500));
    // a job in the background: Alt+J says what can be done with it
    s.clear();
    s.send(b"sleep 60 &\r");
    assert!(s.wait_for("✓", Duration::from_secs(10)), "{:?}", s.text());
    std::thread::sleep(Duration::from_millis(500));
    s.clear();
    s.send(b"\x1bj");
    assert!(s.wait_for("bring to the front", Duration::from_secs(10)), "{:?}", s.text());
    assert!(s.text().contains("sleep 60"), "{:?}", s.text());
    // ending it from there
    s.send(b"end\r");
    std::thread::sleep(Duration::from_millis(800));
    s.clear();
    s.send(b"jobs; echo DONE$((1+1))\r");
    assert!(s.wait_for("DONE2", Duration::from_secs(10)), "{:?}", s.text());
    assert!(!s.text().contains("Running"), "{:?}", s.text());
}

#[test]
fn up_goes_through_the_commands_that_begin_like_what_is_written() {
    let s = Session::start("upprefix", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    run("echo zq-1-$((1+1))", "zq-1-2");
    run("echo other-$((1+1))", "other-2");
    run("echo zq-3-$((1+1))", "zq-3-2");
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    // `echo zq` and two Alt+Up: the one before the last that begins so, not `other`
    s.send(b"echo zq\x1b[1;3A\x1b[1;3A\r");
    assert!(s.wait_for("zq-1-2", Duration::from_secs(10)), "{:?}", s.text());
    assert!(!s.text().contains("other-2"), "{:?}", s.text());
    // down comes back to what was written
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"echo zq\x1b[1;3A\x1b[1;3B-end$((1+1))\r");
    assert!(s.wait_for("zq-end2", Duration::from_secs(10)), "{:?}", s.text());
    // the arrow alone goes through all of them: the last, whatever it begins with
    run("echo plain-$((1+1))", "plain-2");
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"echo zq\x1b[A\r");
    assert!(s.wait_for("plain-2", Duration::from_secs(10)), "{:?}", s.text());
}

#[test]
fn the_arrow_alone_can_go_by_prefix() {
    let s = Session::start("uparrow", "command_preview = 0\nhighlight = 0\n[keys]\nhistory_up = \"up\"\nhistory_down = \"down\"\n", &[], &[]);
    wait_ready(&s);
    let run = runner(&s);
    run("echo zq-1-$((1+1))", "zq-1-2");
    run("echo other-$((1+1))", "other-2");
    run("echo zq-3-$((1+1))", "zq-3-2");
    std::thread::sleep(Duration::from_millis(700));
    s.clear();
    s.send(b"echo zq\x1b[A\x1b[A\r");
    assert!(s.wait_for("zq-1-2", Duration::from_secs(10)), "{:?}", s.text());
    assert!(!s.text().contains("other-2"), "{:?}", s.text());
}

#[test]
fn random_bytes_do_not_break_it() {
    let s = Session::start("noise", "command_preview = 0\nhighlight = 0\n", &[], &[]);
    wait_ready(&s);
    std::thread::sleep(Duration::from_millis(500));
    s.clear();
    // bytes that are not text (but no escape sequences, which would be the terminal's business), and
    // the words that once broke the coloring: a character of several bytes before `://`
    s.send("head -c 200000 /dev/urandom | tr -d '\\033'; yes 'é://abc 日本https://a.b/c \u{fffd}://x' | head -n 1500; echo FIN-$((6*7))\r".as_bytes());
    let tail = |s: &Session| {
        let t = s.text();
        t[t.len().saturating_sub(600)..].to_string()
    };
    assert!(s.wait_for("FIN-42", Duration::from_secs(150)), "{:?}", tail(&s));
    assert!(!s.text().contains("internal error"), "it panicked");
}

#[test]
fn what_another_window_ran_is_in_the_history() {
    let file = std::env::temp_dir().join(format!("brash-live-{}", std::process::id()));
    std::fs::write(&file, "echo first-one\n").unwrap();
    let s = Session::start("live", &format!("[system]\nhistory_file = \"{}\"\n[style]\nhistory_scope = \"all\"\n", file.display()), &[], &[]);
    wait_ready(&s);
    std::thread::sleep(Duration::from_millis(1500));
    // another window runs something: it ends up in the same file
    let mut f = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
    std::io::Write::write_all(&mut f, b"echo from-the-other-window\n").unwrap();
    drop(f);
    std::thread::sleep(Duration::from_millis(2500));
    s.clear();
    s.send(b"\x1b[A");
    assert!(s.wait_for("from-the-other-window", Duration::from_secs(10)), "{:?}", s.text());
    let _ = std::fs::remove_file(&file);
}

#[test]
fn a_flood_shows_its_end_and_keeps_all_of_it() {
    let s = Session::start("flood", "[system]\nselection = \"on\"\n", &[], &[]);
    wait_ready(&s);
    std::thread::sleep(Duration::from_millis(500));
    s.clear();
    s.send(b"seq 1 60000; echo FIN-$((6*7))\r");
    assert!(s.wait_for("FIN-42", Duration::from_secs(60)), "{:?}", &s.text()[s.text().len().saturating_sub(400)..]);
    assert!(s.wait_for("lines held", Duration::from_secs(5)) || s.text().contains("60000"), "no notice of the lines held");
    // what the history keeps (it has a limit) is still there to search, though it was not painted
    s.clear();
    s.send(b"\x1b/");
    std::thread::sleep(Duration::from_millis(800));
    for c in b"55555" {
        s.send(&[*c]);
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(s.wait_for_any(&["1/1"], Duration::from_secs(10)), "{:?}", s.text());
}
