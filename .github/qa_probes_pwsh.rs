
/// QA probes: they print what the rule names and assert nothing.
#[cfg(windows)]
#[test]
fn probe_live_powershell() -> TestResult {
    for (title, lines) in [
        ("nested", vec!["pwsh -NoLogo -NoProfile", "ping -n 701 127.0.0.1 > a701.txt"]),
        (
            "import, then NoNewWindow",
            vec![
                "Import-Module PSReadLine -Force",
                "Start-Process ping -ArgumentList '-n 702 127.0.0.1' -NoNewWindow -RedirectStandardOutput a702.txt",
                "ping -n 703 127.0.0.1 > a703.txt",
            ],
        ),
        ("Start-Job", vec!["$null = Start-Job { Start-Sleep 600 }", "ping -n 704 127.0.0.1 > a704.txt"]),
        ("removed line reader", vec!["Remove-Module PSReadLine", "ping -n 705 127.0.0.1 > a705.txt"]),
    ] {
        let mut shell = PingShell::start("pwsh-probe")?;
        wait_for_prompt(&mut shell.client, 1);
        for line in lines {
            shell.pane.write(format!("{line}\r").as_bytes())?;
            std::thread::sleep(Duration::from_secs(8));
            shell.client.drain();
            let report = shell.reported();
            println!("PROBE {title}: after {line:?}: {:?} with {:?}", shell.program(&report), report.own_report);
        }
        println!("PROBE {title}: output {:?}", String::from_utf8_lossy(&shell.client.output));
        shell.pane.kill(true)?;
    }
    Ok(())
}
