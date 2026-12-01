#![cfg(unix)]

mod common;

use common::{TRACE_VCD, executable as script};
use std::{
    fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Spawns the supervisor the way `SimulationBackend::run` does:
/// `--internal-simulation-supervisor <elf> <simulator> <working_dir> <vcd> <secs> <nanos> <args...>`
/// with `{elf}`/`{vcd}` already expanded in the simulator arguments.
fn spawn_supervisor(
    dir: &Path,
    elf: &Path,
    simulator: &Path,
    vcd: &Path,
    args: &[&str],
) -> std::process::Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_libafl_fuzzer"));
    command
        .arg("--internal-simulation-supervisor")
        .arg(elf)
        .arg(simulator)
        .arg(dir)
        .arg(vcd)
        .arg("30")
        .arg("0");
    for arg in args {
        command.arg(
            arg.replace("{elf}", &elf.to_string_lossy())
                .replace("{vcd}", &vcd.to_string_lossy()),
        );
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap()
}

fn wait_for(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out waiting for supervisor"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn parent_process_helper() {
    let Some(dir) = std::env::var_os("SIMULATION_PARENT_HELPER") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let elf = dir.join("program.elf");
    let vcd = dir.join("trace.vcd");
    let mut supervisor = spawn_supervisor(
        &dir,
        &elf,
        &dir.join("simulator"),
        &vcd,
        &["{elf}", "{vcd}"],
    );
    // Keep the pipes open and drain them: closing the readers makes the
    // supervisor's logging fail (EPIPE) and it exits before running the simulator.
    let mut out = supervisor.stdout.take().unwrap();
    let mut err = supervisor.stderr.take().unwrap();
    let drain_out = thread::spawn(move || {
        use std::io::Read;
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let drain_err = thread::spawn(move || {
        use std::io::Read;
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let _liveness = supervisor.stdin.take().unwrap();
    fs::write(dir.join("supervisor-pid"), supervisor.id().to_string()).unwrap();
    let status = supervisor.wait().unwrap();
    let out = drain_out.join().unwrap();
    let err = drain_err.join().unwrap();
    assert!(
        status.success(),
        "supervisor exited {status}; stdout: {out}; stderr: {err}"
    );
}

#[test]
fn supervisor_runs_simulator_and_leaves_the_trace_for_in_process_analysis() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let elf = path.join("program.elf");
    let vcd = path.join("trace.vcd");
    fs::write(&elf, b"ELF").unwrap();
    fs::write(path.join("trace.vcd.src"), TRACE_VCD).unwrap();
    script(&path.join("simulator"), "cp trace.vcd.src \"$2\"");
    let mut child = spawn_supervisor(
        path,
        &elf,
        &path.join("simulator"),
        &vcd,
        &["{elf}", "{vcd}"],
    );
    let _liveness = child.stdin.take().unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    // The supervisor only runs the simulator; the parent analyzes the VCD in-process.
    assert!(vcd.is_file());
    assert_eq!(fs::read_to_string(&vcd).unwrap(), TRACE_VCD);
}

#[test]
fn supervisor_reports_missing_trace_as_measurement_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let elf = path.join("program.elf");
    let vcd = path.join("trace.vcd");
    fs::write(&elf, b"ELF").unwrap();
    script(&path.join("simulator"), "exit 0");
    let mut child = spawn_supervisor(
        path,
        &elf,
        &path.join("simulator"),
        &vcd,
        &["{elf}", "{vcd}"],
    );
    let _liveness = child.stdin.take().unwrap();
    let result = child.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(11));
    assert!(String::from_utf8_lossy(&result.stderr).contains("did not produce VCD"));
}

#[test]
fn supervisor_runs_real_chipyard_cycle_limit_when_configured() {
    let Some(simulator) = std::env::var_os("CHIPYARD_TEST_SIMULATOR") else {
        return;
    };
    let elf = std::env::var_os("CHIPYARD_TEST_ELF").expect("CHIPYARD_TEST_ELF must be set");
    let ini =
        std::env::var("CHIPYARD_TEST_DRAMSIM_INI").expect("CHIPYARD_TEST_DRAMSIM_INI must be set");
    let dir = tempfile::tempdir().unwrap();
    let elf_path = PathBuf::from(&elf);
    let vcd = dir.path().join("trace.vcd");
    let mut child = spawn_supervisor(
        dir.path(),
        &elf_path,
        &PathBuf::from(&simulator),
        &vcd,
        &[
            "+permissive",
            "+dramsim",
            &format!("+dramsim_ini_dir={ini}"),
            "+max-cycles=1000",
            "+loadmem={elf}",
            "+vcdfile={vcd}",
            "+permissive-off",
            "{elf}",
        ],
    );
    let _liveness = child.stdin.take().unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "supervisor failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    // The cycle-limit VCD is left in place for the parent's in-process analysis.
    assert!(vcd.is_file() && vcd.metadata().unwrap().len() > 0);
    assert!(!dir.path().join("core").exists());
}

#[test]
fn supervisor_cleans_up_after_parent_is_killed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let elf = path.join("program.elf");
    let vcd = path.join("trace.vcd");
    fs::write(&elf, b"ELF").unwrap();
    fs::write(path.join("trace.vcd.src"), TRACE_VCD).unwrap();
    // The simulator writes the trace, then leaks a background child and waits for it.
    script(
        &path.join("simulator"),
        "cp trace.vcd.src \"$2\"; (sleep 1; echo leaked > marker) & wait",
    );
    let mut parent = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "parent_process_helper"])
        .env("SIMULATION_PARENT_HELPER", path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(|| vcd.is_file());
    parent.kill().unwrap();
    parent.wait().unwrap();
    thread::sleep(Duration::from_millis(1200));
    assert!(
        !path.join("marker").exists(),
        "simulation child survived parent death"
    );
}

