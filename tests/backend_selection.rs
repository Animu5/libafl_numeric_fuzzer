#![cfg(unix)]

mod common;

use common::{TRACE_VCD, executable};
use std::{
    fs,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
fn selected_simulation_builds_and_evaluates_a_grammar_input_without_hardware() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let simulator = simulation_fixture(root);
    let solutions = root.join("solutions");
    let log = root.join("fuzzer.log");
    // Isolated per-test VCD directory: no repository-local traces, and no
    // interference with other concurrently running fuzzer processes.
    fs::create_dir_all(root.join("traces")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_libafl_fuzzer"))
        .args(["--backend", "simulation", "--assembly-environment"])
        .arg(root.join("build"))
        .args([
            "--grammar-seeds",
            "4",
            "--riscv-toolpath",
            "/opt/riscv",
            "--solutions-path",
        ])
        .arg(&solutions)
        .arg("--log-file")
        .arg(&log)
        .arg("--simulator-path")
        .arg(&simulator)
        .args([
            "--target-scope",
            "TOP.dut",
            "--simulator-arg={elf}",
            "--simulator-arg={vcd}",
        ])
        .arg("--vcd-dir")
        .arg(root.join("traces"))
        .env("TERM", "xterm")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let best = solutions.join("best.S");
    while !best.exists() && start.elapsed() < Duration::from_secs(10) {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let success = best.exists();
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        success,
        "fuzzer exited before producing a score: {}; stderr: {}; log: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        fs::read_to_string(log).unwrap_or_default()
    );
}

/// Builds the shared simulation fixture: build dir with a copying Makefile, a
/// fake simulator that copies the trace, and the shared TRACE_VCD.
fn simulation_fixture(root: &std::path::Path) -> std::path::PathBuf {
    let build = root.join("build");
    fs::create_dir_all(build.join("src")).unwrap();
    fs::write(
        build.join("Makefile"),
        "snippet.elf: src/snippet.S\n\tcp $< $@\n",
    )
    .unwrap();
    let simulator = root.join("simulator");
    executable(
        &simulator,
        &format!(
            "test -f \"$1\" || exit 1\ncp \"{}/trace.vcd\" \"$2\"",
            root.display()
        ),
    );
    fs::write(root.join("trace.vcd"), TRACE_VCD).unwrap();
    simulator
}

#[test]
fn log_level_and_log_monitor_write_progress_to_the_log_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let simulator = simulation_fixture(root);
    let solutions = root.join("solutions");
    let log = root.join("fuzzer.log");
    fs::create_dir_all(root.join("traces")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_libafl_fuzzer"))
        .args(["--backend", "simulation", "--assembly-environment"])
        .arg(root.join("build"))
        .args([
            "--grammar-seeds",
            "4",
            "--riscv-toolpath",
            "/opt/riscv",
            "--solutions-path",
        ])
        .arg(&solutions)
        .arg("--log-file")
        .arg(&log)
        .arg("--log-level")
        .arg("debug")
        .arg("--monitor")
        .arg("log")
        .arg("--simulator-path")
        .arg(&simulator)
        .args([
            "--target-scope",
            "TOP.dut",
            "--simulator-arg={elf}",
            "--simulator-arg={vcd}",
        ])
        .arg("--vcd-dir")
        .arg(root.join("traces"))
        .env("TERM", "xterm")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let best = solutions.join("best.S");
    // Wait for both the score and the periodic monitor line; killing the
    // fuzzer as soon as best.S appears races the `execs=` write.
    let mut monitor_seen = false;
    while start.elapsed() < Duration::from_secs(15) {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        monitor_seen = fs::read_to_string(&log)
            .map(|l| l.contains("execs="))
            .unwrap_or(false);
        if best.exists() && monitor_seen {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let success = best.exists() && monitor_seen;
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
    }
    let output = child.wait_with_output().unwrap();
    let log = fs::read_to_string(&log).unwrap_or_default();
    assert!(
        success,
        "fuzzer exited before producing a score and stats line: {}; stderr: {}; log: {log}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    // A successful simulation and its analyzed metrics are visible at info level.
    assert!(log.contains("Current toggle activity"), "log: {log}");
    // --log-level debug turns on the per-run simulation and analysis detail.
    // "Starting simulation supervisor" is the production path (the supervisor
    // subprocess then logs the simulator launch); the direct test-only runner
    // is not exercised here.
    assert!(log.contains("Starting simulation supervisor"), "log: {log}");
    assert!(log.contains("VCD analysis"), "log: {log}");
    // LibAFL's own `log` records are bridged into the same file.
    assert!(
        log.lines().any(|line| line.contains("libafl")),
        "no bridged libafl log lines; log: {log}"
    );
    // The headless `log` monitor writes periodic stats lines.
    assert!(log.contains("execs="), "log: {log}");
    // Isolation: the analyzed trace lived under this test's own --vcd-dir, not
    // in the repository or the default location. (No leftover-directory
    // assertion: the fuzzer is killed as soon as the assertions are satisfiable,
    // which can race the cleanup of the next in-flight run; per-run cleanup is
    // covered by the simulation unit tests.)
    let traces = root.join("traces").to_string_lossy().into_owned();
    assert!(
        log.lines()
            .filter(|l| l.contains("Analyzing VCD"))
            .all(|l| l.contains(&traces)),
        "trace analyzed outside the test's vcd dir; log: {log}"
    );
}
