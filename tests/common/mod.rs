//! Helpers shared by the integration tests.

use std::{fs, os::unix::fs::PermissionsExt, path::Path};

/// Writes `script` as an executable `/bin/sh` script at `path`.
pub fn executable(path: &Path, script: &str) {
    fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

/// A minimal VCD with one 1-bit signal toggling at #10 (1ns timescale), shared
/// by the integration tests that need any analyzable trace.
// Not every test binary using this module needs the fixture.
#[allow(dead_code)]
pub const TRACE_VCD: &str = "\
$timescale 1ns $end
$scope module TOP $end
$scope module dut $end
$var wire 1 ! value $end
$upscope $end
$upscope $end
$enddefinitions $end
#0
0!
#10
1!
";
