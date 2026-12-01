//! Target-scope lookup and the kept-signal filter (vendored from
//! `vcdtogglemeasure`): clock/reset/debug/hidden names and names starting with
//! `_` are always dropped, plus anything in the exclusion file.

use super::excludes::Excluded;
use wellen::{Hierarchy, ScopeRef, SignalRef, Var, VarRef};

/// Resolves the dotted scope path (e.g. `TOP.dut`) to a scope; error if absent.
pub fn lookup_target(hierarchy: &Hierarchy, target_scope: &str) -> Result<ScopeRef, String> {
    let target_scope_path: Vec<&str> = target_scope.split('.').collect();
    hierarchy
        .lookup_scope(&target_scope_path)
        .ok_or_else(|| format!("Scope {target_scope} not found in hierarchy"))
}

/// The counted-variable selection for one target scope: the name/exclusion
/// predicate plus the clock exclusion, shared by the deduplicated signal list
/// (trace map slots), the fallback bit masks, and the per-variable aggregation.
/// Aliases share one signal and count once in the trace map, but each kept
/// variable contributes to the aggregate metrics.
pub struct SignalSelection<'a> {
    scope: ScopeRef,
    excluded: &'a Excluded,
    clock: Option<SignalRef>,
}

impl<'a> SignalSelection<'a> {
    pub fn new(scope: ScopeRef, excluded: &'a Excluded, clock: Option<SignalRef>) -> Self {
        Self {
            scope,
            excluded,
            clock,
        }
    }

    /// Whether a variable contributes to the counted metrics.
    pub fn is_counted(&self, hierarchy: &Hierarchy, var: &Var) -> bool {
        keep_signal(hierarchy, var, self.excluded) && Some(var.signal_ref()) != self.clock
    }

    /// Kept variables below the target scope, aliases included (per-variable).
    pub fn kept_vars<'h>(
        &'h self,
        hierarchy: &'h Hierarchy,
    ) -> impl Iterator<Item = VarRef> + 'h
    where
        'a: 'h,
    {
        hierarchy[self.scope]
            .all_vars(hierarchy)
            .filter(move |&var_ref| self.is_counted(hierarchy, &hierarchy[var_ref]))
    }

    /// Signal references of all kept variables below the target scope,
    /// deduplicated (aliased variables share one signal).
    pub fn unique_signal_refs(&self, hierarchy: &Hierarchy) -> Vec<SignalRef> {
        let mut refs: std::collections::HashSet<SignalRef> = std::collections::HashSet::new();
        for var_ref in self.kept_vars(hierarchy) {
            refs.insert(hierarchy[var_ref].signal_ref());
        }
        // id order is declaration order: keeps related signals adjacent in memory
        let mut refs: Vec<SignalRef> = refs.into_iter().collect();
        refs.sort_unstable();
        refs
    }
}


/// Finds the 1-bit clock variable below the target scope, for counting simulated
/// cycles as rising clock edges: first a variable named exactly `clock`, else
/// the first 1-bit variable whose name contains "clock" (aliases share a
/// signal, so the first hit wins). `None` if the scope has no such variable.
pub fn lookup_clock(hierarchy: &Hierarchy, target_scope: ScopeRef) -> Option<SignalRef> {
    let mut fallback = None;
    for var_ref in hierarchy[target_scope].all_vars(hierarchy) {
        let var = &hierarchy[var_ref];
        if !var.is_bit_vector(hierarchy) || var.length(hierarchy) != Some(1) {
            continue;
        }
        let name = var.name(hierarchy);
        if name == "clock" {
            return Some(var.signal_ref());
        }
        if fallback.is_none() && name.contains("clock") {
            fallback = Some(var.signal_ref());
        }
    }
    fallback
}

/// Whether a variable is counted: clock/reset/debug/hidden-style names and `_`-prefixed
/// names are always dropped, as are explicitly excluded full names.
pub fn keep_signal(hierarchy: &Hierarchy, var: &Var, excluded: &Excluded) -> bool {
    let name = var.name(hierarchy);

    !(name.contains("clock")
        || name.contains("reset")
        || name.contains("debug")
        || name.contains("hidden")
        || name.contains("clk")
        || name.starts_with('_')
        || (!excluded.is_empty() && excluded.contains(&var.full_name(hierarchy))))
}
