//! VCD fixtures shared by unit tests. Kept byte-identical to what the tests
//! historically inlined, so metric assertions stay unchanged.

/// Minimal but real VCD: signal `value` toggles twice (0→1→0), the 4-bit vector
/// `nibble` changes once from b0000 to b0101 (2 of its 4 bits), and the 1-bit
/// `clock` rises twice (#10, #20) and falls at #15 and #25, so 2 cycles were
/// simulated. `topgate` is an alias of the same clock signal (same VCD id):
/// its name passes the keep filter, so it exercises that the clock signal is
/// never counted even when aliased. The last timestamp is #25 while the last
/// counted change is at #20. With a 1ns timescale: activity = 3 toggles / 25ns
/// = 1.2e8 toggles/s, activity per cycle = 3/2 = 1.5, and the score at the
/// default 50 MHz target clock = 1.5 * 50e6 = 7.5e7 changes/s. Bit-level
/// coverage counts all 5 bits (`value` is a 1-bit vector), of which 3 changed:
/// 0.6.
#[cfg(test)]
pub(crate) const CLOCK_ALIAS_VCD: &str = "\
$timescale 1ns $end
$scope module TOP $end
$scope module dut $end
$var wire 1 ! value $end
$var wire 4 \" nibble $end
$var wire 1 & clock $end
$var wire 1 & topgate $end
$upscope $end
$upscope $end
$enddefinitions $end
#0
0!
b0000 \"
0&
#10
1!
b0101 \"
1&
#15
0&
#20
0!
1&
#25
0&
";
