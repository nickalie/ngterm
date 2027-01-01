
/// QA probes: they print what the rule names and assert nothing.
fn probe(title: &str, program: String, args: &[&str], ready: &str, lines: &[&str]) -> TestResult {
    let pane = start(program, args, ready)?;
    for line in lines {
        type_line(&pane, line)?;
        std::thread::sleep(Duration::from_secs(6));
        let named = if shell_has_the_foreground(&pane) { "the shell".to_owned() } else { format!("{:?}", foreground(&pane)) };
        println!("PROBE {title}: after {line:?}: {named}");
    }
    println!("PROBE {title}: screen\n{}", pane.frame().frame.lines().join("\n"));
    Ok(())
}

#[test]
fn probe_git_bash_msys_background() -> TestResult {
    let sh = git_bash()?.display().to_string();
    probe("msys &", sh.clone(), &[], "$", &["sleep 600 &", "ping -n 600 127.62.1.1 >/dev/null"])?;
    probe("msys & then msys", sh.clone(), &[], "$", &["sleep 600 &", "sleep 700"])?;
    probe("msys alone", sh.clone(), &[], "$", &["sleep 700"])?;
    probe("subshell &", sh.clone(), &[], "$", &["(ping -n 600 127.62.1.2 >/dev/null &)", "ping -n 600 127.62.1.3 >/dev/null"])?;
    probe("nohup &", sh, &[], "$", &["nohup ping -n 600 127.62.1.4 >/dev/null 2>&1 &", "ping -n 600 127.62.1.5 >/dev/null"])
}

#[test]
fn probe_plain_powershell() -> TestResult {
    probe(
        "plain NoNewWindow",
        "powershell.exe".to_owned(),
        &["-NoLogo", "-NoProfile"],
        "PS ",
        &[
            "Start-Process ping -ArgumentList '-n 600 127.62.2.1' -NoNewWindow -RedirectStandardOutput $env:TEMP\\qa1.txt",
            "ping -n 600 127.62.2.2 > $env:TEMP\\qa2.txt",
        ],
    )?;
    probe(
        "plain Start-Job",
        "powershell.exe".to_owned(),
        &["-NoLogo", "-NoProfile"],
        "PS ",
        &["$null = Start-Job { Start-Sleep 600 }", "ping -n 600 127.62.2.3 > $env:TEMP\\qa3.txt"],
    )
}