#[test]
fn simulator_timeout_is_reported_and_its_process_group_is_cleaned_up() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    // Build environment with a copying Makefile.
    let build = path.join("build");
    fs::create_dir_all(build.join("src")).unwrap();
    fs::write(
        build.join("Makefile"),
        "snippet.elf: src/snippet.S\n\tcp $< $@\n",
    )
    .unwrap();
    // Simulator that leaks a background child and then hangs: the supervisor
    // must time out and SIGKILL the whole process group. Every invocation
    // appends its child's pid, so the first (timed-out) invocation's child can
    // be identified even if later invocations overwrite a single pid file.
    let sim_work = path.join("simwork");
    fs::create_dir(&sim_work).unwrap();
    script(
        &path.join("simulator"),
        "sleep 60 & echo $! >> child.pids; wait",
    );
    let solutions = path.join("solutions");
    let log = path.join("fuzzer.log");
    fs::create_dir_all(path.join("traces")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_libafl_fuzzer"))
        .args(["--backend", "simulation", "--assembly-environment"])
        .arg(&build)
        .args([
            "--grammar-seeds",
            "2",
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
        .arg("none")
        .arg("--simulator-path")
        .arg(path.join("simulator"))
        .arg("--simulator-working-dir")
        .arg(&sim_work)
        .arg("--simulator-timeout-ms")
        .arg("1500")
        .args([
            "--target-scope",
            "TOP.dut",
            "--simulator-arg={elf}",
            "--simulator-arg={vcd}",
        ])
        .arg("--vcd-dir")
        .arg(path.join("traces"))
        .env("TERM", "xterm")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Wait until a real timeout was reported through the production supervisor
    // path (not just a bounded test duration). When first observed, capture the
    // first invocation's child pid before any later invocation can overwrite it.
    let start = Instant::now();
    let mut first_pid: Option<i32> = None;
    while start.elapsed() < Duration::from_secs(30) {
        let observed = fs::read_to_string(&log)
            .map(|l| l.contains("Simulator timed out") && l.contains("timed_out=true"))
            .unwrap_or(false);
        if observed && first_pid.is_none() {
            first_pid = fs::read_to_string(sim_work.join("child.pids"))
                .ok()
                .and_then(|s| s.lines().next().map(str::trim).map(str::to_owned))
                .and_then(|s| s.parse().ok());
        }
        if observed || child.try_wait().unwrap().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
    }
    let _ = child.wait();
    // Decide from the FINAL log, read after the fuzzer exited: a concurrent
    // suite run can delay log writes past the loop's last read.
    let log_text = fs::read_to_string(&log).unwrap_or_default();
    assert!(
        log_text.contains("Simulator timed out") && log_text.contains("timed_out=true"),
        "no simulator timeout reported through the production path; log:\n{log_text}"
    );
    // The simulator started (it recorded its child's pid) and the leaked child
    // of the first, timed-out invocation was cleaned up with the process group.
    // Read the first pid from child.pids after the fuzzer exited, independently
    // of whether the loop above observed the timeout: if the fuzzer exits right
    // after a log read, the loop may never have captured the pid even though the
    // file has it. Wait with a deadline afterwards: the supervisor's group kill
    // may complete slightly after the timeout log.
    let pid: i32 = first_pid
        .or_else(|| {
            fs::read_to_string(sim_work.join("child.pids"))
                .ok()
                .and_then(|s| s.lines().next().map(str::trim).map(str::to_owned))
                .and_then(|s| s.parse().ok())
        })
        .expect("simulator never started its child");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut alive = true;
    while Instant::now() < deadline {
        alive = unsafe { libc::kill(pid, 0) } == 0;
        if !alive {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive, "simulator child {pid} survived the timeout cleanup");
}
